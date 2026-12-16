//! Plant maintenance, maintenance scheduling (the maintenance spec rows MNT-015, MNT-115,
//! MNT-116): the single-cycle plan call that generates the preventive order and its postings
//! up to settlement, time scheduling with a fixed month length, and scheduling by a factory
//! calendar (cycles counted in working days). Every date and amount is worked out by hand in
//! the comments (INR; April-March year 2026).

mod maintenance_common;

use ledger_kernel::calendar::{weekday, CalendarError, FactoryCalendar};
use ledger_kernel::controlling::*;
use ledger_kernel::maint::plan::{due_calls, next_call, CallRec, Cycle, PlanRequest, Schedule, ScheduleRun, Scheduling, Shift};
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use maintenance_common::*;
use rust_decimal::Decimal;

/// The boring mill installed at P1-MACH-01 (cost centre CC-MACH) and 100 l hydraulic oil in
/// stock at 250 per litre (25,000).
fn base() -> Kernel {
    let mut k = kernel();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    stock_in(&mut k, "M-OIL", PLANT, "100", "25000", d(2026, 4, 1));
    k
}

/// Plant calendar FC-P1, 1 Apr 2026 to 31 Dec 2027: Monday to Saturday are working days; a
/// shutdown from Monday 4 May to Wednesday 6 May 2026; Sunday 10 May 2026 is an extra working
/// day.
fn calendar() -> FactoryCalendar {
    FactoryCalendar {
        description: s("Plant 1"),
        from: d(2026, 4, 1),
        to: d(2027, 12, 31),
        weekdays: (1..=6).collect(),
        days_off: [d(2026, 5, 4), d(2026, 5, 5), d(2026, 5, 6)].into_iter().collect(),
        extra_working_days: [d(2026, 5, 10)].into_iter().collect(),
    }
}

/// A scheduled plan on the boring mill with the quarterly service task list.
fn add_plan(k: &mut Kernel, id: &str, start: Date, schedule: Schedule) {
    k.config.maint.plans.insert(
        s(id),
        MaintenancePlan {
            object: s("EQ-HBM-01"),
            order_type: s("PREVENTIVE"),
            activity: Activity::Preventive,
            task_list: s("TL-HBM-Q"),
            start,
            cycle_months: 0,
            schedule: Some(schedule),
        },
    );
}

fn sched(cycle: Cycle, scheduling: Scheduling) -> Schedule {
    Schedule { cycles: vec![cycle], scheduling, ..Schedule::default() }
}

fn factory(cycle: Cycle) -> Schedule {
    Schedule { calendar: Some(s("FC-P1")), ..sched(cycle, Scheduling::FactoryCalendar) }
}

fn calls(k: &Kernel, plan: &str) -> Vec<CallRec> {
    k.state.maint.plans.calls.get(plan).cloned().unwrap_or_default()
}

/// Next call of a plan as scheduled now: (planned date, call date).
fn next(k: &Kernel, plan: &str) -> (Date, Date) {
    let n = next_call(&k.config, &k.state, plan, &calls(k, plan)).unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|b| panic!("{b:?}"));
    (n.planned, n.call_date)
}

fn next_err(k: &Kernel, plan: &str) -> &'static str {
    match next_call(&k.config, &k.state, plan, &calls(k, plan)) {
        Err(e) => reason(e),
        Ok(x) => panic!("expected a rejection, got {x:?}"),
    }
}

fn run(date: Date, plans: &[&str]) -> Request {
    mreq(MaintRequest::Plan(Box::new(PlanRequest::Schedule(ScheduleRun { date, plans: plans.iter().map(|x| s(x)).collect() }))))
}

fn orders_of(doc: &Document) -> Vec<String> {
    doc.maint
        .as_deref()
        .map(|r| r.events.iter().filter_map(|e| if let MaintEvent::Order(o) = e { Some(o.order.clone()) } else { None }).collect())
        .unwrap_or_default()
}

#[test]
fn maintenance_015_plan_call_generates_the_preventive_order() {
    let mut k = base();
    // Plan MP-HBM: every 3 months from 15 Apr 2026: due 15 Apr, 15 Jul, 15 Oct 2026 and
    // 15 Jan 2027 within the year.
    assert_eq!(due_dates(&k.config, "MP-HBM", d(2026, 4, 1), d(2027, 3, 31)), vec![d(2026, 4, 15), d(2026, 7, 15), d(2026, 10, 15), d(2027, 1, 15)]);
    // A date that is not a due date is refused.
    let call = |due: Date, order: &str| mreq(MaintRequest::PlanCall(PlanCall { plan: s("MP-HBM"), due, order: s(order), date: d(2026, 7, 1) }));
    assert_eq!(reason(refused(&mut k, &call(d(2026, 7, 16), "MO-X"))), "the date is not a due date of the plan");
    // The call for 15 Jul 2026 on 1 Jul creates the preventive order MO-P2.
    let doc = ok(&mut k, &call(d(2026, 7, 15), "MO-P2"));
    assert!(doc.lines.is_empty(), "creating the order posts nothing");
    assert_eq!(k.state.maint.calls.get(&(s("MP-HBM"), d(2026, 7, 15))), Some(&s("MO-P2")));
    let o = order_of(&k, "MO-P2");
    assert_eq!(o.kind, MaintKind::Preventive);
    assert_eq!(o.activity, Activity::Preventive);
    assert_eq!(o.object.as_deref(), Some("EQ-HBM-01"));
    assert_eq!(o.created, d(2026, 7, 1));
    // Planned costs from the task list: 6 fitter hours x 800 = 4,800; 20 l oil x 250 = 5,000;
    // total 9,800.
    assert_eq!(o.planned, [(ValueCategory::Labour, dec("4800")), (ValueCategory::Material, dec("5000"))].into_iter().collect());
    // Settlement rule from the object: 100 % to CC-MACH (the cost centre of P1-MACH, parent
    // of the installation location).
    assert_eq!(o.rules, vec![MaintRule::full(Receiver::CostCenter(s("CC-MACH")))]);
    // The same due date is not called twice.
    assert_eq!(reason(refused(&mut k, &call(d(2026, 7, 15), "MO-Y"))), "the plan was already called for this date");
    // Actual costs: oil issued 20 l x 250 = 5,000 (Dr consumption 510900 on MO-P2, Cr stock
    // 441400); 6 fitter hours x 800 = 4,800 confirmed (same profit centre: no ledger lines).
    release(&mut k, "MO-P2", d(2026, 7, 1));
    let i = ok(&mut k, &issue("MO-P2", d(2026, 7, 15), "M-OIL", PLANT, "20"));
    assert_eq!(by_account(&i), amounts(&[("510900", "5000"), ("441400", "-5000")]));
    let c = ok(&mut k, &confirm("MO-P2", d(2026, 7, 15), "CC-MAINT", "6", false));
    assert!(c.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::order("MO-P2")), amounts(&[("510900", "5000"), ("943000", "4800")]));
    // Settlement by the generated rule: 9,800 to CC-MACH on the internal settlement element,
    // the order is empty; same profit centre, so no ledger lines.
    let st = ok(&mut k, &msettle("MO-P2", d(2026, 7, 31), true));
    assert!(st.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "9800")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-P2")), zero());
}

#[test]
fn maintenance_115_time_scheduling_with_a_fixed_month_length() {
    let mut k = base();
    let start = d(2027, 1, 1);
    // Key date (the default): one month after 1 Jan 2027 is 1 Feb 2027.
    add_plan(&mut k, "P-KEY", start, sched(Cycle::Months(1), Scheduling::KeyDate));
    add_plan(&mut k, "P-DEF", start, Schedule { cycles: vec![Cycle::Months(1)], ..Schedule::default() });
    assert_eq!(next(&k, "P-KEY").0, d(2027, 2, 1));
    assert_eq!(next(&k, "P-DEF").0, d(2027, 2, 1));
    // Time scheduling: a month is 30 days: 1 Jan + 30 = 31 Jan 2027.
    add_plan(&mut k, "P-T30", start, sched(Cycle::Months(1), Scheduling::Time));
    assert_eq!(next(&k, "P-T30"), (d(2027, 1, 31), d(2027, 1, 1)));
    // 12 months = 360 days: 1 Jan 2027 + 360 = 27 Dec 2027 (not 1 Jan 2028).
    add_plan(&mut k, "P-T12M", start, sched(Cycle::Months(12), Scheduling::Time));
    assert_eq!(next(&k, "P-T12M").0, d(2027, 12, 27));
    // A month of a year / 12 = 365 / 12 days: 12 months = 365 days (1 Jan 2028); 6 months =
    // 182.5 days, rounded half up to 183: 3 Jul 2027.
    let year12 = Decimal::from(365) / Decimal::from(12);
    add_plan(&mut k, "P-Y12", start, Schedule { month_days: Some(year12), ..sched(Cycle::Months(12), Scheduling::Time) });
    add_plan(&mut k, "P-Y6", start, Schedule { month_days: Some(year12), ..sched(Cycle::Months(6), Scheduling::Time) });
    assert_eq!(next(&k, "P-Y12").0, d(2028, 1, 1));
    assert_eq!(next(&k, "P-Y6").0, d(2027, 7, 3));
    // The cycle factor scales the days: 2 months x 0.5 x 30 = 30 days: 31 Jan 2027.
    add_plan(&mut k, "P-HALF", start, Schedule { factor: Some(dec("0.5")), ..sched(Cycle::Months(2), Scheduling::Time) });
    assert_eq!(next(&k, "P-HALF").0, d(2027, 1, 31));
    // Day cycles are the same in every variant: 45 days = 15 Feb 2027.
    add_plan(&mut k, "P-D45", start, sched(Cycle::Days(45), Scheduling::Time));
    assert_eq!(next(&k, "P-D45").0, d(2027, 2, 15));
    // A month length of zero is refused.
    add_plan(&mut k, "P-ZERO", start, Schedule { month_days: Some(Decimal::ZERO), ..sched(Cycle::Months(1), Scheduling::Time) });
    assert!(matches!(next_call(&k.config, &k.state, "P-ZERO", &[]), Err(Rejection::NotPositive(_))));
    refused(&mut k, &run(d(2027, 1, 1), &["P-ZERO"]));
    // Deadline monitoring on 31 Jan 2027 (horizon 0, no completion requirement): call 1 (from
    // 1 Jan, planned 31 Jan) and call 2 (from 31 Jan, planned 31 Jan + 30 = 2 Mar 2027); the
    // key-date plan would plan 1 Feb and 1 Mar.
    let doc = ok(&mut k, &run(d(2027, 1, 31), &["P-T30"]));
    assert_eq!(orders_of(&doc), vec![s("P-T30-1"), s("P-T30-2")]);
    assert!(doc.lines.is_empty());
    let c = calls(&k, "P-T30");
    assert_eq!(c.iter().map(|x| x.planned).collect::<Vec<_>>(), vec![d(2027, 1, 31), d(2027, 3, 2)]);
    // The tolerance base of a time-scheduled month is the fixed 30 days.
    assert!(c.iter().all(|x| x.cycle_days == 30));
    // The generated orders carry the task list's planned costs: 4,800 + 5,000 = 9,800.
    assert_eq!(order_of(&k, "P-T30-2").planned.values().copied().sum::<Decimal>(), dec("9800"));
}

#[test]
fn maintenance_116_scheduling_by_the_factory_calendar() {
    let mut k = base();
    k.config.maint.calendars.insert(s("FC-P1"), calendar());
    // 1 Apr 2026 is a Wednesday.
    assert_eq!(weekday(d(2026, 4, 1)), 3);
    // 30 working days from Wednesday 1 Apr 2026 (working day number 0): 1-4 Apr (4 days,
    // numbers 0-3), then four Monday-Saturday weeks 6 Apr - 2 May (24 days, numbers 4-27);
    // 4-6 May are the shutdown; Thu 7 May = 28, Fri 8 May = 29, Sat 9 May = 30. Planned
    // Saturday 9 May 2026 (the calendar would give 1 May).
    add_plan(&mut k, "P-FC", d(2026, 4, 1), Schedule { late: Shift { tolerance: dec("10"), factor: dec("50") }, ..factory(Cycle::Days(30)) });
    add_plan(&mut k, "P-CAL", d(2026, 4, 1), sched(Cycle::Days(30), Scheduling::KeyDate));
    assert_eq!(next(&k, "P-FC"), (d(2026, 5, 9), d(2026, 4, 1)));
    assert_eq!(next(&k, "P-CAL").0, d(2026, 5, 1));
    // A month is 30 working days: the same date.
    add_plan(&mut k, "P-FCM", d(2026, 4, 1), factory(Cycle::Months(1)));
    assert_eq!(next(&k, "P-FCM").0, d(2026, 5, 9));
    // A start on a day off counts from the next working day: from Sunday 5 Apr, one working
    // day after Monday 6 Apr is Tuesday 7 Apr.
    add_plan(&mut k, "P-SUN", d(2026, 4, 5), factory(Cycle::Days(1)));
    assert_eq!(next(&k, "P-SUN").0, d(2026, 4, 7));
    // Calls up to 11 Jun: call 1 planned 9 May (number 30); call 2 from 9 May: Sun 10 May is
    // an extra working day (31), 11-16 May (32-37), 18-23 May (38-43), 25-30 May (44-49),
    // 1-6 Jun (50-55), 8-12 Jun (56-60): Friday 12 Jun 2026.
    let due = due_calls(&k.config, &k.state, "P-FC", d(2026, 6, 11), 10).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(due.iter().map(|n| n.planned).collect::<Vec<_>>(), vec![d(2026, 5, 9), d(2026, 6, 12)]);
    // Deadline monitoring on 1 Apr: order P-FC-1 for 9 May.
    let doc = ok(&mut k, &run(d(2026, 4, 1), &["P-FC"]));
    assert_eq!(orders_of(&doc), vec![s("P-FC-1")]);
    assert_eq!(calls(&k, "P-FC")[0].planned, d(2026, 5, 9));
    // Completed late on Monday 18 May: 8 working days after 9 May (10, 11-16, 18), beyond the
    // tolerance of 10 % of 30 = 3 working days; the late shift moves the next cycle by 50 % of
    // 8 = 4 working days: from Wednesday 13 May (number 34); planned number 64 = Wednesday
    // 17 Jun 2026 (12 Jun = 60, 13 Jun = 61, 15-17 Jun = 62-64). The call horizon (0) counts
    // from the completion date.
    release(&mut k, "P-FC-1", d(2026, 4, 2));
    ok(&mut k, &status("P-FC-1", d(2026, 5, 18), StatusAction::TechnicallyComplete));
    assert_eq!(next(&k, "P-FC"), (d(2026, 6, 17), d(2026, 5, 18)));
    let doc = ok(&mut k, &run(d(2026, 5, 18), &["P-FC"]));
    assert_eq!(orders_of(&doc), vec![s("P-FC-2")]);
    let c = calls(&k, "P-FC");
    assert_eq!((c[1].basis, c[1].planned, c[1].cycle_days), (d(2026, 5, 13), d(2026, 6, 17), 30));
}

#[test]
fn maintenance_116_factory_calendar_lookups_and_refusals() {
    let mut k = base();
    let cal = calendar();
    // Working days: a Saturday works, a Sunday not, a shutdown day not, the extra Sunday does.
    assert!(cal.is_working(d(2026, 4, 4)));
    assert!(!cal.is_working(d(2026, 4, 5)));
    assert!(!cal.is_working(d(2026, 5, 4)));
    assert!(cal.is_working(d(2026, 5, 10)));
    // Factory day numbers: 1 Apr = 0; Sunday 5 Apr takes the number of Monday 6 Apr (4).
    assert_eq!(cal.factory_day(d(2026, 4, 1)), Ok(0));
    assert_eq!(cal.factory_day(d(2026, 4, 5)), Ok(4));
    assert_eq!(cal.factory_day(d(2026, 4, 6)), Ok(4));
    assert_eq!(cal.working_days_between(d(2026, 5, 9), d(2026, 5, 18)), Ok(8));
    assert_eq!(cal.add_working_days(d(2026, 5, 9), -30), Ok(d(2026, 4, 1)));
    // Outside the calendar.
    assert_eq!(cal.factory_day(d(2026, 3, 31)), Err(CalendarError::Outside));
    assert_eq!(cal.date_of(-1), Err(CalendarError::Outside));
    assert_eq!(cal.add_working_days(d(2026, 4, 1), -1), Err(CalendarError::Outside));
    // An end before the start or a weekday outside 1..7 is not a valid calendar.
    assert_eq!(FactoryCalendar { to: d(2026, 3, 1), ..calendar() }.check(), Err(CalendarError::Invalid));
    assert_eq!(FactoryCalendar { weekdays: [0].into_iter().collect(), ..calendar() }.check(), Err(CalendarError::Invalid));

    // A factory-calendar plan needs a known, valid calendar.
    add_plan(&mut k, "P-NOCAL", d(2026, 4, 1), sched(Cycle::Days(30), Scheduling::FactoryCalendar));
    assert_eq!(next_err(&k, "P-NOCAL"), "factory calendar scheduling needs a factory calendar");
    add_plan(&mut k, "P-FC", d(2026, 4, 1), factory(Cycle::Days(30)));
    assert_eq!(next_err(&k, "P-FC"), "unknown factory calendar");
    refused(&mut k, &run(d(2026, 4, 1), &["P-FC"]));
    k.config.maint.calendars.insert(s("FC-P1"), FactoryCalendar { to: d(2026, 3, 1), ..calendar() });
    assert_eq!(next_err(&k, "P-FC"), "the factory calendar is not valid");
    k.config.maint.calendars.insert(s("FC-P1"), calendar());
    assert_eq!(next(&k, "P-FC").0, d(2026, 5, 9));
    // A planned date beyond the calendar's end is refused: 60 working days from 1 Nov 2027
    // pass 31 Dec 2027.
    add_plan(&mut k, "P-LATE", d(2027, 11, 1), factory(Cycle::Days(60)));
    assert_eq!(next_err(&k, "P-LATE"), "the date is outside the factory calendar");
    // A cycle shorter than one working day after the factor is refused.
    add_plan(&mut k, "P-TINY", d(2026, 4, 1), Schedule { factor: Some(dec("0.01")), ..factory(Cycle::Days(30)) });
    assert_eq!(next_err(&k, "P-TINY"), "the cycle is shorter than one day");
}
