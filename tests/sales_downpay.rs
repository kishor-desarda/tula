//! Sales WP4 (the sales spec): down-payment requests (noted items), down payments on
//! the alternative reconciliation account, their clearing in the final invoice at their own
//! rate, milestone plans (percentage, value, event block, closing invoice) and periodic plans.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::plans::{noted_items, BillingPlan, DownPayment, PlanDate, PlanKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn pd(date: Date, kind: PlanKind, percent: Option<&str>, value: Option<&str>, event: Option<&str>) -> PlanDate {
    PlanDate { date, kind, percent: percent.map(dec), value: value.map(dec), event: event.map(s) }
}

fn plan_src(o: &Document, index: usize) -> Source {
    Source::Plan { order: o.number.clone(), item: 10, index }
}

fn dp_req(o: &Document, request: Option<&Document>, date: Date, amount: &str, tax: Option<&str>) -> Request {
    sales(SalesRequest::DownPayment(Box::new(DownPayment {
        date,
        order: o.number.clone(),
        request: request.map(|r| r.number.clone()),
        bank_account: s("111400"),
        amount: dec(amount),
        tax_code: tax.map(s),
        rate: None,
    })))
}

fn bill_plan(k: &mut Kernel, t: &str, date: Date, o: &Document, index: usize, clear: bool) -> Document {
    ok(k, &bill_req(BillingRequest { clear_down_payments: clear, ..billing(t, date, vec![plan_src(o, index)]) }))
}

/// SAL-004, SAL-060, SAL-061, SAL-064, SAL-069: contract 1,00,00,000 + IGST 18 %. The plan's down
/// payment date creates a request of 10 % (11,80,000 with tax): a noted item, no balance. The
/// customer pays 10,00,000 against it on 1 Jul: Dr bank / Cr 184500 (C-4), request closed. The
/// final invoice on 1 Aug: Dr C-4 1,18,00,000 / Cr sales / Cr IGST; the advance is moved back:
/// Dr 184500 10,00,000 / Cr C-4 10,00,000; C-4 owes 1,08,00,000.
#[test]
fn sales_060_064_down_payment_request_payment_and_final_invoice() {
    let mut k = kernel();
    let plan = BillingPlan::Milestone(vec![
        pd(d(2026, 6, 1), PlanKind::DownPayment, Some("10"), None, None),
        pd(d(2026, 8, 1), PlanKind::Closing, None, None, None),
    ]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-4", vec![taxed(planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "10000000"), plan), "G18")]));
    let rq = bill_plan(&mut k, "DPR", d(2026, 6, 1), &o, 0, false);
    assert_eq!((rq.doc_type.as_str(), rq.lines.len()), ("CI", 0));
    assert_eq!(noted_items(&k.state, "C-4"), vec![(rq.number.clone(), o.number.clone(), dec("1180000"))]);
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    // The final invoice is not due before its date.
    let early = bill_req(billing("INV", d(2026, 7, 1), vec![plan_src(&o, 1)]));
    assert_eq!(sales_refusal(refused(&mut k, &early)), SalesRejection::NotDue(d(2026, 8, 1)));

    let dp = ok(&mut k, &dp_req(&o, Some(&rq), d(2026, 7, 1), "1000000", None));
    assert_eq!(rows(&dp), vec![(s("184500"), Some(s("C-4")), dec("-1000000")), (s("111400"), None, dec("1000000"))]);
    assert!(noted_items(&k.state, "C-4").is_empty());
    let inv = bill_plan(&mut k, "INV", d(2026, 8, 1), &o, 1, true);
    assert_eq!(by_account(&inv), amounts(&[("860500", "-10000000"), ("233500", "-1800000"), ("184500", "1000000"), ("180300", "10800000")]));
    let cust: Vec<Decimal> = inv.lines.iter().filter(|l| l.account == "180300").map(|l| l.local).collect();
    assert_eq!(cust, vec![dec("-1000000"), dec("11800000")]);
    assert_eq!((bal(&k, "184500"), bal(&k, "180300")), (Decimal::ZERO, dec("10800000")));
    assert_eq!(record(&inv).dp_settled.len(), 1);
    // A settled down payment is not reversed.
    assert!(matches!(
        refused(&mut k, &sample::reverse(d(2026, 8, 2), &dp.number)),
        Rejection::ReversalBlocked { .. } | Rejection::ItemCleared { .. }
    ));
    // The plan is fully billed.
    assert!(matches!(
        sales_refusal(refused(&mut k, &bill_req(billing("INV", d(2026, 8, 2), vec![plan_src(&o, 1)])))),
        SalesRejection::AlreadyBilled { .. }
    ));
}

/// SAL-062: tax on an advance for services: 11,800 received includes 1,800 IGST, owed now (Dr
/// tax clearing 234000 / Cr IGST); the final invoice charges the full tax and takes the
/// advance's tax back, so IGST ends at the invoice's 18,000 and the clearing at zero.
#[test]
fn sales_062_tax_on_down_payment_reversed_by_the_final_invoice() {
    let mut k = kernel();
    let plan = BillingPlan::Milestone(vec![
        pd(d(2026, 6, 1), PlanKind::DownPayment, Some("10"), None, None),
        pd(d(2026, 7, 1), PlanKind::Closing, None, None, None),
    ]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "100000"), plan), "G18")]));
    let dp = ok(&mut k, &dp_req(&o, None, d(2026, 6, 5), "11800", Some("G18")));
    assert_eq!(by_account(&dp), amounts(&[("111400", "11800"), ("184500", "-11800"), ("234000", "1800"), ("233500", "-1800")]));
    let inv = bill_plan(&mut k, "INV", d(2026, 7, 1), &o, 1, true);
    assert_eq!(
        by_account(&inv),
        amounts(&[("865000", "-100000"), ("233500", "-16200"), ("234000", "-1800"), ("184500", "11800"), ("180300", "106200")])
    );
    assert_eq!((bal(&k, "233500"), bal(&k, "234000"), bal(&k, "184500")), (dec("-18000"), Decimal::ZERO, Decimal::ZERO));
}

/// SAL-063, SAL-065: USD 20,000 advance received at 83 (16,60,000), final invoice of USD 1,00,000
/// at 84: the advanced part of revenue stays at 83, so revenue is 83,80,000; the receivable is
/// USD 80,000 = 67,20,000.
#[test]
fn sales_063_065_advance_keeps_its_rate() {
    let mut k = kernel();
    let plan = BillingPlan::Milestone(vec![
        pd(d(2026, 6, 1), PlanKind::DownPayment, Some("20"), None, None),
        pd(d(2026, 12, 5), PlanKind::Closing, None, None, None),
    ]);
    let mut o = so(d(2026, 6, 1), "C-2", vec![planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "100000"), plan)]);
    o.currency = s("USD");
    let o = order(&mut k, o);
    let dp = ok(&mut k, &dp_req(&o, None, d(2026, 7, 1), "20000", None));
    assert_eq!(by_account(&dp), amounts(&[("111400", "1660000"), ("184500", "-1660000")]));
    let inv = bill_plan(&mut k, "INV", d(2026, 12, 5), &o, 1, true);
    assert_eq!(by_account(&inv), amounts(&[("864000", "-8380000"), ("184500", "1660000"), ("180300", "6720000")]));
    let doc: Decimal = inv.lines.iter().filter(|l| l.account == "180300").map(|l| l.doc).sum();
    assert_eq!(doc, dec("80000"));
    assert_eq!(bal(&k, "184500"), Decimal::ZERO);
}

/// SAL-066, SAL-067, SAL-068: milestones of 30 % (blocked until dispatch) and 2,00,000 by value,
/// then the closing invoice bills what is left (50 %).
#[test]
fn sales_066_068_milestones_with_event_block_and_closing() {
    let mut k = kernel();
    let plan = BillingPlan::Milestone(vec![
        pd(d(2026, 6, 1), PlanKind::Milestone, Some("30"), None, Some("dispatch")),
        pd(d(2026, 7, 1), PlanKind::Milestone, None, Some("200000"), None),
        pd(d(2026, 8, 1), PlanKind::Closing, None, None, None),
    ]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-4", vec![planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "1000000"), plan)]));
    let blocked = bill_req(billing("INV", d(2026, 6, 2), vec![plan_src(&o, 0)]));
    assert!(matches!(sales_refusal(refused(&mut k, &blocked)), SalesRejection::BillingBlocked(_)));
    ok(&mut k, &event_req(&o, 10, "dispatch", d(2026, 6, 3), None));
    let m1 = bill_plan(&mut k, "INV", d(2026, 6, 3), &o, 0, false);
    let m2 = bill_plan(&mut k, "INV", d(2026, 7, 1), &o, 1, false);
    let fin = bill_plan(&mut k, "INV", d(2026, 8, 1), &o, 2, false);
    let rev = |x: &Document| by_account(x).get("860500").copied();
    assert_eq!((rev(&m1), rev(&m2), rev(&fin)), (Some(dec("-300000")), Some(dec("-200000")), Some(dec("-500000"))));
    assert_eq!(bal(&k, "180300"), dec("1000000"));
}

/// SAL-070: maintenance contract 1,20,000 a year, 30,000 per quarter billed in advance from
/// 1 Apr: invoices of 30,000 + 18 % on 1 Apr, 1 Jul, 1 Oct and 1 Jan.
#[test]
fn sales_070_periodic_plan_in_advance() {
    let mut k = kernel();
    let plan = BillingPlan::Periodic { start: d(2026, 4, 1), end: d(2027, 3, 31), months: 3, in_advance: true };
    assert_eq!(
        ledger_kernel::sales::plans::periodic_dates(d(2026, 4, 1), d(2027, 3, 31), 3, true).iter().map(|x| x.0).collect::<Vec<_>>(),
        vec![d(2026, 4, 1), d(2026, 7, 1), d(2026, 10, 1), d(2027, 1, 1)]
    );
    let o = order(&mut k, so(d(2026, 4, 1), "C-1", vec![taxed(planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "30000"), plan), "G18")]));
    let early = bill_req(billing("INV", d(2026, 6, 1), vec![plan_src(&o, 1)]));
    assert_eq!(sales_refusal(refused(&mut k, &early)), SalesRejection::NotDue(d(2026, 7, 1)));
    for (i, date) in [d(2026, 4, 1), d(2026, 7, 1), d(2026, 10, 1), d(2027, 1, 1)].into_iter().enumerate() {
        let inv = bill_plan(&mut k, "INV", date, &o, i, false);
        assert_eq!(by_account(&inv), amounts(&[("180300", "35400"), ("865000", "-30000"), ("233500", "-5400")]));
        assert_eq!(inv.date, date);
    }
    assert_eq!(bal(&k, "865000"), dec("-120000"));
    assert!(matches!(
        sales_refusal(refused(&mut k, &bill_req(billing("INV", d(2027, 1, 2), vec![plan_src(&o, 0)])))),
        SalesRejection::AlreadyBilled { .. }
    ));
}
