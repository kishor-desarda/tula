//! Planned interest and plan project result valuation (PROJ-040): the plan variants of the project
//! interest run and of project result valuation, on the plan values of a version (no ledger effect).
//!
//! Planned interest (plan run `PlanRunKind::Interest`): the project's interest profile applied
//! to the planned balance of each element (all plan values of the version and year, costs
//! debit and revenues credit, limited to the profile's interest-relevant cost types when it
//! names any, the interest element itself excluded). A planned value of period p (a value for
//! the whole year counts in period 1) bears interest from the start of period p + 1: the
//! interest of a period is the balance up to the period before x rate / 12. A debit balance
//! bears the debit rate, a credit balance the credit rate. The run plans the difference to the
//! interest planned before on the profile's interest element, per element (or on the top element
//! when the profile summarises the project), so it can be repeated.
//!
//! Plan project result valuation (`plan_results`): the cost-based percentage of completion of the plan
//! up to a period (plan cost due / whole plan cost of the version), the planned revenue it
//! earns, and the planned margin; a planned loss is shown in full.

use super::*;
use crate::engine::{fiscal, round_to};

/// Periods of the plan year that bear interest.
const MONTHS: u32 = 12;

/// Planned interest per element for a plan run (lines to plan, differences only).
pub(crate) fn interest_lines(cfg: &Config, st: &State, r: &planrun::PlanRun) -> R<Vec<PlanLine>> {
    let p = cfg
        .projects
        .interest
        .get(&r.project)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "interest profile of project", id: r.project.clone() }))?;
    let dl = controlling::dl(cfg)?;
    let n = MONTHS;
    let mut by_receiver: BTreeMap<String, Decimal> = BTreeMap::new();
    for w in controlling::subtree(cfg, &r.project) {
        // Planned value per period of the element.
        let mut per = vec![Decimal::ZERO; n as usize + 1];
        for ((e, v, y, period, el), a) in &st.projects.plan {
            if *e != w || *v != r.version || *y != r.fiscal_year || *el == p.element {
                continue;
            }
            if !p.relevant.is_empty() && !p.relevant.contains(el) {
                continue;
            }
            let i = (*period).clamp(1, n) as usize;
            if let Some(x) = per.get_mut(i) {
                *x += *a;
            }
        }
        let mut bal = Decimal::ZERO;
        let mut interest = Decimal::ZERO;
        for i in 1..=n as usize {
            let rate = if bal >= Decimal::ZERO { p.debit_rate } else { p.credit_rate };
            interest += bal * rate / Decimal::ONE_HUNDRED / Decimal::from(n);
            bal += per.get(i).copied().unwrap_or_default();
        }
        let receiver = if p.summarised { r.project.clone() } else { w.clone() };
        *by_receiver.entry(receiver).or_default() += interest;
    }
    let mut out = Vec::new();
    for (w, t) in by_receiver {
        let before: Decimal = st
            .projects
            .plan
            .iter()
            .filter(|((e, v, y, _, c), _)| *e == w && *v == r.version && *y == r.fiscal_year && *c == p.element)
            .map(|(_, a)| *a)
            .sum();
        let delta = round_to(t, dl) - before;
        if !delta.is_zero() {
            out.push(PlanLine { element: w, fiscal_year: r.fiscal_year, period: None, cost_element: p.element.clone(), amount: delta });
        }
    }
    Ok(out)
}

/// Plan project result valuation of a project-result-valuation element (its summarised elements, PROJ-086).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanResults {
    pub planned_cost: Decimal,
    pub planned_revenue: Decimal,
    /// Plan cost due up to the period.
    pub cost_to_date: Decimal,
    pub poc: Decimal,
    /// Planned revenue earned up to the period (percentage x planned revenue).
    pub revenue_to_date: Decimal,
    /// Planned margin of the contract (negative: planned loss, shown in full).
    pub margin: Decimal,
}

pub fn plan_results(cfg: &Config, st: &State, wbs: &str, version: u32, at: Date) -> R<PlanResults> {
    element(cfg, wbs)?;
    let upto = fiscal(cfg, at)?;
    let dl = controlling::dl(cfg)?;
    let mut out = PlanResults::default();
    for w in ra::members(cfg, wbs) {
        let (c, r) = plan::plan_of(cfg, st, &w, version, None, None);
        out.planned_cost += c;
        out.planned_revenue += r;
        out.cost_to_date += plan::plan_of(cfg, st, &w, version, None, Some(upto)).0;
    }
    if out.planned_cost > Decimal::ZERO {
        out.poc = round_to((out.cost_to_date / out.planned_cost).min(Decimal::ONE), 4);
        out.revenue_to_date = round_to(out.cost_to_date / out.planned_cost * out.planned_revenue, dl);
    }
    out.margin = out.planned_revenue - out.planned_cost;
    Ok(out)
}
