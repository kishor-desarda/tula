//! materials, section L: purchasing documents and pricing (the materials spec MAT-154..MAT-157):
//! price determination from price records, contracts with release orders, scheduling
//! agreements and vendor rebate arrangements. Every amount is worked out by hand in a comment;
//! the audit runs after each step.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::purchasing::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn pur(r: PurchasingRequest) -> Request {
    Request::Logistics(LogisticsRequest::Purchasing(Box::new(r)))
}

fn priced(o: PurchaseOrder, items: &[u32]) -> Request {
    pur(PurchasingRequest::Order(Box::new(PricedOrder { order: o, priced: items.to_vec(), releases: vec![] })))
}

fn release(o: PurchaseOrder, rel: &[(u32, &str, u32)]) -> Request {
    let releases = rel.iter().map(|(i, a, ai)| Release { item: *i, agreement: s(a), agreement_item: *ai }).collect();
    pur(PurchasingRequest::Order(Box::new(PricedOrder { order: o, priced: vec![], releases })))
}

fn cond(kind: &str, basis: ConditionBasis, rate: &str) -> PriceCondition {
    PriceCondition { kind: s(kind), basis, rate: dec(rate), scales: vec![] }
}

fn record(material: &str, plant: Option<&str>, from: Date, price: &str) -> PriceRecord {
    PriceRecord {
        vendor: s("V-1"),
        material: s(material),
        plant: plant.map(s),
        currency: s("INR"),
        valid_from: from,
        valid_to: Some(de(31)),
        price: dec(price),
        scales: vec![],
        conditions: vec![],
        delivery_costs: vec![],
    }
}

fn item(no: u32, material: &str, qty: &str, price: &str) -> AgreementItem {
    AgreementItem {
        item: no,
        material: s(material),
        plant: None,
        quantity: dec(qty),
        price: dec(price),
        conditions: vec![],
        delivery_costs: vec![],
        tax_code: None,
        schedule: vec![],
    }
}

fn agreement(number: &str, kind: AgreementKind, items: Vec<AgreementItem>) -> Agreement {
    Agreement {
        number: s(number),
        kind,
        date: nov(1),
        vendor: s("V-1"),
        vendor_account: s("220900"),
        currency: s("INR"),
        valid_from: nov(1),
        valid_to: de(31),
        target_value: None,
        terms: None,
        items,
    }
}

fn agr(a: Agreement) -> Request {
    pur(PurchasingRequest::Agreement(Box::new(a)))
}

#[test]
fn materials_154_price_determination_from_condition_records() {
    let mut c = cfg();
    // General record for M-100: 100 per piece, 95 from 50 pieces; 5 % discount, 2 per piece
    // packing surcharge. Plant P1 has its own record from 15 November: 98, no conditions.
    let mut general = record("M-100", None, nov(1), "100");
    general.scales = vec![Scale { from: dec("50"), rate: dec("95") }];
    general.conditions = vec![cond("DISC", ConditionBasis::Percent, "-5"), cond("PACK", ConditionBasis::PerUnit, "2")];
    let mut m200 = record("M-200", None, nov(1), "10");
    m200.conditions = vec![cond("FIXD", ConditionBasis::Fixed, "-10")];
    c.inventory.purchasing.prices = vec![general, record("M-100", Some("P1"), nov(15), "98"), m200];
    let mut k = Kernel::new(c);

    // 60 pieces on 10 November (plant record not yet valid): gross 60 x 95 = 5,700;
    // discount -285; packing 60 x 2 = 120; net 5,535 = 92.25 per piece.
    ok(&mut k, &priced(order("PO-1540", "V-1", "INR", nov(10), vec![ol(10, "M-100", "60", "0")]), &[10]));
    let (_, l) = k.state.logistics.order_line("PO-1540/10").expect("line");
    assert_eq!((l.price, l.price_unit), (dec("92.25"), None));
    let g = ok(&mut k, &gr(nov(11), vec![rl("PO-1540", 10, "60")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "5535"), row(L::GrIr, "270200", "-5535")]);
    let i = ok(&mut k, &iv(nov(12), vec![il("PO-1540", 10, "60", "5535")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "5535"), row(L::Vendor, "220900", "-5535")]);

    // On 20 November the plant record wins: 10 x 98 = 980; 4 received = 392.
    ok(&mut k, &priced(order("PO-1541", "V-1", "INR", nov(20), vec![ol(10, "M-100", "10", "0")]), &[10]));
    let g = ok(&mut k, &gr(nov(21), vec![rl("PO-1541", 10, "4")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "392"), row(L::GrIr, "270200", "-392")]);

    // Fixed discount: 3 x 10 - 10 = 20 for the line, no exact unit price: price 20 per 3.
    // First piece 20 / 3 = 6.67; the other two 13.33; stock 20.
    ok(&mut k, &priced(order("PO-1542", "V-1", "INR", nov(20), vec![ol(10, "M-200", "3", "0")]), &[10]));
    let (_, l) = k.state.logistics.order_line("PO-1542/10").expect("line");
    assert_eq!((l.price, l.price_unit), (dec("20"), Some(dec("3"))));
    let g = ok(&mut k, &gr(nov(21), vec![rl("PO-1542", 10, "1")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "6.67"), row(L::GrIr, "270200", "-6.67")]);
    ok(&mut k, &gr(nov(22), vec![rl("PO-1542", 10, "2")]));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("3"), dec("20")));

    // No valid record: refused.
    assert_eq!(
        no(&mut k, &priced(order("PO-1543", "V-1", "INR", nov(20), vec![ol(10, "M-300", "1", "0")]), &[10])),
        Rejection::OrderLineRule { key: s("PO-1543/10"), reason: "no valid price record" }
    );
    // Pure calculation: 200 x 95 = 19,000; -5 % = -950; +400 = 18,450.
    let p =
        price_value(dec("100"), &[Scale { from: dec("50"), rate: dec("95") }], &k.config.inventory.purchasing.prices[0].conditions, dec("200"), 2)
            .expect("price");
    assert_eq!((p.gross_value, p.net_value), (dec("19000"), dec("18450")));
}

#[test]
fn materials_155_contracts_and_release_orders() {
    let mut k = kernel();
    // Quantity contract: 100 pieces M-100 at 200 less 10 %.
    let mut i = item(10, "M-100", "100", "200");
    i.conditions = vec![cond("DISC", ConditionBasis::Percent, "-10")];
    ok(&mut k, &agr(agreement("K-1", AgreementKind::QuantityContract, vec![i])));
    // Release 60: 60 x 200 = 12,000 - 1,200 = 10,800 (180 per piece).
    let (_, w) = ok_warn(&mut k, &release(order("PO-1550", "V-1", "INR", nov(5), vec![ol(10, "M-100", "60", "0")]), &[(10, "K-1", 10)]));
    assert!(w.is_empty());
    let g = ok(&mut k, &gr(nov(6), vec![rl("PO-1550", 10, "60")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "10800"), row(L::GrIr, "270200", "-10800")]);
    assert_eq!(released(&k.config, &k.state, "K-1", Some(10), None).expect("released"), (dec("60"), dec("10800")));
    // Release 50 more: 110 > 100 warns; 50 x 200 = 10,000 - 1,000 = 9,000.
    let (_, w) = ok_warn(&mut k, &release(order("PO-1551", "V-1", "INR", nov(7), vec![ol(10, "M-100", "50", "0")]), &[(10, "K-1", 10)]));
    assert!(w.iter().any(|c| c == "MAT-155"));
    let g = ok(&mut k, &gr(nov(8), vec![rl("PO-1551", 10, "50")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "9000"), row(L::GrIr, "270200", "-9000")]);
    assert_eq!(released(&k.config, &k.state, "K-1", Some(10), None).expect("released"), (dec("110"), dec("19800")));

    // Value contract: 20,000 for M-200 at 50.
    let mut v = agreement("K-2", AgreementKind::ValueContract, vec![item(10, "M-200", "0", "50")]);
    v.target_value = Some(dec("20000"));
    ok(&mut k, &agr(v));
    // 300 x 50 = 15,000: within; 120 x 50 = 6,000: 21,000 > 20,000 warns.
    let (_, w) = ok_warn(&mut k, &release(order("PO-1552", "V-1", "INR", nov(9), vec![ol(10, "M-200", "300", "0")]), &[(10, "K-2", 10)]));
    assert!(w.is_empty());
    let (_, w) = ok_warn(&mut k, &release(order("PO-1553", "V-1", "INR", nov(9), vec![ol(10, "M-200", "120", "0")]), &[(10, "K-2", 10)]));
    assert!(w.iter().any(|c| c == "MAT-155"));
    let g = ok(&mut k, &gr(nov(10), vec![rl("PO-1553", 10, "120")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "6000"), row(L::GrIr, "270200", "-6000")]);
    assert_eq!(released(&k.config, &k.state, "K-2", None, None).expect("released"), (dec("420"), dec("21000")));

    // Outside the validity, another vendor or another material: refused.
    let late = release(order("PO-1554", "V-1", "INR", Date::new(2027, 1, 5), vec![ol(10, "M-100", "1", "0")]), &[(10, "K-1", 10)]);
    assert_eq!(no(&mut k, &late), Rejection::OrderLineRule { key: s("PO-1554/10"), reason: "order date outside the contract's validity" });
    let other = release(order("PO-1555", "V-9", "INR", nov(9), vec![ol(10, "M-100", "1", "0")]), &[(10, "K-1", 10)]);
    assert_eq!(
        no(&mut k, &other),
        Rejection::OrderLineRule { key: s("PO-1555/10"), reason: "a release order has the contract's vendor and currency" }
    );
    let wrong = release(order("PO-1556", "V-1", "INR", nov(9), vec![ol(10, "M-200", "1", "0")]), &[(10, "K-1", 10)]);
    assert!(matches!(no(&mut k, &wrong), Rejection::OrderLineRule { .. }));

    // Reaching the target value exactly warns too: K-3 of 1,000, release 20 x 50 = 1,000.
    let mut v3 = agreement("K-3", AgreementKind::ValueContract, vec![item(10, "M-200", "0", "50")]);
    v3.target_value = Some(dec("1000"));
    ok(&mut k, &agr(v3));
    let (_, w) = ok_warn(&mut k, &release(order("PO-1557", "V-1", "INR", nov(9), vec![ol(10, "M-200", "20", "0")]), &[(10, "K-3", 10)]));
    assert!(w.iter().any(|c| c == "MAT-155"));
    // With the setting, a release above the target is refused (1 x 50 more: 1,050 > 1,000).
    k.config.inventory.purchasing.contract_target_error = true;
    let over = release(order("PO-1558", "V-1", "INR", nov(9), vec![ol(10, "M-200", "1", "0")]), &[(10, "K-3", 10)]);
    assert_eq!(no(&mut k, &over), Rejection::OrderLineRule { key: s("K-3"), reason: "released value above the contract's target value" });
}

#[test]
fn materials_156_scheduling_agreement_delivered_by_schedule() {
    let mut k = kernel();
    // 1,000 pieces M-200 at 40 less 2.5 %: 40,000 - 1,000 = 39,000 = 39 per piece.
    let mut i = item(10, "M-200", "1000", "40");
    i.plant = Some(s("P1"));
    i.conditions = vec![cond("DISC", ConditionBasis::Percent, "-2.5")];
    i.schedule = vec![
        ScheduleLine { date: nov(5), quantity: dec("300") },
        ScheduleLine { date: nov(20), quantity: dec("300") },
        ScheduleLine { date: de(5), quantity: dec("400") },
    ];
    let mut bad = i.clone();
    bad.schedule.push(ScheduleLine { date: de(6), quantity: dec("1") });
    assert!(matches!(no(&mut k, &agr(agreement("LP-1", AgreementKind::Scheduling, vec![bad]))), Rejection::OrderLineRule { .. }));
    ok(&mut k, &agr(agreement("LP-1", AgreementKind::Scheduling, vec![i])));
    let (_, l) = k.state.logistics.order_line("LP-1/10").expect("line");
    assert_eq!(l.price, dec("39"));
    // First delivery 300: 300 x 39 = 11,700.
    let g = ok(&mut k, &gr(nov(6), vec![rl("LP-1", 10, "300")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "11700"), row(L::GrIr, "270200", "-11700")]);
    // By 25 November 600 were due, 300 received: backlog 300.
    assert_eq!(schedule_status(&k.state, "LP-1", 10, nov(25)), Some((dec("600"), dec("300"), dec("300"))));
    let i = ok(&mut k, &iv(nov(26), vec![il("LP-1", 10, "300", "11700")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "11700"), row(L::Vendor, "220900", "-11700")]);
    assert_eq!(open(&k, "LP-1/10"), (dec("0"), dec("0")));
    // A scheduling agreement is not released by orders.
    let r = release(order("PO-1560", "V-1", "INR", nov(9), vec![ol(10, "M-200", "1", "0")]), &[(10, "LP-1", 10)]);
    assert!(matches!(no(&mut k, &r), Rejection::OrderLineRule { .. }));
}

#[test]
fn materials_157_vendor_rebate_accrual_and_settlement() {
    let mut c = cfg();
    c.accounts.insert(s("274400"), Account::new("Vendor rebate accrual", AccountKind::Gl, true));
    let mut income = Account::new("Vendor rebate income", AccountKind::Gl, true);
    income.pl_type = Some(s("X"));
    c.accounts.insert(s("560900"), income);
    c.inventory.purchasing.rebates.insert(
        s("RB-1"),
        RebateArrangement {
            vendor: s("V-1"),
            vendor_account: s("220900"),
            currency: s("INR"),
            basis: RebateBasis::Percent,
            accrual: RebateAccrualMode::Periodic,
            material: None,
            valid_from: nov(1),
            valid_to: nov(30),
            // 2 % from the first rupee, 3 % on the whole volume from 50,000.
            scales: vec![Scale { from: dec("0"), rate: dec("2") }, Scale { from: dec("50000"), rate: dec("3") }],
            accrual_rate: None,
            accrual_account: s("274400"),
            income_account: s("560900"),
            tax_code: None,
        },
    );
    let mut k = Kernel::new(c);
    let acc = |id: &str, d: Date| pur(PurchasingRequest::RebateAccrual(RebateAccrual { arrangement: s(id), date: d }));
    ok(&mut k, &po("PO-1570", nov(1), vec![ol(10, "M-100", "400", "100")]));
    ok(&mut k, &po("PO-1571", nov(1), vec![ol(10, "M-200", "500", "40")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1570", 10, "400"), rl("PO-1571", 10, "500")]));
    ok(&mut k, &iv(nov(5), vec![il("PO-1570", 10, "300", "30000")]));
    // Volume 30,000 x 2 % = 600 accrued.
    let a = ok(&mut k, &acc("RB-1", nov(10)));
    assert_eq!(rows(&a), vec![row(L::Entered, "274400", "600"), row(L::Entered, "560900", "-600")]);
    ok(&mut k, &iv(nov(12), vec![il("PO-1570", 10, "100", "10000")]));
    ok(&mut k, &iv(nov(14), vec![il("PO-1571", 10, "500", "20000")]));
    // An invoice after the validity does not count.
    ok(&mut k, &po("PO-1572", nov(1), vec![ol(10, "M-100", "10", "100")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1572", 10, "10")]));
    ok(&mut k, &iv(de(1), vec![il("PO-1572", 10, "10", "1000")]));
    // Volume 60,000 x 2 % = 1,200: 600 more.
    let a = ok(&mut k, &acc("RB-1", nov(20)));
    assert_eq!(rows(&a), vec![row(L::Entered, "274400", "600"), row(L::Entered, "560900", "-600")]);
    assert_eq!(business_volume(&k.config, &k.state, "RB-1", de(31)).expect("volume"), dec("60000"));
    assert_eq!(bal(&k, "274400"), dec("1200"));
    // Nothing new: refused.
    assert_eq!(no(&mut k, &acc("RB-1", nov(21))), Rejection::NothingToChange);
    // Settlement before the end of the validity is refused; on 5 December 60,000 reaches the
    // 3 % scale: 1,800 from the vendor, accrual 1,200 released, 600 more income.
    let settle = |d: Date| pur(PurchasingRequest::RebateSettlement(RebateSettlement { arrangement: s("RB-1"), date: d }));
    assert!(matches!(no(&mut k, &settle(nov(29))), Rejection::OrderLineRule { .. }));
    let st = ok(&mut k, &settle(de(5)));
    assert_eq!(rows(&st), vec![row(L::Vendor, "220900", "1800"), row(L::Entered, "274400", "-1200"), row(L::Entered, "560900", "-600")]);
    assert_eq!(vendor_line(&st).partner.as_deref(), Some("V-1"));
    assert_eq!(bal(&k, "274400"), dec("0"));
    assert_eq!(rebate_status(&k.state, "RB-1"), RebateStatus { accrued: dec("0"), settled: dec("1800"), closed: true });
    assert!(matches!(no(&mut k, &acc("RB-1", de(6))), Rejection::OrderLineRule { .. }));
    // Reversing the settlement reopens the arrangement with its accrual.
    ok(&mut k, &reverse(de(6), &st));
    assert_eq!(rebate_status(&k.state, "RB-1"), RebateStatus { accrued: dec("1200"), settled: dec("0"), closed: false });
    assert_eq!(bal(&k, "274400"), dec("1200"));
}

fn rebate_cfg() -> Config {
    let mut c = cfg();
    c.accounts.insert(s("274400"), Account::new("Vendor rebate accrual", AccountKind::Gl, true));
    let mut income = Account::new("Vendor rebate income", AccountKind::Gl, true);
    income.pl_type = Some(s("X"));
    c.accounts.insert(s("560900"), income);
    c
}

fn arrangement(currency: &str, basis: RebateBasis, scales: &[(&str, &str)]) -> RebateArrangement {
    RebateArrangement {
        vendor: s("V-1"),
        vendor_account: s("220900"),
        currency: s(currency),
        basis,
        accrual: RebateAccrualMode::WithInvoice,
        material: None,
        valid_from: nov(1),
        valid_to: nov(30),
        scales: scales.iter().map(|(f, r)| Scale { from: dec(f), rate: dec(r) }).collect(),
        accrual_rate: None,
        accrual_account: s("274400"),
        income_account: s("560900"),
        tax_code: None,
    }
}

fn settle(id: &str, d: Date) -> Request {
    pur(PurchasingRequest::RebateSettlement(RebateSettlement { arrangement: s(id), date: d }))
}

/// MAT-157 with standard practice's accrual: each invoice of the vendor carries the accrual
/// of its own volume; a purchase in US dollars counts through company currency (USD at 83 in
/// November, 84 from 1 December).
#[test]
fn materials_157_rebate_accrued_with_each_invoice_in_any_order_currency() {
    let mut c = rebate_cfg();
    // 2 % from the first rupee, 3 % on the whole volume from 50,000.
    c.inventory.purchasing.rebates.insert(s("RB-2"), arrangement("INR", RebateBasis::Percent, &[("0", "2"), ("50000", "3")]));
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-1580", nov(1), vec![ol(10, "M-100", "400", "100")]));
    ok(&mut k, &po_req(order("PO-1581", "V-1", "USD", nov(1), vec![ol(10, "M-200", "100", "10")])));
    // Orders of one receipt share their currency: one receipt per order.
    ok(&mut k, &gr(nov(2), vec![rl("PO-1580", 10, "300")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1581", 10, "100")]));
    // 30,000 x 2 % = 600 accrued on the invoice itself.
    let i1 = ok(&mut k, &iv(nov(5), vec![il("PO-1580", 10, "300", "30000")]));
    same(
        &i1,
        vec![
            row(L::GrIr, "270200", "30000"),
            row(L::Vendor, "220900", "-30000"),
            row(L::Entered, "274400", "600"),
            row(L::Entered, "560900", "-600"),
        ],
    );
    // USD 1,000 = 83,000 in company currency: 1,660 accrued (USD 20 on the dollar invoice).
    let usd = |d: Date| iv_req(invoice(d, "V-1", "USD", vec![il("PO-1581", 10, "100", "1000")]));
    let i2 = ok(&mut k, &usd(nov(10)));
    same(
        &i2,
        vec![
            row(L::GrIr, "270200", "83000"),
            row(L::Vendor, "220900", "-83000"),
            row(L::Entered, "274400", "1660"),
            row(L::Entered, "560900", "-1660"),
        ],
    );
    assert_eq!(rebate_accrued(&k.config, &k.state, "RB-2").expect("accrued"), dec("2260"));
    assert_eq!(business_volume(&k.config, &k.state, "RB-2", de(31)).expect("volume"), dec("113000"));
    // Reversing the dollar invoice takes its volume and its accrual back.
    ok(&mut k, &reverse(nov(11), &i2));
    assert_eq!(bal(&k, "274400"), dec("600"));
    assert_eq!(business_volume(&k.config, &k.state, "RB-2", de(31)).expect("volume"), dec("30000"));
    ok(&mut k, &usd(nov(12)));
    assert_eq!(bal(&k, "274400"), dec("2260"));
    // No periodic run for an arrangement that accrues with the invoices.
    let run = pur(PurchasingRequest::RebateAccrual(RebateAccrual { arrangement: s("RB-2"), date: nov(20) }));
    assert!(matches!(no(&mut k, &run), Rejection::OrderLineRule { .. }));
    // Settlement: 1,13,000 reaches 3 %: 3,390 from the vendor, accrual 2,260 released, 1,130
    // more income.
    let st = ok(&mut k, &settle("RB-2", de(5)));
    assert_eq!(rows(&st), vec![row(L::Vendor, "220900", "3390"), row(L::Entered, "274400", "-2260"), row(L::Entered, "560900", "-1130")]);
    assert_eq!(bal(&k, "274400"), dec("0"));
    assert_eq!(rebate_status(&k.state, "RB-2"), RebateStatus { accrued: dec("0"), settled: dec("3390"), closed: true });
}

/// MAT-157 rebate kinds: an amount per piece in an arrangement kept in US dollars, and a fixed
/// amount by volume scale in rupees.
#[test]
fn materials_157_rebate_per_piece_in_dollars_and_fixed_amount() {
    let mut c = rebate_cfg();
    // USD 0.10 per piece, 0.20 from 500 pieces.
    c.inventory.purchasing.rebates.insert(s("RB-3"), arrangement("USD", RebateBasis::PerUnit, &[("0", "0.10"), ("500", "0.20")]));
    // 5,000 once the volume reaches 20,000.
    c.inventory.purchasing.rebates.insert(s("RB-4"), arrangement("INR", RebateBasis::Fixed, &[("20000", "5000")]));
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-1590", nov(1), vec![ol(10, "M-100", "400", "100")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1590", 10, "300")]));
    // 300 pieces x USD 0.10 = USD 30 = 2,490 at 83; the fixed rebate accrues nothing.
    let i = ok(&mut k, &iv(nov(5), vec![il("PO-1590", 10, "300", "30000")]));
    same(
        &i,
        vec![
            row(L::GrIr, "270200", "30000"),
            row(L::Vendor, "220900", "-30000"),
            row(L::Entered, "274400", "2490"),
            row(L::Entered, "560900", "-2490"),
        ],
    );
    // Volume of RB-3: 30,000 in company currency = USD 361.45 (30,000 / 83), 300 pieces.
    let v = rebate_volume(&k.config, &k.state, "RB-3", de(31)).expect("volume");
    assert_eq!((v.value, v.local, v.quantity), (dec("361.45"), dec("30000"), dec("300")));
    // Settlement on 5 December (84): USD 30 = 2,520 from the vendor, accrual 2,490 released,
    // 30 more income.
    let st = ok(&mut k, &settle("RB-3", de(5)));
    assert_eq!(rows(&st), vec![row(L::Vendor, "220900", "2520"), row(L::Entered, "274400", "-2490"), row(L::Entered, "560900", "-30")]);
    assert_eq!(vendor_line(&st).doc, dec("30"));
    // Fixed: 30,000 reaches 20,000: 5,000 from the vendor, all income.
    let st = ok(&mut k, &settle("RB-4", de(5)));
    assert_eq!(rows(&st), vec![row(L::Vendor, "220900", "5000"), row(L::Entered, "560900", "-5000")]);
    assert_eq!(bal(&k, "274400"), dec("0"));
}

fn tax_comp(key: &str, rate: &str) -> ledger_kernel::tax::TaxComponent {
    use ledger_kernel::tax::{Calc, TaxComponent, TaxPosting, TaxRounding};
    TaxComponent {
        key: s(key),
        head: Some(s("IGST")),
        calc: Calc::Percent,
        rates: vec![(Date::new(2017, 7, 1), dec(rate))],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

/// The rebate company with input IGST 18 % (code P2, deductible on 235500).
fn rebate_tax_cfg() -> Config {
    use ledger_kernel::tax::{AccountTax, Supply, TaxCategory, TaxCode, TaxKind};
    let mut c = rebate_cfg();
    c.accounts.insert(s("235500"), Account::new("Input IGST", AccountKind::Gl, false));
    c.tax.country = s("IN");
    c.tax.codes.insert(
        s("P2"),
        TaxCode {
            description: s("Input IGST 18"),
            kind: TaxKind::Input,
            country: None,
            supply: Supply::Taxable,
            components: vec![tax_comp("IN-IGST", "18")],
            tolerance_abs: None,
            tolerance_pct: None,
            deferred: false,
            gst: true,
            reverse_charge: false,
            lut_required: false,
            common_credit: false,
            valid_from: None,
            valid_to: None,
        },
    );
    c.tax.accounts.insert(s("235500"), AccountTax { category: TaxCategory::InputTax, code_optional: false });
    c.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("235500"),
        credit_account: None,
        modifier: Some(s("IN-IGST")),
    });
    c
}

fn sorted3(doc: &Document) -> Vec<Row3> {
    let mut v = rows3(doc);
    v.sort();
    v
}

fn sorted(mut v: Vec<Row3>) -> Vec<Row3> {
    v.sort();
    v
}

/// MAT-157 partial and final settlement with tax: arrangement RB-5 (2 % from the first rupee,
/// 3 % on the whole volume from 50,000; accrued with each invoice at 2 %; tax code P2, input
/// IGST 18 %). USD is the group currency: 83 in November, 84 from 1 December.
///
/// - Invoice of 30,000 on 5 November: accrual 600 (Dr 274400 / Cr 560900).
/// - Partial settlement on 15 November: volume 30,000 reaches the 2 % scale: rebate 600, tax
///   18 % = 108, vendor debited 708 (USD 7.23 + 1.30 = 8.53); the accrual of 600 is released
///   (Cr 274400 600, USD 7.23) into income (Dr 560900 600), the rebate is income on its own
///   line with the tax code (Cr 560900 600, USD 7.23), input tax reduced (Cr 235500 108, USD
///   1.30). The arrangement stays open with 600 settled.
/// - Invoice of 30,000 on 20 November: accrual 600 more.
/// - Final settlement on 5 December: volume 60,000 reaches 3 %: 1,800 due, 600 settled, rebate
///   1,200; tax 216; vendor 1,416. At 84: 1,200 = USD 14.29, 216 = USD 2.57, vendor USD 16.86,
///   accrual 600 = USD 7.14.
/// - Reversing the final settlement reopens the arrangement with the partial one kept.
#[test]
fn materials_157_partial_and_final_settlement_with_tax() {
    let mut c = rebate_tax_cfg();
    let mut a = arrangement("INR", RebateBasis::Percent, &[("0", "2"), ("50000", "3")]);
    a.tax_code = Some(s("P2"));
    c.inventory.purchasing.rebates.insert(s("RB-5"), a);
    let mut k = Kernel::new(c);
    let partial = |d: Date| pur(PurchasingRequest::RebatePartialSettlement(RebateSettlement { arrangement: s("RB-5"), date: d }));
    ok(&mut k, &po("PO-1600", nov(1), vec![ol(10, "M-100", "1000", "100")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1600", 10, "1000")]));
    // Nothing invoiced yet: nothing to settle; before the validity: refused.
    assert_eq!(no(&mut k, &partial(nov(3))), Rejection::NothingToChange);
    assert!(matches!(no(&mut k, &partial(Date::new(2026, 10, 31))), Rejection::OrderLineRule { .. }));
    ok(&mut k, &iv(nov(5), vec![il("PO-1600", 10, "300", "30000")]));
    assert_eq!(bal(&k, "274400"), dec("600"));
    let p = ok(&mut k, &partial(nov(15)));
    assert_eq!(
        sorted3(&p),
        sorted(vec![
            row3(L::Vendor, "220900", "708", "708", "8.53"),
            row3(L::Entered, "274400", "-600", "-600", "-7.23"),
            row3(L::Entered, "560900", "-600", "-600", "-7.23"),
            row3(L::Entered, "560900", "600", "600", "7.23"),
            row3(L::Tax, "235500", "-108", "-108", "-1.30"),
        ])
    );
    assert_eq!(p.tax_items.len(), 1);
    assert_eq!((p.tax_items[0].base_local.abs(), p.tax_items[0].tax_local.abs()), (dec("600"), dec("108")));
    assert_eq!(rebate_status(&k.state, "RB-5"), RebateStatus { accrued: dec("0"), settled: dec("600"), closed: false });
    assert_eq!(bal(&k, "274400"), dec("0"));
    // Nothing new since: refused.
    assert_eq!(no(&mut k, &partial(nov(16))), Rejection::NothingToChange);
    ok(&mut k, &iv(nov(20), vec![il("PO-1600", 10, "300", "30000")]));
    assert_eq!(bal(&k, "274400"), dec("600"));
    let f = ok(&mut k, &settle("RB-5", de(5)));
    assert_eq!(
        sorted3(&f),
        sorted(vec![
            row3(L::Vendor, "220900", "1416", "1416", "16.86"),
            row3(L::Entered, "274400", "-600", "-600", "-7.14"),
            row3(L::Entered, "560900", "-1200", "-1200", "-14.29"),
            row3(L::Entered, "560900", "600", "600", "7.14"),
            row3(L::Tax, "235500", "-216", "-216", "-2.57"),
        ])
    );
    assert_eq!(rebate_status(&k.state, "RB-5"), RebateStatus { accrued: dec("0"), settled: dec("1800"), closed: true });
    // Income over the arrangement: 1,800 = the rebate on the whole volume; input tax reduced
    // by 324 = 18 % of 1,800.
    assert_eq!(bal(&k, "560900"), dec("-1800"));
    assert_eq!(bal(&k, "235500"), dec("-324"));
    assert!(matches!(no(&mut k, &partial(de(6))), Rejection::OrderLineRule { .. }));
    ok(&mut k, &reverse(de(6), &f));
    assert_eq!(rebate_status(&k.state, "RB-5"), RebateStatus { accrued: dec("0"), settled: dec("600"), closed: false });
    assert_eq!(bal(&k, "274400"), dec("600"));
}
