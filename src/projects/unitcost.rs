//! Unit costing on project elements and plan versions (PROJ-037).
//!
//! Unit costing: the plan cost of an element is built from items (cost type, quantity, price
//! per unit); the document plans quantity x price per cost type for the fiscal year (and
//! period) in the version. Repeating the unit costing of an element, version and year replaces
//! it: the plan values of its cost types are set to the new totals (the difference is
//! planned), so it is not added twice.
//!
//! Plan versions: every version keeps its own plan values (version 0 is the operative plan);
//! `versions` reports the plan cost and revenue per version for a project, `compare` one
//! version against another per element.

use super::*;
use crate::engine::{fiscal, round_to};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitCostItem {
    pub cost_element: String,
    pub quantity: Decimal,
    /// Price per unit (company currency).
    pub price: Decimal,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitCosting {
    pub element: String,
    pub date: Date,
    #[serde(default)]
    pub version: u32,
    /// Fiscal year planned; none: the year of the date.
    #[serde(default)]
    pub fiscal_year: Option<i32>,
    pub items: Vec<UnitCostItem>,
}

/// Total of the items per cost type.
pub fn totals(cfg: &Config, u: &UnitCosting) -> R<BTreeMap<String, Decimal>> {
    let dl = controlling::dl(cfg)?;
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for i in &u.items {
        if i.quantity <= Decimal::ZERO || i.price < Decimal::ZERO {
            return Err(Rejection::NotPositive("unit costing quantity and price"));
        }
        let v = i.quantity.checked_mul(i.price).ok_or(Rejection::Overflow)?;
        *out.entry(i.cost_element.clone()).or_default() += round_to(v, dl);
    }
    Ok(out)
}

pub(crate) fn post(cfg: &Config, st: &State, u: &UnitCosting) -> R<Draft> {
    element(cfg, &u.element)?;
    if u.items.is_empty() {
        return Err(err(ProjectsRejection::Invalid("unit costing without items")));
    }
    let year = match u.fiscal_year {
        Some(y) => y,
        None => fiscal(cfg, u.date)?.0,
    };
    let mut lines = Vec::new();
    for (el, total) in totals(cfg, u)? {
        if cfg.controlling.cost_elements.get(&el).is_some_and(|c| c.category.revenue()) {
            return Err(err(ProjectsRejection::Invalid("unit costing plans costs, not revenue")));
        }
        let before: Decimal = st
            .projects
            .plan
            .iter()
            .filter(|((e, v, y, _, c), _)| *e == u.element && *v == u.version && *y == year && *c == el)
            .map(|(_, a)| *a)
            .sum();
        let delta = total - before;
        if !delta.is_zero() {
            lines.push(PlanLine { element: u.element.clone(), fiscal_year: year, period: None, cost_element: el, amount: delta });
        }
    }
    if lines.is_empty() {
        return Err(err(ProjectsRejection::Invalid("nothing to plan")));
    }
    let mut d = plan::post(cfg, st, &PlanDoc { date: u.date, version: u.version, lines })?;
    d.text = format!("Unit costing {} version {}", u.element, u.version);
    Ok(d)
}

/// Plan cost and revenue of a project per version (optionally one fiscal year).
pub fn versions(cfg: &Config, st: &State, top: &str, year: Option<i32>) -> BTreeMap<u32, (Decimal, Decimal)> {
    let sub = controlling::subtree(cfg, top);
    let mut out: BTreeMap<u32, (Decimal, Decimal)> = BTreeMap::new();
    let vs: BTreeSet<u32> = st.projects.plan.keys().filter(|(e, ..)| sub.contains(e)).map(|(_, v, ..)| *v).collect();
    for v in vs {
        let e = out.entry(v).or_default();
        for w in &sub {
            let (c, r) = plan::plan_of(cfg, st, w, v, year, None);
            e.0 += c;
            e.1 += r;
        }
    }
    out
}

/// One element of a version comparison: plan cost in each version and the difference.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionRow {
    pub element: String,
    pub base: Decimal,
    pub other: Decimal,
}

impl VersionRow {
    pub fn difference(&self) -> Decimal {
        self.other - self.base
    }
}

/// Plan cost of each element of a project in version `base` against version `other`.
pub fn compare(cfg: &Config, st: &State, top: &str, base: u32, other: u32, year: Option<i32>) -> Vec<VersionRow> {
    controlling::subtree(cfg, top)
        .into_iter()
        .map(|w| {
            let b = plan::plan_of(cfg, st, &w, base, year, None).0;
            let o = plan::plan_of(cfg, st, &w, other, year, None).0;
            VersionRow { element: w, base: b, other: o }
        })
        .filter(|r| !r.base.is_zero() || !r.other.is_zero())
        .collect()
}
