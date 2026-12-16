//! Resource-related billing runs (the project system spec section L): postponed costs, simulation
//! and periodic runs on the site-service project SRV (labour at cost + 20 %, expenses at
//! cost). Amounts in INR.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn run(date: Date, postpone: &[&str]) -> ResourceBilling {
    ResourceBilling {
        date,
        element: s("SRV"),
        profile: s("RRB"),
        sold_to: s("C-4"),
        upto: date,
        reject: Default::default(),
        postpone: postpone.iter().map(|x| s(x)).collect(),
    }
}

fn labour(k: &mut Kernel, hours: &str, date: Date) {
    ok(
        k,
        &ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date,
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: wbs_obj("SRV.1"),
            quantity: dec(hours),
        })),
    );
}

/// PROJ-108, PROJ-111: May: labour 10 h (6,000) and expenses 30,000; expenses are postponed:
/// the simulation shows labour at 7,200 only and posts nothing; the run bills it. June:
/// labour 5 h (3,000) more: the periodic run bills the new labour (3,600) and the postponed
/// expenses (30,000); nothing is billed twice.
#[test]
fn projects_108_111_postponed_simulation_and_periodic_runs() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 5, 1));
    labour(&mut k, "10", d(2026, 5, 5));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "30000", "SRV.1"));
    let may = run(d(2026, 5, 31), &["600500"]);
    let sim = rrb::simulate(&k.config, &k.state, &may).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(sim, vec![(s("SV-1"), dec("7200"))]);
    ok(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(may))));
    assert_eq!(rrb::open(&k.config, &k.state, "SRV", "943000", d(2026, 5, 31)), Decimal::ZERO);
    assert_eq!(rrb::open(&k.config, &k.state, "SRV", "600500", d(2026, 5, 31)), dec("30000"));
    labour(&mut k, "5", d(2026, 6, 5));
    let june = run(d(2026, 6, 30), &[]);
    assert_eq!(
        rrb::simulate(&k.config, &k.state, &june).unwrap_or_else(|e| panic!("{e:?}")),
        vec![(s("SV-1"), dec("3600")), (s("SV-1"), dec("30000"))]
    );
    ok(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(june))));
    let july = run(d(2026, 7, 31), &[]);
    assert_eq!(
        projects_refusal(refused(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(july))))),
        ProjectsRejection::NothingToBill(s("SRV"))
    );
}

/// Issue 82: no negative billing item. April: labour 10 h (6,000) on 943000; May: expenses
/// 1,00,000 on 600500. The May run (labour postponed) bills the expenses at cost (1,00,000).
/// A run up to 30 April finds nothing open on 600500 (0 posted up to then, 1,00,000 billed:
/// open -1,00,000) and bills only the labour at cost + 20 % = 7,200; the billed expenses stay
/// 1,00,000.
#[test]
fn issue_82_negative_open_cost_not_billed() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 4, 1));
    labour(&mut k, "10", d(2026, 4, 20));
    ok(&mut k, &cost(d(2026, 5, 15), "600500", "100000", "SRV.1"));
    let may = run(d(2026, 5, 31), &["943000"]);
    assert_eq!(rrb::simulate(&k.config, &k.state, &may).unwrap_or_else(|e| panic!("{e:?}")), vec![(s("SV-1"), dec("100000"))]);
    ok(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(may))));
    assert_eq!(rrb::open(&k.config, &k.state, "SRV", "600500", d(2026, 4, 30)), dec("-100000"));
    let april = ResourceBilling { upto: d(2026, 4, 30), ..run(d(2026, 6, 1), &[]) };
    assert_eq!(rrb::simulate(&k.config, &k.state, &april).unwrap_or_else(|e| panic!("{e:?}")), vec![(s("SV-1"), dec("7200"))]);
    ok(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(april))));
    assert_eq!(k.state.projects.rrb.get(&(s("SRV"), s("600500"), RrbState::Billed)).copied(), Some(dec("100000")));
    assert_eq!(k.state.projects.rrb.get(&(s("SRV"), s("943000"), RrbState::Billed)).copied(), Some(dec("6000")));
}

/// Issue 83: a source listed in two rules belongs to the first. Rule A {600500} at cost,
/// rule B {600500, 943000} at cost + 10 %. Open: expenses 1,00,000, labour 10 h = 6,000.
/// A bills 1,00,000; B bills the labour only: 6,000 x 1.10 = 6,600. Total 1,06,600.
#[test]
fn issue_83_source_in_two_rules_billed_once() {
    let mut c = cfg();
    if let Some(p) = c.projects.rrb_profiles.get_mut("RRB") {
        p.rules = vec![
            RrbRule { sources: [s("600500")].into_iter().collect(), material: s("SV-1"), markup_percent: Decimal::ZERO },
            RrbRule { sources: [s("600500"), s("943000")].into_iter().collect(), material: s("SV-1"), markup_percent: dec("10") },
        ];
    }
    let mut k = Kernel::new(c);
    start(&mut k, "SRV", d(2026, 5, 1));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "100000", "SRV.1"));
    labour(&mut k, "10", d(2026, 5, 7));
    let may = run(d(2026, 5, 31), &[]);
    assert_eq!(
        rrb::simulate(&k.config, &k.state, &may).unwrap_or_else(|e| panic!("{e:?}")),
        vec![(s("SV-1"), dec("100000")), (s("SV-1"), dec("6600"))]
    );
    ok(&mut k, &proj_req(ProjectsRequest::ResourceBilling(Box::new(may))));
    assert_eq!(rrb::open(&k.config, &k.state, "SRV", "600500", d(2026, 5, 31)), Decimal::ZERO);
    assert_eq!(rrb::open(&k.config, &k.state, "SRV", "943000", d(2026, 5, 31)), Decimal::ZERO);
}
