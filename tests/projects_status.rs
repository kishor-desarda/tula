//! Project statuses and budget (the project system spec, sections B and E): release order, user
//! statuses, technical completion and closing; original budget, supplement, return, transfer,
//! release and carry-forward; availability control with tolerance limits.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::projects::{Tolerance, ToleranceGroup};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::matfx;
use rust_decimal::Decimal;

// ---------------------------------------------------------------- statuses

/// PROJ-005, PROJ-021, PROJ-022, PROJ-026, PROJ-069, PROJ-071: no postings while created; parent first; the contract status is
/// required for release; a hold status stops actuals on the whole project; revenue only on the
/// billing element.
#[test]
fn projects_005_021_022_026_release_and_user_statuses() {
    let mut k = kernel();
    let e = controlling_refusal(refused(&mut k, &cost(d(2026, 5, 2), "600500", "1000", "PM7.1")));
    assert!(matches!(e, ControllingRejection::StatusForbids { .. }), "{e:?}");
    // A requisition needs a released element.
    let e = projects_refusal(refused(&mut k, &requisition("PR-1", d(2026, 5, 2), "PM7.1", "1000")));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { status: "created", transaction: Business::Commitment, .. }), "{e:?}");
    // Lower element before its parent.
    let e = projects_refusal(refused(&mut k, &status(wbs_obj("PM7.1"), d(2026, 5, 2), StatusAction::Release)));
    assert_eq!(e, ProjectsRejection::ParentNotReleased { element: s("PM7.1"), parent: s("PM7") });
    // Contract status missing.
    let e = projects_refusal(refused(&mut k, &status(wbs_obj("PM7"), d(2026, 5, 2), StatusAction::Release)));
    assert_eq!(e, ProjectsRejection::UserStatusMissing { element: s("PM7"), status: s("CONTRACT"), transaction: Business::Release });
    ok(&mut k, &user_status("PM7", "CONTRACT", true, d(2026, 5, 2)));
    release(&mut k, wbs_obj("PM7"), d(2026, 5, 2));
    assert_eq!(k.state.controlling.status_of(&wbs_obj("PM7.2")).status, Status::Released);
    ok(&mut k, &cost(d(2026, 5, 3), "600500", "1000", "PM7.1"));
    // Revenue on a non-billing element.
    let rev = ctrlfx::journal(d(2026, 5, 3), vec![ctrlfx::l("111400", "500"), ctrlfx::l("860500", "-500").wbs("PM7.1")]);
    assert_eq!(projects_refusal(refused(&mut k, &rev)), ProjectsRejection::NotBillingElement(s("PM7.1")));
    let rev = ctrlfx::journal(d(2026, 5, 3), vec![ctrlfx::l("111400", "500"), ctrlfx::l("860500", "-500").wbs("PM7")]);
    ok(&mut k, &rev);
    // Hold on the top element stops actuals below it; a status already set is refused.
    ok(&mut k, &user_status("PM7", "HOLD", true, d(2026, 5, 4)));
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 5), "600500", "1000", "PM7.2")));
    assert_eq!(e, ProjectsRejection::UserStatusForbids { element: s("PM7.2"), status: s("HOLD"), transaction: Business::Actual });
    assert_eq!(
        projects_refusal(refused(&mut k, &user_status("PM7", "HOLD", true, d(2026, 5, 5)))),
        ProjectsRejection::Invalid("user status already in that state")
    );
    ok(&mut k, &user_status("PM7", "HOLD", false, d(2026, 5, 6)));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "1000", "PM7.2"));
    // Status changes are not reversed: a new change undoes them.
    let doc = ok(&mut k, &user_status("PM7", "HOLD", true, d(2026, 5, 7)));
    assert!(matches!(refused(&mut k, &reverse(&doc.number, d(2026, 5, 7))), Rejection::ReversalBlocked { .. }));
}

/// PROJ-023, PROJ-024: technically complete refuses new requisitions; closing refuses while
/// commitments are open.
#[test]
fn projects_023_024_teco_and_close_purchase_order_warns() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &requisition("PR-1", d(2026, 5, 2), "PM7.3", "50000"));
    ok(&mut k, &status(wbs_obj("PM7.2"), d(2026, 5, 3), StatusAction::TechnicallyComplete));
    let e = projects_refusal(refused(&mut k, &requisition("PR-2", d(2026, 5, 4), "PM7.2", "1000")));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { status: "technically complete", transaction: Business::Commitment, .. }), "{e:?}");
    // Standard practice: a purchase order on the technically complete element posts with a
    // warning; its commitment is 10 x 1,200 = 12,000.
    let po = po_wbs("PO-T", d(2026, 5, 4), "PM7.2", "10", "1200", false);
    let p = engine::post(&k.config, &k.state, &po).unwrap_or_else(|e| panic!("{e:?}"));
    let msgs: Vec<String> = p.messages.iter().map(|m| format!("{} {}", m.rule, m.text)).collect();
    assert_eq!(msgs, vec![s("PROJ-023 PM7.2 is technically complete: purchase order posted")]);
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, "PM7.2", None), dec("12000"));
    // A project that refuses orders on technical completion refuses it.
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.teco_refuses_orders = true;
    }
    let e = projects_refusal(refused(&mut k, &po_wbs("PO-U", d(2026, 5, 4), "PM7.2", "1", "1200", false)));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { status: "technically complete", transaction: Business::Commitment, .. }), "{e:?}");
    // Actual costs from earlier commitments still post on a technically complete element.
    ok(&mut k, &cost(d(2026, 5, 4), "600500", "2000", "PM7.2"));
    // Close PM7.3 with an open requisition.
    ok(&mut k, &status(wbs_obj("PM7.3"), d(2026, 5, 5), StatusAction::TechnicallyComplete));
    let e = projects_refusal(refused(&mut k, &status(wbs_obj("PM7.3"), d(2026, 5, 6), StatusAction::Close)));
    assert_eq!(e, ProjectsRejection::OpenCommitments { element: s("PM7.3"), amount: dec("50000") });
    // Reducing a requisition to zero closes it; then the element closes.
    ok(&mut k, &requisition("PR-1", d(2026, 5, 6), "PM7.3", "0"));
    assert!(k.state.projects.requisitions.get("PR-1").is_some_and(|r| r.open.is_zero()));
    ok(&mut k, &status(wbs_obj("PM7.3"), d(2026, 5, 6), StatusAction::Close));
}

// ---------------------------------------------------------------- budget

fn budgeted() -> Kernel {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 5, 1), &[("PM7", None, "10000000"), ("PM7.1", None, "2000000"), ("PM7.2", None, "7000000")]));
    k
}

/// PROJ-041, PROJ-042, PROJ-043, PROJ-044, PROJ-045, PROJ-046, PROJ-125: original budget, distribution limit,
/// return below assigned, supplement, transfer and release.
#[test]
fn projects_041_046_budget_documents() {
    let mut k = budgeted();
    assert_eq!(k.state.projects.budget_of("PM7", None), dec("10000000"));
    // PM7.3 would take the distributed total to 1,05,00,000.
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Original, d(2026, 5, 2), &[("PM7.3", None, "1500000")])));
    assert_eq!(e, ProjectsRejection::DistributionExceeded { element: s("PM7"), year: None, budget: dec("10000000"), distributed: dec("10500000") });
    ok(&mut k, &cost(d(2026, 5, 3), "600500", "1900000", "PM7.1"));
    // Return of 5,00,000 leaves 15,00,000 below the 19,00,000 assigned.
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Return, d(2026, 5, 4), &[("PM7.1", None, "500000")])));
    assert_eq!(e, ProjectsRejection::BelowAssigned { element: s("PM7.1"), year: None, budget: dec("1500000"), assigned: dec("1900000") });
    ok(&mut k, &budget(BudgetKind::Supplement, d(2026, 5, 4), &[("PM7.1", None, "500000")]));
    assert_eq!(k.state.projects.budget_of("PM7.1", None), dec("2500000"));
    // Transfer 10,00,000 from manufacturing to erection.
    let e =
        projects_refusal(refused(&mut k, &budget(BudgetKind::Transfer, d(2026, 5, 5), &[("PM7.2", None, "-1000000"), ("PM7.3", None, "900000")])));
    assert_eq!(e, ProjectsRejection::TransferNotBalanced);
    ok(&mut k, &budget(BudgetKind::Transfer, d(2026, 5, 5), &[("PM7.2", None, "-1000000"), ("PM7.3", None, "1000000")]));
    assert_eq!(k.state.projects.budget_of("PM7.2", None), dec("6000000"));
    assert_eq!(k.state.projects.budget_of("PM7.3", None), dec("1000000"));
    // Release above the budget.
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Release, d(2026, 5, 6), &[("PM7.1", None, "3000000")])));
    assert_eq!(e, ProjectsRejection::ReleaseExceedsBudget { element: s("PM7.1"), year: None });
    ok(&mut k, &budget(BudgetKind::Release, d(2026, 5, 6), &[("PM7.1", None, "2000000")]));
    assert_eq!(k.state.projects.released_of("PM7.1", None), dec("2000000"));
    // A budget document is reversed exactly.
    let doc = ok(&mut k, &budget(BudgetKind::Supplement, d(2026, 5, 7), &[("PM7.3", None, "100000")]));
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 7)));
    assert_eq!(k.state.projects.budget_of("PM7.3", None), dec("1000000"));
    // Report: available on engineering = 25,00,000 - 19,00,000.
    let row = hierarchy_row(&k, "PM7", "PM7.1");
    assert_eq!(row.available, dec("600000"));
    let top = hierarchy_row(&k, "PM7", "PM7");
    assert_eq!(top.budget, dec("10000000"));
    assert_eq!(top.available, dec("500000"));
}

/// PROJ-048, PROJ-049, PROJ-050, PROJ-051: availability control with a warning at 90 %, an error at 100 % and a mail
/// at 80 % for requisitions; exempt cost types are not checked.
#[test]
fn projects_048_051_availability_control() {
    let mut k = budgeted();
    let (_, msgs) = ok_msgs(&mut k, &cost(d(2026, 5, 3), "600500", "1900000", "PM7.1"));
    assert!(msgs.iter().any(|m| m.starts_with("PROJ-050 ")), "{msgs:?}");
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 4), "600500", "150000", "PM7.1")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7.1"), year: None, budget: dec("2000000"), assigned: dec("2050000") });
    // Interest during construction is exempt from the check.
    ok(&mut k, &cost(d(2026, 5, 4), "606500", "150000", "PM7.1"));
    ok(&mut k, &budget(BudgetKind::Supplement, d(2026, 5, 4), &[("PM7.1", None, "500000")]));
    let (_, msgs) = ok_msgs(&mut k, &cost(d(2026, 5, 5), "600500", "150000", "PM7.1"));
    assert!(msgs.is_empty(), "{msgs:?}");
    assert_eq!(hierarchy_row(&k, "PM7", "PM7.1").available, dec("450000"));
    // Erection gets 10,00,000 by transfer; a requisition is a commitment checked against it.
    ok(&mut k, &budget(BudgetKind::Transfer, d(2026, 5, 6), &[("PM7.2", None, "-1000000"), ("PM7.3", None, "1000000")]));
    let (_, msgs) = ok_msgs(&mut k, &requisition("PR-1", d(2026, 5, 7), "PM7.3", "850000"));
    assert!(msgs.iter().any(|m| m.starts_with("PROJ-050M ")), "{msgs:?}");
    let e = projects_refusal(refused(&mut k, &requisition("PR-1", d(2026, 5, 8), "PM7.3", "1050000")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7.3"), year: None, budget: dec("1000000"), assigned: dec("1050000") });
    // Lowering the requisition is always allowed.
    ok(&mut k, &requisition("PR-1", d(2026, 5, 8), "PM7.3", "300000"));
}

/// PROJ-047: annual budget; unused budget carried forward to the next year only up to what is
/// left.
#[test]
fn projects_047_annual_budget_carry_forward() {
    let mut cfg = cfg();
    cfg.projects.availability.insert(
        s("AVY"),
        AvailabilityProfile {
            tolerances: vec![Tolerance { group: ToleranceGroup::All, percent: dec("100"), action: BudgetAction::Error }],
            exempt: Default::default(),
            annual: true,
            against_release: false,
            activation: Activation::FirstBudget,
        },
    );
    if let Some(p) = cfg.projects.projects.get_mut("CAP") {
        p.availability = Some(s("AVY"));
    }
    let mut k = Kernel::new(cfg);
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 1), &[("CAP", Some(2026), "500000")]));
    ok(&mut k, &cost(d(2026, 6, 1), "600500", "200000", "CAP.1"));
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 6, 2), "600500", "400000", "CAP.1")));
    assert!(matches!(e, ProjectsRejection::BudgetExceeded { year: Some(2026), .. }), "{e:?}");
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::CarryForward, d(2027, 4, 1), &[("CAP", Some(2026), "400000")])));
    assert_eq!(e, ProjectsRejection::BelowAssigned { element: s("CAP"), year: Some(2026), budget: dec("300000"), assigned: dec("400000") });
    ok(&mut k, &budget(BudgetKind::CarryForward, d(2027, 4, 1), &[("CAP", Some(2026), "300000")]));
    assert_eq!(k.state.projects.budget_of("CAP", Some(2026)), dec("200000"));
    assert_eq!(k.state.projects.budget_of("CAP", Some(2027)), dec("300000"));
}

/// Issue 80: a goods receipt turns commitment into actual cost; availability control counts it
/// once. Engineering (budget 20,00,000): order 10 x 1,20,000 = 12,00,000 (60 %); the receipt
/// of all 10 leaves assigned at 12,00,000 (actual), no message. Manufacturing (budget
/// 70,00,000): non-valuated order 10 x 5,00,000 = 50,00,000 (71.4 %); the invoice of 8 units
/// (40,00,000) moves 40,00,000 from commitment to actual: assigned stays 50,00,000.
#[test]
fn issue_80_goods_receipt_counted_once_in_availability_control() {
    let mut k = budgeted();
    let (_, msgs) = ok_msgs(&mut k, &po_wbs("PO-1", d(2026, 5, 2), "PM7.1", "10", "120000", false));
    assert!(!msgs.iter().any(|m| m.starts_with("PROJ-050")), "{msgs:?}");
    let (_, msgs) = ok_msgs(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-1", 10, "10")]));
    assert!(!msgs.iter().any(|m| m.starts_with("PROJ-050")), "{msgs:?}");
    let row = hierarchy_row(&k, "PM7", "PM7.1");
    assert_eq!((row.actual, row.commitment, row.assigned), (dec("1200000"), Decimal::ZERO, dec("1200000")));
    // Non-valuated line: the invoice clears the commitment.
    ok(&mut k, &po_wbs("PO-2", d(2026, 5, 3), "PM7.2", "10", "500000", true));
    ok(&mut k, &matfx::gr(d(2026, 5, 11), vec![matfx::rl("PO-2", 10, "10")]));
    let (_, msgs) = ok_msgs(&mut k, &matfx::iv(d(2026, 5, 12), vec![matfx::il("PO-2", 10, "8", "4000000")]));
    assert!(!msgs.iter().any(|m| m.starts_with("PROJ-050")), "{msgs:?}");
    let row = hierarchy_row(&k, "PM7", "PM7.2");
    assert_eq!((row.actual, row.commitment, row.assigned), (dec("4000000"), dec("1000000"), dec("5000000")));
}

/// Issue 81: the reversal of a budget document passes the budget checks. (1) Supplement
/// 5,00,000 on engineering (25,00,000), all released: reversing the supplement would leave
/// 25,00,000 released on a budget of 20,00,000. (2) Reversing the top element's original
/// budget (1,00,00,000) leaves 0 below the 90,00,000 distributed. (3) After 19,00,000 of
/// cost, reversing engineering's original budget leaves 0 below 19,00,000 assigned. (4) A
/// budget document of a closed element is not reversed.
#[test]
fn issue_81_budget_reversal_checks() {
    let mut k = budgeted();
    let sup = ok(&mut k, &budget(BudgetKind::Supplement, d(2026, 5, 2), &[("PM7.1", None, "500000")]));
    let rel = ok(&mut k, &budget(BudgetKind::Release, d(2026, 5, 3), &[("PM7.1", None, "2500000")]));
    let e = projects_refusal(refused(&mut k, &reverse(&sup.number, d(2026, 5, 4))));
    assert_eq!(e, ProjectsRejection::ReleaseExceedsBudget { element: s("PM7.1"), year: None });
    assert_eq!(ledger_kernel::projects::audit(&k.config, &k.state), Ok(()));
    // Release first, then the supplement.
    ok(&mut k, &reverse(&rel.number, d(2026, 5, 4)));
    ok(&mut k, &reverse(&sup.number, d(2026, 5, 4)));
    assert_eq!(k.state.projects.budget_of("PM7.1", None), dec("2000000"));

    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    let a = ok(&mut k, &budget(BudgetKind::Original, d(2026, 5, 1), &[("PM7", None, "10000000")]));
    let b = ok(&mut k, &budget(BudgetKind::Original, d(2026, 5, 1), &[("PM7.1", None, "2000000"), ("PM7.2", None, "7000000")]));
    let e = projects_refusal(refused(&mut k, &reverse(&a.number, d(2026, 5, 2))));
    assert_eq!(e, ProjectsRejection::DistributionExceeded { element: s("PM7"), year: None, budget: Decimal::ZERO, distributed: dec("9000000") });
    ok(&mut k, &cost(d(2026, 5, 3), "600500", "1900000", "PM7.1"));
    let e = projects_refusal(refused(&mut k, &reverse(&b.number, d(2026, 5, 4))));
    assert_eq!(e, ProjectsRejection::BelowAssigned { element: s("PM7.1"), year: None, budget: Decimal::ZERO, assigned: dec("1900000") });

    // Closed element.
    let c = ok(&mut k, &budget(BudgetKind::Original, d(2026, 5, 5), &[("PM7.3", None, "500000")]));
    ok(&mut k, &status(wbs_obj("PM7.3"), d(2026, 5, 6), StatusAction::TechnicallyComplete));
    ok(&mut k, &status(wbs_obj("PM7.3"), d(2026, 5, 7), StatusAction::Close));
    let e = refused(&mut k, &reverse(&c.number, d(2026, 5, 8)));
    assert!(matches!(e, Rejection::ReversalBlocked { reason: "a budget document of a closed element is not reversed", .. }), "{e:?}");
}
