//! Cost and revenue planning on project elements (PROJ-003, PROJ-037, PROJ-039) and the earned-value
//! report (PROJ-132). Plan values are project documents per (element, version, fiscal year,
//! period, cost type); version 0 is the operative plan. Plan entry needs a planning
//! element; revenue is planned only on billing elements. No ledger effect.

use super::*;
use crate::engine::fiscal;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLine {
    pub element: String,
    pub fiscal_year: i32,
    /// Period of the plan value; none: a value for the whole year.
    #[serde(default)]
    pub period: Option<u32>,
    pub cost_element: String,
    /// Change of the plan value (company currency).
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDoc {
    pub date: Date,
    #[serde(default)]
    pub version: u32,
    pub lines: Vec<PlanLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDelta {
    pub version: u32,
    pub line: PlanLine,
}

pub(crate) fn post(cfg: &Config, _st: &State, p: &PlanDoc) -> R<Draft> {
    if p.lines.is_empty() {
        return Err(err(ProjectsRejection::Invalid("plan document without lines")));
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::Plan);
    for l in &p.lines {
        element(cfg, &l.element)?;
        let ce = cfg
            .controlling
            .cost_elements
            .get(&l.cost_element)
            .ok_or_else(|| err(ProjectsRejection::Unknown { what: "cost type", id: l.cost_element.clone() }))?;
        if l.period.is_some_and(|x| x == 0 || x > 16) {
            return Err(err(ProjectsRejection::Invalid("plan period outside 1-16")));
        }
        if ce.category.revenue() && !cfg.controlling.projects.get(&l.element).is_some_and(|m| m.billing) {
            return Err(err(ProjectsRejection::NotBillingElement(l.element.clone())));
        }
        rec.plan.push(PlanDelta { version: p.version, line: l.clone() });
    }
    let mut d = draft(cfg, p.date, format!("Plan version {}", p.version), rec)?;
    d.event = true;
    Ok(d)
}

/// The plan rules of a plan document's elements (status, locks, planning element).
pub(crate) fn check(cfg: &Config, st: &State, rec: &ProjectsRecord) -> R<()> {
    for p in &rec.plan {
        allowed(cfg, st, &p.line.element, Business::Plan)?;
    }
    Ok(())
}

fn revenue(cfg: &Config, el: &str) -> bool {
    cfg.controlling.cost_elements.get(el).is_some_and(|c| c.category.revenue())
}

/// Plan (cost, revenue) of an element in a version, optionally of one fiscal year and up to a
/// period of it (period-less values count in full).
pub fn plan_of(cfg: &Config, st: &State, w: &str, version: u32, year: Option<i32>, upto: Option<(i32, u32)>) -> (Decimal, Decimal) {
    let (mut c, mut r) = (Decimal::ZERO, Decimal::ZERO);
    for ((e, v, fy, p, el), a) in &st.projects.plan {
        if e != w || *v != version || year.is_some_and(|y| y != *fy) {
            continue;
        }
        if let Some(u) = upto {
            let at = (*fy, if *p == 0 { 1 } else { *p });
            if at > u {
                continue;
            }
        }
        if revenue(cfg, el) {
            r -= *a;
        } else {
            c += *a;
        }
    }
    (c, r)
}

/// Earned value of a project at a date (PROJ-132): budget at completion = operative plan cost
/// of the project; planned value = plan cost due up to the period; earned value = entered
/// progress x budget at completion; actual cost; cost and schedule performance indexes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct EarnedValue {
    pub budget_at_completion: Decimal,
    pub planned_value: Decimal,
    pub earned_value: Decimal,
    pub actual_cost: Decimal,
    pub cost_performance: Option<Decimal>,
    pub schedule_performance: Option<Decimal>,
}

pub fn earned_value(cfg: &Config, st: &State, top: &str, at: Date) -> R<EarnedValue> {
    let upto = fiscal(cfg, at)?;
    let sub = controlling::subtree(cfg, top);
    let mut ev = EarnedValue::default();
    for w in &sub {
        ev.budget_at_completion += plan_of(cfg, st, w, 0, None, None).0;
        ev.planned_value += plan_of(cfg, st, w, 0, None, Some(upto)).0;
    }
    for (_, e) in report::entries(st, Some(at)) {
        let Obj::Wbs(w) = &e.object else { continue };
        if sub.contains(w) && !e.statistical && !e.settled && !revenue(cfg, &e.element) {
            ev.actual_cost += e.local;
        }
    }
    // Entered progress, else the weighted progress of the activities (PROJ-068).
    let pct = progress::of(cfg, st, top, upto).unwrap_or_default();
    ev.earned_value = crate::engine::round_to(ev.budget_at_completion * pct / Decimal::ONE_HUNDRED, controlling::dl(cfg)?);
    let ratio = |a: Decimal, b: Decimal| if b.is_zero() { None } else { Some(crate::engine::round_to(a / b, 4)) };
    ev.cost_performance = ratio(ev.earned_value, ev.actual_cost);
    ev.schedule_performance = ratio(ev.earned_value, ev.planned_value);
    Ok(ev)
}
