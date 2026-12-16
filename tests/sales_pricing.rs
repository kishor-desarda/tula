//! Sales WP1 (the sales spec): pricing elements and the sales account derivation.
//! C-1 is a domestic customer, C-2 an export customer; FG-1 is a machine (moving average
//! 70,000 in these tests), SV-1 a service, SP-1 a spare part (no revenue rule for spares).

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::pricing::price_order;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn with_prices(extra: Vec<PriceRecord>) -> Kernel {
    let mut c = cfg();
    c.sales.prices.extend(extra);
    Kernel::new(c)
}

fn for_customer(mut p: PriceRecord, customer: &str) -> PriceRecord {
    p.customer = Some(s(customer));
    p
}

fn pricing_of(k: &Kernel, o: &SalesOrder) -> ledger_kernel::sales::pricing::Pricing {
    price_order(&k.config, &k.state, o, o.date, &[]).unwrap_or_else(|e| panic!("{e:?}"))
}

/// SAL-001, SAL-002, SAL-016, SAL-017, SAL-019, SAL-022, SAL-030, SAL-034: 2 x 1,00,000 to C-1 with 5 %
/// discount (deduction key -> 862000), freight 5,000 (freight key -> 863500), statistical cost
/// 1,40,000 and expected cash discount 2 % of 1,95,000 = 3,900 (not posted), IGST 18 % of
/// 1,95,000 = 35,100. Dr C-1 2,30,100 + Dr 862000 10,000 = Cr 860500 2,00,000 + Cr 863500
/// 5,000 + Cr 233500 35,100.
#[test]
fn sales_001_domestic_sale_posts_each_element_to_its_account() {
    let mut k =
        with_prices(vec![for_customer(price("DISC_PCT", None, "5"), "C-1"), price("FREIGHT", Some("FG-1"), "5000"), price("SKTV", None, "2")]);
    stock(&mut k, "FG-1", "10", "700000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "FG-1", "2", "STD"), "G18")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "140000"), ("840900", "-140000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "230100"), ("862000", "10000"), ("860500", "-200000"), ("863500", "-5000"), ("233500", "-35100")])
    );
    assert_eq!(inv.lines.len(), 5);
    let item = &record(&inv).items[0];
    let v = |c: &str| item.conditions.iter().filter(|x| x.condition == c).map(|x| x.value).sum::<Decimal>();
    assert_eq!(
        (v("PRICE"), v("DISC_PCT"), v("FREIGHT"), v("COST"), v("SKTV")),
        (dec("200000"), dec("-10000"), dec("5000"), dec("140000"), dec("-3900"))
    );
    assert!(item.conditions.iter().filter(|x| ["COST", "SKTV"].contains(&x.condition.as_str())).all(|x| x.statistical));
    assert_eq!((record(&inv).net, record(&inv).tax, record(&inv).gross), (dec("195000"), dec("35100"), dec("230100")));
    // SAL-015: freight earns no cash discount: the discount base is the rest.
    let cust = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| l.discount_base);
    assert_eq!(cust, Some(Some(dec("225100"))));
}

/// SAL-001: the same machine sold to the export customer goes to export sales 864000 (customer
/// group "export"); C-1's own discount record does not apply to C-2.
#[test]
fn sales_001_export_customer_goes_to_export_sales() {
    let mut k = with_prices(vec![for_customer(price("DISC_PCT", None, "5"), "C-1"), price("FREIGHT", Some("FG-1"), "5000")]);
    stock(&mut k, "FG-1", "10", "700000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-2", vec![item(10, "FG-1", "2", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "205000"), ("864000", "-200000"), ("863500", "-5000")]));
}

/// SAL-001: no revenue rule for spares sold to a domestic customer. A billing type that may
/// not hold billings refuses, naming the combination; nothing is posted or numbered.
#[test]
fn sales_001_missing_account_rule_is_refused_naming_the_combination() {
    let mut c = cfg();
    if let Some(t) = c.sales.billing_types.get_mut("INV") {
        t.hold_on_error = false;
    }
    let mut k = Kernel::new(c);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SP-1", "1", "SRV"), "PRICE", "1000")]));
    let e = refused(&mut k, &bill_req(billing("INV", d(2026, 6, 2), vec![of_order(&o)])));
    assert_eq!(
        sales_refusal(e),
        SalesRejection::NoSalesAccount { key: s("revenue"), customer_group: Some(s("domestic")), material_group: Some(s("spares")) }
    );
}

/// SAL-003, SAL-023: a statistical commission element (2 % of the value after discount, 1,90,000)
/// posts only its accrual pair: Dr 887200 3,800 / Cr 272200 3,800.
#[test]
fn sales_003_023_statistical_element_posts_its_accrual_pair() {
    let mut k = with_prices(vec![for_customer(price("DISC_PCT", None, "5"), "C-1"), for_customer(price("PROV", None, "2"), "C-1")]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "2", "SRV")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "190000"), ("862000", "10000"), ("860500", "-200000"), ("887200", "3800"), ("272200", "-3800")])
    );
}

/// SAL-020: a header freight of 6,000 spread by value over items of 1,00,000 and 2,00,000 gives
/// 2,000 and 4,000; header packing of 3,000 by weight over 1,200 kg and 600 kg gives 2,000 and
/// 1,000. A group discount reads its scale with the total of the order (3,00,000 reaches the
/// 2,50,000 step: 3 % on each item); one item of 1,00,000 alone gets nothing.
#[test]
fn sales_020_header_and_group_conditions() {
    let mut grds = price("GRDS", None, "0");
    grds.scales = vec![(dec("250000"), dec("3"))];
    let k = with_prices(vec![grds]);
    let mut o = so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "SRV"), item(20, "FG-1", "2", "SRV")]);
    o.header_conditions = vec![ManualCondition { condition: s("HF00"), rate: dec("6000") }];
    let p = pricing_of(&k, &o);
    let v = |i: u32, c: &str| p.item(i).map(|x| x.value_of(c)).unwrap_or_default();
    assert_eq!((v(10, "HF00"), v(20, "HF00")), (dec("2000"), dec("4000")));
    assert_eq!((v(10, "GRDS"), v(20, "GRDS")), (dec("-3000"), dec("-6000")));
    let single = so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "SRV")]);
    assert_eq!(pricing_of(&k, &single).item(10).map(|x| x.value_of("GRDS")), Some(Decimal::ZERO));

    let mut w = so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "SRV"), manual(item(20, "SP-1", "300", "SRV"), "PRICE", "10")]);
    w.header_conditions = vec![ManualCondition { condition: s("HW00"), rate: dec("3000") }];
    let p = pricing_of(&k, &w);
    assert_eq!((p.item(10).map(|x| x.value_of("HW00")), p.item(20).map(|x| x.value_of("HW00"))), (Some(dec("2000")), Some(dec("1000"))));

    // The header freight posts to freight revenue in the invoice.
    let mut k = k;
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(by_account(&inv).get("863500"), Some(&dec("-6000")));
    assert_eq!(by_account(&inv).get("862000"), Some(&dec("9000")));
}

/// SAL-018, SAL-021: calculation kinds. Percentage (discount), fixed (small-order surcharge 500),
/// per quantity (price), per weight (freight 10 per kg x 1,200 kg = 12,000), percentage
/// included (a price of 1,18,000 that includes 18 %: -18,000 so the net is 1,00,000).
#[test]
fn sales_018_021_calculation_kinds() {
    let k = with_prices(vec![price("PALLET_DISC", Some("SV-1"), "500"), price("KW00", Some("FG-1"), "10"), price("PI00", Some("SP-1"), "18")]);
    let o = so(
        d(2026, 6, 1),
        "C-1",
        vec![item(10, "FG-1", "1", "SRV"), item(20, "SV-1", "3", "SRV"), manual(item(30, "SP-1", "1", "SRV"), "PRICE", "118000")],
    );
    let p = pricing_of(&k, &o);
    let v = |i: u32, c: &str| p.item(i).map(|x| x.value_of(c)).unwrap_or_default();
    assert_eq!(v(10, "KW00"), dec("12000"));
    assert_eq!((v(20, "PRICE"), v(20, "PALLET_DISC")), (dec("30000"), dec("500")));
    assert_eq!((v(30, "PRICE"), v(30, "PI00")), (dec("118000"), dec("-18000")));
    assert_eq!(p.item(30).map(|x| x.net()), Some(dec("100000")));
}

/// SAL-025: a procedure with a rounding element rounds the invoice to the rupee; the difference
/// goes to the rounding account. 999.70 + 18 % (179.95) = 1,179.65 -> 1,180; Cr 584900 0.35.
#[test]
fn sales_025_rounding_element() {
    let mut c = cfg();
    let mut p = c.sales.procedures.get("STD").cloned().unwrap_or_default();
    p.rounding = Some(RoundingRule { unit: Decimal::ONE, account_key: s("rounding") });
    c.sales.procedures.insert(s("RND"), p);
    let mut k = Kernel::new(c);
    let mut o = so(d(2026, 6, 1), "C-1", vec![taxed(manual(item(10, "SV-1", "1", "SRV"), "PRICE", "999.70"), "G18")]);
    o.procedure = Some(s("RND"));
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "1180"), ("865000", "-999.70"), ("233500", "-179.95"), ("584900", "-0.35")]));
}

/// SAL-026: manual changes follow the element's rule (the price may be overwritten, the
/// small-order surcharge may not); the billing type decides the pricing date: F2 prices at the
/// order date (10,000), F2N at the billing date (11,000 valid from 1 Jul).
#[test]
fn sales_026_manual_changes_and_pricing_date() {
    let mut new = price("PRICE", Some("SV-1"), "11000");
    new.valid_from = d(2026, 7, 1);
    let mut k = with_prices(vec![new]);
    let bad = so(d(2026, 6, 20), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PALLET_DISC", "100")]);
    assert_eq!(sales_refusal(refused(&mut k, &order_req(bad))), SalesRejection::ManualNotAllowed(s("PALLET_DISC")));
    let m = order(&mut k, so(d(2026, 6, 20), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "9000")]));
    assert_eq!(by_account(&bill(&mut k, "INV", d(2026, 7, 5), vec![of_order(&m)])).get("865000"), Some(&dec("-9000")));
    let a = order(&mut k, so(d(2026, 6, 20), "C-1", vec![item(10, "SV-1", "1", "SRV")]));
    let b = order(&mut k, so(d(2026, 6, 20), "C-1", vec![item(10, "SV-1", "1", "SRV")]));
    let ia = bill(&mut k, "INV", d(2026, 7, 5), vec![of_order(&a)]);
    let ib = bill(&mut k, "F2N", d(2026, 7, 5), vec![of_order(&b)]);
    assert_eq!(by_account(&ia).get("865000"), Some(&dec("-10000")));
    assert_eq!(by_account(&ib).get("865000"), Some(&dec("-11000")));
    assert_eq!((record(&ia).pricing_date, record(&ib).pricing_date), (d(2026, 6, 20), d(2026, 7, 5)));
}

/// SAL-027: a freight record kept in USD (100) is converted at the pricing date's rate (83).
/// SAL-059: a USD invoice keeps the pricing rate (83, order date) apart from the ledger rate
/// (84, billing date in December).
#[test]
fn sales_027_059_currencies_of_records_and_rates() {
    let mut fr = price("FREIGHT", Some("FG-1"), "100");
    fr.currency = Some(s("USD"));
    let mut k = with_prices(vec![fr]);
    let o = so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "SRV")]);
    assert_eq!(pricing_of(&k, &o).item(10).map(|x| x.value_of("FREIGHT")), Some(dec("8300")));

    let mut u = so(d(2026, 6, 1), "C-2", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000")]);
    u.currency = s("USD");
    let u = order(&mut k, u);
    let inv = bill(&mut k, "INV", d(2026, 12, 5), vec![of_order(&u)]);
    assert_eq!((record(&inv).pricing_rate, record(&inv).ledger_rate), (Some(dec("83")), Some(dec("84"))));
    assert_eq!(by_account(&inv), amounts(&[("180300", "84000"), ("865000", "-84000")]));
}

/// SAL-058: an export billing type taking the rate fixed in the order (82) instead of the billing
/// date's (84).
#[test]
fn sales_058_rate_fixed_in_the_order() {
    let mut k = kernel();
    let mut u = so(d(2026, 6, 1), "C-2", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000")]);
    u.currency = s("USD");
    u.fixed_rate = Some(dec("82"));
    u.export.insert(s("shipping_bill"), s("SB-1234"));
    let u = order(&mut k, u);
    let inv = bill(&mut k, "FX", d(2026, 12, 5), vec![of_order(&u)]);
    assert_eq!(record(&inv).ledger_rate, Some(dec("82")));
    assert_eq!(by_account(&inv), amounts(&[("180300", "82000"), ("865000", "-82000")]));
}

/// SAL-028: exclusive free goods: an extra item not priced; delivered (cost of sales), never
/// billed; the invoice has only the priced item.
#[test]
fn sales_028_free_goods_are_delivered_not_billed() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "10", "700000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD"), item(20, "FG-1", "1", "FREE")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    let free = deliver(&mut k, &o, d(2026, 6, 2), &[(20, "1")]);
    assert_eq!(by_account(&free), amounts(&[("664900", "70000"), ("840900", "-70000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(record(&inv).items.len(), 1);
    assert_eq!(by_account(&inv), amounts(&[("180300", "100000"), ("860500", "-100000")]));
    assert_eq!(sales_refusal(refused(&mut k, &bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&free)])))), SalesRejection::NothingToBill);
}
