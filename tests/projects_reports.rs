//! Project-result-valuation remainder (the project system spec section J, project system part 5): profit and
//! loss realisation options and revenue-based project result valuation of resource-related contracts
//! (project cash, PROJ-127, and the completion schedule, PROJ-130, are tested in `projects_budget`).
//! Amounts in INR; April-March year (May = period 2).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn key(revenue: &str, cost: &str) -> ResultsAnalysisKey {
    ResultsAnalysisKey {
        method: RaMethod::Poc,
        planned_revenue: dec(revenue),
        planned_cost: dec(cost),
        accounts: ctrlfx::ra_accounts(),
        down_payment_accounts: [s("230530")].into_iter().collect(),
        ..ResultsAnalysisKey::default()
    }
}

fn set_key(k: &mut Kernel, w: &str, key: ResultsAnalysisKey) {
    if let Some(m) = k.config.controlling.projects.get_mut(w) {
        m.results_analysis = Some(key);
    }
}

fn ra(w: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::ResultsAnalysis(RaRun { wbs: s(w), date }))
}

/// MNT-7 with a cost-based key and options, released, 40,00,000 cost in May.
fn contract(revenue: &str, cost_plan: &str, opt: RaOptions) -> Kernel {
    let mut k = kernel();
    set_key(&mut k, "PM7", key(revenue, cost_plan));
    k.config.projects.results_analysis.insert(s("PM7"), opt);
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "1000000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "3000000", "PM7.2"));
    k
}

/// PROJ-089: progress 50 % (40,00,000 of 80,00,000).
/// - Profit realisation by cost recovery: revenue only up to the cost, 40,00,000 (not
///   50,00,000): Dr contract asset / Cr revenue adjustment 40,00,000.
/// - Onerous contract (revenue 70,00,000, cost 80,00,000; revenue 35,00,000): the loss still
///   to come, 50 % x 10,00,000 = 5,00,000, is provided at once by default; never with loss
///   realisation "never"; with "with actual revenue" only after 10,00,000 is billed in June:
///   June delta contract asset -10,00,000, reserve 5,00,000.
#[test]
fn projects_089_profit_and_loss_realisation_options() {
    let mut k = contract("10000000", "8000000", RaOptions { profit: ProfitRealisation::CostRecovery, ..RaOptions::default() });
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "4000000"), ("861500", "-4000000")]));

    let mut k = contract("7000000", "8000000", RaOptions::default());
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "3500000"), ("861500", "-3500000"), ("495400", "-500000"), ("772400", "500000")]));

    let mut k = contract("7000000", "8000000", RaOptions { loss: LossRealisation::Never, ..RaOptions::default() });
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "3500000"), ("861500", "-3500000")]));

    let mut k = contract("7000000", "8000000", RaOptions { loss: LossRealisation::WithActualRevenue, ..RaOptions::default() });
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "3500000"), ("861500", "-3500000")]));
    ok(&mut k, &ctrlfx::journal(d(2026, 6, 10), vec![ctrlfx::l("111400", "1000000"), ctrlfx::l("860500", "-1000000").wbs("PM7")]));
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-1000000"), ("861500", "1000000"), ("495400", "-500000"), ("772400", "500000")]));
}

/// PROJ-112: the site service is billed by resources. At the end of May labour of 6,000 (+20 %
/// = 7,200) and expenses of 30,000 (at cost) are not yet billed: revenue 37,200, all a
/// contract asset (right to invoice). In June they are billed (revenue 37,200 on SRV): the
/// contract asset is released.
#[test]
fn projects_112_revenue_based_results_analysis_for_resource_related_contracts() {
    let mut k = kernel();
    set_key(&mut k, "SRV", key("0", "0"));
    k.config
        .projects
        .results_analysis
        .insert(s("SRV"), RaOptions { method: Some(ProjectRaMethod::ResourceRelated), rrb_profile: Some(s("RRB")), ..RaOptions::default() });
    start(&mut k, "SRV", d(2026, 5, 1));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 5),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: wbs_obj("SRV.1"),
            quantity: dec("10"),
        })),
    );
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "30000", "SRV.1"));
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "SRV", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.billed, v.revenue), (Decimal::ZERO, dec("37200")));
    let may = ok(&mut k, &ra("SRV", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "37200"), ("861500", "-37200")]));
    let req = ok(
        &mut k,
        &proj_req(ProjectsRequest::ResourceBilling(Box::new(ResourceBilling {
            date: d(2026, 6, 1),
            element: s("SRV"),
            profile: s("RRB"),
            sold_to: s("C-4"),
            upto: d(2026, 6, 1),
            reject: Default::default(),
            postpone: Default::default(),
        }))),
    );
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 1), vec![Source::Order(req.number.clone())])));
    assert_eq!(by_account(&inv).get("865000").copied(), Some(dec("-37200")));
    let june = ok(&mut k, &ra("SRV", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-37200"), ("861500", "37200")]));
    // Without a profile the method cannot price the costs.
    if let Some(o) = k.config.projects.results_analysis.get_mut("SRV") {
        o.rrb_profile = None;
    }
    assert!(matches!(refused(&mut k, &ra("SRV", d(2026, 7, 31))), Rejection::Controlling(ControllingRejection::NotConfigured(_))));
}
