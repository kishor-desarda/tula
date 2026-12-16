//! Sales review fixes (the sales spec): refusals instead of crashes in pricing and credit
//! exposure, no double billing or over-delivery from a source or item listed twice, and
//! invoice corrections that follow the rebate accrual, the revenue deferral and the original
//! invoice's rate. Amounts in INR unless stated.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
use ledger_kernel::sales::rebates::{basis, RebateSettlement, SettlementKind};
use ledger_kernel::sales::revrec::report;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn correction(t: &str, date: Date, invoice: &Document, rate: &str) -> Request {
    bill_req(BillingRequest {
        reference: Some(invoice.number.clone()),
        corrections: vec![ItemCondition { item: 10, condition: s("PRICE"), rate: dec(rate) }],
        ..billing(t, date, vec![])
    })
}

/// #88: an included percentage of -100 has no net value (100 + rate = 0): the order is refused
/// instead of dividing by zero; a rate 10^-25 above -100 overflows (net 10^30) and is refused too. 18 %
/// included in 1,180 still gives 1,000 net (-180).
#[test]
fn issue_88_included_percent_of_minus_100_is_refused() {
    let mut k = kernel();
    let o = |rate: &str| so(d(2026, 6, 1), "C-1", vec![manual(manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000"), "PI00", rate)]);
    assert_eq!(sales_refusal(refused(&mut k, &order_req(o("-100")))), SalesRejection::InvalidRate(dec("-100")));
    assert_eq!(sales_refusal(refused(&mut k, &order_req(o("-150")))), SalesRejection::InvalidRate(dec("-150")));
    assert_eq!(refused(&mut k, &order_req(o("-99.9999999999999999999999999"))), Rejection::Overflow);
    let good = so(d(2026, 6, 1), "C-1", vec![manual(manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1180"), "PI00", "18")]);
    let good = order(&mut k, good);
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&good)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "1000"), ("865000", "-1000")]));
}

/// #89: a delivery of 10 x 1,00,000 listed twice in one billing request is refused (it would
/// bill 20,00,000 against 10 delivered); listed once it bills 10,00,000. The same for an order
/// listed twice and a plan date listed twice.
#[test]
fn issue_89_same_source_twice_is_refused() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "10", "7000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "10", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "10")]);
    let twice = bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&dl), of_delivery(&dl)]));
    assert_eq!(sales_refusal(refused(&mut k, &twice)), SalesRejection::DuplicateSource(dl.number.clone()));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "1000000"), ("860500", "-1000000")]));
    assert_eq!(k.state.sales.orders.get(&o.number).and_then(|x| x.items.get(&10)).map(|i| i.billed), Some(dec("10")));

    let so2 = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "10", "SRV"), "PRICE", "1000")]));
    let twice = bill_req(billing("INV", d(2026, 6, 3), vec![of_order(&so2), of_order(&so2)]));
    assert_eq!(sales_refusal(refused(&mut k, &twice)), SalesRejection::DuplicateSource(so2.number.clone()));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&so2)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "10000"), ("865000", "-10000")]));

    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 30), kind: PlanKind::Milestone, percent: Some(dec("50")), value: None, event: None },
        PlanDate { date: d(2026, 12, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let po = order(&mut k, so(d(2026, 6, 1), "C-1", vec![planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "1000000"), plan)]));
    let date = Source::Plan { order: po.number.clone(), item: 10, index: 0 };
    let twice = bill_req(billing("INV", d(2026, 6, 30), vec![date.clone(), date.clone()]));
    assert_eq!(sales_refusal(refused(&mut k, &twice)), SalesRejection::DuplicateSource(format!("{}/10/0", po.number)));
    let inv = bill(&mut k, "INV", d(2026, 6, 30), vec![date]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "500000"), ("865000", "-500000")]));
}

/// #90: a delivery-relevant item that moves no stock, ordered 10: a delivery listing it twice
/// (6 + 6) is refused; 6 is delivered, then 6 more is over-delivery (open 4); the invoice bills
/// the 6 delivered at 1,000 = 6,000.
#[test]
fn issue_90_same_item_twice_in_a_delivery_is_refused() {
    let mut c = cfg();
    c.sales.item_categories.insert(s("TAX0"), ItemCategory { billing: BillingRelevance::Delivery, ..ItemCategory::default() });
    let mut k = Kernel::new(c);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "10", "TAX0"), "PRICE", "1000")]));
    let twice = delivery_req(&o, d(2026, 6, 2), &[(10, "6"), (10, "6")]);
    assert_eq!(sales_refusal(refused(&mut k, &twice)), SalesRejection::DuplicateItem { order: o.number.clone(), item: 10 });
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "6")]);
    let more = delivery_req(&o, d(2026, 6, 3), &[(10, "6")]);
    assert_eq!(sales_refusal(refused(&mut k, &more)), SalesRejection::OverDelivery { order: o.number.clone(), item: 10, open: dec("4") });
    let inv = bill(&mut k, "INV", d(2026, 6, 4), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "6000"), ("865000", "-6000")]));
}

/// #91: accrual 2 %, settlement 5 % of the whole basis. Invoice 10,000 accrues 200. A price
/// correction to 8,000 credits 2,000 and takes 40 off the accrual (Dr 272000 / Cr 881200). The
/// basis is 8,000; the final settlement pays 400: Dr 272000 160, Dr 881200 240, Cr C-1 400.
#[test]
fn issue_91_correction_changes_rebate_basis_and_accrual() {
    let mut c = cfg();
    c.sales.rebates.insert(
        s("R1"),
        RebateAgreement {
            customer: s("C-1"),
            material: None,
            valid_from: d(2026, 4, 1),
            valid_to: d(2027, 3, 31),
            accrual_pct: dec("2"),
            scales: vec![(Decimal::ZERO, dec("5"))],
            account_key: s("rebate"),
        },
    );
    let mut k = Kernel::new(c);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "10000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "10000"), ("865000", "-10000"), ("881200", "200"), ("272000", "-200")]));
    let corr = ok(&mut k, &correction("G3", d(2026, 6, 10), &inv, "8000"));
    assert_eq!(by_account(&corr), amounts(&[("865000", "2000"), ("881200", "-40"), ("272000", "40"), ("180300", "-2000")]));
    assert_eq!(record(&corr).items[0].net_local, dec("-2000"));
    assert_eq!(bal(&k, "272000"), dec("-160"));
    assert_eq!(basis(&k.config, &k.state, "R1").ok(), Some(dec("8000")));
    let fin = ok(&mut k, &sales(SalesRequest::Rebate(RebateSettlement { agreement: s("R1"), date: d(2027, 3, 31), kind: SettlementKind::Final })));
    assert_eq!(by_account(&fin), amounts(&[("272000", "160"), ("881200", "240"), ("180300", "-400")]));
    assert_eq!(bal(&k, "272000"), Decimal::ZERO);
}

fn schedule(k: &Kernel, order: &Document) -> (Decimal, Decimal, Decimal) {
    report(&k.state)
        .iter()
        .filter(|r| r.order == order.number)
        .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, r| (a.0 + r.billed, a.1 + r.recognised, a.2 + r.deferred))
}

/// #92: 1,200 billed on 1 Apr for 12 months goes to deferred revenue. A correction to 1,000 on
/// 1 Apr reduces the deferral (Dr 272600 200 / Cr C-1 200), revenue untouched; April then
/// recognises 1,000 / 12 = 83.33. A correction up to 1,500 defers 300 more (Dr C-1 300 / Cr
/// 272600 300); April recognises 125.
#[test]
fn issue_92_correction_of_a_deferred_item_adjusts_the_deferral() {
    let service = || {
        let mut it = manual(item(10, "SV-1", "1", "TIME"), "PRICE", "1200");
        it.service = Some((d(2026, 4, 1), 12));
        so(d(2026, 4, 1), "C-1", vec![it])
    };
    let mut k = kernel();
    let o = order(&mut k, service());
    let inv = bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "1200"), ("272600", "-1200")]));
    let down = ok(&mut k, &correction("G3", d(2026, 4, 1), &inv, "1000"));
    assert_eq!(by_account(&down), amounts(&[("272600", "200"), ("180300", "-200")]));
    assert_eq!(schedule(&k, &o), (dec("1000"), Decimal::ZERO, dec("1000")));
    let apr = ok(&mut k, &run_req(d(2026, 4, 30)));
    assert_eq!(by_account(&apr), amounts(&[("272600", "83.33"), ("865000", "-83.33")]));

    let mut k = kernel();
    let o = order(&mut k, service());
    let inv = bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&o)]);
    let up = ok(&mut k, &correction("G3", d(2026, 4, 1), &inv, "1500"));
    assert_eq!(by_account(&up), amounts(&[("272600", "-300"), ("180300", "300")]));
    assert_eq!(schedule(&k, &o), (dec("1500"), Decimal::ZERO, dec("1500")));
    let apr = ok(&mut k, &run_req(d(2026, 4, 30)));
    assert_eq!(by_account(&apr), amounts(&[("272600", "125"), ("865000", "-125")]));
}

/// #93: USD 1,000 invoiced on 5 Dec at the order's fixed rate 82 (82,000). A correction to
/// USD 900 on 12 Dec (table rate 85): with a correction type taking the order's rate, both
/// sides at 82: Dr revenue 82,000, Cr revenue 73,800, Cr C-2 8,200. With the table rate the
/// original is still taken back at 82 and the new value is at 85 (76,500): Cr C-2 5,500, so
/// the receivable of USD 900 stands at 76,500 = 900 x 85.
#[test]
fn issue_93_correction_uses_the_original_and_the_order_rate() {
    let setup = || {
        let mut c = cfg();
        let mut g3 = c.sales.billing_types.get("G3").cloned().unwrap_or_else(|| panic!("G3"));
        g3.rate_source = RateSource::Order;
        c.sales.billing_types.insert(s("G3X"), g3);
        let mut k = Kernel::new(c);
        let mut u = so(d(2026, 6, 1), "C-2", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000")]);
        u.currency = s("USD");
        u.fixed_rate = Some(dec("82"));
        u.export.insert(s("shipping_bill"), s("SB-1234"));
        let u = order(&mut k, u);
        let inv = bill(&mut k, "FX", d(2026, 12, 5), vec![of_order(&u)]);
        assert_eq!(by_account(&inv), amounts(&[("180300", "82000"), ("865000", "-82000")]));
        (k, inv)
    };
    let (mut k, inv) = setup();
    let c = ok(&mut k, &correction("G3X", d(2026, 12, 12), &inv, "900"));
    assert_eq!(rows(&c), vec![(s("865000"), None, dec("82000")), (s("865000"), None, dec("-73800")), (s("180300"), Some(s("C-2")), dec("-8200"))]);
    assert_eq!(bal(&k, "180300"), dec("73800"));

    let (mut k, inv) = setup();
    let c = ok(&mut k, &correction("G3", d(2026, 12, 12), &inv, "900"));
    assert_eq!(rows(&c), vec![(s("865000"), None, dec("82000")), (s("865000"), None, dec("-76500")), (s("180300"), Some(s("C-2")), dec("-5500"))]);
    assert_eq!(bal(&k, "180300"), dec("76500"));
}

/// #94: an order of 10^12 units at 1,00,000 (gross 10^17) is accepted; the credit check of the
/// next order computes its open value 10^17 x 10^12 / 10^12, which overflows in the product: the
/// order is refused with an overflow instead of crashing.
#[test]
fn issue_94_credit_exposure_overflow_is_refused() {
    let mut k = kernel();
    order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "1000000000000", "SRV"), "PRICE", "100000")]));
    let next = so(d(2026, 6, 2), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000")]);
    assert_eq!(refused(&mut k, &order_req(next)), Rejection::Overflow);
}
