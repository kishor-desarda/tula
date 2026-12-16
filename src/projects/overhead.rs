//! Project overhead run (PROJ-008, PROJ-078): overhead by the overhead sheet in force on each element
//! of a project (`structure::profiles`, the element's own sheet or the inherited one), with two
//! project options on top of the controlling overhead run:
//! - the credit goes to the element's responsible cost centre instead of the costing-sheet
//!   row's cost centre (PROJ-008; elements without a responsible cost centre keep the row's);
//! - overhead on commitments (PROJ-078): the open purchase-order lines of the element whose
//!   account is in a row's base carry the surcharge as a commitment of the element (no ledger
//!   or cost value; it is part of the assigned value of availability control and of the
//!   commitment reports, and is recomputed by every run, so it falls as the orders are
//!   received or invoiced). Requisitions and reservations name no cost type and carry no
//!   overhead.
//!
//! Like the controlling run, the actual overhead posted is the surcharge on the cumulative base
//! up to the period minus what was charged before, so the run can be repeated. Without options
//! the postings are those of the controlling overhead run on each element.

use super::*;
use crate::controlling::{ControllingEntry, ControllingRecord};
use crate::engine::{fiscal, round_to};

/// Project options of the overhead run (per project top element).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverheadOptions {
    /// Credit the element's responsible cost centre (PROJ-008).
    #[serde(default)]
    pub credit_responsible: bool,
    /// Overhead on open purchase-order commitments (PROJ-078).
    #[serde(default)]
    pub on_commitments: bool,
}

/// Overhead run on a project: every element of the subtree of `element` with a overhead sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectOverhead {
    pub element: String,
    pub date: Date,
}

/// Change of the overhead commitment of an element, fiscal year and overhead element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverheadCommitmentDelta {
    pub element: String,
    pub fiscal_year: i32,
    pub cost_element: String,
    pub amount: Decimal,
}

pub fn options<'a>(cfg: &'a Config, w: &str) -> Option<&'a OverheadOptions> {
    project_of(cfg, w).and_then(|(top, _)| cfg.projects.overhead.get(top))
}

/// Overhead commitment of an element (optionally of one fiscal year).
pub fn commitment(st: &State, w: &str, year: Option<i32>) -> Decimal {
    st.projects.overhead_commitment.iter().filter(|((e, y, _), _)| e == w && year.is_none_or(|x| x == *y)).map(|(_, v)| *v).sum()
}

/// Open purchase-order value of an element by line account (company currency).
fn open_orders(cfg: &Config, st: &State, w: &str) -> BTreeMap<String, Decimal> {
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for o in st.logistics.orders.values() {
        for l in &o.lines {
            let Some(a) = l.account_assignment.as_ref() else { continue };
            if a.object.as_deref() != Some(w) {
                continue;
            }
            let Some(acc) = a.account.clone() else { continue };
            let ls = st.logistics.line(&crate::logistics::line_key(&o.po, l.item));
            *out.entry(acc).or_default() += commit::line_value(cfg, o, l, &ls).unwrap_or_default();
        }
    }
    out
}

pub(crate) fn run(cfg: &Config, st: &State, r: &ProjectOverhead) -> R<Draft> {
    element(cfg, &r.element)?;
    let (fy, period) = fiscal(cfg, r.date)?;
    let dt = controlling::doc_type(cfg)?;
    let dl = controlling::dl(cfg)?;
    let opt = options(cfg, &r.element).cloned().unwrap_or_default();
    let mut rec = ControllingRecord::new(ControllingKind::Overhead);
    let mut lines = Vec::new();
    let mut ps = ProjectsRecord::new(ProjectsKind::Overhead);
    for w in controlling::subtree(cfg, &r.element) {
        let Some(cs) = structure::profiles(cfg, &w).costing_sheet else { continue };
        let sheet =
            cfg.controlling.costing_sheets.get(&cs).ok_or_else(|| err(ProjectsRejection::Unknown { what: "overhead sheet", id: cs.clone() }))?;
        let object = Obj::Wbs(w.clone());
        let by_el = st.controlling.by_element(&object, Some((fy, period)));
        let responsible = master::data(cfg, &w).and_then(|d| d.responsible_cost_center.clone()).filter(|_| opt.credit_responsible);
        let orders = if opt.on_commitments { open_orders(cfg, st, &w) } else { BTreeMap::new() };
        // overhead element -> (actual target, commitment target, credited cost centre)
        let mut targets: BTreeMap<String, (Decimal, Decimal, String)> = BTreeMap::new();
        for row in &sheet.rows {
            let credit = responsible.clone().unwrap_or_else(|| row.credit.clone());
            controlling::check_cost_center(cfg, &credit)?;
            let base: Decimal = row.base.iter().filter_map(|e| by_el.get(e)).map(|v| v.local).sum();
            let cbase: Decimal = row.base.iter().filter_map(|e| orders.get(e)).sum();
            let t = targets.entry(row.element.clone()).or_insert((Decimal::ZERO, Decimal::ZERO, credit));
            t.0 += base * row.percent / Decimal::ONE_HUNDRED;
            t.1 += cbase * row.percent / Decimal::ONE_HUNDRED;
        }
        for (el, (target, ctarget, credit)) in targets {
            let posted = by_el.get(&el).map(|v| v.local).unwrap_or_default();
            let delta = round_to(target, dl) - posted;
            if !delta.is_zero() {
                let g = controlling::group_of(cfg, &dt, delta, r.date)?;
                let sender = Obj::cc(&credit);
                let mut dr = ControllingEntry::new(object.clone(), &el, delta, g);
                dr.partner = Some(sender.clone());
                let mut cr = ControllingEntry::new(sender.clone(), &el, -delta, -g);
                cr.partner = Some(object.clone());
                rec.entries.push(dr);
                rec.entries.push(cr);
                lines.extend(crate::controlling::alloc::crossing(cfg, st, r.date, ControllingKind::Overhead, &sender, &object, &el, (delta, g))?);
            }
            let before = st.projects.overhead_commitment.get(&(w.clone(), fy, el.clone())).copied().unwrap_or_default();
            let cdelta = round_to(ctarget, dl) - before;
            if !cdelta.is_zero() {
                ps.overhead_commitments.push(OverheadCommitmentDelta {
                    element: w.clone(),
                    fiscal_year: fy,
                    cost_element: el.clone(),
                    amount: cdelta,
                });
            }
        }
    }
    if rec.entries.is_empty() && ps.overhead_commitments.is_empty() {
        return Err(err(ProjectsRejection::Invalid("no overhead to post")));
    }
    let mut d = controlling::draft(cfg, r.date, format!("Project overhead {} {fy}/{period}", r.element), rec)?;
    d.lines = lines;
    if !ps.overhead_commitments.is_empty() {
        d.projects = Some(ps);
    }
    if d.controlling.as_ref().is_some_and(|c| c.entries.is_empty()) {
        d.controlling = None;
        d.event = true;
    }
    Ok(d)
}
