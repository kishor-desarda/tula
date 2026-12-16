//! Project master data and statuses (the project system spec sections A, B, F): account-assignment and
//! statistical elements, deletion flag, separate locks, derived system statuses and status
//! history, settlement rule required, network statuses and technical completion of a network.
//! Amounts in INR, April-March year.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::master::{status_history, system_statuses};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn flag(element: &str, flag: Flag, set: bool, date: Date) -> Request {
    proj_req(ProjectsRequest::Flag(FlagChange { element: s(element), flag, set, date }))
}

fn controlling_err(e: Rejection) -> ControllingRejection {
    match e {
        Rejection::Controlling(x) => x,
        other => panic!("not a controlling rejection: {other:?}"),
    }
}

/// PROJ-004: the top element of MNT-7 is a billing element only (no account assignment): costs,
/// requisitions and settlement to it are refused; revenue is accepted.
#[test]
fn projects_004_account_assignment_element() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.account_assignment = false;
    }
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.1") {
        m.settlement = vec![ctrlfx::pct(Receiver::Wbs(s("PM7")), "100")];
    }
    start(&mut k, "PM7", d(2026, 4, 1));
    assert_eq!(
        controlling_err(refused(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7"))),
        ControllingRejection::NotAccountAssignment(s("PM7"))
    );
    assert_eq!(
        projects_refusal(refused(&mut k, &requisition("RQ-1", d(2026, 5, 5), "PM7", "10000"))),
        ProjectsRejection::NotAccountAssignment(s("PM7"))
    );
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7.1"));
    assert_eq!(
        projects_refusal(refused(&mut k, &ctrlfx::settle(wbs_obj("PM7.1"), d(2026, 5, 31), false))),
        ProjectsRejection::NotAccountAssignment(s("PM7"))
    );
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 20), vec![ctrlfx::l("111400", "50000"), ctrlfx::l("860500", "-50000").wbs("PM7")]));
    assert_eq!(bal(&k, "860500"), dec("-50000"));
}

/// PROJ-007: a statistical element (site office) records 50,000 statistically; the cost centre
/// on the line is the real object; without it the posting is refused; nothing to settle.
#[test]
fn projects_007_statistical_element() {
    let mut k = kernel();
    k.config.controlling.projects.insert(s("PM7.4"), ctrlfx::wbs("Site office (statistical)", Some("PM7")));
    k.config.projects.elements.insert(s("PM7.4"), ElementData { statistical: true, ..ElementData::default() });
    start(&mut k, "PM7", d(2026, 4, 1));
    let e = controlling_err(refused(&mut k, &cost(d(2026, 5, 5), "600500", "50000", "PM7.4")));
    assert!(matches!(e, ControllingRejection::CostObjectRequired { .. }), "{e:?}");
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 5), vec![ctrlfx::l("600500", "50000").cc("CC-100").wbs("PM7.4"), ctrlfx::l("111400", "-50000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("50000"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.4")), Decimal::ZERO);
    let stat: Decimal = k.state.controlling.statistical.iter().filter(|((o, _, _), _)| *o == wbs_obj("PM7.4")).map(|(_, v)| v.local).sum();
    assert_eq!(stat, dec("50000"));
    assert_eq!(
        controlling_err(refused(&mut k, &ctrlfx::settle(wbs_obj("PM7.4"), d(2026, 5, 31), true))),
        ControllingRejection::NothingToSettle(wbs_obj("PM7.4"))
    );
    assert!(system_statuses(&k.config, &k.state, "PM7.4").contains(&"statistical"));
}

/// PROJ-016, PROJ-028: the deletion flag needs a closed or empty element; it blocks everything.
/// CAP.1 carries 1,00,000: refused until settled (to deferred expenses) and closed.
#[test]
fn projects_016_028_deletion_flag() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "100000", "CAP.1"));
    assert_eq!(projects_refusal(refused(&mut k, &flag("CAP", Flag::Deletion, true, d(2026, 5, 6)))), ProjectsRejection::NotClosedOrEmpty(s("CAP.1")));
    let set = ok(&mut k, &ctrlfx::settle(wbs_obj("CAP.1"), d(2026, 5, 31), true));
    assert_eq!(by_account(&set), amounts(&[("255700", "100000"), ("736600", "-100000")]));
    ok(&mut k, &status(wbs_obj("CAP"), d(2026, 6, 1), StatusAction::Close));
    ok(&mut k, &flag("CAP", Flag::Deletion, true, d(2026, 6, 2)));
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Original, d(2026, 6, 3), &[("CAP.1", None, "1000")])));
    assert_eq!(e, ProjectsRejection::SystemStatusForbids { element: s("CAP.1"), status: "deletion flag", transaction: Business::Budget });
    assert!(system_statuses(&k.config, &k.state, "CAP.1").contains(&"deletion flag"));
    // An empty element takes the flag at once; it then cannot be released.
    ok(&mut k, &flag("SRV", Flag::Deletion, true, d(2026, 6, 2)));
    let e = projects_refusal(refused(&mut k, &status(wbs_obj("SRV"), d(2026, 6, 3), StatusAction::Release)));
    assert_eq!(e, ProjectsRejection::SystemStatusForbids { element: s("SRV"), status: "deletion flag", transaction: Business::Release });
    ok(&mut k, &flag("SRV", Flag::Deletion, false, d(2026, 6, 4)));
    release(&mut k, wbs_obj("SRV"), d(2026, 6, 5));
}

/// PROJ-025: separate locks. Account assignment locked on manufacturing refuses its costs, not
/// engineering's; a lock on the top element applies below; the budget lock refuses budget only.
#[test]
fn projects_025_separate_locks() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &flag("PM7.2", Flag::Lock(LockKind::AccountAssignment), true, d(2026, 5, 1)));
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7.2")));
    assert_eq!(
        e,
        ProjectsRejection::SystemStatusForbids { element: s("PM7.2"), status: "locked for account assignment", transaction: Business::Actual }
    );
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7.1"));
    ok(&mut k, &flag("PM7.2", Flag::Lock(LockKind::AccountAssignment), false, d(2026, 5, 6)));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "20000", "PM7.2"));
    ok(&mut k, &flag("PM7", Flag::Lock(LockKind::Budget), true, d(2026, 5, 7)));
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Original, d(2026, 5, 8), &[("PM7", None, "1000000")])));
    assert_eq!(e, ProjectsRejection::SystemStatusForbids { element: s("PM7"), status: "locked for budgeting", transaction: Business::Budget });
    ok(&mut k, &cost(d(2026, 5, 8), "600500", "5000", "PM7.3"));
    ok(&mut k, &flag("PM7", Flag::Lock(LockKind::AccountAssignment), true, d(2026, 5, 9)));
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 10), "600500", "5000", "PM7.3")));
    assert_eq!(
        e,
        ProjectsRejection::SystemStatusForbids { element: s("PM7.3"), status: "locked for account assignment", transaction: Business::Actual }
    );
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("20000"));
}

/// PROJ-022, PROJ-027, PROJ-031: engineering released alone leaves the project "partially
/// released"; events set derived statuses; technical completion is revoked; the history lists
/// every change in order.
#[test]
fn projects_022_027_031_system_statuses_and_history() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.parent_first_release = false;
    }
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.1") {
        m.settlement = vec![ctrlfx::pct(Receiver::CostCenter(s("CC-100")), "100")];
    }
    ok(&mut k, &user_status("PM7", "CONTRACT", true, d(2026, 4, 1)));
    release(&mut k, wbs_obj("PM7.1"), d(2026, 4, 2));
    assert_eq!(system_statuses(&k.config, &k.state, "PM7"), vec!["created", "partially released"]);
    release(&mut k, wbs_obj("PM7"), d(2026, 4, 3));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 4), &[("PM7", None, "10000000")]));
    assert_eq!(system_statuses(&k.config, &k.state, "PM7"), vec!["released", "budgeted", "availability control active"]);
    assert_eq!(system_statuses(&k.config, &k.state, "PM7.1"), vec!["released", "availability control active", "settlement rule created"]);
    ok(&mut k, &status(wbs_obj("PM7"), d(2026, 9, 30), StatusAction::TechnicallyComplete));
    ok(&mut k, &status(wbs_obj("PM7"), d(2026, 10, 1), StatusAction::RevokeTechnicallyComplete));
    assert_eq!(system_statuses(&k.config, &k.state, "PM7")[0], "released");
    let h: Vec<(Date, String)> = status_history(&k.state, "PM7").into_iter().map(|r| (r.date, r.change)).collect();
    assert_eq!(
        h,
        vec![
            (d(2026, 4, 1), s("set CONTRACT")),
            (d(2026, 4, 3), s("Release")),
            (d(2026, 9, 30), s("TechnicallyComplete")),
            (d(2026, 10, 1), s("RevokeTechnicallyComplete")),
        ]
    );
}

/// PROJ-029: technical completion needs a settlement rule on every account-assignment element.
#[test]
fn projects_029_settlement_rule_required() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("CAP") {
        p.settlement_rule_required = Some(Business::TechnicallyComplete);
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    let tech_complete = status(wbs_obj("CAP"), d(2026, 9, 30), StatusAction::TechnicallyComplete);
    assert_eq!(projects_refusal(refused(&mut k, &tech_complete)), ProjectsRejection::SettlementRuleMissing(s("CAP")));
    for w in ["CAP", "CAP.1"] {
        if let Some(m) = k.config.controlling.projects.get_mut(w) {
            m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
        }
    }
    ok(&mut k, &tech_complete);
}

/// PROJ-030, PROJ-064: network N1 (engineering) follows its element's release; confirmations make
/// it partially, then finally confirmed; technical completion cancels the open requisition of
/// 50,000 (commitment released) and refuses confirmations; reversed, the requisition is back;
/// closing needs technical completion.
#[test]
fn projects_030_064_network_status_and_technical_completion() {
    let mut k = kernel();
    let st = |k: &Kernel| network::network_status(&k.config, &k.state, "N1");
    let net = |a: NetworkAction, day: u32| {
        proj_req(ProjectsRequest::NetworkStatus(NetworkStatusChange { network: s("N1"), action: a, date: d(2026, 6, day) }))
    };
    let conf = |a: &str, h: &str, fin: bool| {
        proj_req(ProjectsRequest::Confirm(ActivityConfirmation {
            date: d(2026, 5, 20),
            network: s("N1"),
            activity: s(a),
            hours: dec(h),
            final_confirmation: fin,
        }))
    };
    assert_eq!(st(&k), Some(NetworkStatus::Created));
    start(&mut k, "PM7", d(2026, 4, 1));
    assert_eq!(st(&k), Some(NetworkStatus::Released));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Requisition(Requisition {
            number: s("RQ-7"),
            date: d(2026, 5, 2),
            element: s("PM7.1"),
            amount: dec("50000"),
            network: Some(s("N1")),
            delivery: None,
        })),
    );
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.1", None), dec("50000"));
    ok(&mut k, &conf("A10", "10", false));
    assert_eq!(st(&k), Some(NetworkStatus::PartiallyConfirmed));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.1")), dec("6000"));
    ok(&mut k, &conf("A10", "5", true));
    ok(&mut k, &conf("A20", "8", true));
    assert_eq!(st(&k), Some(NetworkStatus::FinallyConfirmed));
    assert_eq!(
        projects_refusal(refused(&mut k, &net(NetworkAction::Close, 1))),
        ProjectsRejection::Invalid("a network is closed after technical completion")
    );
    let tech_complete = ok(&mut k, &net(NetworkAction::TechnicallyComplete, 1));
    assert_eq!(st(&k), Some(NetworkStatus::TechnicallyComplete));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.1", None), Decimal::ZERO);
    ok(&mut k, &reverse(&tech_complete.number, d(2026, 6, 2)));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.1", None), dec("50000"));
    assert_eq!(st(&k), Some(NetworkStatus::FinallyConfirmed));
    ok(&mut k, &net(NetworkAction::TechnicallyComplete, 3));
    let e = projects_refusal(refused(&mut k, &conf("A10", "1", false)));
    assert_eq!(e, ProjectsRejection::SystemStatusForbids { element: s("N1"), status: "technically complete", transaction: Business::Confirmation });
    ok(&mut k, &net(NetworkAction::Close, 4));
    assert_eq!(st(&k), Some(NetworkStatus::Closed));
}

/// PROJ-008, PROJ-113: rules generated by strategy. Responsible cost centre CC-300 on erection
/// gives it a 100 % rule to CC-300; the billing-element strategy sends engineering and
/// manufacturing to MNT-7. Settled, 20,000 of manufacturing moves to the contract.
#[test]
fn projects_008_113_settlement_rule_generation() {
    let mut k = kernel();
    k.config.projects.elements.insert(s("PM7.3"), ElementData { responsible_cost_center: Some(s("CC-300")), ..ElementData::default() });
    let cc = master::generate_rules(&k.config, "PM7", master::RuleStrategy::ResponsibleCostCenter);
    assert_eq!(cc.keys().cloned().collect::<Vec<_>>(), vec![s("PM7.3")]);
    assert_eq!(cc.get("PM7.3").map(|r| r[0].receiver.clone()), Some(Receiver::CostCenter(s("CC-300"))));
    for (w, r) in cc {
        if let Some(m) = k.config.controlling.projects.get_mut(&w) {
            m.settlement = r;
        }
    }
    let bill = master::generate_rules(&k.config, "PM7", master::RuleStrategy::BillingElementAbove);
    assert_eq!(bill.keys().cloned().collect::<Vec<_>>(), vec![s("PM7.1"), s("PM7.2")]);
    for (w, r) in bill {
        if let Some(m) = k.config.controlling.projects.get_mut(&w) {
            m.settlement = r;
        }
    }
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "20000", "PM7.2"));
    ok(&mut k, &ctrlfx::settle(wbs_obj("PM7.2"), d(2026, 5, 31), false));
    assert_eq!((obj_bal(&k, &wbs_obj("PM7.2")), obj_bal(&k, &wbs_obj("PM7"))), (Decimal::ZERO, dec("20000")));
}

/// Issue 87: network status changes are reversed latest first. N1 technically complete (A),
/// then closed (B): reversing A while B stands is refused; B then A brings N1 back to
/// released.
#[test]
fn issue_87_network_status_reversal_latest_first() {
    let mut k = kernel();
    let st = |k: &Kernel| network::network_status(&k.config, &k.state, "N1");
    let net = |a: NetworkAction, day: u32| {
        proj_req(ProjectsRequest::NetworkStatus(NetworkStatusChange { network: s("N1"), action: a, date: d(2026, 6, day) }))
    };
    start(&mut k, "PM7", d(2026, 4, 1));
    let a = ok(&mut k, &net(NetworkAction::TechnicallyComplete, 1));
    let b = ok(&mut k, &net(NetworkAction::Close, 2));
    let e = refused(&mut k, &reverse(&a.number, d(2026, 6, 3)));
    assert!(matches!(e, Rejection::ReversalBlocked { reason: "only the latest status change of a network is reversed", .. }), "{e:?}");
    assert_eq!(st(&k), Some(NetworkStatus::Closed));
    ok(&mut k, &reverse(&b.number, d(2026, 6, 3)));
    assert_eq!(st(&k), Some(NetworkStatus::TechnicallyComplete));
    ok(&mut k, &reverse(&a.number, d(2026, 6, 3)));
    assert_eq!(st(&k), Some(NetworkStatus::Released));
}
