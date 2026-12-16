//! Grouping project element (PROJ-013): one element holds the requirements and the project stock of
//! several elements (of one or more projects), so material is procured and stocked once; the
//! cost of what the grouped elements use is passed on to them later.
//!
//! - `ProjectsConfig.grouping` maps each grouped element to its grouping element. A grouped element
//!   keeps no project stock of its own: receipts and moves from own stock into its project stock
//!   are refused (they go to the grouping element); a transfer out of the grouping element's
//!   stock to a grouped element (PROJ-033) stays allowed.
//! - The grouping distribution passes the cost on the grouping element (cost types of the
//!   cost-module values up to the period, revenue excluded) to the grouped elements in
//!   proportion to the quantities they used: a reposting per cost type (Dr grouped element,
//!   Cr grouping element, cost module only; a ledger line pair where the profit centres
//!   differ), the last receiver taking the rounding rest.

use super::*;
use crate::controlling::{ControllingEntry, ControllingRecord};
use crate::engine::{fiscal, round_to};

/// Grouping element of a grouped element (none: the element is not grouped).
pub fn grouping_of<'a>(cfg: &'a Config, w: &str) -> Option<&'a String> {
    cfg.projects.grouping.get(w)
}

/// Element whose project stock holds the material of `w`: its grouping element or itself.
pub fn stock_element(cfg: &Config, w: &str) -> String {
    grouping_of(cfg, w).cloned().unwrap_or_else(|| w.to_string())
}

/// Elements grouped under a grouping element.
pub fn grouped(cfg: &Config, grouping: &str) -> BTreeSet<String> {
    cfg.projects.grouping.iter().filter(|(_, g)| g.as_str() == grouping).map(|(w, _)| w.clone()).collect()
}

/// A grouped element keeps no project stock of its own (PROJ-013).
pub(crate) fn check_stock(cfg: &Config, m: &ProjectStockMovement) -> R<()> {
    use ProjectStockAction as A;
    if matches!(m.action, A::Receipt | A::ToProject) {
        if let Some(g) = grouping_of(cfg, &m.element) {
            return Err(err(ProjectsRejection::GroupedElement { element: m.element.clone(), grouping: g.clone() }));
        }
    }
    Ok(())
}

/// Distribution of the grouping element's cost to the grouped elements by used quantity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupingDistribution {
    pub grouping: String,
    pub date: Date,
    /// Quantity used per grouped element (the weights of the distribution).
    pub used: BTreeMap<String, Decimal>,
}

pub(crate) fn distribute(cfg: &Config, st: &State, r: &GroupingDistribution) -> R<Draft> {
    element(cfg, &r.grouping)?;
    if r.used.is_empty() || r.used.values().any(|q| *q <= Decimal::ZERO) {
        return Err(Rejection::NotPositive("used quantity of a grouped element"));
    }
    for w in r.used.keys() {
        if grouping_of(cfg, w) != Some(&r.grouping) {
            return Err(err(ProjectsRejection::Invalid("the receiver is not grouped under the grouping element")));
        }
    }
    let (fy, period) = fiscal(cfg, r.date)?;
    let dt = controlling::doc_type(cfg)?;
    let dl = controlling::dl(cfg)?;
    let from = Obj::Wbs(r.grouping.clone());
    let total_q: Decimal = r.used.values().copied().sum();
    let mut rec = ControllingRecord::new(ControllingKind::Reposting);
    let mut lines = Vec::new();
    for (el, v) in st.controlling.by_element(&from, Some((fy, period))) {
        if v.local.is_zero() || !budget::is_cost(cfg, &el) {
            continue;
        }
        let g_total = v.group;
        let (mut left_l, mut left_g) = (v.local, g_total);
        let n = r.used.len();
        for (i, (w, q)) in r.used.iter().enumerate() {
            let (l, g) = if i + 1 == n {
                (left_l, left_g)
            } else {
                let l = round_to(v.local * *q / total_q, dl);
                (l, controlling::group_of(cfg, &dt, l, r.date)?)
            };
            left_l -= l;
            left_g -= g;
            if l.is_zero() && g.is_zero() {
                continue;
            }
            let to = Obj::Wbs(w.clone());
            let mut dr = ControllingEntry::new(to.clone(), &el, l, g);
            dr.partner = Some(from.clone());
            let mut cr = ControllingEntry::new(from.clone(), &el, -l, -g);
            cr.partner = Some(to.clone());
            rec.entries.push(dr);
            rec.entries.push(cr);
            lines.extend(crate::controlling::alloc::crossing(cfg, st, r.date, ControllingKind::Reposting, &from, &to, &el, (l, g))?);
        }
    }
    if rec.entries.is_empty() {
        return Err(err(ProjectsRejection::Invalid("no cost on the grouping element")));
    }
    let mut d = controlling::draft(cfg, r.date, format!("Grouping distribution {} {fy}/{period}", r.grouping), rec)?;
    d.lines = lines;
    Ok(d)
}
