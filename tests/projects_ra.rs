//! Project result valuation on projects (the project system spec section J): the contract MNT-7 (customer C-4,
//! contract price 1,00,00,000, plan cost 80,00,000) is the project-result-valuation element and
//! summarises its lower elements; methods, valuation basis, uninstalled materials, variable
//! consideration, onerous contract, reserves, work in process, down payments and the cut-off.
//! Amounts in INR, April-March year (May = period 2).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn key(method: RaMethod, revenue: &str, cost: &str) -> ResultsAnalysisKey {
    ResultsAnalysisKey {
        method,
        planned_revenue: dec(revenue),
        planned_cost: dec(cost),
        accounts: ctrlfx::ra_accounts(),
        capitalisation: BTreeMap::new(),
        capitalise_optional: false,
        reserves: vec![],
        down_payment_accounts: [s("230530")].into_iter().collect(),
    }
}

fn set_key(k: &mut Kernel, w: &str, key: ResultsAnalysisKey) {
    if let Some(m) = k.config.controlling.projects.get_mut(w) {
        m.results_analysis = Some(key);
    }
}

fn options<'a>(k: &'a mut Kernel, w: &str) -> &'a mut RaOptions {
    k.config.projects.results_analysis.entry(s(w)).or_default()
}

fn ra(w: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::ResultsAnalysis(RaRun { wbs: s(w), date }))
}

/// Customer invoice of the contract (journal: Dr bank, Cr revenue on the billing element).
fn bill(k: &mut Kernel, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &ctrlfx::journal(date, vec![ctrlfx::l("111400", amount), ctrlfx::l("860500", &neg).wbs("PM7")]));
}

/// MNT-7 with a cost-based key, released, with 10,00,000 on engineering and 30,00,000 on
/// manufacturing in May.
fn contract(method: RaMethod, revenue: &str, cost_plan: &str) -> Kernel {
    let mut k = kernel();
    set_key(&mut k, "PM7", key(method, revenue, cost_plan));
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "1000000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "3000000", "PM7.2"));
    k
}

/// PROJ-086, PROJ-090, PROJ-096: the contract summarises engineering and manufacturing (40,00,000
/// of 80,00,000: 50 %, revenue 50,00,000); erection has a key of its own and is left out.
/// Billed 30,00,000: revenue in excess of billings 20,00,000. In June another 40,00,000 is
/// billed: billings exceed revenue by 20,00,000, and the delta to May is posted: contract asset
/// -20,00,000, contract liability -20,00,000, revenue adjustment +40,00,000. Lower elements are
/// no project-result-valuation objects: the position (and any loss) is the contract's.
#[test]
fn projects_086_090_096_results_analysis_on_the_contract() {
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    set_key(&mut k, "PM7.3", key(RaMethod::WipActualCost, "0", "500000"));
    ok(&mut k, &cost(d(2026, 5, 7), "600500", "500000", "PM7.3"));
    bill(&mut k, "3000000", d(2026, 5, 20));
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.cost, v.billed, v.poc, v.revenue), (dec("4000000"), dec("3000000"), dec("0.5"), dec("5000000")));
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "2000000"), ("861500", "-2000000")]));
    // Erection: its own object, work in process at cost.
    let wip = ok(&mut k, &ra("PM7.3", d(2026, 5, 31)));
    assert_eq!(by_account(&wip), amounts(&[("843900", "500000"), ("978400", "-500000")]));
    // A lower element without a key is not a project-result-valuation object.
    assert_eq!(
        controlling_refusal(refused(&mut k, &ra("PM7.1", d(2026, 5, 31)))),
        ControllingRejection::NotConfigured("project-result-valuation key")
    );
    bill(&mut k, "4000000", d(2026, 6, 10));
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-2000000"), ("843000", "-2000000"), ("861500", "4000000")]));
    assert_eq!((bal(&k, "842700"), bal(&k, "843000"), bal(&k, "495400")), (Decimal::ZERO, dec("-2000000"), Decimal::ZERO));
}

/// PROJ-093, PROJ-094: May: 50 % of 1,00,00,000 = 50,00,000 recognised (nothing billed).
/// June: liquidated damages of 5,00,000 for late delivery reduce the price to 95,00,000:
/// revenue 47,50,000, catch-up -2,50,000 in June. July: the estimate of cost rises to
/// 1,00,00,000: 40 % of 95,00,000 = 38,00,000, catch-up -9,50,000; the contract is now
/// onerous (loss 5,00,000): reserve for the 60 % still to come, 3,00,000.
#[test]
fn projects_093_094_change_of_estimate_and_variable_consideration() {
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "5000000"), ("861500", "-5000000")]));
    let change = |amount: &str, reason: &str| {
        proj_req(ProjectsRequest::PriceChange(ContractPriceChange {
            element: s("PM7"),
            date: d(2026, 6, 15),
            amount: dec(amount),
            reason: s(reason),
        }))
    };
    assert_eq!(projects_refusal(refused(&mut k, &change("-500000", " "))), ProjectsRejection::Invalid("a price change needs an amount and a reason"));
    let ld = ok(&mut k, &change("-500000", "liquidated damages: 5 weeks late"));
    assert!(ld.lines.is_empty());
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-250000"), ("861500", "250000")]));
    // The May values are unchanged by the June price change (cumulative to the period).
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(v.revenue, dec("5000000"));
    if let Some(m) = k.config.controlling.projects.get_mut("PM7").and_then(|w| w.results_analysis.as_mut()) {
        m.planned_cost = dec("10000000");
    }
    let july = ok(&mut k, &ra("PM7", d(2026, 7, 31)));
    assert_eq!(by_account(&july), amounts(&[("842700", "-950000"), ("861500", "950000"), ("495400", "-300000"), ("772400", "300000")]));
    assert_eq!(bal(&k, "842700"), dec("3800000"));
    let result = -(bal(&k, "860500") + bal(&k, "861500")) - bal(&k, "600500") - bal(&k, "772400");
    assert_eq!(result, dec("-500000"));
}

/// PROJ-095: price 1,00,00,000, estimated cost 1,10,00,000: the whole loss of 10,00,000 is
/// recognised when known. Cost 40,00,000 = 4/11 complete: revenue 36,36,363.64, reserve
/// (7/11 x 10,00,000) 6,36,363.64; result -10,00,000. When the rest of the cost is incurred
/// the reserve is used up: revenue +63,63,636.36, reserve released 6,36,363.64.
#[test]
fn projects_095_onerous_contract_reserve() {
    let mut k = contract(RaMethod::Poc, "10000000", "11000000");
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "3636363.64"), ("861500", "-3636363.64"), ("495400", "-636363.64"), ("772400", "636363.64")]));
    let result = |k: &Kernel| -(bal(k, "860500") + bal(k, "861500")) - bal(k, "600500") - bal(k, "772400");
    assert_eq!(result(&k), dec("-1000000"));
    ok(&mut k, &cost(d(2026, 6, 5), "600500", "7000000", "PM7.2"));
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "6363636.36"), ("861500", "-6363636.36"), ("495400", "636363.64"), ("772400", "-636363.64")]));
    assert_eq!(result(&k), dec("-1000000"));
    assert_eq!(bal(&k, "495400"), Decimal::ZERO);
}

/// PROJ-097, PROJ-098: MNT-7 recognised at a point in time: work in process at actual cost
/// (selling costs prohibited). May: cost 20,00,000 + selling 1,00,000: WIP 20,00,000. June:
/// billed 50,00,000, cost of sales 80 % = 40,00,000 > cost 21,00,000: WIP cancelled, reserve
/// for unrealised costs 19,00,000, warranty 1 % = 50,000. Technical completion cancels all.
#[test]
fn projects_097_098_work_in_process_and_reserves() {
    let mut k = kernel();
    let mut key = key(RaMethod::WipActualCost, "10000000", "8000000");
    key.capitalisation.insert(s("606010"), Capitalisation::Prohibited);
    key.reserves.push(RaReserve { name: s("WARRANTY"), percent: dec("1"), expense: s("777200"), provision: s("498100") });
    set_key(&mut k, "PM7", key);
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "2000000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "606010", "100000", "PM7.2"));
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("843900", "2000000"), ("978400", "-2000000")]));
    bill(&mut k, "5000000", d(2026, 6, 10));
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(
        by_account(&june),
        amounts(&[
            ("843900", "-2000000"),
            ("978400", "2000000"),
            ("497200", "-1900000"),
            ("774800", "1900000"),
            ("498100", "-50000"),
            ("777200", "50000")
        ])
    );
    ok(&mut k, &status(wbs_obj("PM7"), d(2026, 7, 1), StatusAction::TechnicallyComplete));
    ok(&mut k, &ra("PM7", d(2026, 7, 31)));
    for a in ["843900", "497200", "498100"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
}

/// PROJ-068, PROJ-087, PROJ-088, PROJ-092: the same contract under each method.
#[test]
fn projects_068_087_088_092_methods_basis_and_uninstalled_materials() {
    // Completed contract: cost 40,00,000 to WIP, billing 45,00,000 deferred.
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    options(&mut k, "PM7").method = Some(ProjectRaMethod::CompletedContract);
    bill(&mut k, "4500000", d(2026, 5, 20));
    let cc = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&cc), amounts(&[("843900", "4000000"), ("978400", "-4000000"), ("843000", "-4500000"), ("861500", "4500000")]));

    // Progress-based: 30 % entered (output measure): revenue 30,00,000 whatever the cost.
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    options(&mut k, "PM7").method = Some(ProjectRaMethod::Progress);
    let progress = |w: &str, p: &str| proj_req(ProjectsRequest::Progress(ProgressEntry { element: s(w), date: d(2026, 5, 31), percent: dec(p) }));
    assert_eq!(projects_refusal(refused(&mut k, &progress("PM7", "101"))), ProjectsRejection::Invalid("progress outside 0-100 %"));
    ok(&mut k, &progress("PM7", "30"));
    let pr = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&pr), amounts(&[("842700", "3000000"), ("861500", "-3000000")]));

    // Estimate at completion: cost 40,00,000 plus 60,00,000 still to come = 1,00,00,000:
    // 40 % complete, revenue 40,00,000 (on the plan basis it would be 50 %).
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    options(&mut k, "PM7").basis = RaBasis::EstimateAtCompletion;
    ok(&mut k, &proj_req(ProjectsRequest::CostToComplete(CostToComplete { element: s("PM7"), date: d(2026, 5, 31), amount: dec("6000000") })));
    let eac = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&eac), amounts(&[("842700", "4000000"), ("861500", "-4000000")]));

    // Uninstalled materials of 20,00,000 (plan): measured plan 60,00,000. Cost 30,00,000 of
    // work plus 20,00,000 of delivered, uninstalled material: 50 % of 80,00,000 + 20,00,000
    // at cost = 60,00,000 (62.5 % = 62,50,000 without the option).
    let mut k = kernel();
    set_key(&mut k, "PM7", key(RaMethod::Poc, "10000000", "8000000"));
    let o = options(&mut k, "PM7");
    o.uninstalled.insert(s("510900"));
    o.planned_uninstalled = dec("2000000");
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3000000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "510900", "2000000", "PM7.2"));
    let un = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&un), amounts(&[("842700", "6000000"), ("861500", "-6000000")]));
}

/// PROJ-091: cost 40,00,000 (revenue 50,00,000), billed 30,00,000, advance 15,00,000 received
/// on the contract: contract asset 20,00,000 shown net of the advance: 5,00,000. An advance
/// above the contract asset stays a liability (down-payment surplus).
#[test]
fn projects_091_down_payments_in_results_analysis() {
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    bill(&mut k, "3000000", d(2026, 5, 20));
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 25), vec![ctrlfx::l("111400", "1500000"), ctrlfx::l("230530", "-1500000").wbs("PM7")]));
    let may = ok(&mut k, &ra("PM7", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "500000"), ("861500", "-2000000"), ("231010", "1500000")]));
    ok(&mut k, &ctrlfx::journal(d(2026, 6, 25), vec![ctrlfx::l("111400", "1000000"), ctrlfx::l("230530", "-1000000").wbs("PM7")]));
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-500000"), ("231010", "500000")]));
    assert_eq!((bal(&k, "842700"), bal(&k, "230530") + bal(&k, "231010")), (Decimal::ZERO, dec("-500000")));
}

/// PROJ-099: periods up to the cut-off (May) are frozen; June is calculated; the June run is
/// reversed and run again; the final run at technical completion cancels everything.
#[test]
fn projects_099_cut_off_reversal_and_final_run() {
    let mut k = contract(RaMethod::Poc, "10000000", "8000000");
    options(&mut k, "PM7").cutoff = Some((2026, 2));
    assert_eq!(
        projects_refusal(refused(&mut k, &ra("PM7", d(2026, 5, 31)))),
        ProjectsRejection::Invalid("project result valuation is frozen up to the cut-off period")
    );
    let june = ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "5000000"), ("861500", "-5000000")]));
    ok(&mut k, &reverse(&june.number, d(2026, 6, 30)));
    assert_eq!(bal(&k, "842700"), Decimal::ZERO);
    ok(&mut k, &ra("PM7", d(2026, 6, 30)));
    ok(&mut k, &status(wbs_obj("PM7"), d(2026, 7, 1), StatusAction::TechnicallyComplete));
    let fin = ok(&mut k, &ra("PM7", d(2026, 7, 31)));
    assert_eq!(by_account(&fin), amounts(&[("842700", "-5000000"), ("861500", "5000000")]));
}
