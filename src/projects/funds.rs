//! Further commitments and budget rules of projects (PROJ-049, PROJ-053, PROJ-054, PROJ-083, PROJ-084):
//! - reservations of components and manual funds reservations (earmarked funds) on an element
//!   are commitments: availability control checks them like requisitions;
//! - open commitments of a fiscal year are carried forward into the next year (with the budget
//!   carry-forward of the budget documents);
//! - an investment programme position caps the overall budgets of the projects assigned to it and
//!   to the positions below it;
//! - the assigned values of availability control are reconstructed from the documents alone.

use super::*;
use crate::engine::fiscal;

/// Kind of a reservation commitment (PROJ-083).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReservationKind {
    /// Reservation of a stock component for the element (or its project activity).
    Component,
    /// Manual funds reservation (earmarked funds): an expected cost held against the budget.
    Funds,
}

/// Reservation with a project element: `amount` is the new open value (company currency); 0 closes
/// it (issued, invoiced or cancelled).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub number: String,
    pub date: Date,
    pub element: String,
    pub kind: ReservationKind,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationDelta {
    pub number: String,
    pub kind: ReservationKind,
    pub element: String,
    pub date: Date,
    pub open: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationState {
    pub kind: ReservationKind,
    pub element: String,
    pub date: Date,
    pub open: Decimal,
}

pub(crate) fn reserve(cfg: &Config, st: &State, r: &Reservation) -> R<Draft> {
    element(cfg, &r.element)?;
    if r.amount < Decimal::ZERO {
        return Err(Rejection::NotPositive("reservation value"));
    }
    let old = st.projects.reservations.get(&r.number);
    if let Some(o) = old {
        if o.element != r.element || o.kind != r.kind {
            return Err(err(ProjectsRejection::Requisition("a reservation keeps its element and kind")));
        }
    } else if r.amount.is_zero() {
        return Err(err(ProjectsRejection::Requisition("unknown reservation")));
    }
    let delta = r.amount - old.map_or(Decimal::ZERO, |o| o.open);
    if delta.is_zero() {
        return Err(err(ProjectsRejection::Requisition("no change")));
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::Reservation);
    rec.reservations.push(ReservationDelta {
        number: r.number.clone(),
        kind: r.kind,
        element: r.element.clone(),
        date: old.map_or(r.date, |o| o.date),
        open: delta,
    });
    let mut d = draft(cfg, r.date, format!("Reservation {} {}", r.number, r.element), rec)?;
    d.event = true;
    Ok(d)
}

/// Open reservations of an element, optionally of one fiscal year.
pub fn reserved(cfg: &Config, st: &State, w: &str, year: Option<i32>) -> Decimal {
    st.projects
        .reservations
        .values()
        .filter(|r| r.element == w && year.is_none_or(|y| fiscal(cfg, r.date).ok().map(|f| f.0) == Some(y)))
        .map(|r| r.open)
        .sum()
}

// ---------------------------------------------------------------- carry-forward

/// Carry the open commitments of a project from `from_year` into the fiscal year of `date`
/// (the next year): requisitions, reservations and purchase-order lines then count against the
/// next year's budget (PROJ-084).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitmentCarryForward {
    pub project: String,
    pub date: Date,
    pub from_year: i32,
}

/// What a carry-forward moved: a requisition, reservation or purchase order and its old date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarriedDelta {
    pub kind: CarriedKind,
    pub number: String,
    pub from: Date,
    pub to: Date,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CarriedKind {
    Requisition,
    Reservation,
    Order,
    /// A purchase requisition of planning on a project element (PROJ-084).
    PlanningRequisition,
}

pub(crate) fn carry_forward(cfg: &Config, st: &State, c: &CommitmentCarryForward) -> R<Draft> {
    element(cfg, &c.project)?;
    if fiscal(cfg, c.date)?.0 != c.from_year + 1 {
        return Err(err(ProjectsRejection::Invalid("a commitment carry-forward is posted in the year after the one it comes from")));
    }
    let sub = controlling::subtree(cfg, &c.project);
    let in_year = |d: Date| fiscal(cfg, d).ok().map(|f| f.0) == Some(c.from_year);
    let mut rec = ProjectsRecord::new(ProjectsKind::CarryForward);
    for (n, r) in &st.projects.requisitions {
        if sub.contains(&r.element) && !r.open.is_zero() && in_year(r.date) {
            rec.carried.push(CarriedDelta { kind: CarriedKind::Requisition, number: n.clone(), from: r.date, to: c.date });
        }
    }
    for (n, r) in &st.projects.reservations {
        if sub.contains(&r.element) && !r.open.is_zero() && in_year(r.date) {
            rec.carried.push(CarriedDelta { kind: CarriedKind::Reservation, number: n.clone(), from: r.date, to: c.date });
        }
    }
    for (n, el, date, _) in commit::planning_requisition_lines(cfg, st) {
        if sub.contains(&el) && in_year(date) {
            rec.carried.push(CarriedDelta { kind: CarriedKind::PlanningRequisition, number: n, from: date, to: c.date });
        }
    }
    for (po, el, date, _) in commit::order_lines(cfg, st) {
        if sub.contains(&el) && in_year(date) && !rec.carried.iter().any(|x| x.kind == CarriedKind::Order && x.number == po) {
            rec.carried.push(CarriedDelta { kind: CarriedKind::Order, number: po, from: date, to: c.date });
        }
    }
    if rec.carried.is_empty() {
        return Err(err(ProjectsRejection::Invalid("no open commitments to carry forward")));
    }
    let mut d = draft(cfg, c.date, format!("Commitment carry-forward {} from {}", c.project, c.from_year), rec)?;
    d.event = true;
    Ok(d)
}

// ---------------------------------------------------------------- investment programme

/// Position of an investment programme (PROJ-054).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgrammePosition {
    #[serde(default)]
    pub description: String,
    /// Budget of the position: the overall budgets of its projects and lower positions together.
    pub budget: Decimal,
    #[serde(default)]
    pub parent: Option<String>,
}

fn positions_below(cfg: &Config, pos: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [pos.to_string()].into_iter().collect();
    loop {
        let more: Vec<String> = cfg
            .projects
            .programmes
            .iter()
            .filter(|(id, p)| !out.contains(*id) && p.parent.as_ref().is_some_and(|x| out.contains(x)))
            .map(|(id, _)| id.clone())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Overall budget of the projects under a position with the given budgets.
fn programme_total(cfg: &Config, budgets: &BTreeMap<(String, Option<i32>), Decimal>, pos: &str) -> Decimal {
    let below = positions_below(cfg, pos);
    cfg.projects
        .projects
        .iter()
        .filter(|(_, p)| p.data.programme.as_ref().is_some_and(|x| below.contains(x)))
        .map(|(top, _)| budgets.get(&(top.clone(), None)).copied().unwrap_or_default())
        .sum()
}

/// The programme positions above the projects a budget document changes still cover them.
pub(crate) fn check_programme(cfg: &Config, st: &State, rec: &ProjectsRecord) -> R<()> {
    if cfg.projects.programmes.is_empty() {
        return Ok(());
    }
    let mut budgets = st.projects.budget.clone();
    for e in &rec.budget {
        *budgets.entry((e.element.clone(), e.year)).or_default() += e.budget;
    }
    let mut positions = BTreeSet::new();
    for e in rec.budget.iter().filter(|e| e.year.is_none() && e.budget > Decimal::ZERO) {
        if let Some(mut pos) = cfg.projects.projects.get(&e.element).and_then(|p| p.data.programme.clone()) {
            for _ in 0..=cfg.projects.programmes.len() {
                positions.insert(pos.clone());
                match cfg.projects.programmes.get(&pos).and_then(|p| p.parent.clone()) {
                    Some(up) => pos = up,
                    None => break,
                }
            }
        }
    }
    for pos in positions {
        let p = cfg.projects.programmes.get(&pos).ok_or_else(|| err(ProjectsRejection::Unknown { what: "programme position", id: pos.clone() }))?;
        let total = programme_total(cfg, &budgets, &pos);
        if total > p.budget {
            return Err(err(ProjectsRejection::ProgrammeExceeded { position: pos, budget: p.budget, total }));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- reconstruction

/// Availability-control values of one budget-carrying element and key (PROJ-053).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvcRow {
    pub element: String,
    pub year: Option<i32>,
    pub budget: Decimal,
    /// Assigned value from the current state.
    pub assigned: Decimal,
    /// Assigned value re-derived from the documents alone.
    pub reconstructed: Decimal,
}

/// Reconstruct the assigned values of a project's budgets from the documents: the controlling
/// and project states are rebuilt by replaying every document, then the assigned value of each
/// budget carrier is computed on both.
pub fn reconstruct(cfg: &Config, st: &State, top: &str) -> Vec<AvcRow> {
    let mut rebuilt = st.clone();
    rebuilt.controlling = Default::default();
    rebuilt.projects = ProjectsState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            rebuilt.controlling.apply(d, &st.documents);
            rebuilt.projects.apply(d, &st.documents);
        }
    }
    let exempt =
        cfg.projects.projects.get(top).and_then(|p| p.availability.as_ref()).and_then(|a| cfg.projects.availability.get(a)).map(|p| p.exempt.clone());
    let exempt = exempt.unwrap_or_default();
    let sub = controlling::subtree(cfg, top);
    st.projects
        .budget
        .iter()
        .filter(|((w, _), _)| sub.contains(w))
        .map(|((w, y), b)| AvcRow {
            element: w.clone(),
            year: *y,
            budget: *b,
            assigned: budget::covered(cfg, st, &st.projects.budget, w, *y, &exempt),
            reconstructed: budget::covered(cfg, &rebuilt, &rebuilt.projects.budget, w, *y, &exempt),
        })
        .collect()
}
