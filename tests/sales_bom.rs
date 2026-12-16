//! Sales bill of material (the sales spec SAL-123, SAL-125, SAL-126): a headbox kit KIT-1 sold
//! as one item that explodes into 1 headbox FG-1 and 5 doctor blades SP-1 per kit. The header
//! item's category decides where the kit is priced and where its cost sits. Amounts in INR.
//!
//! Stock before the sale: FG-1 4 at 2,80,000 (70,000 each), SP-1 20 at 40,000 (2,000 each).
//! Two kits ordered: components FG-1 2 and SP-1 10. Profitability derivation is on, so revenue
//! and cost-of-sales lines carry the profitability segment and `market_report` shows the
//! margin per product.

mod sales_common;
use sales_common::*;

use ledger_kernel::controlling::{CostElement, ElementCategory};
use ledger_kernel::sales::bom::{self, Level, Structure, StructureValue};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn header_cat(billing: BillingRelevance, pricing: Level, cost: Option<Level>) -> ItemCategory {
    ItemCategory { billing, structure: Some(Structure::Header { pricing, cost }), ..ItemCategory::default() }
}

fn component_cat(billing: BillingRelevance, movement: &str) -> ItemCategory {
    ItemCategory { billing, movement_type: Some(s(movement)), structure: Some(Structure::Component), ..ItemCategory::default() }
}

/// Test company plus the kit material, a spares revenue account, the structure item types
/// and profitability derivation:
/// - KH / KC: priced at the header, cost cumulated into it (header billed by delivery without a
///   goods movement; components issued with 601, not billed);
/// - KHX: priced at the header, cost kept on the components;
/// - KHR / KCR: returns of a header-priced kit (components received with 651 at the original
///   issue value);
/// - KHC / KCC: priced at the components, header for information only.
fn kernel_with_kits() -> Kernel {
    let mut k = kernel();
    let c = &mut k.config;
    c.accounts.insert(s("800500"), Account { pl_type: Some(s("X")), ..Account::new("Spares sales", AccountKind::Gl, false) });
    c.materials.insert(
        s("KIT-1"),
        Material { description: s("Headbox kit"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    c.controlling.market_derivation = true;
    for (a, cat) in [
        ("860500", ElementCategory::Revenue),
        ("800500", ElementCategory::Revenue),
        ("862000", ElementCategory::SalesDeduction),
        ("664900", ElementCategory::Primary),
    ] {
        c.controlling.cost_elements.insert(s(a), CostElement { name: s(a), category: cat });
    }
    let sc = &mut c.sales;
    sc.materials.insert(s("KIT-1"), MaterialSales { account_group: Some(s("machines")), ..MaterialSales::default() });
    sc.account_rules.push(SalesAccountRule {
        key: s("revenue"),
        customer_group: Some(s("domestic")),
        material_group: Some(s("spares")),
        sales_org: None,
        account: s("800500"),
        accrual_account: None,
    });
    sc.prices.push(price("PRICE", Some("KIT-1"), "120000"));
    sc.prices.push(price("PRICE", Some("SP-1"), "3000"));
    for (key, cat) in [
        ("KH", header_cat(BillingRelevance::Delivery, Level::Header, None)),
        ("KHX", header_cat(BillingRelevance::Delivery, Level::Header, Some(Level::Components))),
        ("KC", component_cat(BillingRelevance::None, "GI_DELIVERY")),
        ("KHR", header_cat(BillingRelevance::Delivery, Level::Header, None)),
        ("KCR", ItemCategory { value_by_reference: true, ..component_cat(BillingRelevance::None, "GR_CUST_RETURN") }),
        ("KHC", header_cat(BillingRelevance::None, Level::Components, None)),
        ("KCC", component_cat(BillingRelevance::Delivery, "GI_DELIVERY")),
    ] {
        sc.item_categories.insert(s(key), cat);
    }
    stock(&mut k, "FG-1", "4", "280000");
    stock(&mut k, "SP-1", "20", "40000");
    k
}

fn comp(mut i: OrderItem, header: u32) -> OrderItem {
    i.higher_level = Some(header);
    i
}

/// Kit order: header 10 (KIT-1), components 20 (FG-1, 1 per kit) and 30 (SP-1, 5 per kit).
fn kit_items(kits: &str, header: &str, component: &str, tax: bool) -> Vec<OrderItem> {
    let n = dec(kits);
    let q = |per: &str| (n * dec(per)).to_string();
    let t = |i: OrderItem| if tax { taxed(i, "G18L") } else { i };
    vec![t(item(10, "KIT-1", kits, header)), t(comp(item(20, "FG-1", &q("1"), component), 10)), t(comp(item(30, "SP-1", &q("5"), component), 10))]
}

/// Profitability product of each line on `account`, with its amount.
fn products(doc: &Document, account: &str) -> Vec<(String, Decimal)> {
    doc.lines
        .iter()
        .filter(|l| l.account == account)
        .map(|l| {
            let p = l.controlling.as_ref().and_then(|c| c.market.get("product").cloned()).unwrap_or_default();
            (p, l.local)
        })
        .collect()
}

fn margin(k: &Kernel) -> BTreeMap<String, Decimal> {
    ledger_kernel::controlling::market_report(&k.state, "product")
}

fn structure_refusal(e: Rejection) -> u32 {
    match sales_refusal(e) {
        SalesRejection::Structure { item, .. } => item,
        other => panic!("not a structure refusal: {other:?}"),
    }
}

/// SAL-123 and SAL-126, priced at the header with the cost cumulated into it.
///
/// Sale of 2 kits at 1,20,000: header value 2,40,000 + CGST/SGST 9 % (21,600 each), customer
/// 2,83,200. The components are not priced. Goods issue: FG-1 2 x 70,000 = 1,40,000 and SP-1
/// 10 x 2,000 = 20,000, cost of sales 1,60,000, both cost lines on the kit's segment (product
/// KIT-1). The invoice bills only the header; its statistical cost is the cumulated component
/// cost (70,000 + 5 x 2,000 = 80,000 per kit, 1,60,000). Margin of KIT-1: 1,60,000 - 2,40,000 =
/// -80,000 (credit = profit 80,000).
///
/// Then 2 more FG-1 come in at 80,000 each (stock 4 at 3,00,000, average 75,000). One kit is
/// returned: the returns header is credited at 1,20,000 + 10,800 + 10,800 = 1,41,600; the
/// components come back at their original issue (FG-1 70,000, not 75,000; SP-1 5 x 2,000 =
/// 10,000), cost of sales reversed 80,000 on KIT-1. Margin of KIT-1: -80,000 + 1,20,000 -
/// 80,000 = -40,000.
#[test]
fn sales_123_126_kit_priced_at_header_with_cumulated_cost_and_return() {
    let mut k = kernel_with_kits();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", kit_items("2", "KH", "KC", true)));
    assert_eq!(
        bom::values(&k.config, &k.state, &o.number).unwrap_or_else(|e| panic!("{e:?}")),
        vec![StructureValue { header: 10, pricing: Level::Header, cost: Level::Header, net: dec("240000") }]
    );

    // A structure is delivered whole and in proportion.
    let e = refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(20, "2"), (30, "10")]));
    assert_eq!(structure_refusal(e), 10);
    let e = refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(10, "1"), (20, "1"), (30, "4")]));
    assert_eq!(structure_refusal(e), 30);

    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2"), (20, "2"), (30, "10")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "160000"), ("840900", "-160000")]));
    assert_eq!(products(&dl, "664900"), vec![(s("KIT-1"), dec("140000")), (s("KIT-1"), dec("20000"))]);

    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "283200"), ("860500", "-240000"), ("232500", "-21600"), ("233010", "-21600")]));
    assert_eq!(products(&inv, "860500"), vec![(s("KIT-1"), dec("-240000"))]);
    let rec = record(&inv);
    assert_eq!(rec.items.len(), 1);
    assert_eq!((rec.items[0].item, rec.items[0].material.as_str()), (10, "KIT-1"));
    let cost = rec.items[0].conditions.iter().find(|c| c.condition == "COST").unwrap_or_else(|| panic!("no cost type"));
    assert_eq!((cost.rate, cost.value, cost.statistical), (dec("80000"), dec("160000"), true));
    assert_eq!(margin(&k), amounts(&[("KIT-1", "-80000")]));

    ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date: d(2026, 6, 10),
            material: s("FG-1"),
            plant: s(PLANT),
            quantity: dec("2"),
            value: Some(dec("160000")),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    let mut ret = so(d(2026, 6, 15), "C-1", kit_items("1", "KHR", "KCR", true));
    ret.kind = OrderKind::Returns;
    ret.reference_invoice = Some(inv.number.clone());
    let ro = order(&mut k, ret);
    let rdl = deliver(&mut k, &ro, d(2026, 6, 16), &[(10, "1"), (20, "1"), (30, "5")]);
    assert_eq!(by_account(&rdl), amounts(&[("664900", "-80000"), ("840900", "80000")]));
    assert_eq!(products(&rdl, "664900"), vec![(s("KIT-1"), dec("-70000")), (s("KIT-1"), dec("-10000"))]);
    let cm = bill(&mut k, "PI", d(2026, 6, 17), vec![of_delivery(&rdl)]);
    assert_eq!(by_account(&cm), amounts(&[("180300", "-141600"), ("860500", "120000"), ("232500", "10800"), ("233010", "10800")]));
    assert_eq!(margin(&k), amounts(&[("KIT-1", "-40000")]));
    assert_eq!(bal(&k, "840900"), dec("280000") + dec("40000") - dec("160000") + dec("160000") + dec("80000"));
}

/// SAL-123, priced at the header with the cost kept on the components: same sale as above, but
/// the cost-of-sales lines keep the components' own segments (FG-1 1,40,000, SP-1 20,000) and
/// the header gets no cumulated cost (the kit itself has no valuation). Margin: KIT-1 -2,40,000,
/// FG-1 1,40,000, SP-1 20,000.
#[test]
fn sales_123_kit_priced_at_header_with_cost_on_the_components() {
    let mut k = kernel_with_kits();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", kit_items("2", "KHX", "KC", true)));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2"), (20, "2"), (30, "10")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "160000"), ("840900", "-160000")]));
    assert_eq!(products(&dl, "664900"), vec![(s("FG-1"), dec("140000")), (s("SP-1"), dec("20000"))]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "283200"), ("860500", "-240000"), ("232500", "-21600"), ("233010", "-21600")]));
    assert!(record(&inv).items[0].conditions.iter().all(|c| c.condition != "COST"));
    assert_eq!(margin(&k), amounts(&[("FG-1", "140000"), ("KIT-1", "-240000"), ("SP-1", "20000")]));
}

/// SAL-125 and SAL-126, priced at the components, header for information only.
///
/// Sale of 2 kits: FG-1 2 x 1,00,000 = 2,00,000 (tax 18,000 + 18,000) and SP-1 10 x 3,000 =
/// 30,000 (tax 2,700 + 2,700); the header is not priced, not delivered and not billed, its value
/// for information is 2,30,000. Customer 2,30,000 + 41,400 = 2,71,400. Goods issue as above
/// (1,60,000) with each component's own segment; revenue FG-1 to machines sales, SP-1 to spares
/// sales. Margin: FG-1 1,40,000 - 2,00,000 = -60,000, SP-1 20,000 - 30,000 = -10,000.
///
/// Credit memo request for one kit at the order prices (no goods back): the components are
/// credited, FG-1 1,00,000 and SP-1 15,000, tax 9,000 + 1,350 = 10,350 per part, customer
/// 1,15,000 + 20,700 = 1,35,700; the header again posts nothing.
#[test]
fn sales_125_126_kit_priced_at_components_with_credit_memo() {
    let mut k = kernel_with_kits();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", kit_items("2", "KHC", "KCC", true)));
    assert_eq!(
        bom::values(&k.config, &k.state, &o.number).unwrap_or_else(|e| panic!("{e:?}")),
        vec![StructureValue { header: 10, pricing: Level::Components, cost: Level::Components, net: dec("230000") }]
    );
    // The header is not delivery relevant: the components alone are a whole structure.
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(20, "2"), (30, "10")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "160000"), ("840900", "-160000")]));
    assert_eq!(products(&dl, "664900"), vec![(s("FG-1"), dec("140000")), (s("SP-1"), dec("20000"))]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "271400"), ("860500", "-200000"), ("800500", "-30000"), ("232500", "-20700"), ("233010", "-20700")])
    );
    let billed: Vec<u32> = record(&inv).items.iter().map(|i| i.item).collect();
    assert_eq!(billed, vec![20, 30]);
    assert_eq!(margin(&k), amounts(&[("FG-1", "-60000"), ("SP-1", "-10000")]));

    let mut req = so(d(2026, 6, 20), "C-1", kit_items("1", "KHC", "KCC", true));
    req.kind = OrderKind::CreditMemoRequest;
    req.reference_invoice = Some(inv.number.clone());
    let cr = order(&mut k, req);
    let cm = bill(&mut k, "CRM", d(2026, 6, 21), vec![of_order(&cr)]);
    assert_eq!(
        by_account(&cm),
        amounts(&[("180300", "-135700"), ("860500", "100000"), ("800500", "15000"), ("232500", "10350"), ("233010", "10350")])
    );
    let billed: Vec<u32> = record(&cm).items.iter().map(|i| i.item).collect();
    assert_eq!(billed, vec![20, 30]);
    assert_eq!(margin(&k), amounts(&[("FG-1", "40000"), ("SP-1", "5000")]));
}

/// SAL-123: inconsistent structures are refused and nothing is posted: a component without its
/// header, a component whose higher-level item is not a structure header, and an ordinary item
/// that names a higher-level item.
#[test]
fn sales_123_inconsistent_structures_are_refused() {
    let mut k = kernel_with_kits();
    let mut items = kit_items("1", "KH", "KC", false);
    items[1].higher_level = None;
    assert_eq!(structure_refusal(refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", items)))), 20);
    let items = vec![item(10, "FG-1", "1", "STD"), comp(item(20, "SP-1", "5", "KC"), 10)];
    assert_eq!(structure_refusal(refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", items)))), 20);
    let items = vec![item(10, "KIT-1", "1", "KH"), comp(item(20, "FG-1", "1", "STD"), 10)];
    assert_eq!(structure_refusal(refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", items)))), 20);
    let items = vec![item(10, "KIT-1", "1", "KH"), comp(item(20, "FG-1", "1", "KC"), 30)];
    assert_eq!(structure_refusal(refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", items)))), 20);
}
