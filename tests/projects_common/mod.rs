//! Test company for the project-system tests (the project system spec): the sales test company
//! (customers, pricing, billing types, milestone plans) joined with the controlling test company
//! (cost types, cost centres, activity prices, settlement profile) and the purchasing
//! settings, plus projects: PM7 (paper machine for customer C-4: engineering, manufacturing,
//! erection), CAP (own capital project: new coating line) and SRV (site service, billed by
//! resources). Amounts in INR; April-March year.
#![allow(dead_code)]

#[path = "../controlling_common/mod.rs"]
pub mod ctrlfx;
#[path = "../materials_common/mod.rs"]
pub mod matfx;
#[path = "../sales_common/mod.rs"]
pub mod sdfx;

#[allow(unused_imports)]
pub use ctrlfx::{bal, by_account, controlling_refusal, ctrl_req, obj_bal, ok, ok_msgs, refused, release, reverse, status};
#[allow(unused_imports)]
pub use sdfx::{bill_req, billing, item, manual, order, planned, so, taxed};

use ledger_kernel::controlling::*;
use ledger_kernel::logistics::*;
use ledger_kernel::projects::*;
use ledger_kernel::projects::{Tolerance, ToleranceGroup};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

fn wbs(description: &str, parent: Option<&str>, billing: bool) -> WbsElement {
    WbsElement { billing, ..ctrlfx::wbs(description, parent) }
}

pub fn cfg() -> Config {
    let mut c = sdfx::cfg();
    let cc = ctrlfx::cfg();
    let mm = matfx::cfg();
    for (k, a) in cc.accounts.into_iter().chain(mm.accounts) {
        c.accounts.entry(k).or_insert(a);
    }
    for (k, m) in cc.materials.into_iter().chain(mm.materials) {
        c.materials.entry(k).or_insert(m);
    }
    for (k, p) in mm.partners {
        c.partners.entry(k).or_insert(p);
    }
    for (k, v) in cc.series {
        c.series.entry(k).or_insert(v);
    }
    c.logistics = mm.logistics;
    for (no, name) in [
        ("606500", "Interest during construction"),
        ("751100", "Finance cost: interest on borrowings"),
        ("601500", "Cost recovered from joint-venture partners"),
    ] {
        let mut a = Account::new(name, AccountKind::Gl, false);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
    }
    let mut co = cc.controlling;
    co.cost_elements.insert(s("606500"), CostElement { name: s("Interest during construction"), category: ElementCategory::Primary });
    co.cost_elements.insert(s("601500"), CostElement { name: s("Cost recovered from joint-venture partners"), category: ElementCategory::Primary });
    co.cost_elements.insert(s("865000"), CostElement { name: s("Service revenue"), category: ElementCategory::Revenue });
    co.exempt_accounts.insert(s("751100"));
    // PM7: customer project, billing on the top element.
    co.projects.insert(s("PM7"), wbs("Paper machine MNT-7 for C-4", None, true));
    co.projects.insert(s("PM7.1"), wbs("Engineering", Some("PM7"), false));
    co.projects.insert(s("PM7.2"), wbs("Manufacturing", Some("PM7"), false));
    co.projects.insert(s("PM7.3"), wbs("Erection and commissioning", Some("PM7"), false));
    // CAP: own capital project.
    co.projects.insert(s("CAP"), wbs("Coating line (own plant)", None, false));
    co.projects.insert(s("CAP.1"), wbs("Civil and machines", Some("CAP"), false));
    // SRV: site service project billed by resources.
    co.projects.insert(s("SRV"), wbs("Site service C-4", None, true));
    co.projects.insert(s("SRV.1"), wbs("Service work", Some("SRV"), false));
    c.controlling = co;

    let mut ps = ProjectsConfig::default();
    let project = |d: &str, av: Option<&str>, usp: Option<&str>| Project {
        description: s(d),
        availability: av.map(s),
        user_status_profile: usp.map(s),
        teco_blocks_commitments: true,
        teco_refuses_orders: false,
        parent_first_release: true,
        settlement_rule_required: None,
        data: ProjectData::default(),
    };
    ps.projects.insert(s("PM7"), project("Paper machine MNT-7", Some("AV"), Some("USP")));
    ps.projects.insert(s("CAP"), project("Coating line", None, None));
    ps.projects.insert(s("SRV"), project("Site service", None, None));
    let mut usp = UserStatusProfile::default();
    usp.statuses.insert(s("CONTRACT"), UserStatus { required_for: [Business::Release].into_iter().collect(), ..UserStatus::default() });
    usp.statuses.insert(s("HOLD"), UserStatus { forbids: [Business::Actual, Business::Commitment].into_iter().collect(), ..UserStatus::default() });
    ps.user_status_profiles.insert(s("USP"), usp);
    ps.availability.insert(
        s("AV"),
        AvailabilityProfile {
            tolerances: vec![
                Tolerance { group: ToleranceGroup::All, percent: dec("90"), action: BudgetAction::Warning },
                Tolerance { group: ToleranceGroup::All, percent: dec("100"), action: BudgetAction::Error },
                Tolerance { group: ToleranceGroup::Requisition, percent: dec("80"), action: BudgetAction::Mail },
            ],
            exempt: [s("993300"), s("606500")].into_iter().collect(),
            annual: false,
            against_release: false,
            activation: Activation::FirstBudget,
        },
    );
    ps.networks.insert(
        s("N1"),
        Network {
            description: s("MNT-7 engineering and erection"),
            element: s("PM7.1"),
            activities: [
                (
                    s("A10"),
                    Activity {
                        description: s("Design"),
                        kind: ActivityKind::Internal { cost_center: s("CC-PROD"), activity_type: s("LAB"), planned_hours: dec("120") },
                        element: None,
                    },
                ),
                (
                    s("A20"),
                    Activity {
                        description: s("Erection supervision"),
                        kind: ActivityKind::Internal { cost_center: s("CC-PROD"), activity_type: s("LAB"), planned_hours: dec("200") },
                        element: Some(s("PM7.3")),
                    },
                ),
                (s("A30"), Activity { description: s("Freight"), kind: ActivityKind::General { planned_cost: dec("50000") }, element: None }),
            ]
            .into_iter()
            .collect(),
            milestones: [
                (s("M1"), NetworkMilestone { description: s("Drawings approved"), element: None, billing_event: Some(s("drawings")), percent: None }),
                (s("M2"), NetworkMilestone { description: s("Design review"), element: None, billing_event: None, percent: None }),
            ]
            .into_iter()
            .collect(),
            header_assigned: false,
        },
    );
    ps.borrowing.insert(
        s("CAP"),
        BorrowingCost {
            element: s("606500"),
            credit_account: s("751100"),
            target: None,
            general_rate: dec("7.5"),
            specific: vec![SpecificLoan { id: s("TL-1"), amount: dec("8000000"), rate: dec("9"), from: d(2026, 4, 1), to: None }],
            suspended: vec![],
            year_days: 365,
        },
    );
    ps.rrb_profiles.insert(
        s("RRB"),
        RrbProfile {
            rules: vec![
                RrbRule { sources: [s("943000")].into_iter().collect(), material: s("SV-1"), markup_percent: dec("20") },
                RrbRule { sources: [s("600500")].into_iter().collect(), material: s("SV-1"), markup_percent: Decimal::ZERO },
            ],
            condition: s("PRICE"),
            category: s("SRV"),
            plant: Some(s("P1")),
            tax_code: None,
        },
    );
    c.projects = ps;
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn proj_req(r: ProjectsRequest) -> Request {
    Request::Projects(r)
}

pub fn projects_refusal(e: Rejection) -> ProjectsRejection {
    match e {
        Rejection::Projects(x) => x,
        other => panic!("not a project-system rejection: {other:?}"),
    }
}

pub fn wbs_obj(w: &str) -> Obj {
    Obj::Wbs(s(w))
}

/// Journal: Dr `account` on a project element, Cr bank.
pub fn cost(date: Date, account: &str, amount: &str, w: &str) -> Request {
    let neg = (-dec(amount)).to_string();
    ctrlfx::journal(date, vec![ctrlfx::l(account, amount).wbs(w), ctrlfx::l("111400", &neg)])
}

pub fn user_status(element: &str, st: &str, set: bool, date: Date) -> Request {
    proj_req(ProjectsRequest::UserStatus(UserStatusChange { element: s(element), status: s(st), set, date }))
}

pub fn budget(kind: BudgetKind, date: Date, lines: &[(&str, Option<i32>, &str)]) -> Request {
    proj_req(ProjectsRequest::Budget(BudgetDoc {
        date,
        kind,
        lines: lines.iter().map(|(e, y, a)| BudgetLine { element: s(e), year: *y, amount: dec(a) }).collect(),
        text: String::new(),
    }))
}

pub fn requisition(number: &str, date: Date, element: &str, amount: &str) -> Request {
    proj_req(ProjectsRequest::Requisition(Requisition {
        number: s(number),
        date,
        element: s(element),
        amount: dec(amount),
        network: None,
        delivery: None,
    }))
}

/// Set the contract status and release a project (passes down to every element).
pub fn start(k: &mut Kernel, top: &str, date: Date) {
    if k.config.projects.projects.get(top).is_some_and(|p| p.user_status_profile.is_some()) {
        ok(k, &user_status(top, "CONTRACT", true, date));
    }
    release(k, wbs_obj(top), date);
}

/// Purchase order with one account-assigned line on a project element (account 600500).
pub fn po_wbs(po: &str, date: Date, element: &str, qty: &str, price: &str, non_valuated: bool) -> Request {
    let line = OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s(element)) }),
        gr_non_valuated: non_valuated,
        ..matfx::ol(10, "", qty, price)
    };
    matfx::po(po, date, vec![line])
}

pub fn hierarchy_row(k: &Kernel, top: &str, element: &str) -> ledger_kernel::projects::report::HierarchyRow {
    ledger_kernel::projects::report::hierarchy(&k.config, &k.state, top, None)
        .into_iter()
        .find(|r| r.element == element)
        .unwrap_or_else(|| panic!("no row {element}"))
}

pub fn amounts(pairs: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (s(a), dec(v))).collect()
}
