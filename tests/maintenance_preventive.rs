//! Plant maintenance, preventive maintenance (the maintenance spec section H): maintenance
//! plans with time, performance and strategy cycles, call horizon, completion-dependent
//! scheduling, deadline monitoring, measuring points and counters, generated orders and
//! notifications, and the cost side of the plans. Amounts in INR; April-March year.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::maint::plan::*;
use ledger_kernel::maint::plan::{CallObject, Cycle, CycleUnit, Link, Package, Schedule, Shift, Strategy};
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn op(hours: &str) -> Operation {
    Operation { cost_center: s("CC-PROD"), activity: s("LAB"), hours: dec(hours) }
}

fn svc(text: &str, amount: &str) -> Service {
    Service { text: s(text), amount: dec(amount), material: false, operation: false }
}

fn tl(description: &str, operations: Vec<Operation>, components: Vec<Component>, services: Vec<Service>) -> TaskList {
    TaskList { description: s(description), operations, components, services }
}

fn sched(cycles: Vec<Cycle>, horizon: &str) -> Schedule {
    Schedule { cycles, horizon: dec(horizon), ..Schedule::default() }
}

fn mplan(object: &str, task_list: &str, schedule: Schedule) -> MaintenancePlan {
    MaintenancePlan {
        object: s(object),
        order_type: s("PREVENTIVE"),
        activity: Activity::Preventive,
        task_list: s(task_list),
        start: d(2026, 4, 1),
        cycle_months: 0,
        schedule: Some(schedule),
    }
}

fn counter(annual: &str, overflow: Option<&str>) -> MeasuringPoint {
    MeasuringPoint {
        object: s("EQ-HBM"),
        description: s("Operating hours"),
        counter: true,
        annual: Some(dec(annual)),
        overflow: overflow.map(dec),
        lower: None,
        upper: None,
    }
}

/// Controlling test company plus: preventive order type PM02, functional location FL-MACH
/// (CC-100), boring mill EQ-HBM (CC-100), task lists (fitter hours on CC-PROD at 600 INR/h in
/// 2026-27 and 650 INR/h in 2027-28, shaft M-400 at the standard price 10 INR, services),
/// counters and plans.
fn kernel() -> Kernel {
    let mut c = cfg();
    c.controlling.activity_prices.push(ActivityPrice { cost_center: s("CC-PROD"), activity: s("LAB"), fiscal_year: 2027, price: dec("650") });
    let m = &mut c.maint;
    m.order_types.insert(
        s("PREVENTIVE"),
        OrderType {
            description: s("Preventive"),
            kind: MaintKind::Preventive,
            settlement_profile: s("SP"),
            costing_sheet: None,
            budget_profile: None,
        },
    );
    m.order_types.insert(
        s("BREAKDOWN"),
        OrderType { description: s("Breakdown"), kind: MaintKind::Breakdown, settlement_profile: s("SP"), costing_sheet: None, budget_profile: None },
    );
    m.objects.insert(
        s("FL-MACH"),
        TechnicalObject { kind: ObjectKind::Location, description: s("Machine shop"), cost_center: Some(s("CC-100")), ..TechnicalObject::default() },
    );
    m.objects.insert(
        s("EQ-HBM"),
        TechnicalObject {
            kind: ObjectKind::Equipment,
            description: s("Horizontal boring mill"),
            cost_center: Some(s("CC-100")),
            ..TechnicalObject::default()
        },
    );
    // Inspection: 4 h x 600 = 2,400; 30 x M-400 at 10 = 300; oil analysis 1,500: 4,200.
    m.task_lists.insert(
        s("TL-INSP"),
        tl(
            "Inspection",
            vec![op("4")],
            vec![Component { material: s("M-400"), plant: s(PLANT), quantity: dec("30") }],
            vec![svc("Oil analysis", "1500")],
        ),
    );
    m.task_lists.insert(s("TL-BASE"), tl("Strategy plan base", vec![], vec![], vec![]));
    // Quarterly service: 8 h x 600 = 4,800.
    m.task_lists.insert(s("TL-A"), tl("Quarterly service", vec![op("8")], vec![], vec![]));
    // Annual alignment by a vendor: 20,000.
    m.task_lists.insert(s("TL-B"), tl("Annual alignment", vec![], vec![], vec![svc("Spindle alignment", "20000")]));
    m.points.insert(s("C-HBM"), counter("2000", Some("10000")));
    m.points.insert(s("C-HBM2"), counter("1000", None));
    m.points.insert(
        s("T-BRG"),
        MeasuringPoint {
            object: s("EQ-HBM"),
            description: s("Spindle bearing temperature"),
            upper: Some(dec("80")),
            lower: Some(dec("10")),
            ..MeasuringPoint::default()
        },
    );
    m.strategies.insert(
        s("S-HBM"),
        Strategy {
            description: s("Boring mill strategy"),
            unit: CycleUnit::Months,
            packages: [
                (s("M1"), Package { cycle: 1, offset: 0, hierarchy: 1 }),
                (s("M3"), Package { cycle: 3, offset: 0, hierarchy: 1 }),
                (s("M12"), Package { cycle: 12, offset: 0, hierarchy: 2 }),
            ]
            .into_iter()
            .collect(),
        },
    );
    let shift = |t: &str, f: &str| Shift { tolerance: dec(t), factor: dec(f) };
    m.plans.insert(
        s("P-TIME"),
        mplan("EQ-HBM", "TL-INSP", Schedule { late: shift("10", "100"), early: shift("10", "50"), ..sched(vec![Cycle::Days(90)], "80") }),
    );
    m.plans.insert(s("P-NOCOMP"), mplan("EQ-HBM", "TL-INSP", sched(vec![Cycle::Days(30)], "0")));
    m.plans.insert(s("P-COMP"), mplan("EQ-HBM", "TL-INSP", Schedule { completion_required: true, ..sched(vec![Cycle::Days(30)], "0") }));
    m.plans.insert(
        s("P-CTR"),
        mplan(
            "EQ-HBM",
            "TL-INSP",
            Schedule {
                start_readings: [(s("C-HBM"), dec("9500"))].into_iter().collect(),
                ..sched(vec![Cycle::Counter { point: s("C-HBM"), interval: dec("500") }], "80")
            },
        ),
    );
    let mix = |link: Link| Schedule {
        link,
        start_readings: [(s("C-HBM2"), Decimal::ZERO)].into_iter().collect(),
        ..sched(vec![Cycle::Months(6), Cycle::Counter { point: s("C-HBM2"), interval: dec("1000") }], "100")
    };
    m.plans.insert(s("P-MIX-OR"), mplan("EQ-HBM", "TL-INSP", mix(Link::Or)));
    m.plans.insert(s("P-MIX-AND"), mplan("EQ-HBM", "TL-INSP", mix(Link::And)));
    m.plans.insert(
        s("P-STRAT"),
        mplan(
            "EQ-HBM",
            "TL-BASE",
            Schedule {
                strategy: Some(s("S-HBM")),
                packages: [(s("M1"), s("TL-INSP")), (s("M3"), s("TL-A")), (s("M12"), s("TL-B"))].into_iter().collect(),
                ..sched(vec![], "0")
            },
        ),
    );
    m.plans.insert(s("P-NOTE"), mplan("FL-MACH", "TL-INSP", Schedule { call_object: CallObject::Notification, ..sched(vec![Cycle::Days(30)], "0") }));
    m.plans.insert(s("P-MAN"), mplan("EQ-HBM", "TL-INSP", sched(vec![Cycle::Days(60)], "50")));
    Kernel::new(c)
}

fn maint(r: MaintRequest) -> Request {
    Request::Maint(Box::new(r))
}

fn pr(r: PlanRequest) -> Request {
    maint(MaintRequest::Plan(Box::new(r)))
}

fn run(date: Date, plans: &[&str]) -> Request {
    pr(PlanRequest::Schedule(ScheduleRun { date, plans: plans.iter().map(|x| s(x)).collect() }))
}

fn reading(point: &str, date: Date, value: &str) -> Request {
    pr(PlanRequest::Reading(Reading { point: s(point), date, value: dec(value) }))
}

fn calls(k: &Kernel, plan: &str) -> Vec<CallRec> {
    k.state.maint.plans.calls.get(plan).cloned().unwrap_or_default()
}

/// Next call of a plan as scheduled now: (planned date, call date).
fn next(k: &Kernel, plan: &str) -> (Date, Date) {
    let n = next_call(&k.config, &k.state, plan, &calls(k, plan)).unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|b| panic!("{b:?}"));
    (n.planned, n.call_date)
}

fn orders_of(doc: &Document) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for c in doc.maint.as_deref().map(|r| r.events.clone()).unwrap_or_default() {
        if let MaintEvent::Order(o) = c {
            v.push(o.order.clone());
        }
    }
    v
}

fn complete(k: &mut Kernel, order: &str, released: Date, done: Date) {
    release(k, Obj::order(order), released);
    ok(k, &status(Obj::order(order), done, StatusAction::TechnicallyComplete));
}

fn cat(pairs: &[(ValueCategory, &str)]) -> BTreeMap<ValueCategory, Decimal> {
    pairs.iter().map(|(c, v)| (*c, dec(v))).collect()
}

#[test]
fn maintenance_100_time_based_plan_dates_and_cycle_factor() {
    let mut k = kernel();
    // Every 90 days from 1 Apr 2026: first planned date 30 Jun 2026.
    assert_eq!(next(&k, "P-TIME").0, d(2026, 6, 30));
    // Monthly cycle (plan cycle in months, no explicit cycle): 1 May 2026, day kept.
    let mut p = k.config.maint.plans["P-TIME"].clone();
    p.cycle_months = 1;
    p.schedule = Some(Schedule::default());
    p.start = d(2026, 1, 31);
    k.config.maint.plans.insert(s("P-MONTH"), p.clone());
    assert_eq!(next(&k, "P-MONTH").0, d(2026, 2, 28), "31 Jan + 1 month is capped at the month's end");
    // Cycle modification factor 0.5: the 90-day cycle becomes 45 days (16 May 2026).
    let mut q = k.config.maint.plans["P-TIME"].clone();
    if let Some(x) = q.schedule.as_mut() {
        x.factor = Some(dec("0.5"));
    }
    k.config.maint.plans.insert(s("P-HALF"), q);
    assert_eq!(next(&k, "P-HALF").0, d(2026, 5, 16));
    // On a month cycle the factor scales the number of months: 6 x 0.5 = 3 months from
    // 31 Jan 2026 = 30 Apr 2026.
    let mut hm = p.clone();
    hm.schedule = Some(Schedule { factor: Some(dec("0.5")), ..sched(vec![Cycle::Months(6)], "0") });
    k.config.maint.plans.insert(s("P-HM"), hm);
    assert_eq!(next(&k, "P-HM").0, d(2026, 4, 30));
    // A zero factor is refused.
    let mut z = k.config.maint.plans["P-TIME"].clone();
    if let Some(x) = z.schedule.as_mut() {
        x.factor = Some(Decimal::ZERO);
    }
    k.config.maint.plans.insert(s("P-ZERO"), z);
    assert!(next_call(&k.config, &k.state, "P-ZERO", &[]).is_err());
    // A cycle of zero days is refused (no endless calls on one date).
    let mut zc = k.config.maint.plans["P-TIME"].clone();
    zc.schedule = Some(sched(vec![Cycle::Days(0)], "0"));
    k.config.maint.plans.insert(s("P-ZC"), zc);
    assert!(next_call(&k.config, &k.state, "P-ZC", &[]).is_err());
    refused(&mut k, &run(d(2026, 4, 1), &["P-ZC"]));
}

#[test]
fn maintenance_101_call_horizon() {
    let k = kernel();
    // Horizon 80 % of 90 days: called 72 days after the cycle start, on 12 Jun 2026.
    assert_eq!(next(&k, "P-TIME"), (d(2026, 6, 30), d(2026, 6, 12)));
    // Horizon 0: called at the start of the cycle.
    assert_eq!(next(&k, "P-NOCOMP"), (d(2026, 5, 1), d(2026, 4, 1)));
    // Horizon 50 % of 60 days: 30 days after the start.
    assert_eq!(next(&k, "P-MAN"), (d(2026, 5, 31), d(2026, 5, 1)));
}

#[test]
fn maintenance_102_deadline_monitoring_run() {
    let mut k = kernel();
    // Nothing due before the call date.
    refused(&mut k, &run(d(2026, 6, 11), &["P-TIME"]));
    let doc = ok(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    assert_eq!(orders_of(&doc), vec![s("P-TIME-1")]);
    assert!(doc.lines.is_empty(), "a call posts no ledger lines");
    // No call twice.
    refused(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    // Without a completion requirement, every call whose call date passed is made: on 15 May
    // the calls of 1 Apr and 1 May (30-day cycle, horizon 0).
    let doc = ok(&mut k, &run(d(2026, 5, 15), &["P-NOCOMP"]));
    assert_eq!(orders_of(&doc), vec![s("P-NOCOMP-1"), s("P-NOCOMP-2")]);
    let c = calls(&k, "P-NOCOMP");
    assert_eq!(c.iter().map(|x| x.planned).collect::<Vec<_>>(), vec![d(2026, 5, 1), d(2026, 5, 31)]);
    assert_eq!(next(&k, "P-NOCOMP"), (d(2026, 6, 30), d(2026, 5, 31)));
    // A scheduled plan is not called by the single plan call.
    refused(&mut k, &maint(MaintRequest::PlanCall(PlanCall { plan: s("P-TIME"), due: d(2026, 9, 28), order: s("X-1"), date: d(2026, 9, 1) })));
    // A run over all plans calls each due plan once on 1 Apr 2026 (horizon 0 plans).
    let mut k = kernel();
    let doc = ok(&mut k, &run(d(2026, 4, 1), &[]));
    assert_eq!(orders_of(&doc), vec![s("P-COMP-1"), s("P-NOCOMP-1"), s("P-STRAT-1")]);
    assert!(k.state.maint.plans.notifications.contains_key("P-NOTE-1"));
}

#[test]
fn maintenance_103_generated_order_planned_costs_and_rule() {
    let mut k = kernel();
    ok(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    let o = &k.state.maint.orders["P-TIME-1"];
    assert_eq!(o.kind, MaintKind::Preventive);
    assert_eq!(o.object.as_deref(), Some("EQ-HBM"));
    assert_eq!(o.created, d(2026, 6, 12));
    // 4 h x 600 = 2,400; 30 x 10 = 300; oil analysis 1,500: 4,200.
    assert_eq!(o.planned, cat(&[(ValueCategory::Labour, "2400"), (ValueCategory::Material, "300"), (ValueCategory::Service, "1500")]));
    assert_eq!(o.planned.values().copied().sum::<Decimal>(), dec("4200"));
    assert_eq!(o.rules, vec![MaintRule::full(Receiver::CostCenter(s("CC-100")))]);
    // Release (complete rule) and a cost of 3,000 on the order settles to CC-100.
    release(&mut k, Obj::order("P-TIME-1"), d(2026, 6, 15));
    ok(&mut k, &journal(d(2026, 6, 20), vec![l("600500", "3000").order("P-TIME-1"), l("111400", "-3000")]));
    assert_eq!(obj_bal(&k, &Obj::order("P-TIME-1")), dec("3000"));
}

#[test]
fn maintenance_104_completion_shift_factors() {
    let mut k = kernel();
    ok(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    // Completed 20 days late (planned 30 Jun, done 20 Jul): beyond 10 % of 90 days, shifted by
    // 100 % of 20 days: the next cycle starts 20 Jul, planned 18 Oct, called 30 Sep.
    complete(&mut k, "P-TIME-1", d(2026, 6, 12), d(2026, 7, 20));
    assert_eq!(next(&k, "P-TIME"), (d(2026, 10, 18), d(2026, 9, 30)));
    ok(&mut k, &run(d(2026, 9, 30), &["P-TIME"]));
    // Completed 10 days early (8 Oct): beyond 9 days, shifted by 50 % of -10 = -5 days: cycle
    // from 13 Oct, planned 11 Jan 2027; the call horizon counts from the completion date:
    // 8 Oct + 72 days = 19 Dec 2026.
    complete(&mut k, "P-TIME-2", d(2026, 9, 30), d(2026, 10, 8));
    assert_eq!(next(&k, "P-TIME"), (d(2027, 1, 11), d(2026, 12, 19)));
    assert_eq!(completed_on(&k.state, "P-TIME-2"), Some(d(2026, 10, 8)));
    // Within the tolerance: no shift.
    let mut k = kernel();
    ok(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    complete(&mut k, "P-TIME-1", d(2026, 6, 12), d(2026, 7, 9));
    assert_eq!(next(&k, "P-TIME"), (d(2026, 9, 28), d(2026, 9, 10)));
    // Performance plan: the due reading shifts too. 500 hours from 9,500 at 2,000 a year:
    // 91.25 -> 91 days -> planned 1 Jul (configured cycle 91 days), called 1 Apr (horizon 0).
    let mut k = kernel();
    let mut ps = k.config.maint.plans["P-CTR"].clone();
    if let Some(x) = ps.schedule.as_mut() {
        x.horizon = Decimal::ZERO;
        x.late = Shift { tolerance: dec("10"), factor: dec("100") };
    }
    k.config.maint.plans.insert(s("P-CTRS"), ps);
    ok(&mut k, &reading("C-HBM", d(2026, 4, 1), "9500"));
    assert_eq!(next(&k, "P-CTRS"), (d(2026, 7, 1), d(2026, 4, 1)));
    ok(&mut k, &run(d(2026, 4, 1), &["P-CTRS"]));
    assert_eq!(calls(&k, "P-CTRS")[0].due, [(s("C-HBM"), dec("10000"))].into_iter().collect());
    // Completed 20 Jul at 10,300 hours (counter 300 after the overflow): 19 days late (beyond
    // 10 % of 91) and 300 hours over (beyond 10 % of 500). The cycle restarts on 20 Jul at
    // 10,300: next due 10,800, 500 hours = 91 days -> 19 Oct, called 20 Jul.
    ok(&mut k, &reading("C-HBM", d(2026, 7, 20), "300"));
    complete(&mut k, "P-CTRS-1", d(2026, 4, 1), d(2026, 7, 20));
    let n = next_call(&k.config, &k.state, "P-CTRS", &calls(&k, "P-CTRS")).unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|b| panic!("{b:?}"));
    assert_eq!((n.planned, n.call_date), (d(2026, 10, 19), d(2026, 7, 20)));
    assert_eq!(n.due, [(s("C-HBM"), dec("10800"))].into_iter().collect());
}

#[test]
fn maintenance_105_completion_requirement() {
    let mut k = kernel();
    // Only the first call although later call dates passed.
    let doc = ok(&mut k, &run(d(2026, 6, 15), &["P-COMP"]));
    assert_eq!(orders_of(&doc), vec![s("P-COMP-1")]);
    refused(&mut k, &run(d(2026, 6, 16), &["P-COMP"]));
    refused(&mut k, &pr(PlanRequest::Skip(SkipCall { plan: s("P-COMP"), date: d(2026, 6, 16) })));
    // After technical completion the next call counts from the planned date 1 May (shift
    // factor 0): planned 31 May, called at once.
    complete(&mut k, "P-COMP-1", d(2026, 6, 15), d(2026, 6, 16));
    assert_eq!(next(&k, "P-COMP"), (d(2026, 5, 31), d(2026, 5, 1)));
    let doc = ok(&mut k, &run(d(2026, 6, 17), &["P-COMP"]));
    assert_eq!(orders_of(&doc), vec![s("P-COMP-2")]);
}

#[test]
fn maintenance_106_counter_readings() {
    let mut k = kernel();
    ok(&mut k, &reading("C-HBM", d(2026, 4, 1), "9500"));
    ok(&mut k, &reading("C-HBM", d(2026, 5, 1), "9800"));
    // Overflow at 10,000: 9,800 -> 200 adds 400 hours.
    ok(&mut k, &reading("C-HBM", d(2026, 6, 1), "200"));
    assert_eq!(k.state.maint.plans.latest("C-HBM"), Some((d(2026, 6, 1), dec("10200"))));
    assert_eq!(k.state.maint.plans.total_on("C-HBM", d(2026, 5, 15)), Some(dec("9800")));
    // A reading at or beyond the overflow, an earlier date, a negative reading are refused.
    refused(&mut k, &reading("C-HBM", d(2026, 6, 2), "10000"));
    refused(&mut k, &reading("C-HBM", d(2026, 5, 31), "300"));
    refused(&mut k, &reading("C-HBM", d(2026, 6, 2), "-1"));
    // Without overflow a counter never decreases.
    ok(&mut k, &reading("C-HBM2", d(2026, 4, 1), "500"));
    refused(&mut k, &reading("C-HBM2", d(2026, 4, 2), "499"));
    ok(&mut k, &reading("C-HBM2", d(2026, 4, 2), "500"));
    assert_eq!(k.state.maint.plans.latest("C-HBM2"), Some((d(2026, 4, 2), dec("500"))));
    // Unknown point refused; a reading is not reversed (a later reading corrects it).
    refused(&mut k, &reading("C-NONE", d(2026, 6, 2), "1"));
    let doc = ok(&mut k, &reading("C-HBM2", d(2026, 4, 3), "510"));
    refused(&mut k, &reverse(&doc.number, d(2026, 4, 3)));
}

#[test]
fn maintenance_107_performance_based_plan() {
    let mut k = kernel();
    // 500 hours from 9,500 at 2,000 hours a year: 91.25 -> 91 days (nearest) after 1 Apr =
    // 1 Jul; horizon 80 % of 91 days = 72.8 -> 73 days: 13 Jun.
    assert_eq!(next(&k, "P-CTR"), (d(2026, 7, 1), d(2026, 6, 13)));
    ok(&mut k, &reading("C-HBM", d(2026, 4, 1), "9500"));
    assert_eq!(next(&k, "P-CTR"), (d(2026, 7, 1), d(2026, 6, 13)));
    // 9,800 on 1 May: 200 hours left = 36.5 -> 37 days: 7 Jun; 67-day cycle x 80 % = 53.6 ->
    // 54 days: 25 May.
    ok(&mut k, &reading("C-HBM", d(2026, 5, 1), "9800"));
    assert_eq!(next(&k, "P-CTR"), (d(2026, 6, 7), d(2026, 5, 25)));
    // 10,200 (overflow) on 1 Jun: due reading passed, planned on the reading date; 61 days x
    // 80 % = 48.8 -> 49 days: 20 May.
    ok(&mut k, &reading("C-HBM", d(2026, 6, 1), "200"));
    assert_eq!(next(&k, "P-CTR"), (d(2026, 6, 1), d(2026, 5, 20)));
    let doc = ok(&mut k, &run(d(2026, 6, 1), &["P-CTR"]));
    assert_eq!(orders_of(&doc), vec![s("P-CTR-1")]);
    assert_eq!(calls(&k, "P-CTR")[0].due, [(s("C-HBM"), dec("10000"))].into_iter().collect());
    // Next due at 10,500: 300 hours from 10,200 = 54.75 -> 55 days after 1 Jun: 26 Jul.
    assert_eq!(next(&k, "P-CTR").0, d(2026, 7, 26));
}

#[test]
fn maintenance_108_multiple_counter_plan() {
    let mut k = kernel();
    // 6 months -> 1 Oct 2026; 1,000 hours at 1,000 a year -> 365 days -> 1 Apr 2027.
    assert_eq!(next(&k, "P-MIX-OR"), (d(2026, 10, 1), d(2026, 10, 1)));
    assert_eq!(next(&k, "P-MIX-AND"), (d(2027, 4, 1), d(2027, 4, 1)));
    // 900 hours by 1 Jul: 100 left = 36.5 -> 37 days (nearest, half up): 7 Aug.
    ok(&mut k, &reading("C-HBM2", d(2026, 7, 1), "900"));
    assert_eq!(next(&k, "P-MIX-OR").0, d(2026, 8, 7));
    assert_eq!(next(&k, "P-MIX-AND").0, d(2026, 10, 1));
    // All cycles restart with a call triggered by time: 400 hours on 30 Sep; the 6-month
    // cycle calls on 1 Oct; the counter restarts from the reading expected on 1 Oct,
    // 400 + 1,000 x 1 / 365 = 402.7397, so its next due reading is 1,402.7397.
    let mut k = kernel();
    ok(&mut k, &reading("C-HBM2", d(2026, 9, 30), "400"));
    assert_eq!(next(&k, "P-MIX-OR").0, d(2026, 10, 1));
    ok(&mut k, &run(d(2026, 10, 1), &["P-MIX-OR"]));
    assert_eq!(calls(&k, "P-MIX-OR")[0].due, [(s("C-HBM2"), dec("402.7397"))].into_iter().collect());
    // Next: time 1 Apr 2027; counter 1,002.7397 hours from 30 Sep at 1,000 a year = 366 days;
    // it restarts again at 400 + 1,000 x 183 / 365 = 901.3699.
    assert_eq!(next(&k, "P-MIX-OR").0, d(2027, 4, 1));
    let n =
        next_call(&k.config, &k.state, "P-MIX-OR", &calls(&k, "P-MIX-OR")).unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|b| panic!("{b:?}"));
    assert_eq!(n.due, [(s("C-HBM2"), dec("901.3699"))].into_iter().collect());
}

#[test]
fn maintenance_109_strategy_plan_packages() {
    let mut k = kernel();
    // Monthly steps from 1 Apr: calls of 1 Apr, 1 May, 1 Jun are made on 30 Jun (horizon 0).
    let doc = ok(&mut k, &run(d(2026, 6, 30), &["P-STRAT"]));
    assert_eq!(orders_of(&doc), vec![s("P-STRAT-1"), s("P-STRAT-2"), s("P-STRAT-3")]);
    let c = calls(&k, "P-STRAT");
    assert_eq!(c[0].packages, vec![s("M1")]);
    assert_eq!(c[2].packages, vec![s("M1"), s("M3")]);
    assert_eq!(c[2].planned, d(2026, 7, 1));
    // Month 1: 4,200. Month 3: inspection 4,200 + quarterly service 8 h x 600 = 4,800: 9,000.
    let o1 = &k.state.maint.orders["P-STRAT-1"];
    assert_eq!(o1.planned.values().copied().sum::<Decimal>(), dec("4200"));
    let o3 = &k.state.maint.orders["P-STRAT-3"];
    assert_eq!(o3.planned, cat(&[(ValueCategory::Labour, "7200"), (ValueCategory::Material, "300"), (ValueCategory::Service, "1500")]));
    // Month 12: only the annual package (higher hierarchy) although M1 and M3 are due too.
    let f = forecast(&k.config, &k.state, "P-STRAT", d(2027, 4, 1), d(2027, 4, 1)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(f.calls.len(), 1);
    assert_eq!(f.calls[0].call, 12);
    assert_eq!(f.calls[0].packages, vec![s("M12")]);
    assert_eq!(f.calls[0].total, dec("20000"));
    // A package without a cycle is refused.
    if let Some(st) = k.config.maint.strategies.get_mut("S-HBM") {
        st.packages.insert(s("M0"), Package { cycle: 0, offset: 0, hierarchy: 1 });
    }
    assert!(next_call(&k.config, &k.state, "P-STRAT", &calls(&k, "P-STRAT")).is_err());
}

#[test]
fn maintenance_110_call_creates_notification() {
    let mut k = kernel();
    let doc = ok(&mut k, &run(d(2026, 5, 1), &["P-NOTE"]));
    assert!(orders_of(&doc).is_empty());
    assert!(doc.lines.is_empty());
    let n = &k.state.maint.plans.notifications;
    assert_eq!(n.keys().cloned().collect::<Vec<_>>(), vec![s("P-NOTE-1"), s("P-NOTE-2")]);
    assert_eq!(n["P-NOTE-1"].object, "FL-MACH");
    assert_eq!(n["P-NOTE-1"].plan.as_deref(), Some("P-NOTE"));
    assert_eq!(calls(&k, "P-NOTE")[1].object, CallRef::Notification(s("P-NOTE-2")));
    assert!(k.state.maint.orders.is_empty());
}

#[test]
fn maintenance_111_manual_and_skipped_calls() {
    let mut k = kernel();
    let doc = ok(&mut k, &pr(PlanRequest::Call(ManualCall { plan: s("P-MAN"), date: d(2026, 4, 20), order: s("MAN-1") })));
    assert_eq!(orders_of(&doc), vec![s("MAN-1")]);
    assert_eq!(k.state.maint.orders["MAN-1"].planned.values().copied().sum::<Decimal>(), dec("4200"));
    // The manual call does not move the cycle.
    assert_eq!(next(&k, "P-MAN"), (d(2026, 5, 31), d(2026, 5, 1)));
    // Skip the first call: no order; the next cycle starts at its planned date 31 May.
    let doc = ok(&mut k, &pr(PlanRequest::Skip(SkipCall { plan: s("P-MAN"), date: d(2026, 5, 2) })));
    assert!(orders_of(&doc).is_empty());
    assert_eq!(calls(&k, "P-MAN")[0].object, CallRef::Skipped);
    assert_eq!(next(&k, "P-MAN"), (d(2026, 7, 30), d(2026, 6, 30)));
    let doc = ok(&mut k, &run(d(2026, 6, 30), &["P-MAN"]));
    assert_eq!(orders_of(&doc), vec![s("P-MAN-2")]);
    // A manual call with an existing number is refused.
    refused(&mut k, &pr(PlanRequest::Call(ManualCall { plan: s("P-MAN"), date: d(2026, 7, 1), order: s("MAN-1") })));
}

#[test]
fn maintenance_112_condition_limits_create_notification() {
    let mut k = kernel();
    ok(&mut k, &reading("T-BRG", d(2026, 5, 1), "75"));
    assert!(k.state.maint.plans.notifications.is_empty());
    ok(&mut k, &reading("T-BRG", d(2026, 5, 2), "92"));
    ok(&mut k, &reading("T-BRG", d(2026, 5, 3), "5"));
    let n = &k.state.maint.plans.notifications;
    assert_eq!(n.len(), 2);
    assert_eq!(n["T-BRG-N1"].object, "EQ-HBM");
    assert_eq!(n["T-BRG-N1"].date, d(2026, 5, 2));
    assert_eq!(n["T-BRG-N2"].point.as_deref(), Some("T-BRG"));
    // A measuring point may go down (it is not a counter).
    assert_eq!(k.state.maint.plans.latest("T-BRG"), Some((d(2026, 5, 3), dec("5"))));
}

#[test]
fn maintenance_113_cost_forecast_of_plans() {
    let k = kernel();
    // Strategy plan, 1 Apr 2026 to 30 Apr 2027: calls 1..11 (1 May 2026 .. 1 Mar 2027) and 12
    // (1 Apr 2027). Months 3, 6, 9 cost 9,000, the other eight 4,200, month 12 only 20,000.
    let f = forecast(&k.config, &k.state, "P-STRAT", d(2026, 4, 1), d(2027, 4, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(f.calls.len(), 12);
    assert_eq!(f.total, dec("80600"));
    assert_eq!(f.by_year, [(2026, dec("60600")), (2027, dec("20000"))].into_iter().collect());
    assert_eq!(f.by_category, cat(&[(ValueCategory::Labour, "40800"), (ValueCategory::Material, "3300"), (ValueCategory::Service, "36500")]));
    assert_eq!(f.cost_center.as_deref(), Some("CC-100"));
    // Time plan in the next year: fitter hours at 650 (2027-28). 90-day calls planned 30 Jun,
    // 28 Sep, 27 Dec 2026, 27 Mar, 25 Jun 2027: from 1 Apr 2027 to 30 Jun 2027 one call,
    // 4 h x 650 = 2,600 + 300 + 1,500 = 4,400.
    let f = forecast(&k.config, &k.state, "P-TIME", d(2027, 4, 1), d(2027, 6, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(f.calls.iter().map(|c| c.planned).collect::<Vec<_>>(), vec![d(2027, 6, 25)]);
    assert_eq!(f.total, dec("4400"));
}

#[test]
fn maintenance_114_plan_cost_history() {
    let mut k = kernel();
    ok(&mut k, &run(d(2026, 6, 12), &["P-TIME"]));
    ok(&mut k, &pr(PlanRequest::Call(ManualCall { plan: s("P-TIME"), date: d(2026, 6, 20), order: s("MAN-9") })));
    release(&mut k, Obj::order("P-TIME-1"), d(2026, 6, 15));
    release(&mut k, Obj::order("MAN-9"), d(2026, 6, 20));
    ok(&mut k, &journal(d(2026, 6, 25), vec![l("600500", "3000").order("P-TIME-1"), l("111400", "-3000")]));
    ok(&mut k, &journal(d(2026, 6, 26), vec![l("600500", "5100").order("MAN-9"), l("111400", "-5100")]));
    let h = plan_costs(&k.config, &k.state, "P-TIME");
    assert_eq!(h.orders.len(), 2);
    assert_eq!(h.orders[0].order, "P-TIME-1");
    assert_eq!(h.orders[0].planned_date, Some(d(2026, 6, 30)));
    assert_eq!((h.orders[0].planned, h.orders[0].actual), (dec("4200"), dec("3000")));
    assert_eq!((h.orders[1].planned, h.orders[1].actual), (dec("4200"), dec("5100")));
    assert_eq!((h.planned, h.actual), (dec("8400"), dec("8100")));
}
