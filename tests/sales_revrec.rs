//! Sales WP5 (the sales spec): revenue recognition: event-based with deferred cost of
//! sales, time-based with a period run, credit memos that follow the invoice's schedule,
//! progress with unbilled receivables, billing-related time-based, and the reconciliation.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
use ledger_kernel::sales::revrec::report;
use ledger_kernel::sales::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn row(k: &Kernel, order: &Document) -> (Decimal, Decimal, Decimal) {
    report(&k.state)
        .iter()
        .filter(|r| r.order == order.number)
        .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, r| (a.0 + r.billed, a.1 + r.recognised, a.2 + r.deferred))
}

/// SAL-075, SAL-080: a machine of 50,00,000 (cost 35,00,000) dispatched and billed on 1 Aug,
/// accepted on 15 Oct. 1 Aug: goods issue Dr 842400 / Cr stock 35,00,000; invoice Dr C-4
/// 59,00,000 / Cr 272600 50,00,000 / Cr IGST 9,00,000. 15 Oct: Dr 272600 / Cr sales 50,00,000
/// and Dr cost of sales / Cr 842400 35,00,000. Once recognised the invoice is not cancelled.
#[test]
fn sales_075_080_event_based_revenue_with_deferred_cost() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "1", "3500000");
    let o = order(&mut k, so(d(2026, 7, 20), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "ACCEPT"), "PRICE", "5000000"), "G18")]));
    let dl = deliver(&mut k, &o, d(2026, 8, 1), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("842400", "3500000"), ("840900", "-3500000")]));
    let inv = bill(&mut k, "INV", d(2026, 8, 1), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "5900000"), ("272600", "-5000000"), ("233500", "-900000")]));
    assert_eq!(row(&k, &o), (dec("5000000"), Decimal::ZERO, dec("5000000")));
    // A run does not touch event-based items.
    assert_eq!(sales_refusal(refused(&mut k, &run_req(d(2026, 9, 30)))), SalesRejection::NothingDue);
    let acc = ok(&mut k, &event_req(&o, 10, "acceptance", d(2026, 10, 15), None));
    assert_eq!(by_account(&acc), amounts(&[("272600", "5000000"), ("860500", "-5000000"), ("664900", "3500000"), ("842400", "-3500000")]));
    assert_eq!((bal(&k, "272600"), bal(&k, "842400")), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(row(&k, &o), (dec("5000000"), dec("5000000"), Decimal::ZERO));
    assert!(matches!(refused(&mut k, &cancel_req("S1", d(2026, 10, 20), &inv)), Rejection::ReversalBlocked { .. }));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 10, 20), &dl.number)), Rejection::ReversalBlocked { .. }));
}

/// SAL-074, SAL-078, SAL-079: 1,20,000 billed on 1 Apr for 12 months: 10,000 a month. Runs to
/// 30 Apr (10,000) and 30 Sep (50,000). A credit of 12,000 on 1 Oct reduces only what is still
/// deferred: 60,000 becomes 48,000, released 8,000 a month from October. A run is reversed and
/// posted again; recognised + deferred = billed throughout.
#[test]
fn sales_074_078_079_time_based_with_credit_memo() {
    let mut k = kernel();
    let mut it = manual(item(10, "SV-1", "1", "TIME"), "PRICE", "120000");
    it.service = Some((d(2026, 4, 1), 12));
    let o = order(&mut k, so(d(2026, 4, 1), "C-1", vec![it]));
    let inv = bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "120000"), ("272600", "-120000")]));
    let apr = ok(&mut k, &run_req(d(2026, 4, 30)));
    assert_eq!(by_account(&apr), amounts(&[("272600", "10000"), ("865000", "-10000")]));
    assert_eq!(sales_refusal(refused(&mut k, &run_req(d(2026, 4, 30)))), SalesRejection::NothingDue);
    // The run is reversed and posted again with the same result.
    ok(&mut k, &sample::reverse(d(2026, 4, 30), &apr.number));
    assert_eq!(row(&k, &o), (dec("120000"), Decimal::ZERO, dec("120000")));
    ok(&mut k, &run_req(d(2026, 4, 30)));
    let sep = ok(&mut k, &run_req(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("272600", "50000"), ("865000", "-50000")]));
    assert_eq!(row(&k, &o), (dec("120000"), dec("60000"), dec("60000")));

    let mut ci = manual(item(10, "SV-1", "1", "TIME"), "PRICE", "12000");
    ci.reference_item = Some(10);
    let req = order(
        &mut k,
        SalesOrder { kind: OrderKind::CreditMemoRequest, reference_invoice: Some(inv.number.clone()), ..so(d(2026, 10, 1), "C-1", vec![ci]) },
    );
    let cm = bill(&mut k, "CRM", d(2026, 10, 1), vec![of_order(&req)]);
    assert_eq!(by_account(&cm), amounts(&[("272600", "12000"), ("180300", "-12000")]));
    assert_eq!(row(&k, &o), (dec("108000"), dec("60000"), dec("48000")));
    let oct = ok(&mut k, &run_req(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("272600", "8000"), ("865000", "-8000")]));
    let end = ok(&mut k, &run_req(d(2027, 3, 31)));
    assert_eq!(by_account(&end), amounts(&[("272600", "40000"), ("865000", "-40000")]));
    assert_eq!((bal(&k, "272600"), bal(&k, "865000")), (Decimal::ZERO, dec("-108000")));
}

/// SAL-076: progress of 30 % before any billing: Dr unbilled 200410 / Cr revenue 3,00,000. The
/// 50 % milestone invoice (5,00,000) first clears the unbilled 3,00,000, the rest (2,00,000)
/// waits as deferred revenue. Completion (100 %): 7,00,000 more, 2,00,000 from deferred and
/// 5,00,000 unbilled; the closing invoice clears the unbilled 5,00,000.
#[test]
fn sales_076_progress_with_unbilled_receivable() {
    let mut k = kernel();
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 30), kind: PlanKind::Milestone, percent: Some(dec("50")), value: None, event: None },
        PlanDate { date: d(2026, 12, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-4", vec![planned(manual(item(10, "SV-1", "1", "TPR"), "PRICE", "1000000"), plan)]));
    let p30 = ok(&mut k, &event_req(&o, 10, "progress", d(2026, 6, 15), Some("30")));
    assert_eq!(by_account(&p30), amounts(&[("200410", "300000"), ("865000", "-300000")]));
    let m = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 30), vec![Source::Plan { order: o.number.clone(), item: 10, index: 0 }])));
    assert_eq!(by_account(&m), amounts(&[("180300", "500000"), ("200410", "-300000"), ("272600", "-200000")]));
    let done = ok(&mut k, &event_req(&o, 10, "progress", d(2026, 12, 1), Some("100")));
    assert_eq!(by_account(&done), amounts(&[("272600", "200000"), ("200410", "500000"), ("865000", "-700000")]));
    let fin = ok(&mut k, &bill_req(billing("INV", d(2026, 12, 1), vec![Source::Plan { order: o.number.clone(), item: 10, index: 1 }])));
    assert_eq!(by_account(&fin), amounts(&[("180300", "500000"), ("200410", "-500000")]));
    assert_eq!((bal(&k, "200410"), bal(&k, "272600"), bal(&k, "865000")), (Decimal::ZERO, Decimal::ZERO, dec("-1000000")));
    assert_eq!(row(&k, &o), (dec("1000000"), dec("1000000"), Decimal::ZERO));
}

/// SAL-071, SAL-077: billing-related time-based: each quarterly invoice of 30,000 (billed in
/// advance) is deferred over its own three months: 10,000 a month.
#[test]
fn sales_071_077_each_invoice_over_its_own_period() {
    let mut k = kernel();
    let plan = BillingPlan::Periodic { start: d(2026, 4, 1), end: d(2027, 3, 31), months: 3, in_advance: true };
    let o = order(&mut k, so(d(2026, 4, 1), "C-1", vec![planned(manual(item(10, "SV-1", "1", "MILESTONE"), "PRICE", "30000"), plan)]));
    let q1 = ok(&mut k, &bill_req(billing("INV", d(2026, 4, 1), vec![Source::Plan { order: o.number.clone(), item: 10, index: 0 }])));
    assert_eq!(by_account(&q1), amounts(&[("180300", "30000"), ("272600", "-30000")]));
    let apr = ok(&mut k, &run_req(d(2026, 4, 30)));
    assert_eq!(by_account(&apr), amounts(&[("272600", "10000"), ("865000", "-10000")]));
    ok(&mut k, &bill_req(billing("INV", d(2026, 7, 1), vec![Source::Plan { order: o.number.clone(), item: 10, index: 1 }])));
    let jul = ok(&mut k, &run_req(d(2026, 7, 31)));
    // Q1's May and June (20,000) and Q2's July (10,000).
    assert_eq!(by_account(&jul), amounts(&[("272600", "30000"), ("865000", "-30000")]));
    assert_eq!(bal(&k, "272600"), dec("-20000"));
    assert_eq!(row(&k, &o), (dec("60000"), dec("40000"), dec("20000")));
}
