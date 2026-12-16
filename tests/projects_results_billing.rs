//! Project result valuation, billing and settlement on projects (the project system spec PROJ-068, PROJ-087,
//! PROJ-088, PROJ-100, PROJ-103, PROJ-113, PROJ-116, PROJ-122, PROJ-131, PROJ-133, PROJ-134): the revenue-based
//! methods, quantity-based progress, valuation bases, special costs and direct revenues,
//! activity progress weighted into the elements, cost of sales and down payments on the billing
//! element, settlement to the sales item's segment, to material and across companies,
//! project-result-valuation values to profitability and the timing of the remaining obligation.
//!
//! The contract PM7 (customer C-4): price 83,00,000. Company currency INR, group currency USD at
//! 83 (every amount here is a multiple of 83: INR 83,000 = USD 1,000); April-March year (May =
//! period 2).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn key(revenue: &str, cost: &str) -> ResultsAnalysisKey {
    ResultsAnalysisKey {
        method: RaMethod::Poc,
        planned_revenue: dec(revenue),
        planned_cost: dec(cost),
        accounts: ctrlfx::ra_accounts(),
        capitalisation: BTreeMap::new(),
        capitalise_optional: false,
        reserves: vec![],
        down_payment_accounts: [s("230530")].into_iter().collect(),
    }
}

/// PM7 with a project-result-valuation key and project options, released in April.
fn contract(revenue: &str, cost: &str, opt: RaOptions) -> Kernel {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.results_analysis = Some(key(revenue, cost));
    }
    k.config.projects.results_analysis.insert(s("PM7"), opt);
    start(&mut k, "PM7", d(2026, 4, 1));
    k
}

fn ra(date: Date) -> Request {
    ctrl_req(ControllingRequest::ResultsAnalysis(RaRun { wbs: s("PM7"), date }))
}

/// Customer invoice on the contract: Dr bank / Cr revenue `account` on PM7.
fn bill_on(k: &mut Kernel, account: &str, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &ctrlfx::journal(date, vec![ctrlfx::l("111400", amount), ctrlfx::l(account, &neg).wbs("PM7")]));
}

/// Company and group amount per account (summed).
fn both(doc: &Document) -> BTreeMap<String, (Decimal, Decimal)> {
    let mut m: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for l in &doc.lines {
        let e = m.entry(l.account.clone()).or_default();
        e.0 += l.local;
        e.1 += l.group;
    }
    m.retain(|_, v| !v.0.is_zero() || !v.1.is_zero());
    m
}

fn amts(rows: &[(&str, &str, &str)]) -> BTreeMap<String, (Decimal, Decimal)> {
    rows.iter().map(|(a, l, g)| (s(a), (dec(l), dec(g)))).collect()
}

fn obj_name(o: &Obj) -> String {
    match o {
        Obj::CostCenter(c) => format!("CC {c}"),
        Obj::Order(x) => format!("order {x}"),
        Obj::Wbs(w) => format!("WBS {w}"),
        Obj::Market(m) => format!("segment {}", m.values().cloned().collect::<Vec<_>>().join("/")),
    }
}

/// Cost-module entries: (object, element, company, group, statistical).
type Entry = (String, String, Decimal, Decimal, bool);

fn entries(doc: &Document) -> Vec<Entry> {
    let mut v: Vec<Entry> = doc
        .controlling
        .as_deref()
        .map(|r| r.entries.iter().map(|e| (obj_name(&e.object), e.element.clone(), e.local, e.group, e.statistical)).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn ent(o: &str, el: &str, l: &str, g: &str, stat: bool) -> Entry {
    (s(o), s(el), dec(l), dec(g), stat)
}

/// A ledger line: (account, project element, cost centre, company, group).
type Wline = (String, Option<String>, Option<String>, Decimal, Decimal);

fn wlines(doc: &Document) -> Vec<Wline> {
    let mut v: Vec<Wline> = doc
        .lines
        .iter()
        .map(|l| (l.account.clone(), l.controlling.as_ref().and_then(|c| c.wbs.clone()), l.cost_center.clone(), l.local, l.group))
        .collect();
    v.sort();
    v
}

fn wl(a: &str, w: Option<&str>, cc: Option<&str>, l: &str, g: &str) -> Wline {
    (s(a), w.map(s), cc.map(s), dec(l), dec(g))
}

/// PROJ-087, revenue-based methods. Price 83,00,000, plan cost 91,30,000 (onerous: loss
/// 8,30,000). Cost 24,90,000, billed 41,50,000 (50 %).
/// - Revenue-based (cost of sales = billed x plan cost / plan revenue = 45,65,000): reserve
///   for unrealised costs 45,65,000 - 24,90,000 = 20,75,000 (USD 25,000); no loss reserve.
/// - Revenue-based percentage of completion: 50 % of plan cost = 45,65,000, the same reserve,
///   and the loss still to come, 50 % x 8,30,000 = 4,15,000 (USD 5,000).
/// - Not onerous (plan cost 66,40,000) with cost 41,50,000: cost of sales 33,20,000, the cost
///   beyond it is work in process: 8,30,000 (USD 10,000).
#[test]
fn projects_087_revenue_based_and_revenue_based_percentage_of_completion() {
    let run = |method: ProjectRaMethod, plan_cost: &str, cost_amount: &str| {
        let mut k = contract("8300000", plan_cost, RaOptions { method: Some(method), ..RaOptions::default() });
        ok(&mut k, &cost(d(2026, 5, 5), "600500", cost_amount, "PM7.1"));
        bill_on(&mut k, "860500", "4150000", d(2026, 5, 20));
        let doc = ok(&mut k, &ra(d(2026, 5, 31)));
        (k, doc)
    };
    let (_, rb) = run(ProjectRaMethod::RevenueBased, "9130000", "2490000");
    assert_eq!(both(&rb), amts(&[("497200", "-2075000", "-25000"), ("774800", "2075000", "25000")]));
    let (k, rp) = run(ProjectRaMethod::RevenuePoc, "9130000", "2490000");
    assert_eq!(
        both(&rp),
        amts(&[("495400", "-415000", "-5000"), ("497200", "-2075000", "-25000"), ("772400", "415000", "5000"), ("774800", "2075000", "25000")])
    );
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.poc, v.revenue), (dec("0.5"), dec("4150000")));
    let (_, wip) = run(ProjectRaMethod::RevenuePoc, "6640000", "4150000");
    assert_eq!(both(&wip), amts(&[("843900", "830000", "10000"), ("978400", "-830000", "-10000")]));
}

/// PROJ-087, quantity-based: progress is the hours confirmed on labour (943000) over the 1,000
/// hours planned. 250 hours at 600 (1,50,000) on engineering: 25 % complete, revenue 25 % of
/// 83,00,000 = 20,75,000 (USD 25,000) as contract asset (cost-based it would be 1,50,000 /
/// 66,40,000 = 2.26 %).
#[test]
fn projects_087_quantity_based_progress() {
    let opt = RaOptions {
        method: Some(ProjectRaMethod::Quantity),
        quantity_elements: [s("943000")].into_iter().collect(),
        planned_quantity: dec("1000"),
        ..RaOptions::default()
    };
    let mut k = contract("8300000", "6640000", opt);
    let ts = TimeSheet {
        date: d(2026, 6, 10),
        person: s("E-17"),
        cost_center: s("CC-PROD"),
        activity_type: s("LAB"),
        hours: dec("250"),
        element: Some(s("PM7.1")),
        network: None,
    };
    ok(&mut k, &proj_req(ProjectsRequest::TimeSheet(ts)));
    let doc = ok(&mut k, &ra(d(2026, 6, 30)));
    assert_eq!(both(&doc), amts(&[("842700", "2075000", "25000"), ("861500", "-2075000", "-25000")]));
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 3)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.cost, v.poc), (dec("150000"), dec("0.25")));
    if let Some(o) = k.config.projects.results_analysis.get_mut("PM7") {
        o.planned_quantity = Decimal::ZERO;
    }
    assert!(matches!(controlling_refusal(refused(&mut k, &ra(d(2026, 7, 31)))), ControllingRejection::Invalid(_)));
}

/// PROJ-088, valuation bases. Price 83,00,000, plan cost 66,40,000.
/// - Greater of plan and actual: cost 33,20,000 (50 %), billed 91,30,000 (above the price):
///   on the plan basis revenue is 41,50,000, billings exceed it by 49,80,000 (USD 60,000); with
///   the greater of plan and actual the price counts as 91,30,000: revenue 45,65,000, excess
///   45,65,000 (USD 55,000).
/// - Actual only: cost 33,20,000, billed 41,50,000: plan = actual, 100 % complete, revenue =
///   billed: nothing to post.
/// - Plan from the plan version: the key carries no plan; cost plan 66,40,000 on PM7.2 and the
///   billing plan of 83,00,000 on PM7: cost 33,20,000 gives revenue 41,50,000 (USD 50,000).
#[test]
fn projects_088_valuation_bases() {
    let greater = |basis: RaBasis| {
        let mut k = contract("8300000", "6640000", RaOptions { basis, ..RaOptions::default() });
        ok(&mut k, &cost(d(2026, 5, 5), "600500", "3320000", "PM7.1"));
        bill_on(&mut k, "860500", "9130000", d(2026, 5, 20));
        ok(&mut k, &ra(d(2026, 5, 31)))
    };
    assert_eq!(both(&greater(RaBasis::Plan)), amts(&[("843000", "-4980000", "-60000"), ("861500", "4980000", "60000")]));
    assert_eq!(both(&greater(RaBasis::GreaterOfPlanAndActual)), amts(&[("843000", "-4565000", "-55000"), ("861500", "4565000", "55000")]));

    let mut k = contract("8300000", "6640000", RaOptions { basis: RaBasis::Actual, ..RaOptions::default() });
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3320000", "PM7.1"));
    bill_on(&mut k, "860500", "4150000", d(2026, 5, 20));
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.poc, v.revenue, v.targets.len()), (Decimal::ONE, dec("4150000"), 0));
    assert_eq!(controlling_refusal(refused(&mut k, &ra(d(2026, 5, 31)))), ControllingRejection::NothingToPost);

    let mut k = contract("0", "0", RaOptions { plan_version: Some(0), ..RaOptions::default() });
    let line = PlanLine { element: s("PM7.2"), fiscal_year: 2026, period: None, cost_element: s("510900"), amount: dec("6640000") };
    ok(&mut k, &proj_req(ProjectsRequest::Plan(PlanDoc { date: d(2026, 4, 2), version: 0, lines: vec![line] })));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::BillingPlan(WbsBillingPlan {
            element: s("PM7"),
            date: d(2026, 4, 2),
            version: 0,
            revenue_element: s("860500"),
            dates: vec![BillingPlanDate { date: d(2027, 1, 15), amount: dec("8300000") }],
        })),
    );
    assert_eq!(ledger_kernel::projects::ra::plan_values(&k.config, &k.state, "PM7", 0), (dec("6640000"), dec("8300000")));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3320000", "PM7.1"));
    let doc = ok(&mut k, &ra(d(2026, 5, 31)));
    assert_eq!(both(&doc), amts(&[("842700", "4150000", "50000"), ("861500", "-4150000", "-50000")]));
}

/// PROJ-133, PROJ-134. Price 83,00,000, plan cost 66,40,000 of which 8,30,000 are special costs
/// (third-party inspection and freight on 600500, passed on at cost): measured plan 58,10,000.
/// Work 29,05,000 (50 %) and the whole special cost 8,30,000 incurred:
/// - special costs: revenue 50 % x (83,00,000 - 8,30,000) + 8,30,000 = 45,65,000 (USD 55,000)
///   (without the option: 37,35,000 / 66,40,000 = 56.25 %, 46,68,750);
/// - direct revenues: the special costs are billed on 865000, planned 9,96,000; 9,96,000 is
///   billed: revenue 50 % x (83,00,000 - 9,96,000) + 9,96,000 = 46,48,000, less the 9,96,000
///   billed: contract asset 36,52,000 (USD 44,000).
#[test]
fn projects_133_134_special_costs_and_direct_revenues() {
    let opt = || RaOptions { special_costs: [s("600500")].into_iter().collect(), planned_special: dec("830000"), ..RaOptions::default() };
    let incur = |k: &mut Kernel| {
        ok(k, &cost(d(2026, 5, 5), "510900", "2905000", "PM7.2"));
        ok(k, &cost(d(2026, 5, 6), "600500", "830000", "PM7.1"));
    };
    let mut k = contract("8300000", "6640000", opt());
    incur(&mut k);
    let doc = ok(&mut k, &ra(d(2026, 5, 31)));
    assert_eq!(both(&doc), amts(&[("842700", "4565000", "55000"), ("861500", "-4565000", "-55000")]));
    let mut k = contract("8300000", "6640000", RaOptions::default());
    incur(&mut k);
    let v = ledger_kernel::controlling::ra::calculate(&k.config, &k.state, "PM7", (2026, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(v.revenue, dec("4668750"));

    let mut k =
        contract("8300000", "6640000", RaOptions { direct_revenues: [s("865000")].into_iter().collect(), planned_direct: dec("996000"), ..opt() });
    incur(&mut k);
    bill_on(&mut k, "865000", "996000", d(2026, 5, 20));
    let doc = ok(&mut k, &ra(d(2026, 5, 31)));
    assert_eq!(both(&doc), amts(&[("842700", "3652000", "44000"), ("861500", "-3652000", "-44000")]));
}

/// PROJ-068: progress entered on the project activities of PM7 (weights 30 / 50 / 20): design
/// (PM7.1) 100 %, erection supervision (PM7.3) 40 %, freight (PM7.1) 50 %. Engineering PM7.1 =
/// (30 x 100 + 20 x 50) / 50 = 80 %, erection 40 %, PM7 = (3,000 + 2,000 + 1,000) / 100 = 60 %;
/// manufacturing has no activity: none. Project result valuation by progress on PM7: 60 % of 83,00,000 =
/// 49,80,000 (USD 60,000). Progress entered on PM7 itself (50 %) takes precedence.
#[test]
fn projects_068_activity_progress_weighted_up_the_hierarchy() {
    let mut k = contract("8300000", "6640000", RaOptions { method: Some(ProjectRaMethod::Progress), ..RaOptions::default() });
    k.config.projects.progress_weights.insert(s("N1"), [(s("A10"), dec("30")), (s("A20"), dec("50")), (s("A30"), dec("20"))].into_iter().collect());
    let ap = |a: &str, p: &str| {
        proj_req(ProjectsRequest::ActivityProgress(ActivityProgress { network: s("N1"), activity: s(a), date: d(2026, 5, 31), percent: dec(p) }))
    };
    assert!(matches!(projects_refusal(refused(&mut k, &ap("0099", "10"))), ProjectsRejection::Unknown { .. }));
    assert_eq!(projects_refusal(refused(&mut k, &ap("A10", "120"))), ProjectsRejection::Invalid("progress outside 0-100 %"));
    for (a, p) in [("A10", "100"), ("A20", "40"), ("A30", "50")] {
        let doc = ok(&mut k, &ap(a, p));
        assert!(doc.lines.is_empty());
    }
    let at = (2026, 2);
    let of = |k: &Kernel, w: &str| ledger_kernel::projects::progress::of(&k.config, &k.state, w, at);
    assert_eq!((of(&k, "PM7"), of(&k, "PM7.1"), of(&k, "PM7.3"), of(&k, "PM7.2")), (Some(dec("60")), Some(dec("80")), Some(dec("40")), None));
    let doc = ok(&mut k, &ra(d(2026, 5, 31)));
    assert_eq!(both(&doc), amts(&[("842700", "4980000", "60000"), ("861500", "-4980000", "-60000")]));
    ok(&mut k, &proj_req(ProjectsRequest::Progress(ProgressEntry { element: s("PM7"), date: d(2026, 5, 31), percent: dec("50") })));
    assert_eq!(of(&k, "PM7"), Some(dec("50")));
}

/// PROJ-100: the contract item (2 headboxes FG-1) is assigned to PM7; the delivery of 2 at the
/// moving price 83,000 posts cost of sales 1,66,000 (USD 2,000) with PM7, stock credited.
#[test]
fn projects_100_cost_of_sales_on_the_billing_element_at_delivery() {
    let mut k = kernel();
    k.config.controlling.cost_elements.insert(s("664900"), CostElement { name: s("Cost of goods sold"), category: ElementCategory::Primary });
    sdfx::stock(&mut k, "FG-1", "5", "415000");
    start(&mut k, "PM7", d(2026, 5, 1));
    let it = ledger_kernel::sales::OrderItem { wbs: Some(s("PM7")), ..manual(item(10, "FG-1", "2", "STD"), "PRICE", "4150000") };
    let o = sdfx::order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let dl = sdfx::deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    assert_eq!(wlines(&dl), vec![wl("664900", Some("PM7"), None, "166000", "2000"), wl("840900", None, None, "-166000", "-2000")]);
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7")), amounts(&[("664900", "166000")]));
}

/// PROJ-103: the contract on PM7 has a billing plan with a 10 % down payment; the request of
/// 8,30,000 is paid on 1 July: Dr bank / Cr advances 184500 with PM7 (USD 10,000). Project cash
/// shows it as incoming in July (period 4).
#[test]
fn projects_103_customer_down_payment_in_project_cash() {
    use ledger_kernel::sales::plans::{BillingPlan, DownPayment, PlanDate, PlanKind};
    use ledger_kernel::sales::{SalesRequest, Source};
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 1), kind: PlanKind::DownPayment, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2027, 3, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let it = ledger_kernel::sales::OrderItem { wbs: Some(s("PM7")), ..planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "8300000"), plan) };
    let o = sdfx::order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let rq = ok(&mut k, &bill_req(billing("DPR", d(2026, 6, 1), vec![Source::Plan { order: o.number.clone(), item: 10, index: 0 }])));
    let dp = ok(
        &mut k,
        &sdfx::sales(SalesRequest::DownPayment(Box::new(DownPayment {
            date: d(2026, 7, 1),
            order: o.number.clone(),
            request: Some(rq.number.clone()),
            bank_account: s("111400"),
            amount: dec("830000"),
            tax_code: None,
            rate: None,
        }))),
    );
    assert_eq!(wlines(&dp), vec![wl("111400", None, None, "830000", "10000"), wl("184500", Some("PM7"), None, "-830000", "-10000")]);
    let cash = ledger_kernel::projects::periodend::project_cash(&k.config, &k.state, "PM7");
    assert_eq!(
        cash,
        vec![ledger_kernel::projects::periodend::CashRow { fiscal_year: 2026, period: 4, incoming: dec("830000"), outgoing: Decimal::ZERO }]
    );
}

/// PROJ-113, PROJ-122: the contract item 10 (FG-1) is on PM7. The sales-item strategy gives every
/// element of PM7 a rule to the item's segment (customer C-4, material FG-1, the order, item
/// 10); a fixed segment likewise. PM7.1 settles its 1,66,000 (USD 2,000) to the segment: Dr
/// segment / Cr PM7.1 with the settlement element 993300 (one profit centre: no ledger lines).
/// PM7.2 settles to material M-100: the stock takes the 1,66,000 (Dr 441400 / Cr 736600 on PM7.2).
#[test]
fn projects_113_122_settlement_to_the_sales_item_segment_and_to_material() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    let it = ledger_kernel::sales::OrderItem { wbs: Some(s("PM7")), ..manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "8300000") };
    let o = sdfx::order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let rules = ledger_kernel::projects::rulegen::generate_segment_rules(&k.config, &k.state, "PM7", &SegmentStrategy::SalesOrderItem);
    assert_eq!(rules.keys().cloned().collect::<Vec<_>>(), vec![s("PM7"), s("PM7.1"), s("PM7.2"), s("PM7.3")]);
    let seg: BTreeMap<String, String> = [("customer", "C-4"), ("item", "10"), ("material", "FG-1"), ("sales_order", o.number.as_str())]
        .into_iter()
        .map(|(a, b)| (s(a), s(b)))
        .collect();
    assert_eq!(rules.get("PM7.1").map(|r| r[0].receiver.clone()), Some(Receiver::Market(seg.clone())));
    let fixed: BTreeMap<String, String> = [(s("customer"), s("C-4"))].into_iter().collect();
    let f = ledger_kernel::projects::rulegen::generate_segment_rules(&k.config, &k.state, "PM7", &SegmentStrategy::Fixed(fixed.clone()));
    assert_eq!(f.get("PM7.3").map(|r| r[0].receiver.clone()), Some(Receiver::Market(fixed)));
    if let (Some(m), Some(r)) = (k.config.controlling.projects.get_mut("PM7.1"), rules.get("PM7.1")) {
        m.settlement = r.clone();
    }
    ok(&mut k, &cost(d(2026, 5, 5), "510900", "166000", "PM7.1"));
    let doc = ok(&mut k, &ctrlfx::settle(wbs_obj("PM7.1"), d(2026, 5, 31), false));
    let name = format!("segment C-4/10/FG-1/{}", o.number);
    assert_eq!(entries(&doc), vec![ent("WBS PM7.1", "993300", "-166000", "-2000", false), ent(&name, "993300", "166000", "2000", false)]);
    assert!(doc.lines.is_empty());

    if let Some(m) = k.config.controlling.projects.get_mut("PM7.2") {
        m.settlement = vec![ctrlfx::pct(Receiver::Material { material: s("M-100"), plant: s("P1") }, "100")];
    }
    ctrlfx::stock_in(&mut k, "M-100", "10", "830000", d(2026, 4, 10));
    ok(&mut k, &cost(d(2026, 5, 6), "510900", "166000", "PM7.2"));
    let doc = ok(&mut k, &ctrlfx::settle(wbs_obj("PM7.2"), d(2026, 5, 31), false));
    assert_eq!(wlines(&doc), vec![wl("441400", None, None, "166000", "2000"), wl("736600", Some("PM7.2"), None, "-166000", "-2000")]);
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("996000"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), Decimal::ZERO);
}

fn affiliated(code: &str, other: &str) -> Config {
    let mut c = cfg();
    c.company = s(code);
    for (no, name) in [
        (
            match &other[2..] {
                "01" => s("272800"),
                "02" => s("273000"),
                x => panic!("no receivable account for company {x}"),
            },
            "Receivable from affiliated company",
        ),
        (
            match &other[2..] {
                "01" => s("276010"),
                "02" => s("276210"),
                x => panic!("no payable account for company {x}"),
            },
            "Payable to affiliated company",
        ),
    ] {
        c.accounts.insert(no, Account { open_items: true, ..Account::new(name, AccountKind::Gl, false) });
    }
    c
}

fn group() -> ledger_kernel::group::Group {
    use ledger_kernel::group::*;
    let pair = |c: &str, p: &str| PairAccounts {
        company: s(c),
        partner_company: s(p),
        receivable: match &p[2..] {
            "01" => s("272800"),
            "02" => s("273000"),
            x => panic!("no receivable account for company {x}"),
        },
        payable: match &p[2..] {
            "01" => s("276010"),
            "02" => s("276210"),
            x => panic!("no payable account for company {x}"),
        },
        receivable_partner: None,
        payable_partner: None,
    };
    let gc = GroupConfig {
        companies: [(s("PM01"), CompanySettings::default()), (s("PM02"), CompanySettings::default())].into_iter().collect(),
        clearing: vec![pair("PM01", "PM02"), pair("PM02", "PM01")],
        doc_type: s("JE"),
        billing: vec![],
        stock: StockSettings::default(),
    };
    let mut g = Group::new(gc, vec![Kernel::new(affiliated("PM01", "PM02")), Kernel::new(affiliated("PM02", "PM01"))]);
    for k in g.companies.values_mut() {
        start(k, "PM7", d(2026, 5, 2));
    }
    g
}

/// PROJ-122, cross-company: PM7.1 in PM01 carries material 1,66,000 (USD 2,000) and settles it to
/// cost centre CC-PROD of the affiliated company PM02. PM01: Cr 510900 on PM7.1, Dr receivable
/// from PM02 (273000); PM02: Dr 510900 on CC-PROD, Cr payable to PM01 (276010). PM7.1 is empty.
#[test]
fn projects_122_cross_company_settlement() {
    let mut g = group();
    if let Some(k) = g.companies.get_mut("PM01") {
        ok(k, &cost(d(2026, 6, 1), "510900", "166000", "PM7.1"));
    }
    let r = CrossCompanySettlement {
        company: s("PM01"),
        element: s("PM7.1"),
        date: d(2026, 6, 30),
        receiver_company: s("PM02"),
        receiver: Receiver::CostCenter(s("CC-PROD")),
    };
    let docs = ledger_kernel::projects::xsettle::settle(&mut g, &r).unwrap_or_else(|e| panic!("{e:?}"));
    ledger_kernel::group::audit::audit(&g).unwrap_or_else(|e| panic!("{e}"));
    let of = |c: &str| docs.iter().filter(|(x, _)| x == c).flat_map(|(_, d)| wlines(d)).collect::<Vec<_>>();
    assert_eq!(of("PM01"), vec![wl("273000", None, None, "166000", "2000"), wl("510900", Some("PM7.1"), None, "-166000", "-2000")]);
    assert_eq!(of("PM02"), vec![wl("276010", None, None, "-166000", "-2000"), wl("510900", None, Some("CC-PROD"), "166000", "2000")]);
    assert_eq!(g.companies.get("PM01").map(|k| obj_bal(k, &wbs_obj("PM7.1"))), Some(Decimal::ZERO));
    assert!(ledger_kernel::projects::xsettle::settle(&mut g, &r).is_err());
}

/// PROJ-116: price 83,00,000, plan cost 66,40,000; cost 33,20,000 (50 %), billed 24,90,000.
/// The transfer passes revenue 41,50,000 (USD 50,000) and cost of sales 33,20,000 (USD 40,000)
/// to the segment of C-4 (statistical values, no ledger lines). June: 8,30,000 more cost
/// (62.5 %): revenue 51,87,500, so 10,37,500 (USD 12,500) and cost 8,30,000 (USD 10,000) more.
#[test]
fn projects_116_results_analysis_values_to_profitability() {
    let mut k = contract("8300000", "6640000", RaOptions::default());
    let seg: BTreeMap<String, String> = [(s("customer"), s("C-4"))].into_iter().collect();
    k.config.projects.ra_transfer.insert(s("PM7"), RaTransferRule { segment: seg, revenue_element: s("860500"), cost_element: s("664900") });
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3320000", "PM7.1"));
    bill_on(&mut k, "860500", "2490000", d(2026, 5, 20));
    let tr = |date: Date| proj_req(ProjectsRequest::RaTransfer(RaTransfer { wbs: s("PM7"), date }));
    let may = ok(&mut k, &tr(d(2026, 5, 31)));
    assert!(may.lines.is_empty());
    assert_eq!(entries(&may), vec![ent("segment C-4", "664900", "3320000", "40000", true), ent("segment C-4", "860500", "-4150000", "-50000", true)]);
    assert_eq!(ledger_kernel::projects::ratransfer::transferred(&k.state, "PM7"), (dec("4150000"), dec("3320000")));
    assert_eq!(projects_refusal(refused(&mut k, &tr(d(2026, 5, 31)))), ProjectsRejection::Invalid("nothing to transfer to profitability"));
    ok(&mut k, &cost(d(2026, 6, 5), "600500", "830000", "PM7.2"));
    let june = ok(&mut k, &tr(d(2026, 6, 30)));
    assert_eq!(entries(&june), vec![ent("segment C-4", "664900", "830000", "10000", true), ent("segment C-4", "860500", "-1037500", "-12500", true)]);
    ok(&mut k, &reverse(&june.number, d(2026, 6, 30)));
    assert_eq!(ledger_kernel::projects::ratransfer::transferred(&k.state, "PM7"), (dec("4150000"), dec("3320000")));
}

/// PROJ-131: price 83,00,000, 41,50,000 recognised by the end of May (cost 33,20,000 of 66,40,000):
/// remaining obligation 41,50,000. The billing plan of PM7 expects 16,60,000 in December 2026
/// (7 months after May) and 24,90,000 in August 2027 (15 months): within 12 months 16,60,000,
/// in 13-24 months 24,90,000, later nothing; nothing unscheduled.
#[test]
fn projects_131_timing_of_the_remaining_performance_obligation() {
    let mut k = contract("8300000", "6640000", RaOptions::default());
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "3320000", "PM7.1"));
    let plan = |dates: Vec<(Date, &str)>| {
        proj_req(ProjectsRequest::BillingPlan(WbsBillingPlan {
            element: s("PM7"),
            date: d(2026, 4, 2),
            version: 0,
            revenue_element: s("860500"),
            dates: dates.into_iter().map(|(date, a)| BillingPlanDate { date, amount: dec(a) }).collect(),
        }))
    };
    let t = ledger_kernel::projects::disclose::remaining_obligation(&k.config, &k.state, "PM7", d(2026, 4, 1), d(2026, 5, 31), &[12, 24])
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((t.remaining, t.unscheduled), (dec("4150000"), dec("4150000")));
    ok(&mut k, &plan(vec![(d(2026, 5, 15), "4150000"), (d(2026, 12, 1), "1660000"), (d(2027, 8, 1), "2490000")]));
    let t = ledger_kernel::projects::disclose::remaining_obligation(&k.config, &k.state, "PM7", d(2026, 4, 1), d(2026, 5, 31), &[12, 24])
        .unwrap_or_else(|e| panic!("{e:?}"));
    let bands: Vec<(Option<u32>, Decimal)> = t.bands.iter().map(|b| (b.upto_months, b.amount)).collect();
    assert_eq!(bands, vec![(Some(12), dec("1660000")), (Some(24), dec("2490000")), (None, Decimal::ZERO)]);
    assert_eq!((t.remaining, t.unscheduled), (dec("4150000"), Decimal::ZERO));
    assert!(matches!(
        ledger_kernel::projects::disclose::remaining_obligation(&k.config, &k.state, "PM7", d(2026, 4, 1), d(2026, 5, 31), &[24, 12]),
        Err(Rejection::Projects(_))
    ));
}
