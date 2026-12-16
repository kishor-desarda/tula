//! Project structure and master data (the project system spec section A): project definition defaults
//! and the inheritance of profile keys, structure checks (levels, coding mask, cycles), profit
//! centre and functional area on project lines, standard structures, master changes as change
//! documents and the authorisation lists of a project. Amounts in INR, April-March year.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::periods::Context;
use ledger_kernel::projects::structure::{self, change_documents};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn as_user(u: &str) -> Context {
    Context { user: Some(s(u)), ..Context::default() }
}

fn ok_as(k: &mut Kernel, r: &Request, u: &str) -> Document {
    let doc = k.execute_with(r, &as_user(u)).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn refused_as(k: &mut Kernel, r: &Request, u: &str) -> Rejection {
    let before = k.state.clone();
    let e = k.execute_with(r, &as_user(u)).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    e
}

fn controlling_err(e: Rejection) -> ControllingRejection {
    match e {
        Rejection::Controlling(x) => x,
        other => panic!("not a controlling rejection: {other:?}"),
    }
}

fn change(element: &str, field: MasterField, date: Date) -> MasterChange {
    MasterChange { element: s(element), date, field }
}

fn line<'a>(doc: &'a Document, account: &str) -> &'a Line {
    doc.lines.iter().find(|l| l.account == account).unwrap_or_else(|| panic!("no line {account}"))
}

/// PROJ-001, PROJ-015, PROJ-020: MNT-7's definition holds profit centre PC1, plant P1 and the profile
/// keys (overhead sheet CS1, interest, planning); erection overrides plant and interest profile.
/// A new element (dryer section under manufacturing) takes the inherited values; material of
/// 1,00,000 on it carries 10 % overhead from the inherited overhead sheet: 10,000.
#[test]
fn projects_001_015_020_project_defaults_inherited() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.data = ProjectData {
            profit_center: Some(s("PC1")),
            plant: Some(s("P1")),
            profiles: Profiles { costing_sheet: Some(s("CS1")), interest: Some(s("INT-PM")), planning: Some(s("PLAN-1")), ..Profiles::default() },
            ..ProjectData::default()
        };
    }
    k.config.projects.elements.insert(
        s("PM7.3"),
        ElementData {
            planning: true,
            plant: Some(s("P2")),
            profiles: Profiles { interest: Some(s("INT-SITE")), ..Profiles::default() },
            ..ElementData::default()
        },
    );
    let p = structure::profiles(&k.config, "PM7.2");
    assert_eq!(
        (p.costing_sheet.as_deref(), p.interest.as_deref(), p.planning.as_deref(), p.settlement.as_deref(), p.budget.as_deref()),
        (Some("CS1"), Some("INT-PM"), Some("PLAN-1"), Some("SP"), Some("AV"))
    );
    assert_eq!(structure::profiles(&k.config, "PM7.3").interest.as_deref(), Some("INT-SITE"));
    assert_eq!((structure::plant(&k.config, "PM7.2"), structure::plant(&k.config, "PM7.3")), (Some(s("P1")), Some(s("P2"))));
    k.config.controlling.projects.insert(s("PM7.2.1"), ctrlfx::wbs("Dryer section", Some("PM7.2")));
    let masters = structure::inherited_masters(&k.config, "PM7");
    let m = masters.get("PM7.2.1").cloned().unwrap_or_else(|| panic!("no PM7.2.1"));
    assert_eq!((m.profit_center.as_deref(), m.costing_sheet.as_deref()), (Some("PC1"), Some("CS1")));
    k.config.controlling.projects.extend(masters);
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "510900", "100000", "PM7.2.1"));
    ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: wbs_obj("PM7.2.1"), date: d(2026, 5, 31) })));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2.1")), amounts(&[("510900", "100000"), ("941000", "10000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-10000"));
}

/// PROJ-002: levels (top = 1), highest level 2 then 3, coding mask "PM0.0.00", and a cycle are
/// refused at release; the corrected structure is released and takes 25,000.
#[test]
fn projects_002_structure_levels_mask_cycles() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.data.mask = Some(s("PM0.0.00"));
        p.data.max_level = Some(2);
    }
    assert_eq!((structure::level(&k.config, "PM7"), structure::level(&k.config, "PM7.2")), (1, 2));
    k.config.controlling.projects.insert(s("PM7.2.01"), ctrlfx::wbs("Dryer section", Some("PM7.2")));
    ok(&mut k, &user_status("PM7", "CONTRACT", true, d(2026, 5, 1)));
    let rel = status(wbs_obj("PM7"), d(2026, 5, 2), StatusAction::Release);
    assert_eq!(projects_refusal(refused(&mut k, &rel)), ProjectsRejection::LevelExceeded { element: s("PM7.2.01"), level: 3, max: 2 });
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.data.max_level = Some(3);
    }
    k.config.controlling.projects.insert(s("PM7.A"), ctrlfx::wbs("Spares", Some("PM7")));
    assert_eq!(projects_refusal(refused(&mut k, &rel)), ProjectsRejection::MaskViolation { element: s("PM7.A"), mask: s("PM0.0.00") });
    k.config.controlling.projects.remove("PM7.A");
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.parent = Some(s("PM7.2.01"));
    }
    assert_eq!(projects_refusal(refused(&mut k, &rel)), ProjectsRejection::StructureCycle(s("PM7")));
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.parent = None;
    }
    ok(&mut k, &rel);
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "25000", "PM7.2.01"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2.01")), dec("25000"));
}

/// PROJ-009: the project's profit centre PC2 and functional area go on every line posted to its
/// elements (10,000 on manufacturing); erection has its own profit centre PC1 (5,000); the
/// bank line keeps none.
#[test]
fn projects_009_profit_centre_on_project_lines() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.data.profit_center = Some(s("PC2"));
        p.data.functional_area = Some(s("FA-PRJ"));
    }
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.3") {
        m.profit_center = Some(s("PC1"));
    }
    start(&mut k, "PM7", d(2026, 5, 1));
    let a = ok(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7.2"));
    let l = line(&a, "600500");
    assert_eq!((l.local, l.profit_center.as_deref(), l.functional_area.as_deref()), (dec("10000"), Some("PC2"), Some("FA-PRJ")));
    assert_eq!(line(&a, "111400").profit_center, None);
    let b = ok(&mut k, &cost(d(2026, 5, 6), "600500", "5000", "PM7.3"));
    let l = line(&b, "600500");
    assert_eq!((l.local, l.profit_center.as_deref()), (dec("5000"), Some("PC1")));
}

/// PROJ-012: MNT-7 is the standard structure of a paper machine: MNT-8 is copied from it with its
/// elements, statuses rules and network; 1,00,000 on PM8.2 and 10 h of design (6,000) on the
/// copied network land on the new project only.
#[test]
fn projects_012_standard_structure_copied() {
    let mut k = kernel();
    let c = structure::copy_structure(&k.config, "PM7", "PM8", "Paper machine MNT-8").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(c.elements.keys().cloned().collect::<Vec<_>>(), vec![s("PM8"), s("PM8.1"), s("PM8.2"), s("PM8.3")]);
    assert_eq!(c.elements.get("PM8.2").and_then(|m| m.parent.clone()), Some(s("PM8")));
    assert_eq!(c.networks.get("PM8-N1").map(|n| n.element.clone()), Some(s("PM8.1")));
    structure::store_copy(&mut k.config, c);
    assert!(structure::copy_structure(&k.config, "PM7", "PM8", "again").is_err());
    start(&mut k, "PM8", d(2026, 5, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "100000", "PM8.2"));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Confirm(ActivityConfirmation {
            date: d(2026, 5, 6),
            network: s("PM8-N1"),
            activity: s("A10"),
            hours: dec("10"),
            final_confirmation: false,
        })),
    );
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM8.1")), amounts(&[("943000", "6000")]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM8.2")), dec("100000"));
    assert!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")).is_empty());
}

/// PROJ-006: manufacturing carries 10,000: its account-assignment flag stays; erection (empty)
/// loses it and then refuses costs. PM7 has revenue of 50,000: its billing flag stays; SRV
/// (no revenue) loses it.
#[test]
fn projects_006_flags_kept_while_values_exist() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "10000", "PM7.2"));
    let e = projects_refusal(refused(
        &mut k,
        &proj_req(ProjectsRequest::MasterChange(change("PM7.2", MasterField::AccountAssignment(false), d(2026, 5, 6)))),
    ));
    assert_eq!(e, ProjectsRejection::FlagInUse { element: s("PM7.2"), flag: "account assignment" });
    let c = change("PM7.3", MasterField::AccountAssignment(false), d(2026, 5, 6));
    ok(&mut k, &proj_req(ProjectsRequest::MasterChange(c.clone())));
    structure::apply_change(&mut k.config, &c);
    assert_eq!(
        controlling_err(refused(&mut k, &cost(d(2026, 5, 7), "600500", "5000", "PM7.3"))),
        ControllingRejection::NotAccountAssignment(s("PM7.3"))
    );
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 8), vec![ctrlfx::l("111400", "50000"), ctrlfx::l("860500", "-50000").wbs("PM7")]));
    let e = projects_refusal(refused(&mut k, &proj_req(ProjectsRequest::MasterChange(change("PM7", MasterField::Billing(false), d(2026, 5, 9))))));
    assert_eq!(e, ProjectsRejection::FlagInUse { element: s("PM7"), flag: "billing" });
    ok(&mut k, &proj_req(ProjectsRequest::MasterChange(change("SRV", MasterField::Billing(false), d(2026, 5, 9)))));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7")), dec("-50000"));
}

/// PROJ-017: change documents: ANITA sets profit centre PC2 on manufacturing, RAVI its interest
/// profile; both are listed with user, old and new value; the next 20,000 carries PC2; a change
/// document is not reversed.
#[test]
fn projects_017_change_documents() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    let c = change("PM7.2", MasterField::ProfitCenter(Some(s("PC2"))), d(2026, 5, 2));
    let doc = ok_as(&mut k, &proj_req(ProjectsRequest::MasterChange(c.clone())), "ANITA");
    structure::apply_change(&mut k.config, &c);
    let c2 = change("PM7.2", MasterField::Profile { name: s("interest"), value: Some(s("INT-2")) }, d(2026, 5, 3));
    ok_as(&mut k, &proj_req(ProjectsRequest::MasterChange(c2.clone())), "RAVI");
    structure::apply_change(&mut k.config, &c2);
    let rows: Vec<_> = change_documents(&k.state, "PM7.2").into_iter().map(|r| (r.user, r.field, r.old, r.new)).collect();
    assert_eq!(rows, vec![(Some(s("ANITA")), s("profit centre"), s(""), s("PC2")), (Some(s("RAVI")), s("interest profile"), s(""), s("INT-2"))]);
    assert_eq!(structure::profiles(&k.config, "PM7.2").interest.as_deref(), Some("INT-2"));
    let a = ok(&mut k, &cost(d(2026, 5, 5), "600500", "20000", "PM7.2"));
    assert_eq!((line(&a, "600500").local, line(&a, "600500").profit_center.as_deref()), (dec("20000"), Some("PC2")));
    assert!(matches!(refused(&mut k, &reverse(&doc.number, d(2026, 5, 6))), Rejection::ReversalBlocked { .. }));
}

/// PROJ-018: on MNT-7 only the controller enters budget; project manager and controller post
/// costs. The project manager's budget is refused, the controller's 10,00,000 accepted; the
/// manager's 40,000 cost is posted, a clerk's refused.
#[test]
fn projects_018_project_authorisation() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("PM7") {
        p.data.authorisations.insert(AuthArea::Budget, [s("CTRL")].into_iter().collect());
        p.data.authorisations.insert(AuthArea::Costs, [s("PM"), s("CTRL")].into_iter().collect());
    }
    start(&mut k, "PM7", d(2026, 5, 1));
    let b = budget(BudgetKind::Original, d(2026, 5, 2), &[("PM7", None, "1000000")]);
    let e = projects_refusal(refused_as(&mut k, &b, "PM"));
    assert_eq!(e, ProjectsRejection::NotAuthorised { user: s("PM"), project: s("PM7"), area: AuthArea::Budget });
    ok_as(&mut k, &b, "CTRL");
    assert_eq!(k.state.projects.budget_of("PM7", None), dec("1000000"));
    ok_as(&mut k, &cost(d(2026, 5, 5), "600500", "40000", "PM7.2"), "PM");
    let e = projects_refusal(refused_as(&mut k, &cost(d(2026, 5, 6), "600500", "1000", "PM7.2"), "CLERK"));
    assert_eq!(e, ProjectsRejection::NotAuthorised { user: s("CLERK"), project: s("PM7"), area: AuthArea::Costs });
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("40000"));
}
