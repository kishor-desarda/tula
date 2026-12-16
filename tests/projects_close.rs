//! Planning, project closing and reports (the project system spec sections A, D, E, I, N, O): plan
//! documents with planning elements and revenue on billing elements, the hierarchy report's
//! plan columns, earned value, return of unused budget, the closing check list, line items,
//! commitments in project result valuation, the project-result-valuation position and the Ind AS 115
//! contract-balance disclosure. Amounts in INR, April-March year (May = period 2).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::closing::{self, ClosingIssue, ItemKind};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn plan(lines: &[(&str, Option<u32>, &str, &str)]) -> Request {
    proj_req(ProjectsRequest::Plan(PlanDoc {
        date: d(2026, 4, 15),
        version: 0,
        lines: lines
            .iter()
            .map(|(w, p, el, a)| PlanLine { element: s(w), fiscal_year: 2026, period: *p, cost_element: s(el), amount: dec(a) })
            .collect(),
    }))
}

fn progress(w: &str, p: &str, date: Date) -> Request {
    proj_req(ProjectsRequest::Progress(ProgressEntry { element: s(w), date, percent: dec(p) }))
}

/// PROJ-003, PROJ-037, PROJ-039, PROJ-125, PROJ-132: plan 10,00,000 for May and June on engineering,
/// 60,00,000 for the year on manufacturing, revenue 1,00,00,000 on the contract. Erection is
/// no planning element; revenue is not planned on engineering; a planning lock refuses plan.
/// At 31 May: budget at completion 80,00,000, planned value 70,00,000, actual 12,00,000,
/// progress 10 %: earned value 8,00,000, cost performance 0.6667, schedule performance 0.1143.
#[test]
fn projects_003_037_039_125_132_planning_and_earned_value() {
    let mut k = kernel();
    k.config.projects.elements.insert(s("PM7.3"), ElementData { planning: false, ..ElementData::default() });
    assert_eq!(projects_refusal(refused(&mut k, &plan(&[("PM7.3", None, "600500", "100")]))), ProjectsRejection::NotPlanningElement(s("PM7.3")));
    assert_eq!(projects_refusal(refused(&mut k, &plan(&[("PM7.1", None, "860500", "-100")]))), ProjectsRejection::NotBillingElement(s("PM7.1")));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Flag(FlagChange { element: s("PM7.2"), flag: Flag::Lock(LockKind::Planning), set: true, date: d(2026, 4, 10) })),
    );
    let e = projects_refusal(refused(&mut k, &plan(&[("PM7.2", None, "510900", "100")])));
    assert_eq!(e, ProjectsRejection::SystemStatusForbids { element: s("PM7.2"), status: "locked for planning", transaction: Business::Plan });
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Flag(FlagChange { element: s("PM7.2"), flag: Flag::Lock(LockKind::Planning), set: false, date: d(2026, 4, 11) })),
    );
    let doc = ok(
        &mut k,
        &plan(&[
            ("PM7.1", Some(2), "600500", "1000000"),
            ("PM7.1", Some(3), "600500", "1000000"),
            ("PM7.2", None, "510900", "6000000"),
            ("PM7", None, "860500", "-10000000"),
        ]),
    );
    assert!(doc.lines.is_empty());
    let top = hierarchy_row(&k, "PM7", "PM7");
    assert_eq!((top.plan_cost, top.plan_revenue, top.total_plan_cost), (Decimal::ZERO, dec("10000000"), dec("8000000")));
    assert_eq!(hierarchy_row(&k, "PM7", "PM7.1").plan_cost, dec("2000000"));
    start(&mut k, "PM7", d(2026, 4, 20));
    ok(&mut k, &cost(d(2026, 5, 10), "600500", "1200000", "PM7.1"));
    ok(&mut k, &progress("PM7", "10", d(2026, 5, 31)));
    let ev = plan::earned_value(&k.config, &k.state, "PM7", d(2026, 5, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        (ev.budget_at_completion, ev.planned_value, ev.actual_cost, ev.earned_value),
        (dec("8000000"), dec("7000000"), dec("1200000"), dec("800000"))
    );
    assert_eq!((ev.cost_performance, ev.schedule_performance), (Some(dec("0.6667")), Some(dec("0.1143"))));
    // A plan document is reversed exactly.
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 31)));
    assert_eq!(hierarchy_row(&k, "PM7", "PM7").total_plan_cost, Decimal::ZERO);
}

/// PROJ-055, PROJ-124: CAP has budget 10,00,000, of which 6,00,000 on CAP.1; CAP.1 costs 4,00,000
/// and has a requisition of 50,000. The check list names everything open; after cancelling
/// the requisition, settling to deferred expenses and technical completion, the unused budget
/// is returned (CAP.1 2,00,000, CAP 6,00,000) and the project is closed; a closed project
/// refuses postings.
#[test]
fn projects_055_124_project_closing() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("CAP", None, "1000000"), ("CAP.1", None, "600000")]));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "400000", "CAP.1"));
    ok(&mut k, &requisition("RQ-C", d(2026, 5, 6), "CAP.1", "50000"));
    let issues = closing::closing_check(&k.config, &k.state, "CAP");
    assert_eq!(
        issues,
        vec![
            ClosingIssue::NotTechnicallyComplete(s("CAP")),
            ClosingIssue::UnusedBudget(s("CAP"), dec("400000")),
            ClosingIssue::NotTechnicallyComplete(s("CAP.1")),
            ClosingIssue::Balance(s("CAP.1"), dec("400000")),
            ClosingIssue::OpenCommitment(s("CAP.1"), dec("50000")),
            ClosingIssue::UnusedBudget(s("CAP.1"), dec("150000")),
        ]
    );
    let ret = proj_req(ProjectsRequest::ReturnUnusedBudget(ReturnUnused { project: s("CAP"), date: d(2026, 6, 1) }));
    assert_eq!(projects_refusal(refused(&mut k, &ret)), ProjectsRejection::Invalid("unused budget is returned at technical completion or closure"));
    ok(&mut k, &requisition("RQ-C", d(2026, 5, 31), "CAP.1", "0"));
    ok(&mut k, &ctrlfx::settle(wbs_obj("CAP.1"), d(2026, 5, 31), true));
    ok(&mut k, &status(wbs_obj("CAP"), d(2026, 6, 1), StatusAction::TechnicallyComplete));
    let doc = ok(&mut k, &ret);
    let returned: BTreeMap<String, Decimal> =
        doc.projects.as_deref().map(|r| r.budget.iter().map(|b| (b.element.clone(), b.budget)).collect()).unwrap_or_default();
    assert_eq!(returned, amounts(&[("CAP.1", "-200000"), ("CAP", "-600000")]));
    assert_eq!((k.state.projects.budget_of("CAP", None), k.state.projects.budget_of("CAP.1", None)), (dec("400000"), dec("400000")));
    assert_eq!(closing::closing_check(&k.config, &k.state, "CAP"), vec![]);
    ok(&mut k, &status(wbs_obj("CAP"), d(2026, 6, 2), StatusAction::Close));
    let e = controlling_refusal(refused(&mut k, &cost(d(2026, 6, 3), "600500", "1000", "CAP.1")));
    assert!(matches!(e, ControllingRejection::StatusForbids { .. }), "{e:?}");
}

/// PROJ-085, PROJ-126, PROJ-128, PROJ-131: contract MNT-7 (1,00,00,000, plan cost 80,00,000) counts open
/// commitments as cost. May: cost 30,00,000 + requisition 10,00,000 = 50 %, revenue 50,00,000,
/// billed 20,00,000: contract asset 30,00,000. June: cost +10,00,000 (50,00,000 = 62.5 %,
/// revenue 62,50,000), billed +60,00,000 (80,00,000): liability 17,50,000. July: cost
/// +20,00,000 (87.5 %, 87,50,000): asset 7,50,000; the opening liability 17,50,000 became
/// revenue; 12,50,000 of the price remains.
#[test]
fn projects_085_126_128_131_commitments_reports_and_contract_balances() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.results_analysis = Some(ResultsAnalysisKey {
            method: RaMethod::Poc,
            planned_revenue: dec("10000000"),
            planned_cost: dec("8000000"),
            accounts: ctrlfx::ra_accounts(),
            capitalisation: BTreeMap::new(),
            capitalise_optional: false,
            reserves: vec![],
            down_payment_accounts: Default::default(),
        });
    }
    k.config.projects.results_analysis.insert(s("PM7"), RaOptions { commitments_as_cost: true, ..RaOptions::default() });
    let bill = |k: &mut Kernel, amount: &str, date: Date| {
        let neg = (-dec(amount)).to_string();
        ok(k, &ctrlfx::journal(date, vec![ctrlfx::l("111400", amount), ctrlfx::l("860500", &neg).wbs("PM7")]));
    };
    let ra = |date: Date| ctrl_req(ControllingRequest::ResultsAnalysis(RaRun { wbs: s("PM7"), date }));
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3000000", "PM7.1"));
    let rq = ok(&mut k, &requisition("RQ-9", d(2026, 5, 6), "PM7.2", "1000000"));
    bill(&mut k, "2000000", d(2026, 5, 20));
    let may = ok(&mut k, &ra(d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "3000000"), ("861500", "-3000000")]));
    let items: Vec<(ItemKind, String, Decimal)> =
        closing::line_items(&k.state, "PM7.2").into_iter().map(|i| (i.kind, i.document, i.amount)).collect();
    assert_eq!(items, vec![(ItemKind::Commitment, rq.number.clone(), dec("1000000"))]);
    let items: Vec<(ItemKind, String, Decimal)> = closing::line_items(&k.state, "PM7.1").into_iter().map(|i| (i.kind, i.element, i.amount)).collect();
    assert_eq!(items, vec![(ItemKind::Actual, s("600500"), dec("3000000"))]);
    let pos = closing::ra_position(&k.config, &k.state, "PM7");
    assert_eq!((pos.contract_asset, pos.contract_liability, pos.recognised_revenue), (dec("3000000"), Decimal::ZERO, dec("5000000")));

    ok(&mut k, &cost(d(2026, 6, 5), "600500", "1000000", "PM7.1"));
    bill(&mut k, "6000000", d(2026, 6, 20));
    let june = ok(&mut k, &ra(d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-3000000"), ("843000", "-1750000"), ("861500", "4750000")]));
    let dj = closing::contract_disclosure(&k.config, &k.state, "PM7", d(2026, 6, 1), d(2026, 6, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        (dj.opening_asset, dj.opening_liability, dj.closing_asset, dj.closing_liability, dj.revenue_from_opening_liability, dj.remaining_obligation),
        (dec("3000000"), Decimal::ZERO, Decimal::ZERO, dec("1750000"), Decimal::ZERO, dec("3750000"))
    );
    ok(&mut k, &cost(d(2026, 7, 5), "600500", "2000000", "PM7.1"));
    ok(&mut k, &ra(d(2026, 7, 31)));
    let dl = closing::contract_disclosure(&k.config, &k.state, "PM7", d(2026, 7, 1), d(2026, 7, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        (dl.opening_liability, dl.closing_asset, dl.closing_liability, dl.revenue_from_opening_liability, dl.remaining_obligation),
        (dec("1750000"), dec("750000"), Decimal::ZERO, dec("1750000"), dec("1250000"))
    );
}

/// Issue 84: CAP (budget 10,00,000) carries 1,00,000 of its own cost and distributes
/// 6,00,000 to CAP.1, which used all of it. The unused budget of CAP is 10,00,000 - 6,00,000 -
/// 1,00,000 = 3,00,000; the return takes exactly that and the check list is then clear of
/// unused budget.
#[test]
fn issue_84_return_unused_keeps_own_and_distributed() {
    let mut k = kernel();
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("CAP", None, "1000000"), ("CAP.1", None, "600000")]));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "600000", "CAP.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "100000", "CAP"));
    ok(&mut k, &status(wbs_obj("CAP"), d(2026, 6, 1), StatusAction::TechnicallyComplete));
    let unused = |k: &Kernel| -> Vec<ClosingIssue> {
        closing::closing_check(&k.config, &k.state, "CAP").into_iter().filter(|i| matches!(i, ClosingIssue::UnusedBudget(..))).collect()
    };
    assert_eq!(unused(&k), vec![ClosingIssue::UnusedBudget(s("CAP"), dec("300000"))]);
    let doc = ok(&mut k, &proj_req(ProjectsRequest::ReturnUnusedBudget(ReturnUnused { project: s("CAP"), date: d(2026, 6, 2) })));
    let returned: BTreeMap<String, Decimal> =
        doc.projects.as_deref().map(|r| r.budget.iter().map(|b| (b.element.clone(), b.budget)).collect()).unwrap_or_default();
    assert_eq!(returned, amounts(&[("CAP", "-300000")]));
    assert_eq!((k.state.projects.budget_of("CAP", None), k.state.projects.budget_of("CAP.1", None)), (dec("700000"), dec("600000")));
    assert_eq!(unused(&k), vec![]);
}
