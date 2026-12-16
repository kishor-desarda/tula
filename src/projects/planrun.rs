//! Plan runs and the billing plan of a project element (PROJ-040, PROJ-101): plan variants of the
//! period-end runs on the plan values of a version and fiscal year (no ledger effect), and
//! planned revenue from billing-plan dates on a billing element before any sales order exists.
//!
//! - Planned overhead: the overhead sheet in force on the element (`structure::profiles`)
//!   applied to the planned base cost types; the run plans the difference to the overhead
//!   planned before, so it can be repeated.
//! - Planned settlement: the planned cost of a sender (its non-revenue plan values) passed on by
//!   its settlement rule (percentage or equivalence shares) to the WBS receivers with the
//!   settlement element of its settlement profile; the sender is credited with the same element.

use super::*;
use crate::controlling::{Receiver, SettleShare};
use crate::engine::{fiscal, round_to};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanRunKind {
    Overhead,
    Settlement,
    /// Planned interest by the project's interest profile (PROJ-040, `planra`).
    Interest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRun {
    /// Top element of the project.
    pub project: String,
    pub date: Date,
    #[serde(default)]
    pub version: u32,
    pub fiscal_year: i32,
    pub kind: PlanRunKind,
}

/// Plan value of an element, cost type, version and year (all periods).
fn planned(st: &State, w: &str, version: u32, year: i32, el: &str) -> Decimal {
    st.projects.plan.iter().filter(|((e, v, y, _, c), _)| e == w && *v == version && *y == year && c == el).map(|(_, a)| *a).sum()
}

fn line(w: &str, year: i32, el: &str, amount: Decimal) -> PlanLine {
    PlanLine { element: w.to_string(), fiscal_year: year, period: None, cost_element: el.to_string(), amount }
}

pub(crate) fn run(cfg: &Config, st: &State, r: &PlanRun) -> R<Draft> {
    element(cfg, &r.project)?;
    let dl = controlling::dl(cfg)?;
    let mut lines = Vec::new();
    for w in controlling::subtree(cfg, &r.project) {
        match r.kind {
            PlanRunKind::Overhead => {
                let Some(cs) = structure::profiles(cfg, &w).costing_sheet else { continue };
                let sheet = cfg
                    .controlling
                    .costing_sheets
                    .get(&cs)
                    .ok_or_else(|| err(ProjectsRejection::Unknown { what: "overhead sheet", id: cs.clone() }))?;
                let mut target: BTreeMap<String, Decimal> = BTreeMap::new();
                for row in &sheet.rows {
                    let base: Decimal = row.base.iter().map(|b| planned(st, &w, r.version, r.fiscal_year, b)).sum();
                    *target.entry(row.element.clone()).or_default() += round_to(base * row.percent / Decimal::ONE_HUNDRED, dl);
                }
                for (el, t) in target {
                    let delta = t - planned(st, &w, r.version, r.fiscal_year, &el);
                    if !delta.is_zero() {
                        lines.push(line(&w, r.fiscal_year, &el, delta));
                    }
                }
            }
            PlanRunKind::Interest => {}
            PlanRunKind::Settlement => {
                let Some(m) = cfg.controlling.projects.get(&w) else { continue };
                if m.settlement.is_empty() {
                    continue;
                }
                let prof = m.settlement_profile.as_ref().and_then(|p| cfg.controlling.settlement_profiles.get(p));
                let prof = prof.ok_or_else(|| err(ProjectsRejection::Unknown { what: "settlement profile of", id: w.clone() }))?;
                let el = prof.internal_element.clone();
                let cost: Decimal = st
                    .projects
                    .plan
                    .iter()
                    .filter(|((e, v, y, _, c), _)| *e == w && *v == r.version && *y == r.fiscal_year && budget::is_cost(cfg, c))
                    .map(|(_, a)| *a)
                    .sum();
                if cost.is_zero() {
                    continue;
                }
                let total: Decimal = m
                    .settlement
                    .iter()
                    .map(|d| match d.share {
                        SettleShare::Percent(p) => p,
                        SettleShare::Equivalence(e) => e,
                        SettleShare::Amount(_) => Decimal::ZERO,
                    })
                    .sum();
                if total.is_zero() {
                    continue;
                }
                let mut given = Decimal::ZERO;
                for d in &m.settlement {
                    let share = match d.share {
                        SettleShare::Percent(p) => p / Decimal::ONE_HUNDRED,
                        SettleShare::Equivalence(e) => e / total,
                        SettleShare::Amount(_) => continue,
                    };
                    let Receiver::Wbs(to) = &d.receiver else {
                        return Err(err(ProjectsRejection::Invalid("planned settlement only to project elements")));
                    };
                    let v = round_to(cost * share, dl);
                    given += v;
                    lines.push(line(to, r.fiscal_year, &el, v));
                }
                lines.push(line(&w, r.fiscal_year, &el, -given));
            }
        }
    }
    if r.kind == PlanRunKind::Interest {
        lines.extend(planra::interest_lines(cfg, st, r)?);
    }
    if lines.iter().all(|l| l.amount.is_zero()) {
        return Err(err(ProjectsRejection::Invalid("nothing to plan")));
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::Plan);
    rec.plan = lines.into_iter().filter(|l| !l.amount.is_zero()).map(|line| plan::PlanDelta { version: r.version, line }).collect();
    let mut d = draft(cfg, r.date, format!("Plan run {:?} {} version {}", r.kind, r.project, r.version), rec)?;
    d.event = true;
    Ok(d)
}

/// One date of a billing plan on a project element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingPlanDate {
    pub date: Date,
    pub amount: Decimal,
}

/// Billing plan of a billing element without a sales order (PROJ-101): each date plans its
/// amount as revenue in the date's period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WbsBillingPlan {
    pub element: String,
    pub date: Date,
    #[serde(default)]
    pub version: u32,
    /// Revenue element the plan is entered with.
    pub revenue_element: String,
    pub dates: Vec<BillingPlanDate>,
}

pub(crate) fn billing_plan(cfg: &Config, st: &State, b: &WbsBillingPlan) -> R<Draft> {
    if b.dates.is_empty() {
        return Err(err(ProjectsRejection::Invalid("billing plan without dates")));
    }
    if !cfg.controlling.cost_elements.get(&b.revenue_element).is_some_and(|c| c.category.revenue()) {
        return Err(err(ProjectsRejection::Invalid("the billing plan needs a revenue element")));
    }
    let mut lines = Vec::new();
    for x in &b.dates {
        if x.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("billing plan amount"));
        }
        let (fy, period) = fiscal(cfg, x.date)?;
        lines.push(PlanLine {
            element: b.element.clone(),
            fiscal_year: fy,
            period: Some(period),
            cost_element: b.revenue_element.clone(),
            amount: -x.amount,
        });
    }
    let mut d = plan::post(cfg, st, &PlanDoc { date: b.date, version: b.version, lines })?;
    d.text = format!("Billing plan {}", b.element);
    Ok(d)
}
