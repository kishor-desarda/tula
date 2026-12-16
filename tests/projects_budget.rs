//! Budget, commitments, planning and period end of projects (the project system spec sections D, E,
//! F, I, N, O): availability-control activation, reservations and funds reservations, commitment
//! carry-forward, reconstruction of assigned values, programme positions, plan runs, billing plan
//! on a project element, time sheets, transfer prices, the period-end sequence, project cash and
//! the completion schedule. Amounts in INR, April-March year.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::master::system_statuses;
use ledger_kernel::projects::periodend::{self, CompletionRow};
use ledger_kernel::projects::plan::plan_of;
use ledger_kernel::projects::*;
use ledger_kernel::sales::OrderItem;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn activation(k: &mut Kernel, a: Activation) {
    if let Some(p) = k.config.projects.availability.get_mut("AV") {
        p.activation = a;
    }
}

fn reservation(number: &str, date: Date, element: &str, kind: ReservationKind, amount: &str) -> Request {
    proj_req(ProjectsRequest::Reservation(Reservation { number: s(number), date, element: s(element), kind, amount: dec(amount) }))
}

fn commitment(k: &Kernel, w: &str, year: Option<i32>) -> Decimal {
    ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, w, year)
}

fn plan(element: &str, cost_element: &str, amount: &str) -> Request {
    proj_req(ProjectsRequest::Plan(PlanDoc {
        date: d(2026, 4, 10),
        version: 0,
        lines: vec![PlanLine { element: s(element), fiscal_year: 2026, period: None, cost_element: s(cost_element), amount: dec(amount) }],
    }))
}

fn plan_run(kind: PlanRunKind) -> Request {
    proj_req(ProjectsRequest::PlanRun(PlanRun { project: s("PM7"), date: d(2026, 4, 15), version: 0, fiscal_year: 2026, kind }))
}

/// PROJ-048: activation by usage at 80 %: with a budget of 1,00,000 the postings of 70,000 and
/// 40,000 pass unchecked (usage before each below 80 %); from then on control is active and
/// 1,000 more is refused (1,11,000 > 1,00,000). Never active: 2,00,000 passes.
#[test]
fn projects_048_activation_by_usage_or_never() {
    let mut k = kernel();
    activation(&mut k, Activation::Usage(dec("80")));
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "100000")]));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "70000", "PM7.2"));
    assert!(!system_statuses(&k.config, &k.state, "PM7").contains(&"availability control active"));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "40000", "PM7.2"));
    assert!(system_statuses(&k.config, &k.state, "PM7").contains(&"availability control active"));
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 7), "600500", "1000", "PM7.2")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7"), year: None, budget: dec("100000"), assigned: dec("111000") });

    let mut k = kernel();
    activation(&mut k, Activation::Never);
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "100000")]));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "200000", "PM7.2"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("200000"));
}

/// PROJ-049, PROJ-083: budget 2,00,000 on PM7. A funds reservation of 1,50,000 on manufacturing is
/// a commitment; a component reservation of 60,000 on erection is refused (2,10,000); 40,000 is
/// accepted with the 90 % warning (1,90,000); the funds reservation reduced to 1,00,000 and the
/// component reservation closed leave 1,00,000 committed.
#[test]
fn projects_049_083_reservations_and_funds_reservations() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "200000")]));
    ok(&mut k, &reservation("FR-1", d(2026, 5, 2), "PM7.2", ReservationKind::Funds, "150000"));
    assert_eq!(commitment(&k, "PM7.2", None), dec("150000"));
    let e = projects_refusal(refused(&mut k, &reservation("RS-1", d(2026, 5, 3), "PM7.3", ReservationKind::Component, "60000")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7"), year: None, budget: dec("200000"), assigned: dec("210000") });
    let (_, msgs) = ok_msgs(&mut k, &reservation("RS-1", d(2026, 5, 3), "PM7.3", ReservationKind::Component, "40000"));
    assert!(msgs.iter().any(|m| m.starts_with("PROJ-050 ")), "{msgs:?}");
    assert_eq!(ledger_kernel::projects::commit::open_commitment(&k.config, &k.state, "PM7"), dec("190000"));
    ok(&mut k, &reservation("FR-1", d(2026, 5, 10), "PM7.2", ReservationKind::Funds, "100000"));
    ok(&mut k, &reservation("RS-1", d(2026, 5, 11), "PM7.3", ReservationKind::Component, "0"));
    assert_eq!(ledger_kernel::projects::commit::open_commitment(&k.config, &k.state, "PM7"), dec("100000"));
    assert_eq!(k.state.projects.reservations.get("RS-1").map(|r| r.open), Some(Decimal::ZERO));
}

/// PROJ-084: annual control. Budget 2026: 1,00,000; requisition of 60,000 in January 2027 (year
/// 2026). On 1 Apr 2027 the open commitment moves to 2027 and the unused budget of 1,00,000 is
/// carried forward: a further 50,000 requisition in 2027 is refused (1,10,000), 40,000 passes.
#[test]
fn projects_084_commitment_carry_forward() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.availability.get_mut("AV") {
        p.annual = true;
    }
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", Some(2026), "100000")]));
    ok(&mut k, &requisition("PR-1", d(2027, 1, 15), "PM7.2", "60000"));
    assert_eq!(commitment(&k, "PM7.2", Some(2026)), dec("60000"));
    let cf = |date: Date| proj_req(ProjectsRequest::CarryForward(CommitmentCarryForward { project: s("PM7"), date, from_year: 2026 }));
    assert!(matches!(projects_refusal(refused(&mut k, &cf(d(2027, 3, 31)))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &cf(d(2027, 4, 1)));
    assert_eq!((commitment(&k, "PM7.2", Some(2026)), commitment(&k, "PM7.2", Some(2027))), (Decimal::ZERO, dec("60000")));
    ok(&mut k, &budget(BudgetKind::CarryForward, d(2027, 4, 1), &[("PM7", Some(2026), "100000")]));
    assert_eq!(k.state.projects.budget_of("PM7", Some(2027)), dec("100000"));
    let e = projects_refusal(refused(&mut k, &requisition("PR-2", d(2027, 5, 1), "PM7.3", "50000")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7"), year: Some(2027), budget: dec("100000"), assigned: dec("110000") });
    ok(&mut k, &requisition("PR-2", d(2027, 5, 1), "PM7.3", "40000"));
}

/// PROJ-053: budget 10,00,000; 30,000 actual and a 20,000 requisition: assigned 50,000 from the
/// state and from the documents alone; after the cost is reversed both say 20,000.
#[test]
fn projects_053_reconstruction_of_assigned_values() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "1000000")]));
    let c = ok(&mut k, &cost(d(2026, 5, 5), "600500", "30000", "PM7.2"));
    ok(&mut k, &requisition("PR-1", d(2026, 5, 6), "PM7.3", "20000"));
    let rows = |k: &Kernel| -> Vec<(String, Decimal, Decimal, Decimal)> {
        ledger_kernel::projects::funds::reconstruct(&k.config, &k.state, "PM7")
            .into_iter()
            .map(|r| (r.element, r.budget, r.assigned, r.reconstructed))
            .collect()
    };
    assert_eq!(rows(&k), vec![(s("PM7"), dec("1000000"), dec("50000"), dec("50000"))]);
    ok(&mut k, &reverse(&c.number, d(2026, 5, 7)));
    assert_eq!(rows(&k), vec![(s("PM7"), dec("1000000"), dec("20000"), dec("20000"))]);
}

/// PROJ-054: programme position CAPEX (1,00,00,000) with the plant position below it (50,00,000).
/// The coating line (plant position) gets 40,00,000; a supplement of 15,00,000 is refused
/// (55,00,000 > 50,00,000), 10,00,000 accepted; the site service (CAPEX) is refused 60,00,000
/// (1,10,00,000 > 1,00,00,000) and gets 50,00,000.
#[test]
fn projects_054_programme_positions() {
    let mut k = kernel();
    k.config.projects.programmes.insert(s("CAPEX"), ProgrammePosition { description: s("Capex 2026"), budget: dec("10000000"), parent: None });
    k.config
        .projects
        .programmes
        .insert(s("CAPEX.PLANT"), ProgrammePosition { description: s("Plant"), budget: dec("5000000"), parent: Some(s("CAPEX")) });
    if let Some(p) = k.config.projects.projects.get_mut("CAP") {
        p.data.programme = Some(s("CAPEX.PLANT"));
    }
    if let Some(p) = k.config.projects.projects.get_mut("SRV") {
        p.data.programme = Some(s("CAPEX"));
    }
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 1), &[("CAP", None, "4000000")]));
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Supplement, d(2026, 4, 2), &[("CAP", None, "1500000")])));
    assert_eq!(e, ProjectsRejection::ProgrammeExceeded { position: s("CAPEX.PLANT"), budget: dec("5000000"), total: dec("5500000") });
    ok(&mut k, &budget(BudgetKind::Supplement, d(2026, 4, 2), &[("CAP", None, "1000000")]));
    let e = projects_refusal(refused(&mut k, &budget(BudgetKind::Original, d(2026, 4, 3), &[("SRV", None, "6000000")])));
    assert_eq!(e, ProjectsRejection::ProgrammeExceeded { position: s("CAPEX"), budget: dec("10000000"), total: dec("11000000") });
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 3), &[("SRV", None, "5000000")]));
    assert_eq!((k.state.projects.budget_of("CAP", None), k.state.projects.budget_of("SRV", None)), (dec("5000000"), dec("5000000")));
}

/// PROJ-040: planned material of 5,00,000 on manufacturing (overhead sheet CS1, 10 %): the plan
/// overhead run plans 50,000; again: nothing; 1,00,000 more material: +10,000. The plan
/// settlement passes the 6,60,000 to PM7 (rule 100 %) with the settlement element.
#[test]
fn projects_040_plan_overhead_and_settlement() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.2") {
        m.costing_sheet = Some(s("CS1"));
        m.settlement = vec![ctrlfx::pct(Receiver::Wbs(s("PM7")), "100")];
    }
    ok(&mut k, &plan("PM7.2", "510900", "500000"));
    ok(&mut k, &plan_run(PlanRunKind::Overhead));
    assert_eq!(plan_of(&k.config, &k.state, "PM7.2", 0, Some(2026), None).0, dec("550000"));
    assert!(matches!(projects_refusal(refused(&mut k, &plan_run(PlanRunKind::Overhead))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &plan("PM7.2", "510900", "100000"));
    ok(&mut k, &plan_run(PlanRunKind::Overhead));
    assert_eq!(k.state.projects.plan.get(&(s("PM7.2"), 0, 2026, 0, s("941000"))), Some(&dec("60000")));
    ok(&mut k, &plan_run(PlanRunKind::Settlement));
    assert_eq!(k.state.projects.plan.get(&(s("PM7.2"), 0, 2026, 0, s("993300"))), Some(&dec("-660000")));
    assert_eq!(plan_of(&k.config, &k.state, "PM7.2", 0, Some(2026), None).0, Decimal::ZERO);
    assert_eq!(plan_of(&k.config, &k.state, "PM7", 0, Some(2026), None).0, dec("660000"));
}

/// PROJ-005, PROJ-101: billing plan on PM7 before the contract: 30,00,000 on 30 Jun 2026,
/// 50,00,000 on 31 Dec 2026, 20,00,000 on 31 May 2027 as planned revenue by period; on
/// engineering (not a billing element) it is refused, as is a sales item assigned to it.
#[test]
fn projects_005_101_billing_plan_on_wbs() {
    let mut k = kernel();
    let bp = |element: &str| {
        proj_req(ProjectsRequest::BillingPlan(WbsBillingPlan {
            element: s(element),
            date: d(2026, 4, 10),
            version: 0,
            revenue_element: s("860500"),
            dates: vec![
                BillingPlanDate { date: d(2026, 6, 30), amount: dec("3000000") },
                BillingPlanDate { date: d(2026, 12, 31), amount: dec("5000000") },
                BillingPlanDate { date: d(2027, 5, 31), amount: dec("2000000") },
            ],
        }))
    };
    ok(&mut k, &bp("PM7"));
    assert_eq!(plan_of(&k.config, &k.state, "PM7", 0, Some(2026), None).1, dec("8000000"));
    assert_eq!(plan_of(&k.config, &k.state, "PM7", 0, Some(2027), None).1, dec("2000000"));
    assert_eq!(plan_of(&k.config, &k.state, "PM7", 0, Some(2026), Some((2026, 3))).1, dec("3000000"));
    assert_eq!(projects_refusal(refused(&mut k, &bp("PM7.1"))), ProjectsRejection::NotBillingElement(s("PM7.1")));
    start(&mut k, "PM7", d(2026, 5, 1));
    let it = OrderItem { wbs: Some(s("PM7.1")), ..manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "100000") };
    let e = projects_refusal(refused(&mut k, &sdfx::order_req(so(d(2026, 5, 2), "C-4", vec![it]))));
    assert_eq!(e, ProjectsRejection::NotBillingElement(s("PM7.1")));
}

fn time_sheet(person: &str, hours: &str, element: Option<&str>, network: Option<(&str, &str)>, date: Date) -> Request {
    proj_req(ProjectsRequest::TimeSheet(TimeSheet {
        date,
        person: s(person),
        cost_center: s("CC-PROD"),
        activity_type: s("LAB"),
        hours: dec(hours),
        element: element.map(s),
        network: network.map(|(n, a)| (s(n), s(a))),
    }))
}

/// PROJ-067: Ravi books 8 h on engineering (4,800) and 5 h on design of network N1 (3,000, the
/// activity's confirmation); Meera 2 h on erection (1,200); travel of 2,500 on erection.
#[test]
fn projects_067_time_sheets() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &time_sheet("RAVI", "8", Some("PM7.1"), None, d(2026, 5, 4)));
    ok(&mut k, &time_sheet("RAVI", "5", None, Some(("N1", "A10")), d(2026, 5, 5)));
    ok(&mut k, &time_sheet("MEERA", "2", Some("PM7.3"), None, d(2026, 5, 5)));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "2500", "PM7.3"));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("943000", "7800")]));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.3")), amounts(&[("943000", "1200"), ("600500", "2500")]));
    assert_eq!(k.state.projects.activities.get(&(s("N1"), s("A10"))).map(|a| a.hours), Some(dec("5")));
    let h = ledger_kernel::projects::timesheet::hours_by_person(&k.config, &k.state, "PM7");
    assert_eq!(h.get("RAVI"), Some(&(dec("13"), dec("7800"))));
    assert_eq!(h.get("MEERA"), Some(&(dec("2"), dec("1200"))));
    assert!(matches!(projects_refusal(refused(&mut k, &time_sheet(" ", "1", Some("PM7.1"), None, d(2026, 5, 7)))), ProjectsRejection::Invalid(_)));
}

/// PROJ-073: engineering of MNT-7 works 40 h for the site service at the agreed 1,500 an hour:
/// SRV.1 is charged 60,000 and PM7.1 credited, with the transfer-price element.
#[test]
fn projects_073_transfer_price_between_projects() {
    let mut k = kernel();
    k.config
        .controlling
        .cost_elements
        .insert(s("943500"), CostElement { name: s("Internal engineering at transfer price"), category: ElementCategory::ActivityAllocation });
    start(&mut k, "PM7", d(2026, 5, 1));
    start(&mut k, "SRV", d(2026, 5, 1));
    let tp = |element: &str| {
        proj_req(ProjectsRequest::TransferPrice(TransferPrice {
            date: d(2026, 6, 30),
            sender: s("PM7.1"),
            receiver: s("SRV.1"),
            quantity: dec("40"),
            price: dec("1500"),
            element: s(element),
        }))
    };
    assert!(matches!(projects_refusal(refused(&mut k, &tp("600500"))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &tp("943500"));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("SRV.1")), amounts(&[("943500", "60000")]));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("943500", "-60000")]));
}

/// PROJ-123: May close of the coating line: overhead 10 % on 1,00,000 material (10,000), then
/// the project settlement of 1,10,000 to deferred expenses; run again: nothing to do.
#[test]
fn projects_123_period_end_sequence() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.costing_sheet = Some(s("CS1"));
        m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "510900", "100000", "CAP.1"));
    let docs = periodend::period_end(&mut k, "CAP", d(2026, 5, 1), d(2026, 5, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(docs.len(), 2);
    assert_eq!(docs.get(1).map(by_account), Some(amounts(&[("255700", "110000"), ("736600", "-110000")])));
    assert_eq!(obj_bal(&k, &wbs_obj("CAP.1")), Decimal::ZERO);
    let again = periodend::period_end(&mut k, "CAP", d(2026, 5, 1), d(2026, 5, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(again.is_empty());
}

/// PROJ-127: a supplier invoice of 2,00,000 on manufacturing paid on 10 Jun, a customer invoice
/// of 5,00,000 on PM7 received on 15 Jul: project cash out 2,00,000 in June (period 3), in
/// 5,00,000 in July (period 4).
#[test]
fn projects_127_project_cash() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    let inv =
        ok(&mut k, &ctrlfx::journal(d(2026, 5, 10), vec![ctrlfx::l("600500", "200000").wbs("PM7.2"), ctrlfx::l("220900", "-200000").partner("V-9")]));
    let rev =
        ok(&mut k, &ctrlfx::journal(d(2026, 5, 20), vec![ctrlfx::l("180300", "500000").partner("C-4"), ctrlfx::l("860500", "-500000").wbs("PM7")]));
    let no = |doc: &Document, acc: &str| doc.lines.iter().find(|l| l.account == acc).map(|l| l.no).unwrap_or_else(|| panic!("no {acc}"));
    let it = ItemRef { document: inv.number.clone(), line: no(&inv, "220900") };
    ok(&mut k, &matfx::pay(d(2026, 6, 10), "V-9", vec![it], "200000", ClearingMode::Full));
    let it = ItemRef { document: rev.number.clone(), line: no(&rev, "180300") };
    ok(
        &mut k,
        &Request::Clearing(Clearing {
            date: d(2026, 7, 15),
            doc_type: s("PY"),
            currency: s("INR"),
            account: s("180300"),
            partner: Some(s("C-4")),
            items: vec![it],
            bank: Some((s("111400"), dec("500000"))),
            mode: ClearingMode::Full,
            user_group: None,
            reason: None,
            text: String::new(),
            reference: None,
            assignment: None,
            discount_override: vec![],
            payment_run: false,
        }),
    );
    let rows: Vec<_> =
        periodend::project_cash(&k.config, &k.state, "PM7").into_iter().map(|r| (r.fiscal_year, r.period, r.incoming, r.outgoing)).collect();
    assert_eq!(rows, vec![(2026, 3, Decimal::ZERO, dec("200000")), (2026, 4, dec("500000"), Decimal::ZERO)]);
}

/// PROJ-130: the coating line was to finish by 31 Mar 2027 and is now expected by 31 Mar 2028;
/// 1,00,00,000 spent against a budget of 90,00,000. At 30 Jun 2027 it is overdue and over budget,
/// its CWIP of 1,00,00,000 to be completed in less than a year; at 1 Mar 2027 only over budget (one to two years to go);
/// technically complete: not listed.
#[test]
fn projects_130_completion_schedule() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.projects.get_mut("CAP") {
        p.data.planned_finish = Some(d(2027, 3, 31));
        p.data.expected_finish = Some(d(2028, 3, 31));
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 4, 1), "600500", "10000000", "CAP.1"));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("CAP", None, "9000000")]));
    let row = |overdue: bool, bucket: usize| {
        let mut r = CompletionRow { project: s("CAP"), overdue, over_budget: true, cwip: dec("10000000"), ..CompletionRow::default() };
        if let Some(b) = r.buckets.get_mut(bucket) {
            *b = dec("10000000");
        }
        r
    };
    assert_eq!(periodend::completion_schedule(&k.config, &k.state, d(2027, 6, 30)), vec![row(true, 0)]);
    // 396 days to the expected finish: one to two years.
    assert_eq!(periodend::completion_schedule(&k.config, &k.state, d(2027, 3, 1)), vec![row(false, 1)]);
    ok(&mut k, &status(wbs_obj("CAP"), d(2027, 3, 31), StatusAction::TechnicallyComplete));
    assert!(periodend::completion_schedule(&k.config, &k.state, d(2027, 7, 31)).is_empty());
}
