//! Multi-level sales bills of material and their explosion from master data (the sales spec
//! SAL-127, SAL-128). Amounts in INR.
//!
//! Materials: KIT-2 headbox line (one headbox kit KIT-1 and one refiner plate FG-2 per line),
//! KIT-1 headbox kit (one headbox FG-1 and five doctor blades SP-1 per kit). Stock: FG-1 4 at
//! 2,80,000 (70,000 each), SP-1 20 at 40,000 (2,000 each), FG-2 4 at its standard price 50,000.
//! Profitability derivation is on, so `market_report` shows the margin per product.

mod sales_common;
use sales_common::*;

use ledger_kernel::controlling::{CostElement, ElementCategory};
use ledger_kernel::sales::bom::{self, BomConfig, BomLine, Level, SalesBom, Structure, StructureValue};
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

fn line(material: &str, qty: &str, category: Option<&str>) -> BomLine {
    BomLine { material: s(material), quantity: dec(qty), category: category.map(s), plant: None }
}

/// Item types:
/// - KH: header priced at the header, cost there (billed by delivery, no goods movement);
/// - KS: sub-kit header priced and costed at the header, not billed, no goods movement;
/// - KS2: sub-kit header priced and costed at the header, billed by delivery;
/// - KHC: header priced and costed at its components, information only;
/// - KC: component not billed, issued with 601; KCC: component billed by delivery, issued.
///
/// Master bills: KIT-2 = KIT-1 (category `sub_kit`) + FG-2, KIT-1 = FG-1 + 5 SP-1; exploded
/// components of KH and KS take KC, of KS2 KC, of KHC KCC.
fn kernel_with_boms(sub_kit: &str) -> Kernel {
    let mut k = kernel();
    let c = &mut k.config;
    c.accounts.insert(s("800500"), Account { pl_type: Some(s("X")), ..Account::new("Spares sales", AccountKind::Gl, false) });
    for (m, desc) in [("KIT-1", "Headbox kit"), ("KIT-2", "Headbox line")] {
        c.materials.insert(
            s(m),
            Material { description: s(desc), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
        );
    }
    c.controlling.market_derivation = true;
    for (a, cat) in [("860500", ElementCategory::Revenue), ("800500", ElementCategory::Revenue), ("664900", ElementCategory::Primary)] {
        c.controlling.cost_elements.insert(s(a), CostElement { name: s(a), category: cat });
    }
    let sc = &mut c.sales;
    for m in ["KIT-1", "KIT-2"] {
        sc.materials.insert(s(m), MaterialSales { account_group: Some(s("machines")), ..MaterialSales::default() });
    }
    sc.prices.push(price("PRICE", Some("KIT-2"), "250000"));
    sc.prices.push(price("PRICE", Some("KIT-1"), "120000"));
    sc.prices.push(price("PRICE", Some("FG-2"), "60000"));
    for (key, cat) in [
        ("KH", header_cat(BillingRelevance::Delivery, Level::Header, None)),
        ("KS", header_cat(BillingRelevance::None, Level::Header, None)),
        ("KS2", header_cat(BillingRelevance::Delivery, Level::Header, None)),
        ("KHC", header_cat(BillingRelevance::None, Level::Components, None)),
        ("KC", component_cat(BillingRelevance::None, "GI_DELIVERY")),
        ("KCC", component_cat(BillingRelevance::Delivery, "GI_DELIVERY")),
    ] {
        sc.item_categories.insert(s(key), cat);
    }
    let mut boms = BTreeMap::new();
    boms.insert(s("KIT-2"), SalesBom { base_quantity: None, components: vec![line("KIT-1", "1", Some(sub_kit)), line("FG-2", "1", None)] });
    boms.insert(s("KIT-1"), SalesBom { base_quantity: Some(dec("2")), components: vec![line("FG-1", "2", None), line("SP-1", "10", None)] });
    let component_categories = [("KH", "KC"), ("KS", "KC"), ("KS2", "KC"), ("KHC", "KCC")].iter().map(|(a, b)| (s(a), s(b))).collect();
    sc.boms = Some(BomConfig { boms, component_categories });
    stock(&mut k, "FG-1", "4", "280000");
    stock(&mut k, "SP-1", "20", "40000");
    stock(&mut k, "FG-2", "4", "200000");
    k
}

fn order_items(k: &Kernel, o: &Document) -> Vec<(u32, String, Decimal, String, Option<u32>)> {
    match o.sales.as_deref() {
        Some(SalesRecord::Order(r)) => {
            r.order.items.iter().map(|i| (i.item, i.material.clone(), i.quantity, i.category.clone(), i.higher_level)).collect()
        }
        other => panic!("not an order: {other:?} ({})", k.state.order.len()),
    }
}

fn row(item: u32, material: &str, qty: &str, category: &str, higher: Option<u32>) -> (u32, String, Decimal, String, Option<u32>) {
    (item, s(material), dec(qty), s(category), higher)
}

fn products(doc: &Document, account: &str) -> Vec<(String, Decimal)> {
    doc.lines
        .iter()
        .filter(|l| l.account == account)
        .map(|l| (l.controlling.as_ref().and_then(|c| c.market.get("product").cloned()).unwrap_or_default(), l.local))
        .collect()
}

fn margin(k: &Kernel) -> BTreeMap<String, Decimal> {
    ledger_kernel::controlling::market_report(&k.state, "product")
}

/// SAL-127, SAL-128: two headbox lines ordered as one item; the line is exploded from the master
/// bills on two levels and priced and costed at the top.
///
/// Explosion (numbered after item 10 in explosion order): 11 KIT-1 2 (sub-kit KS, under 10),
/// 12 FG-1 2 x 2 / 2 = 2 and 13 SP-1 2 x 10 / 2 = 10 (KC, under 11), 14 FG-2 2 (KC, under 10).
/// Only item 10 is priced: 2 x 2,50,000 = 5,00,000, CGST/SGST 45,000 each, customer 5,90,000.
/// Goods issue: FG-1 1,40,000 + SP-1 20,000 + FG-2 1,00,000 = 2,60,000 cost of sales, every
/// line on the top product KIT-2. The top header's statistical cost cumulates all three levels:
/// 2,60,000 (1,30,000 per line). Margin of KIT-2: 2,60,000 - 5,00,000 = -2,40,000.
#[test]
fn sales_127_128_two_level_kit_exploded_and_priced_at_the_top() {
    let mut k = kernel_with_boms("KS");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "KIT-2", "2", "KH"), "G18L")]));
    assert_eq!(
        order_items(&k, &o),
        vec![
            row(10, "KIT-2", "2", "KH", None),
            row(11, "KIT-1", "2", "KS", Some(10)),
            row(12, "FG-1", "2", "KC", Some(11)),
            row(13, "SP-1", "10", "KC", Some(11)),
            row(14, "FG-2", "2", "KC", Some(10)),
        ]
    );
    assert_eq!(
        bom::values(&k.config, &k.state, &o.number).unwrap_or_else(|e| panic!("{e:?}")),
        vec![
            StructureValue { header: 10, pricing: Level::Header, cost: Level::Header, net: dec("500000") },
            StructureValue { header: 11, pricing: Level::Header, cost: Level::Header, net: Decimal::ZERO },
        ]
    );
    // Every level is delivered together; the sub-kit header (no goods, not billed) may be left out.
    let e = refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(10, "2"), (12, "2"), (13, "10")]));
    assert!(matches!(sales_refusal(e), SalesRejection::Structure { item: 14, .. }));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2"), (12, "2"), (13, "10"), (14, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "260000"), ("840900", "-260000")]));
    assert_eq!(products(&dl, "664900"), vec![(s("KIT-2"), dec("140000")), (s("KIT-2"), dec("20000")), (s("KIT-2"), dec("100000"))]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "590000"), ("860500", "-500000"), ("232500", "-45000"), ("233010", "-45000")]));
    let rec = record(&inv);
    assert_eq!(rec.items.iter().map(|i| i.item).collect::<Vec<_>>(), vec![10]);
    let cost = rec.items[0].conditions.iter().find(|c| c.condition == "COST").unwrap_or_else(|| panic!("no cost type"));
    assert_eq!((cost.rate, cost.value), (dec("130000"), dec("260000")));
    assert_eq!(margin(&k), amounts(&[("KIT-2", "-240000")]));
}

/// SAL-127, SAL-128: a headbox line priced at its components, with the components listed on the
/// order (they replace the master bill: 2 refiner plates per line instead of 1) and the sub-kit
/// exploded from its master bill; the sub-kit is priced and costed at its own header.
///
/// Items: 10 KIT-2 1 (KHC, information only), 20 KIT-1 1 (KS2, under 10), 30 FG-2 2 (KCC,
/// under 10), exploded 31 FG-1 1 and 32 SP-1 5 (KC, under 20). Priced: KIT-1 1,20,000 and FG-2
/// 2 x 60,000 = 1,20,000, revenue 2,40,000 (machines), CGST/SGST 21,600 each, customer 2,83,200.
/// Goods issue: FG-2 1,00,000 on its own segment, FG-1 70,000 and SP-1 10,000 on the sub-kit
/// KIT-1. Statistical cost: KIT-1 80,000 (cumulated), FG-2 1,00,000 (own). Margins: KIT-1
/// 80,000 - 1,20,000 = -40,000; FG-2 1,00,000 - 1,20,000 = -20,000.
#[test]
fn sales_127_128_sub_kit_priced_below_a_component_priced_line_with_order_override() {
    let mut k = kernel_with_boms("KS2");
    let items = vec![
        taxed(item(10, "KIT-2", "1", "KHC"), "G18L"),
        OrderItem { higher_level: Some(10), ..taxed(item(20, "KIT-1", "1", "KS2"), "G18L") },
        OrderItem { higher_level: Some(10), ..taxed(item(30, "FG-2", "2", "KCC"), "G18L") },
    ];
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", items));
    assert_eq!(
        order_items(&k, &o),
        vec![
            row(10, "KIT-2", "1", "KHC", None),
            row(20, "KIT-1", "1", "KS2", Some(10)),
            row(30, "FG-2", "2", "KCC", Some(10)),
            row(31, "FG-1", "1", "KC", Some(20)),
            row(32, "SP-1", "5", "KC", Some(20)),
        ]
    );
    assert_eq!(
        bom::values(&k.config, &k.state, &o.number).unwrap_or_else(|e| panic!("{e:?}")),
        vec![
            StructureValue { header: 10, pricing: Level::Components, cost: Level::Components, net: dec("240000") },
            StructureValue { header: 20, pricing: Level::Header, cost: Level::Header, net: dec("120000") },
        ]
    );
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(20, "1"), (30, "2"), (31, "1"), (32, "5")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "180000"), ("840900", "-180000")]));
    assert_eq!(products(&dl, "664900"), vec![(s("FG-2"), dec("100000")), (s("KIT-1"), dec("70000")), (s("KIT-1"), dec("10000"))]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "283200"), ("860500", "-240000"), ("232500", "-21600"), ("233010", "-21600")]));
    let rec = record(&inv);
    let billed: Vec<(u32, Decimal)> =
        rec.items.iter().map(|i| (i.item, i.conditions.iter().filter(|c| c.condition == "COST").map(|c| c.value).sum::<Decimal>())).collect();
    assert_eq!(billed, vec![(20, dec("80000")), (30, dec("100000"))]);
    assert_eq!(margin(&k), amounts(&[("FG-2", "-20000"), ("KIT-1", "-40000")]));
}

/// SAL-127, SAL-128: structures that cannot be built are refused and nothing is saved: two
/// headers naming each other, an exploded header whose category has no component category, and a
/// master bill that contains its own header (explosion deeper than allowed).
#[test]
fn sales_127_128_loops_and_missing_settings_are_refused() {
    let mut k = kernel_with_boms("KS");
    let items = vec![
        OrderItem { higher_level: Some(20), ..item(10, "KIT-1", "1", "KS") },
        OrderItem { higher_level: Some(10), ..item(20, "KIT-2", "1", "KS") },
    ];
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", items)));
    assert!(matches!(sales_refusal(e), SalesRejection::Structure { item: 10, .. }));

    k.config.sales.item_categories.insert(s("KH2"), header_cat(BillingRelevance::Delivery, Level::Header, None));
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", vec![item(10, "KIT-2", "1", "KH2")])));
    assert_eq!(sales_refusal(e), SalesRejection::NotConfigured("component item type"));

    if let Some(b) = k.config.sales.boms.as_mut() {
        b.boms.insert(s("KIT-1"), SalesBom { base_quantity: None, components: vec![line("KIT-1", "1", Some("KS"))] });
    }
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-1", vec![item(10, "KIT-1", "1", "KH")])));
    assert!(matches!(sales_refusal(e), SalesRejection::Structure { .. }));
}
