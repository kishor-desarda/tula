//! Controlling WP8 (the assets and controlling spec part B): cost types and cost objects on
//! ledger lines, internal orders and project elements with statuses, budget availability control,
//! settlement to G/L account, cost centre, order and material with its rules and reversal,
//! period lock of controlling transactions and the cost-element completeness check.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn expense(date: Date, amount: &str, f: impl Fn(L) -> L) -> Request {
    let neg = (-dec(amount)).to_string();
    journal(date, vec![f(l("600500", amount)), l("111400", &neg)])
}

#[test]
fn co_b01_b02_b03_b04_b10_cost_objects_on_lines() {
    let mut k = kernel();
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    release(&mut k, Obj::order("IO-S"), d(2026, 5, 1));
    // B01: a primary cost type needs a real cost object.
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 5), "1000", |x| x)));
    assert_eq!(e, ControllingRejection::CostObjectRequired { line: 1, account: s("600500") });
    // B10: cost centre and a real order are two real objects.
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 5), "1000", |x| x.cc("CC-100").order("IO-1"))));
    assert_eq!(e, ControllingRejection::MoreThanOneRealObject { line: 1 });
    // B02: a secondary element is never posted by a ledger document.
    let e = controlling_refusal(refused(&mut k, &journal(d(2026, 5, 5), vec![l("993300", "1000").cc("CC-100"), l("111400", "-1000")])));
    assert_eq!(e, ControllingRejection::SecondaryElementInLedger(s("993300")));
    // A statistical order beside the real cost centre.
    let doc = ok(&mut k, &expense(d(2026, 5, 5), "1000", |x| x.cc("CC-100").order("IO-S")));
    let rec = doc.controlling.as_deref().expect("controlling record");
    assert_eq!(rec.entries.len(), 2);
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("1000"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-S")), Decimal::ZERO);
    let stat = k.state.controlling.statistical.get(&(Obj::order("IO-S"), 2026, s("600500"))).copied().unwrap_or_default();
    assert_eq!(stat.local, dec("1000"));
    // B03: revenue on a cost centre is statistical only.
    ok(&mut k, &journal(d(2026, 5, 6), vec![l("111400", "5000"), l("860500", "-5000").cc("CC-100")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("1000"));
    let stat = k.state.controlling.statistical.get(&(Obj::cc("CC-100"), 2026, s("860500"))).copied().unwrap_or_default();
    assert_eq!(stat.local, dec("-5000"));
    // B04: a balance-sheet line with an order is a statistical value of the order.
    ok(&mut k, &journal(d(2026, 5, 7), vec![l("255700", "2000").order("IO-1"), l("111400", "-2000")]));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), Decimal::ZERO);
    let stat = k.state.controlling.statistical.get(&(Obj::order("IO-1"), 2026, s("255700"))).copied().unwrap_or_default();
    assert_eq!(stat.local, dec("2000"));
    // Reversal mirrors the controlling values.
    let doc = ok(&mut k, &expense(d(2026, 5, 8), "700", |x| x.order("IO-1")));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("700"));
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 9)));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), Decimal::ZERO);
}

#[test]
fn co_b09_b60_order_status() {
    let mut k = kernel();
    // Created: no actual postings.
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 5), "5000", |x| x.order("IO-1"))));
    assert!(matches!(e, ControllingRejection::StatusForbids { .. }), "{e:?}");
    let rel = release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    assert!(rel.lines.is_empty());
    ok(&mut k, &expense(d(2026, 5, 5), "5000", |x| x.order("IO-1")));
    // Locked: no postings; unlocked again.
    ok(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 6), StatusAction::Lock));
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 6), "100", |x| x.order("IO-1"))));
    assert_eq!(e, ControllingRejection::StatusForbids { object: Obj::order("IO-1"), status: "locked" });
    ok(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 6), StatusAction::Unlock));
    // Technically complete: postings still allowed.
    ok(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 7), StatusAction::TechnicallyComplete));
    ok(&mut k, &expense(d(2026, 5, 8), "1000", |x| x.order("IO-1")));
    let e = controlling_refusal(refused(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 8), StatusAction::Release)));
    assert!(matches!(e, ControllingRejection::StatusChange { .. }));
    // Close needs a zero balance (B60).
    let e = controlling_refusal(refused(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 31), StatusAction::Close)));
    assert_eq!(e, ControllingRejection::BalanceNotZero(Obj::order("IO-1")));
    ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 5, 31), true));
    let close = ok(&mut k, &status(Obj::order("IO-1"), d(2026, 5, 31), StatusAction::Close));
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 6, 1), "100", |x| x.order("IO-1"))));
    assert_eq!(e, ControllingRejection::StatusForbids { object: Obj::order("IO-1"), status: "closed" });
    // A status document is not reversed: the status is changed by a new change.
    assert!(matches!(refused(&mut k, &reverse(&close.number, d(2026, 6, 1))), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &status(Obj::order("IO-1"), d(2026, 6, 1), StatusAction::RevokeClose));
    ok(&mut k, &expense(d(2026, 6, 2), "100", |x| x.order("IO-1")));
}

#[test]
fn co_b11_budget_availability_control() {
    let mut k = kernel();
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    // Budget 1,00,000: warning above 90 %, error above 110 %.
    let (_, msgs) = ok_msgs(&mut k, &expense(d(2026, 5, 5), "95000", |x| x.order("IO-1")));
    assert!(msgs.iter().any(|m| m.starts_with("B11 ")), "{msgs:?}");
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 6), "20000", |x| x.order("IO-1"))));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: Obj::order("IO-1"), budget: dec("100000"), assigned: dec("115000") });
    let (_, msgs) = ok_msgs(&mut k, &expense(d(2026, 5, 6), "10000", |x| x.order("IO-1")));
    assert!(msgs.iter().any(|m| m.starts_with("B11 ")));
    // Credits are never refused; settlement credits do not free the budget.
    ok(&mut k, &expense(d(2026, 5, 7), "-5000", |x| x.order("IO-1")));
    ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 5, 31), false));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), Decimal::ZERO);
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 6, 1), "16000", |x| x.order("IO-1"))));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: Obj::order("IO-1"), budget: dec("100000"), assigned: dec("116000") });
}

#[test]
fn co_b26_wbs_hierarchy_budget_and_settlement() {
    let mut k = kernel();
    // Releasing the top element releases the elements below it.
    let rel = release(&mut k, Obj::wbs("P-1"), d(2026, 5, 1));
    assert_eq!(rel.controlling.as_deref().map(|r| r.events.len()), Some(3));
    // P-1 is not an account-assignment element.
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 5), "1000", |x| x.wbs("P-1"))));
    assert_eq!(e, ControllingRejection::NotAccountAssignment(s("P-1")));
    ok(&mut k, &expense(d(2026, 5, 5), "60000", |x| x.wbs("P-1.1")));
    ok(&mut k, &expense(d(2026, 5, 6), "30000", |x| x.wbs("P-1.2")));
    // The overall budget of P-1 covers its subtree.
    let e = controlling_refusal(refused(&mut k, &expense(d(2026, 5, 7), "20000", |x| x.wbs("P-1.2"))));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: Obj::wbs("P-1"), budget: dec("100000"), assigned: dec("110000") });
    // Settlement of P-1.1 to a G/L account (B13 for projects).
    let doc = ok(&mut k, &settle(Obj::wbs("P-1.1"), d(2026, 5, 31), false));
    assert_eq!(by_account(&doc), amounts(&[("255700", "60000"), ("736600", "-60000")]));
    assert_eq!(obj_bal(&k, &Obj::wbs("P-1.1")), Decimal::ZERO);
}

#[test]
fn co_b13_b14_b17_periodic_settlement_and_reversal() {
    let mut k = kernel();
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "40000", |x| x.order("IO-1")));
    // 70 % to cost centre CC-100 (cost accounting only), 30 % to G/L account 255700.
    let june = ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 6, 30), false));
    assert_eq!(by_account(&june), amounts(&[("255700", "12000"), ("736600", "-12000")]));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("28000"));
    assert_eq!(obj_values(&k, &Obj::order("IO-1")), amounts(&[("600500", "40000"), ("736600", "-12000"), ("993300", "-28000")]));
    // Nothing new in July.
    assert_eq!(
        controlling_refusal(refused(&mut k, &settle(Obj::order("IO-1"), d(2026, 7, 31), false))),
        ControllingRejection::NothingToSettle(Obj::order("IO-1"))
    );
    ok(&mut k, &expense(d(2026, 8, 10), "10000", |x| x.order("IO-1")));
    let aug = ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 8, 31), false));
    assert_eq!(by_account(&aug), amounts(&[("255700", "3000"), ("736600", "-3000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("35000"));
    // No settlement into a period before the last one.
    let e = controlling_refusal(refused(&mut k, &settle(Obj::order("IO-1"), d(2026, 6, 30), false)));
    assert_eq!(e, ControllingRejection::SettlementSequence { object: Obj::order("IO-1"), last: (2026, 5) });
    // Reversal latest first.
    assert_eq!(controlling_refusal(refused(&mut k, &reverse(&june.number, d(2026, 8, 31)))), ControllingRejection::NotLatest(Obj::order("IO-1")));
    ok(&mut k, &reverse(&aug.number, d(2026, 8, 31)));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("10000"));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("28000"));
    ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 8, 31), false));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("35000"));
    assert_eq!(bal(&k, "255700"), dec("15000"));
}

#[test]
fn co_b17_b48_amount_equivalence_full_and_by_cost_element() {
    let mut k = kernel();
    for o in ["IO-1", "IO-4", "IO-5"] {
        release(&mut k, Obj::order(o), d(2026, 5, 1));
    }
    // Maintenance order IO-4: 1,000 to G/L 255700 first, the rest 2:1 to CC-100 and IO-1.
    ok(&mut k, &expense(d(2026, 6, 10), "10000", |x| x.order("IO-4")));
    let doc = ok(&mut k, &settle(Obj::order("IO-4"), d(2026, 6, 30), false));
    assert_eq!(by_account(&doc), amounts(&[("255700", "1000"), ("736600", "-1000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("6000"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("3000"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-4")), Decimal::ZERO);
    // IO-4 belongs to profit centre PC2, CC-100 to PC1: the move to CC-100 reaches the ledger
    // as a reconciliation pair (B50); nothing nets on the account.
    assert_eq!(doc.lines.iter().filter(|l| l.account == "972400").count(), 2);
    // A rule of 50 %: periodic settlement leaves half; a full settlement is refused.
    ok(&mut k, &expense(d(2026, 6, 11), "8000", |x| x.order("IO-5")));
    assert_eq!(
        controlling_refusal(refused(&mut k, &settle(Obj::order("IO-5"), d(2026, 6, 30), true))),
        ControllingRejection::RuleIncomplete(Obj::order("IO-5"))
    );
    ok(&mut k, &settle(Obj::order("IO-5"), d(2026, 6, 30), false));
    assert_eq!(obj_bal(&k, &Obj::order("IO-5")), dec("4000"));
    // Settlement by cost type keeps the original elements on the receiver.
    let mut k = kernel();
    k.config.controlling.orders.get_mut("IO-5").expect("IO-5").settlement_profile = Some(s("SPE"));
    k.config.controlling.orders.get_mut("IO-5").expect("IO-5").settlement = vec![pct(Receiver::CostCenter(s("CC-200")), "100")];
    release(&mut k, Obj::order("IO-5"), d(2026, 5, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "4000", |x| x.order("IO-5")));
    ok(&mut k, &journal(d(2026, 6, 10), vec![l("510900", "6000").order("IO-5"), l("111400", "-6000")]));
    ok(&mut k, &settle(Obj::order("IO-5"), d(2026, 6, 30), true));
    assert_eq!(obj_values(&k, &Obj::cc("CC-200")), amounts(&[("510900", "6000"), ("600500", "4000")]));
    assert_eq!(obj_bal(&k, &Obj::order("IO-5")), Decimal::ZERO);
}

#[test]
fn co_b16_settlement_to_material() {
    let mut k = kernel();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    release(&mut k, Obj::order("IO-3"), d(2026, 5, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "5000", |x| x.order("IO-3")));
    let doc = ok(&mut k, &settle(Obj::order("IO-3"), d(2026, 6, 30), false));
    assert_eq!(by_account(&doc), amounts(&[("441400", "5000"), ("736600", "-5000")]));
    assert_eq!(k.state.stock_of("M-100", PLANT).local, dec("29000"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-3")), Decimal::ZERO);
}

/// AST-B16: settlement to a sales-order item. Order IO-7 (5,000 INR, 60.24 USD at 83) settles
/// to item 10 of sales order SO-9 (sold to C-1, payer C-2, product FG-5): the item's
/// profitability segment receives the cost on the settlement element 993300, inside cost
/// accounting (no ledger line: neither side has a profit centre). An unknown item is refused.
/// The controlling test company has no sales set-up, so the sales order is put into the state
/// directly; from then on the documents are posted without the audit (which re-derives the
/// sales state from sales documents).
#[test]
fn co_b16_settlement_to_a_sales_order_item() {
    use ledger_kernel::sales::state::{ItemState, OrderState};
    let run = |k: &mut Kernel, r: &Request| k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    let mut k = kernel();
    let mut io7 = order_master("Prototype for SO-9", OrderKind::Overhead);
    io7.settlement = vec![pct(Receiver::SalesOrder { order: s("SO-9"), item: 10 }, "100")];
    k.config.controlling.orders.insert(s("IO-7"), io7);
    release(&mut k, Obj::order("IO-7"), d(2026, 5, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "5000", |x| x.order("IO-7")));
    // The sales order does not exist yet: refused.
    let e = controlling_refusal(refused(&mut k, &settle(Obj::order("IO-7"), d(2026, 6, 30), false)));
    assert_eq!(e, ControllingRejection::Unknown { what: "sales order", id: s("SO-9") });
    let item = ItemState { material: s("FG-5"), category: s("STD"), ordered: dec("1"), ..ItemState::default() };
    k.state.sales.orders.insert(
        s("SO-9"),
        OrderState { payer: s("C-2"), sold_to: s("C-1"), currency: s("INR"), items: [(10, item)].into_iter().collect(), ..OrderState::default() },
    );
    let doc = run(&mut k, &settle(Obj::order("IO-7"), d(2026, 6, 30), false));
    assert!(doc.lines.is_empty());
    let segment = Obj::Market(
        [(s("customer"), s("C-2")), (s("sold_to"), s("C-1")), (s("product"), s("FG-5")), (s("sales_order"), s("SO-9"))].into_iter().collect(),
    );
    let rec = doc.controlling.as_deref().expect("controlling record");
    let entries: Vec<(Obj, String, Decimal, Decimal)> = rec.entries.iter().map(|e| (e.object.clone(), e.element.clone(), e.local, e.group)).collect();
    assert_eq!(
        entries,
        vec![(segment.clone(), s("993300"), dec("5000"), dec("60.24")), (Obj::order("IO-7"), s("993300"), dec("-5000"), dec("-60.24"))]
    );
    assert_eq!(obj_bal(&k, &Obj::order("IO-7")), Decimal::ZERO);
    assert_eq!(obj_bal(&k, &segment), dec("5000"));
    assert_eq!(controlling::market_report(&k.state, "sales_order"), amounts(&[("SO-9", "5000")]));
    // Item 20 does not exist.
    if let Some(o) = k.config.controlling.orders.get_mut("IO-7") {
        o.settlement = vec![pct(Receiver::SalesOrder { order: s("SO-9"), item: 20 }, "100")];
    }
    run(&mut k, &expense(d(2026, 7, 10), "100", |x| x.order("IO-7")));
    let e = controlling_refusal(k.execute(&settle(Obj::order("IO-7"), d(2026, 7, 31), false)).expect_err("refused"));
    assert_eq!(e, ControllingRejection::Unknown { what: "sales-order item", id: s("SO-9/20") });
}

#[test]
fn co_b23_overhead_on_internal_order() {
    let mut k = kernel();
    release(&mut k, Obj::order("IO-4"), d(2026, 5, 1));
    ok(&mut k, &journal(d(2026, 6, 10), vec![l("510900", "2000").order("IO-4"), l("111400", "-2000")]));
    let doc = ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: Obj::order("IO-4"), date: d(2026, 6, 30) })));
    assert_eq!(obj_values(&k, &Obj::order("IO-4")), amounts(&[("510900", "2000"), ("941000", "200")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-200"));
    // IO-4 (PC2) receives from CC-OH (PC1): reconciliation pair in the ledger.
    assert_eq!(doc.lines.len(), 2);
    // A second run posts only what changed.
    assert_eq!(
        controlling_refusal(refused(
            &mut k,
            &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: Obj::order("IO-4"), date: d(2026, 6, 30) }))
        )),
        ControllingRejection::NothingToPost
    );
}

#[test]
fn co_b54_period_lock_of_controlling_transactions() {
    let mut k = kernel();
    k.config.controlling.period_locks.push(PeriodLock { fiscal_year: 2026, period: 3, kinds: [ControllingKind::Settlement].into_iter().collect() });
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    // Primary postings are allowed in June, settlement is not.
    ok(&mut k, &expense(d(2026, 6, 10), "1000", |x| x.order("IO-1")));
    let e = controlling_refusal(refused(&mut k, &settle(Obj::order("IO-1"), d(2026, 6, 30), false)));
    assert_eq!(e, ControllingRejection::PeriodLocked { fiscal_year: 2026, period: 3, kind: ControllingKind::Settlement });
    ok(&mut k, &settle(Obj::order("IO-1"), d(2026, 7, 31), false));
}

#[test]
fn co_b62_cost_element_completeness() {
    let mut c = cfg();
    assert!(controlling::check_config(&c).is_empty());
    c.controlling.exempt_accounts.remove("621100");
    assert_eq!(controlling::check_config(&c), vec![s("621100")]);
}

#[test]
fn co_b53_profitability_segment_on_revenue_lines() {
    let mut k = kernel();
    k.config.controlling.market_derivation = true;
    // Customer invoice by journal: the revenue line gets the customer as characteristic.
    ok(&mut k, &journal(d(2026, 5, 10), vec![l("180300", "10000").partner("C-1"), l("860500", "-10000")]));
    // A characteristic given on the line is kept (account-based profitability).
    let mut west = l("860500", "-4000");
    west.assign = Some(ControllingAssign { market: [(s("region"), s("WEST"))].into_iter().collect(), ..ControllingAssign::default() });
    ok(&mut k, &journal(d(2026, 5, 11), vec![l("111400", "4000"), west]));
    assert_eq!(controlling::market_report(&k.state, "customer"), amounts(&[("C-1", "-10000")]));
    assert_eq!(controlling::market_report(&k.state, "region"), amounts(&[("WEST", "-4000")]));
}
