//! Preventive maintenance (the maintenance spec section H): maintenance plans with time,
//! performance (counter) and strategy cycles, the call horizon, completion-dependent
//! scheduling with shift factors and tolerances, the completion requirement, the deadline
//! monitoring run that calls orders or notifications, manual and skipped calls, measurement
//! points and counter readings with condition limits, and the cost side: planned costs of the
//! generated orders, the cost forecast of plans and the planned / actual history of a plan.
//!
//! A plan with a `schedule` is scheduled call by call from the calls already recorded on the
//! documents: the next planned date counts from the previous planned date, shifted when the
//! previous order was completed late or early beyond the tolerance. Nothing here reads a clock:
//! the run date is part of the request.

use super::*;
use crate::calendar::FactoryCalendar;

// ---------------------------------------------------------------- configuration

/// Unit of the cycles of a maintenance strategy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CycleUnit {
    #[default]
    Days,
    Months,
}

/// A cycle of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cycle {
    /// Time cycle in days.
    Days(u32),
    /// Time cycle in months (day kept, capped at the month's end).
    Months(u32),
    /// Performance cycle: every `interval` units on the counter of a measuring point.
    Counter { point: String, interval: Decimal },
}

/// How the cycles of a multiple-counter plan combine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Link {
    /// The first cycle due decides (whichever comes first).
    #[default]
    Or,
    /// All cycles must be due (whichever comes last).
    And,
}

/// Shift of the next planned date when the previous order is completed late or early: no
/// shift while the deviation is within `tolerance` percent of the cycle; beyond it the next
/// date moves by `factor` percent of the deviation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shift {
    #[serde(default)]
    pub tolerance: Decimal,
    #[serde(default)]
    pub factor: Decimal,
}

/// What a call of the plan creates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallObject {
    #[default]
    Order,
    /// A maintenance notification (no cost object, no planned costs).
    Notification,
}

/// How the time cycles of a plan become dates (scheduling indicator, MNT-115, MNT-116).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scheduling {
    /// Key date: month cycles follow the calendar (day kept, capped at the month's end); day
    /// cycles count calendar days.
    #[default]
    KeyDate,
    /// Time: every month has the same fixed length in days (`month_days`, default 30); cycles
    /// count calendar days.
    Time,
    /// Factory calendar: cycles count working days of the plan's factory calendar (a month
    /// is `month_days` working days); planned dates are always working days.
    FactoryCalendar,
}

/// Scheduling parameters of a maintenance plan (MNT-100..MNT-111).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// Cycles; empty = the plan's `cycle_months`.
    #[serde(default)]
    pub cycles: Vec<Cycle>,
    #[serde(default)]
    pub link: Link,
    /// Maintenance strategy: the cycles are the strategy's packages.
    #[serde(default)]
    pub strategy: Option<String>,
    /// Task list of each strategy package (added to the plan's task list when the package is
    /// due).
    #[serde(default)]
    pub packages: BTreeMap<String, String>,
    /// Call horizon in percent of the cycle: the call is made when this share of the cycle
    /// from its start has passed (0 = at the start, 100 = on the planned date).
    #[serde(default)]
    pub horizon: Decimal,
    /// Cycle modification factor (1 = as configured; 0.5 = twice as often).
    #[serde(default)]
    pub factor: Option<Decimal>,
    #[serde(default)]
    pub late: Shift,
    #[serde(default)]
    pub early: Shift,
    /// The next call waits until the order of the previous call is technically complete.
    #[serde(default)]
    pub completion_required: bool,
    #[serde(default)]
    pub call_object: CallObject,
    /// Counter totals at the start of the plan, per measuring point.
    #[serde(default)]
    pub start_readings: BTreeMap<String, Decimal>,
    /// Scheduling indicator of the time cycles (MNT-115, MNT-116); default key date (calendar
    /// months), as before.
    #[serde(default)]
    pub scheduling: Scheduling,
    /// Length of a month in days for time and factory-calendar scheduling (default 30; a year
    /// / 12 is 365 / 12).
    #[serde(default)]
    pub month_days: Option<Decimal>,
    /// Factory calendar (identifier in `maint.calendars`) of factory-calendar scheduling.
    #[serde(default)]
    pub calendar: Option<String>,
}

/// A package of a maintenance strategy: due every `cycle` units after `offset`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub cycle: u32,
    #[serde(default)]
    pub offset: u32,
    /// When packages of different hierarchy are due together, only the highest is called
    /// (the larger job contains the smaller one).
    #[serde(default)]
    pub hierarchy: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Strategy {
    pub description: String,
    #[serde(default)]
    pub unit: CycleUnit,
    #[serde(default)]
    pub packages: BTreeMap<String, Package>,
}

/// Measuring point or counter of a technical object (MNT-106, MNT-112).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuringPoint {
    pub object: String,
    pub description: String,
    /// A counter (cumulative, never decreasing) rather than a measuring point.
    #[serde(default)]
    pub counter: bool,
    /// Estimated performance per year (counter), for scheduling.
    #[serde(default)]
    pub annual: Option<Decimal>,
    /// The counter restarts at zero after this reading.
    #[serde(default)]
    pub overflow: Option<Decimal>,
    /// Limits of a measuring point: a reading outside them creates a notification.
    #[serde(default)]
    pub lower: Option<Decimal>,
    #[serde(default)]
    pub upper: Option<Decimal>,
}

// ---------------------------------------------------------------- requests

/// Measurement document: a reading of a measuring point or counter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub point: String,
    pub date: Date,
    pub value: Decimal,
}

/// Deadline monitoring: calls every scheduled plan (or the listed ones) whose call date is on
/// or before `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub date: Date,
    #[serde(default)]
    pub plans: Vec<String>,
}

/// Call out of the cycle; the schedule is not moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualCall {
    pub plan: String,
    pub date: Date,
    pub order: String,
}

/// The next scheduled call is skipped: no order, the following call counts from its planned
/// date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipCall {
    pub plan: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanRequest {
    Reading(Reading),
    Schedule(ScheduleRun),
    Call(ManualCall),
    Skip(SkipCall),
}

impl PlanRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Reading(_) => "MaintReading",
            Self::Schedule(_) => "MaintScheduling",
            Self::Call(_) => "MaintManualCall",
            Self::Skip(_) => "MaintSkipCall",
        }
    }
}

// ---------------------------------------------------------------- records

/// What a scheduled call created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallRef {
    Order(String),
    Notification(String),
    Skipped,
}

/// A scheduled call of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRec {
    /// Call number (for strategies: the step of the smallest package cycle).
    pub call: u32,
    /// Start of the cycle the call belongs to.
    pub basis: Date,
    pub planned: Date,
    pub called: Date,
    #[serde(default)]
    pub packages: Vec<String>,
    /// Counter totals from which the next interval counts.
    #[serde(default)]
    pub due: BTreeMap<String, Decimal>,
    /// Configured length of the cycle in days (without the cycle factor): the base of the
    /// shift tolerance.
    #[serde(default)]
    pub cycle_days: i64,
    pub object: CallRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanEvent {
    Reading {
        point: String,
        date: Date,
        value: Decimal,
        /// Counter total after the reading (overflow added).
        total: Decimal,
    },
    Called {
        plan: String,
        call: Box<CallRec>,
    },
    Manual {
        plan: String,
        date: Date,
        order: String,
    },
    /// Notification created by a plan call or by a reading outside the limits.
    Notified {
        notification: String,
        object: String,
        date: Date,
        #[serde(default)]
        plan: Option<String>,
        #[serde(default)]
        point: Option<String>,
    },
}

/// A notification created by preventive maintenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanNotification {
    pub object: String,
    pub date: Date,
    pub plan: Option<String>,
    pub point: Option<String>,
}

/// Plan state re-derived from the documents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanState {
    /// Readings per measuring point: (date, value entered, counter total).
    pub readings: BTreeMap<String, Vec<(Date, Decimal, Decimal)>>,
    /// Scheduled calls per plan, in call order.
    pub calls: BTreeMap<String, Vec<CallRec>>,
    /// Manual calls per plan: (date, order).
    pub manual: BTreeMap<String, Vec<(Date, String)>>,
    pub notifications: BTreeMap<String, PlanNotification>,
}

impl PlanState {
    pub(super) fn record(&mut self, e: &PlanEvent, s: Decimal) {
        // Plan events are fixed records (no reversal): only the positive sign changes state.
        if s <= Decimal::ZERO {
            return;
        }
        match e {
            PlanEvent::Reading { point, date, value, total } => self.readings.entry(point.clone()).or_default().push((*date, *value, *total)),
            PlanEvent::Called { plan, call } => self.calls.entry(plan.clone()).or_default().push((**call).clone()),
            PlanEvent::Manual { plan, date, order } => self.manual.entry(plan.clone()).or_default().push((*date, order.clone())),
            PlanEvent::Notified { notification, object, date, plan, point } => {
                self.notifications
                    .insert(notification.clone(), PlanNotification { object: object.clone(), date: *date, plan: plan.clone(), point: point.clone() });
            }
        }
    }

    /// Latest reading of a point: (date, total).
    pub fn latest(&self, point: &str) -> Option<(Date, Decimal)> {
        self.readings.get(point).and_then(|v| v.last()).map(|(d, _, t)| (*d, *t))
    }

    /// Counter total of a point on a date (latest reading on or before it).
    pub fn total_on(&self, point: &str, date: Date) -> Option<Decimal> {
        self.readings.get(point)?.iter().rev().find(|(d, _, _)| *d <= date).map(|(_, _, t)| *t)
    }
}

// ---------------------------------------------------------------- lookups

fn plan<'a>(cfg: &'a Config, id: &str) -> R<(&'a MaintenancePlan, &'a Schedule)> {
    let p = cfg.maint.plans.get(id).ok_or_else(|| rule(id, "unknown maintenance plan"))?;
    let s = p.schedule.as_ref().ok_or_else(|| rule(id, "the plan has no schedule"))?;
    Ok((p, s))
}

fn point<'a>(cfg: &'a Config, id: &str) -> R<&'a MeasuringPoint> {
    cfg.maint.points.get(id).ok_or_else(|| rule(id, "unknown measuring point"))
}

/// Date on which an order became technically complete (still complete or closed now).
pub fn completed_on(st: &State, order: &str) -> Option<Date> {
    if !matches!(status(st, order), Status::TechnicallyComplete | Status::Closed) {
        return None;
    }
    let target = Obj::order(order);
    for n in st.order.iter().rev() {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() {
            continue;
        }
        let Some(rec) = d.controlling.as_deref() else { continue };
        let hit = rec
            .events
            .iter()
            .any(|e| matches!(e, crate::controlling::ControllingEvent::Status { object, action: StatusAction::TechnicallyComplete } if *object == target));
        if hit {
            return Some(d.date);
        }
    }
    None
}

// ---------------------------------------------------------------- scheduling

/// The next call of a plan as scheduled now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextCall {
    pub call: u32,
    pub basis: Date,
    pub planned: Date,
    /// Date from which the call is made (call horizon).
    pub call_date: Date,
    pub packages: Vec<String>,
    pub due: BTreeMap<String, Decimal>,
    /// Configured cycle length in days (without the factor).
    pub cycle_days: i64,
}

/// Why no next call can be scheduled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The order of the previous call is not technically complete (completion requirement).
    Completion(String),
    /// A performance cycle cannot be estimated (no annual estimate and the counter has not
    /// reached the due reading).
    NotDue,
}

fn factor(s: &Schedule) -> R<Decimal> {
    let f = s.factor.unwrap_or(Decimal::ONE);
    if f <= Decimal::ZERO {
        return Err(Rejection::NotPositive("cycle modification factor"));
    }
    Ok(f)
}

/// Checked decimal arithmetic: an overflow refuses the request.
fn ck(x: Option<Decimal>) -> R<Decimal> {
    x.ok_or(Rejection::Overflow)
}

/// Start of the next cycle, the counter readings it starts from and the date the call
/// horizon counts from.
struct Basis {
    date: Date,
    due: BTreeMap<String, Decimal>,
    horizon_from: Date,
}

/// Whole days, rounded to the nearest day (half a day up).
fn days_of(x: Decimal) -> R<i64> {
    use rust_decimal::prelude::ToPrimitive;
    x.round_dp_with_strategy(0, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
        .to_i64()
        .filter(|d| d.abs() < 1_000_000)
        .ok_or(Rejection::Overflow)
}

/// How the time cycles of one plan become dates (scheduling indicator, MNT-115, MNT-116).
struct Scale<'a> {
    mode: Scheduling,
    /// Days (working days with a factory calendar) per month.
    month_days: Decimal,
    cal: Option<(&'a str, &'a FactoryCalendar)>,
}

fn scale<'a>(cfg: &'a Config, plan_id: &str, s: &'a Schedule) -> R<Scale<'a>> {
    let month_days = s.month_days.unwrap_or(Decimal::from(30));
    if month_days <= Decimal::ZERO {
        return Err(Rejection::NotPositive("days per month"));
    }
    let cal = match s.scheduling {
        Scheduling::FactoryCalendar => {
            let id = s.calendar.as_deref().ok_or_else(|| rule(plan_id, "factory calendar scheduling needs a factory calendar"))?;
            let c = cfg.maint.calendars.get(id).ok_or_else(|| rule(id, "unknown factory calendar"))?;
            c.check().map_err(|e| rule(id, e.reason()))?;
            Some((id, c))
        }
        Scheduling::KeyDate | Scheduling::Time => None,
    };
    Ok(Scale { mode: s.scheduling, month_days, cal })
}

impl Scale<'_> {
    /// Length of `n` units scaled by `f` in whole days (working days with a factory
    /// calendar); a month is `month_days` days.
    fn length(&self, unit: CycleUnit, n: u32, f: Decimal) -> R<i64> {
        let x = ck(Decimal::from(n).checked_mul(f))?;
        let x = match unit {
            CycleUnit::Days => x,
            CycleUnit::Months => ck(x.checked_mul(self.month_days))?,
        };
        days_of(x)
    }

    /// The date `n` days after `d`: working days with a factory calendar (a day off counts
    /// from the next working day), else calendar days.
    fn shift(&self, d: Date, n: i64) -> R<Date> {
        match self.cal {
            Some((id, c)) => c.add_working_days(d, n).map_err(|e| rule(id, e.reason())),
            None => Ok(d.add_days(n)),
        }
    }

    /// Days from `a` to `b`: working days with a factory calendar, else calendar days.
    fn between(&self, a: Date, b: Date) -> R<i64> {
        match self.cal {
            Some((id, c)) => c.working_days_between(a, b).map_err(|e| rule(id, e.reason())),
            None => Ok(a.days_until(b)),
        }
    }

    /// Configured length of a cycle in days (without the cycle factor): the base of the shift
    /// tolerance.
    fn nominal(&self, basis: Date, unit: CycleUnit, n: u32) -> R<i64> {
        match (self.mode, unit) {
            (Scheduling::KeyDate, CycleUnit::Months) => Ok(basis.days_until(orders::add_months(basis, n))),
            _ => self.length(unit, n, Decimal::ONE),
        }
    }
}

/// Date one time cycle after `basis`. Key date: days scaled by the factor; months kept by the
/// calendar (the factor scales the number of months). Time: a fixed day count per month.
/// Factory calendar: the same count in working days.
fn after(sc: &Scale, basis: Date, unit: CycleUnit, n: u32, f: Decimal) -> R<Date> {
    if n == 0 {
        return Err(rule(format!("{basis}"), "a cycle of zero length is not allowed"));
    }
    let d = match (sc.mode, unit) {
        (Scheduling::KeyDate, CycleUnit::Months) => {
            // The factor scales the number of months (rounded to whole months).
            let m = u32::try_from(days_of(ck(Decimal::from(n).checked_mul(f))?)?).map_err(|_| Rejection::Overflow)?;
            orders::add_months(basis, m)
        }
        _ => {
            let len = sc.length(unit, n, f)?;
            if len < 1 {
                return Err(rule(format!("{basis}"), "the cycle is shorter than one day"));
            }
            sc.shift(basis, len)?
        }
    };
    if d <= basis {
        return Err(rule(format!("{basis}"), "the cycle is shorter than one day"));
    }
    Ok(d)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Start of the next cycle: the previous planned date, moved by the shift factor when the
/// previous order was completed late or early beyond the tolerance (MNT-104).
fn basis(cfg: &Config, st: &State, p: &MaintenancePlan, s: &Schedule, sc: &Scale, calls: &[CallRec]) -> R<Result<Basis, Blocked>> {
    let Some(last) = calls.last() else {
        return Ok(Ok(Basis { date: p.start, due: s.start_readings.clone(), horizon_from: p.start }));
    };
    let mut b = Basis { date: last.planned, due: last.due.clone(), horizon_from: last.planned };
    let CallRef::Order(o) = &last.object else { return Ok(Ok(b)) };
    let Some(done) = completed_on(st, o) else {
        if s.completion_required {
            return Ok(Err(Blocked::Completion(o.clone())));
        }
        return Ok(Ok(b));
    };
    let hundred = Decimal::ONE_HUNDRED;
    // Date: the deviation is measured against the configured cycle (in working days with a
    // factory calendar).
    let dev = sc.between(last.planned, done)?;
    let cycle = Decimal::from(if last.cycle_days > 0 { last.cycle_days } else { last.basis.days_until(last.planned).max(1) });
    let shift = if dev > 0 { s.late } else { s.early };
    let dv = Decimal::from(dev);
    let beyond = ck(dv.abs().checked_mul(hundred))? > ck(shift.tolerance.checked_mul(cycle))?;
    if dev != 0 && beyond && !shift.factor.is_zero() {
        b.date = sc.shift(b.date, days_of(ck(dv.checked_mul(shift.factor).and_then(|x| x.checked_div(hundred)))?)?)?;
        b.horizon_from = done;
    }
    // Counters: the deviation of the reading at completion from the due reading, against the
    // configured interval.
    for c in &s.cycles {
        let Cycle::Counter { point: pid, interval } = c else { continue };
        let (Some(due), Some(at)) = (b.due.get(pid).copied(), st.maint.plans.total_on(pid, done)) else { continue };
        let dev = ck(at.checked_sub(due))?;
        let shift = if dev > Decimal::ZERO { s.late } else { s.early };
        let beyond = ck(dev.abs().checked_mul(hundred))? > ck(shift.tolerance.checked_mul(*interval))?;
        if !dev.is_zero() && beyond && !shift.factor.is_zero() {
            let moved = ck(dev.checked_mul(shift.factor).and_then(|x| x.checked_div(hundred)).and_then(|x| x.checked_add(due)))?;
            b.due.insert(pid.clone(), crate::engine::round_to(moved, 4));
        }
    }
    let _ = cfg;
    Ok(Ok(b))
}

/// Next call of a scheduled plan from the calls recorded so far (`calls`), or why there is
/// none.
pub fn next_call(cfg: &Config, st: &State, plan_id: &str, calls: &[CallRec]) -> R<Result<NextCall, Blocked>> {
    let (p, s) = plan(cfg, plan_id)?;
    let f = factor(s)?;
    let sc = scale(cfg, plan_id, s)?;
    let (base_date, base_due, horizon_from) = match basis(cfg, st, p, s, &sc, calls)? {
        Ok(b) => (b.date, b.due, b.horizon_from),
        Err(b) => return Ok(Err(b)),
    };
    let last_call = calls.last().map(|c| c.call).unwrap_or(0);
    let (call, planned, packages, due, cycle_days) = if let Some(sid) = &s.strategy {
        let strat = cfg.maint.strategies.get(sid).ok_or_else(|| rule(sid.clone(), "unknown maintenance strategy"))?;
        if let Some((k, _)) = strat.packages.iter().find(|(_, k)| k.cycle == 0) {
            return Err(rule(k.clone(), "a strategy package needs a cycle of at least one unit"));
        }
        let step = strat.packages.values().fold(0, |g, k| gcd(gcd(g, k.cycle), k.offset));
        if step == 0 {
            return Err(rule(sid.clone(), "the strategy has no package cycle"));
        }
        let mut n = last_call;
        let mut found = None;
        for _ in 0..10_000 {
            n = n.checked_add(1).ok_or(Rejection::Overflow)?;
            let elapsed = u64::from(n) * u64::from(step);
            let due: Vec<(&String, &Package)> = strat
                .packages
                .iter()
                .filter(|(_, k)| k.cycle > 0 && elapsed > u64::from(k.offset) && (elapsed - u64::from(k.offset)) % u64::from(k.cycle) == 0)
                .collect();
            if let Some(top) = due.iter().map(|(_, k)| k.hierarchy).max() {
                found = Some(due.into_iter().filter(|(_, k)| k.hierarchy == top).map(|(id, _)| id.clone()).collect::<Vec<_>>());
                break;
            }
        }
        let pk = found.ok_or_else(|| rule(sid.clone(), "no package of the strategy falls due"))?;
        let steps = (n - last_call).checked_mul(step).ok_or(Rejection::Overflow)?;
        let nominal = sc.nominal(base_date, strat.unit, steps)?;
        (n, after(&sc, base_date, strat.unit, steps, f)?, pk, BTreeMap::new(), nominal)
    } else {
        let cycles: Vec<Cycle> = if s.cycles.is_empty() {
            if p.cycle_months == 0 {
                return Err(rule(plan_id, "the plan has no cycle"));
            }
            vec![Cycle::Months(p.cycle_months)]
        } else {
            s.cycles.clone()
        };
        let mut dates = Vec::new();
        let mut nominal: Vec<i64> = Vec::new();
        let mut due = BTreeMap::new();
        let mut missing = false;
        let mut counter_dates: BTreeMap<String, Date> = BTreeMap::new();
        for c in &cycles {
            let d = match c {
                Cycle::Days(n) => {
                    nominal.push(i64::from(*n));
                    Some(after(&sc, base_date, CycleUnit::Days, *n, f)?)
                }
                Cycle::Months(n) => {
                    nominal.push(sc.nominal(base_date, CycleUnit::Months, *n)?);
                    Some(after(&sc, base_date, CycleUnit::Months, *n, f)?)
                }
                Cycle::Counter { point: pid, interval } => {
                    let mp = point(cfg, pid)?;
                    if *interval <= Decimal::ZERO {
                        return Err(Rejection::NotPositive("counter interval"));
                    }
                    let from = base_due.get(pid).copied().unwrap_or_default();
                    let target = ck(interval.checked_mul(f).and_then(|x| x.checked_add(from)))?;
                    if target.abs() > crate::engine::MAX_AMOUNT {
                        return Err(Rejection::Overflow);
                    }
                    due.insert(pid.clone(), target);
                    if let Some(a) = mp.annual.filter(|a| *a > Decimal::ZERO) {
                        nominal.push(days_of(ck(interval.checked_mul(Decimal::from(365)).and_then(|x| x.checked_div(a)))?)?);
                    }
                    let (rd, rt) = st.maint.plans.latest(pid).unwrap_or((base_date, from));
                    if rt >= target {
                        Some(rd)
                    } else {
                        match mp.annual.filter(|a| *a > Decimal::ZERO) {
                            Some(a) => {
                                let days = ck(target.checked_sub(rt).and_then(|x| x.checked_mul(Decimal::from(365))).and_then(|x| x.checked_div(a)))?;
                                Some(rd.add_days(days_of(days)?))
                            }
                            None => None,
                        }
                    }
                }
            };
            if let (Cycle::Counter { point: pid, .. }, Some(x)) = (c, d) {
                counter_dates.insert(pid.clone(), x);
            }
            match d {
                Some(d) => dates.push(d),
                None => missing = true,
            }
        }
        let pick = match s.link {
            Link::Or => dates.iter().min().copied(),
            Link::And if missing => None,
            Link::And => dates.iter().max().copied(),
        };
        let Some(planned) = pick else { return Ok(Err(Blocked::NotDue)) };
        let nominal = match s.link {
            Link::Or => nominal.iter().min().copied(),
            Link::And => nominal.iter().max().copied(),
        }
        .unwrap_or_default();
        // All cycles restart with the call: a counter that did not trigger it starts its next
        // interval from the reading expected on the planned date (latest reading plus the
        // annual estimate), never beyond its own due reading.
        for c in &cycles {
            let Cycle::Counter { point: pid, .. } = c else { continue };
            if counter_dates.get(pid) == Some(&planned) {
                // This counter triggered the call: its next interval counts from its due reading.
                continue;
            }
            let Some(target) = due.get(pid).copied() else { continue };
            let from = base_due.get(pid).copied().unwrap_or_default();
            let (rd, rt) = st.maint.plans.latest(pid).unwrap_or((base_date, from));
            let annual = point(cfg, pid)?.annual.filter(|a| *a > Decimal::ZERO).unwrap_or_default();
            let days = Decimal::from(rd.days_until(planned).max(0));
            let grow = ck(annual.checked_mul(days).and_then(|x| x.checked_div(Decimal::from(365))))?;
            let at = ck(rt.checked_add(grow))?.min(target).max(from);
            due.insert(pid.clone(), crate::engine::round_to(at, 4));
        }
        (last_call.checked_add(1).ok_or(Rejection::Overflow)?, planned, Vec::new(), due, nominal)
    };
    let planned = planned.max(base_date);
    // Call horizon: a share of the cycle, counted from the completion date when the shift
    // moved the cycle, else from the cycle start; whole days rounded to the nearest.
    let cycle = Decimal::from(base_date.days_until(planned));
    let h = s.horizon.clamp(Decimal::ZERO, Decimal::ONE_HUNDRED);
    let lead = ck(cycle.checked_mul(h).and_then(|x| x.checked_div(Decimal::ONE_HUNDRED)))?;
    let call_date = horizon_from.add_days(days_of(lead)?).min(planned);
    Ok(Ok(NextCall { call, basis: base_date, planned, call_date, packages, due, cycle_days }))
}

/// Due calls of a plan up to `date` (the calls a run on that date makes), at most `limit`.
pub fn due_calls(cfg: &Config, st: &State, plan_id: &str, date: Date, limit: usize) -> R<Vec<NextCall>> {
    let mut calls = st.maint.plans.calls.get(plan_id).cloned().unwrap_or_default();
    let mut out = Vec::new();
    while out.len() < limit {
        let Ok(n) = next_call(cfg, st, plan_id, &calls)? else { break };
        if n.call_date > date {
            break;
        }
        calls.push(CallRec {
            call: n.call,
            basis: n.basis,
            planned: n.planned,
            called: date,
            packages: n.packages.clone(),
            due: n.due.clone(),
            cycle_days: n.cycle_days,
            object: CallRef::Skipped,
        });
        // A call waiting for completion of its own order stops the run after it.
        let (_, s) = plan(cfg, plan_id)?;
        out.push(n);
        if s.completion_required && s.call_object == CallObject::Order {
            break;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- order creation

/// Order creation of a call: plan's task list plus the task lists of the due packages
/// (MNT-103, MNT-109).
fn order_create(cfg: &Config, p: &MaintenancePlan, s: &Schedule, order: &str, date: Date, packages: &[String], text: String) -> R<OrderCreate> {
    let mut c = OrderCreate {
        order: order.to_string(),
        order_type: p.order_type.clone(),
        activity: p.activity,
        object: Some(p.object.clone()),
        date,
        description: text,
        task_list: Some(p.task_list.clone()),
        ..OrderCreate::default()
    };
    for k in packages {
        let tl_id = s.packages.get(k).ok_or_else(|| rule(k.clone(), "the plan has no task list for the package"))?;
        let tl = cfg.maint.task_lists.get(tl_id).ok_or_else(|| rule(tl_id.clone(), "unknown task list"))?;
        c.operations.extend(tl.operations.iter().cloned());
        c.components.extend(tl.components.iter().cloned());
        c.services.extend(tl.services.iter().cloned());
    }
    Ok(c)
}

fn check_preventive(cfg: &Config, p: &MaintenancePlan) -> R<()> {
    let ot = cfg.maint.order_types.get(&p.order_type).ok_or_else(|| rule(p.order_type.clone(), "unknown maintenance order type"))?;
    if ot.kind != MaintKind::Preventive {
        return Err(rule(p.order_type.clone(), "a plan calls preventive orders"));
    }
    Ok(())
}

fn events_of(d: Draft) -> Vec<MaintEvent> {
    d.maint.map(|r| r.events).unwrap_or_default()
}

fn ev(e: PlanEvent) -> MaintEvent {
    MaintEvent::Plan(Box::new(e))
}

fn fmt_date(d: Date) -> String {
    format!("{}-{:02}-{:02}", d.y, d.m, d.d)
}

/// Order number of a scheduled call.
pub fn call_order(plan: &str, call: u32) -> String {
    format!("{plan}-{call}")
}

// ---------------------------------------------------------------- engine entry points

pub(super) fn post(cfg: &Config, st: &State, r: &PlanRequest) -> R<Draft> {
    match r {
        PlanRequest::Reading(x) => reading(cfg, st, x),
        PlanRequest::Schedule(x) => run(cfg, st, x),
        PlanRequest::Call(x) => manual(cfg, st, x),
        PlanRequest::Skip(x) => skip(cfg, st, x),
    }
}

/// Measurement document (MNT-106): a counter never goes back except through its overflow; a
/// measuring point outside its limits creates a notification (MNT-112).
fn reading(cfg: &Config, st: &State, x: &Reading) -> R<Draft> {
    let mp = point(cfg, &x.point)?;
    object(cfg, &mp.object)?;
    if !x.date.valid() {
        return Err(rule(x.point.clone(), "invalid reading date"));
    }
    if x.value.abs() > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let last = st.maint.plans.readings.get(&x.point).and_then(|v| v.last()).cloned();
    if last.as_ref().is_some_and(|(d, _, _)| *d > x.date) {
        return Err(rule(x.point.clone(), "a later reading exists"));
    }
    let mut events = Vec::new();
    let total = if mp.counter {
        if x.value < Decimal::ZERO {
            return Err(Rejection::NotPositive("counter reading"));
        }
        if let Some(o) = mp.overflow {
            if x.value >= o {
                return Err(rule(x.point.clone(), "the reading is beyond the counter overflow"));
            }
        }
        match last {
            None => x.value,
            Some((_, prev, total)) if x.value >= prev => ck(x.value.checked_sub(prev).and_then(|v| v.checked_add(total)))?,
            Some((_, prev, total)) => match mp.overflow {
                // The counter passed its overflow and restarted at zero.
                Some(o) => ck(o.checked_sub(prev).and_then(|v| v.checked_add(total)).and_then(|v| v.checked_add(x.value)))?,
                None => return Err(rule(x.point.clone(), "a counter reading cannot decrease")),
            },
        }
    } else {
        let outside = mp.lower.is_some_and(|l| x.value < l) || mp.upper.is_some_and(|u| x.value > u);
        if outside {
            let n = st.maint.plans.notifications.len() + 1;
            events.push(ev(PlanEvent::Notified {
                notification: format!("{}-N{n}", x.point),
                object: mp.object.clone(),
                date: x.date,
                plan: None,
                point: Some(x.point.clone()),
            }));
        }
        x.value
    };
    if total.abs() > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    events.insert(0, ev(PlanEvent::Reading { point: x.point.clone(), date: x.date, value: x.value, total }));
    record(cfg, x.date, format!("Reading {} {}", x.point, x.value), events)
}

/// Deadline monitoring (MNT-102): every due call of the plans, one order (or notification) per
/// call, all in one document.
fn run(cfg: &Config, st: &State, x: &ScheduleRun) -> R<Draft> {
    let ids: Vec<String> = if x.plans.is_empty() {
        cfg.maint.plans.iter().filter(|(_, p)| p.schedule.is_some()).map(|(k, _)| k.clone()).collect()
    } else {
        x.plans.clone()
    };
    let mut events = Vec::new();
    let mut made: BTreeSet<String> = BTreeSet::new();
    for id in &ids {
        let (p, s) = plan(cfg, id)?;
        if s.call_object == CallObject::Order {
            check_preventive(cfg, p)?;
        }
        for n in due_calls(cfg, st, id, x.date, 100)? {
            let object = match s.call_object {
                CallObject::Order => {
                    let order = call_order(id, n.call);
                    if !made.insert(order.clone()) {
                        return Err(rule(order, "the order number exists"));
                    }
                    let text = format!("Plan {id} call {} due {}", n.call, fmt_date(n.planned));
                    let c = order_create(cfg, p, s, &order, x.date, &n.packages, text)?;
                    events.extend(events_of(orders::create(cfg, st, &c, None)?));
                    CallRef::Order(order)
                }
                CallObject::Notification => {
                    let nid = format!("{id}-{}", n.call);
                    events.push(ev(PlanEvent::Notified {
                        notification: nid.clone(),
                        object: p.object.clone(),
                        date: x.date,
                        plan: Some(id.clone()),
                        point: None,
                    }));
                    CallRef::Notification(nid)
                }
            };
            let rec = CallRec {
                call: n.call,
                basis: n.basis,
                planned: n.planned,
                called: x.date,
                packages: n.packages,
                due: n.due,
                cycle_days: n.cycle_days,
                object,
            };
            events.push(ev(PlanEvent::Called { plan: id.clone(), call: Box::new(rec) }));
        }
    }
    if events.is_empty() {
        return Err(rule(fmt_date(x.date), "no maintenance plan call is due"));
    }
    record(cfg, x.date, format!("Scheduling run {}", fmt_date(x.date)), events)
}

/// Manual call (MNT-111): an order from the plan's task list now; the cycle is not moved.
fn manual(cfg: &Config, st: &State, x: &ManualCall) -> R<Draft> {
    let (p, s) = plan(cfg, &x.plan)?;
    check_preventive(cfg, p)?;
    let text = format!("Plan {} manual call {}", x.plan, fmt_date(x.date));
    let c = order_create(cfg, p, s, &x.order, x.date, &[], text)?;
    let mut events = events_of(orders::create(cfg, st, &c, None)?);
    events.push(ev(PlanEvent::Manual { plan: x.plan.clone(), date: x.date, order: x.order.clone() }));
    record(cfg, x.date, format!("Manual call of plan {}", x.plan), events)
}

/// Skip of the next call (MNT-111): recorded without an order; the next cycle starts at its
/// planned date.
fn skip(cfg: &Config, st: &State, x: &SkipCall) -> R<Draft> {
    let calls = st.maint.plans.calls.get(&x.plan).cloned().unwrap_or_default();
    let n = match next_call(cfg, st, &x.plan, &calls)? {
        Ok(n) => n,
        Err(Blocked::Completion(o)) => return Err(rule(o, "the order of the previous call is not technically complete")),
        Err(Blocked::NotDue) => return Err(rule(x.plan.clone(), "no call of the plan can be scheduled")),
    };
    let rec = CallRec {
        call: n.call,
        basis: n.basis,
        planned: n.planned,
        called: x.date,
        packages: n.packages,
        due: n.due,
        cycle_days: n.cycle_days,
        object: CallRef::Skipped,
    };
    record(
        cfg,
        x.date,
        format!("Skip call {} of plan {}", rec.call, x.plan),
        vec![ev(PlanEvent::Called { plan: x.plan.clone(), call: Box::new(rec) })],
    )
}

// ---------------------------------------------------------------- cost side

/// A future call of a plan with its planned costs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForecastCall {
    pub call: u32,
    pub planned: Date,
    pub packages: Vec<String>,
    pub costs: BTreeMap<ValueCategory, Decimal>,
    pub total: Decimal,
}

/// Cost forecast of a plan (MNT-113): the calls planned from `from` to `to` (each assumed
/// completed on its planned date) priced like a generated order today.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Forecast {
    pub calls: Vec<ForecastCall>,
    pub by_category: BTreeMap<ValueCategory, Decimal>,
    pub total: Decimal,
    /// Cost centre receiving the plan's orders.
    pub cost_center: Option<String>,
    /// Total per fiscal year of the planned date.
    pub by_year: BTreeMap<i32, Decimal>,
}

pub fn forecast(cfg: &Config, st: &State, plan_id: &str, from: Date, to: Date) -> R<Forecast> {
    let (p, s) = plan(cfg, plan_id)?;
    let mut calls = st.maint.plans.calls.get(plan_id).cloned().unwrap_or_default();
    // Assume the open orders are completed on their planned dates (no shift, no waiting).
    let mut sim = s.clone();
    sim.completion_required = false;
    let mut cfg2 = cfg.clone();
    if let Some(x) = cfg2.maint.plans.get_mut(plan_id) {
        x.schedule = Some(sim);
    }
    for c in &mut calls {
        c.object = CallRef::Skipped;
    }
    let mut out = Forecast { cost_center: orders::receivers(cfg, st, &p.object, from)?.cost_center, ..Forecast::default() };
    for _ in 0..1200 {
        let Ok(n) = next_call(&cfg2, st, plan_id, &calls)? else { break };
        if n.planned > to {
            break;
        }
        if n.planned >= from && s.call_object == CallObject::Order {
            let c = order_create(cfg, p, s, "", n.planned, &n.packages, String::new())?;
            let mut ops = Vec::new();
            let mut comps = Vec::new();
            let mut svcs = Vec::new();
            if let Some(t) = &c.task_list {
                let tl = cfg.maint.task_lists.get(t).ok_or_else(|| rule(t.clone(), "unknown task list"))?;
                ops.extend(tl.operations.iter().cloned());
                comps.extend(tl.components.iter().cloned());
                svcs.extend(tl.services.iter().cloned());
            }
            ops.extend(c.operations);
            comps.extend(c.components);
            svcs.extend(c.services);
            let (costs, _) = orders::planned(cfg, st, n.planned, &ops, &comps, &svcs)?;
            let total: Decimal = costs.values().copied().sum();
            for (k, v) in &costs {
                *out.by_category.entry(*k).or_default() += *v;
            }
            out.total += total;
            let (fy, _) = crate::engine::fiscal(cfg, n.planned)?;
            *out.by_year.entry(fy).or_default() += total;
            out.calls.push(ForecastCall { call: n.call, planned: n.planned, packages: n.packages.clone(), costs, total });
        }
        calls.push(CallRec {
            call: n.call,
            basis: n.basis,
            planned: n.planned,
            called: n.planned,
            packages: n.packages,
            due: n.due,
            cycle_days: n.cycle_days,
            object: CallRef::Skipped,
        });
    }
    Ok(out)
}

/// Planned and actual cost of one order of a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanOrderCost {
    pub order: String,
    pub planned_date: Option<Date>,
    pub planned: Decimal,
    pub actual: Decimal,
}

/// Cost history of a plan (MNT-114): every order it called (scheduled and manual) with its
/// planned and actual cost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanCosts {
    pub orders: Vec<PlanOrderCost>,
    pub planned: Decimal,
    pub actual: Decimal,
}

pub fn plan_costs(cfg: &Config, st: &State, plan_id: &str) -> PlanCosts {
    let mut ids: Vec<(String, Option<Date>)> = Vec::new();
    for c in st.maint.plans.calls.get(plan_id).map(Vec::as_slice).unwrap_or_default() {
        if let CallRef::Order(o) = &c.object {
            ids.push((o.clone(), Some(c.planned)));
        }
    }
    for (_, o) in st.maint.plans.manual.get(plan_id).map(Vec::as_slice).unwrap_or_default() {
        ids.push((o.clone(), None));
    }
    let mut out = PlanCosts::default();
    for (o, planned_date) in ids {
        let Some(r) = report::cost_report(cfg, st, &o) else { continue };
        let planned: Decimal = r.planned.values().copied().sum();
        let actual: Decimal = r.actual.values().copied().sum();
        out.planned += planned;
        out.actual += actual;
        out.orders.push(PlanOrderCost { order: o, planned_date, planned, actual });
    }
    out
}
