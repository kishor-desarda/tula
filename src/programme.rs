//! Investment programmes (the assets and controlling spec AST-B56, AST-B63 to AST-B65): a hierarchy of
//! programme positions, each with an overall budget (and optional budgets per fiscal year),
//! to which capital orders and projects (project elements with their subtree) are assigned.
//!
//! * Budget distribution: the budgets of the assigned orders and projects plus the budgets of
//!   the positions below must stay within the position's budget (`distribution`, `validate`).
//! * Availability control at programme level: a posting that assigns cost to an order or
//!   project of a position is compared, with everything assigned to the position's objects so
//!   far, against the position's budget; the position's tolerances warn or refuse (`check`,
//!   called with the order / project availability control of the controlling module).
//! * Capitalisation report: per position the costs on its objects, what was settled from them
//!   (to assets under construction and final assets) and what is still on the objects.
//!
//! Projects of the project system assigned to a programme position (`ProjectData.programme`,
//! PROJ-054) count under the position of the same id here. Off unless configured
//! (`Config.programmes`); no state of its own.

use crate::controlling::{BudgetAction, BudgetTolerance, ControllingKind, ControllingRecord, Obj};
use crate::engine::{engine_message, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

/// The company's investment programme positions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgrammeConfig {
    pub positions: BTreeMap<String, Position>,
}

/// A programme position.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parent: Option<String>,
    /// Overall budget of the position (company currency).
    pub budget: Decimal,
    /// Budgets per fiscal year; when given, availability control is against the posting
    /// year's budget.
    #[serde(default)]
    pub annual: BTreeMap<i32, Decimal>,
    /// Capital orders assigned to the position.
    #[serde(default)]
    pub orders: Vec<String>,
    /// project elements assigned to the position (each with its subtree).
    #[serde(default)]
    pub wbs: Vec<String>,
    /// Availability control at the position: usage percent and action; empty = none.
    #[serde(default)]
    pub tolerances: Vec<BudgetTolerance>,
    /// Cost types left out of availability control (settlement, interest, ...).
    #[serde(default)]
    pub exempt: BTreeSet<String>,
}

fn invalid(text: String) -> Rejection {
    Rejection::Programme(text)
}

fn positions(cfg: &Config) -> R<&BTreeMap<String, Position>> {
    cfg.programmes.as_ref().map(|p| &p.positions).ok_or_else(|| invalid("investment programmes are not configured".into()))
}

/// The position and every position below it.
fn below(all: &BTreeMap<String, Position>, pos: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [pos.to_string()].into_iter().collect();
    loop {
        let more: Vec<String> =
            all.iter().filter(|(id, p)| !out.contains(*id) && p.parent.as_ref().is_some_and(|x| out.contains(x))).map(|(id, _)| id.clone()).collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Top elements of the projects assigned to a position directly: its own list and the
/// project-system projects that name it.
fn direct_wbs(cfg: &Config, id: &str, p: &Position) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = p.wbs.iter().cloned().collect();
    out.extend(cfg.projects.projects.iter().filter(|(_, x)| x.data.programme.as_deref() == Some(id)).map(|(top, _)| top.clone()));
    out
}

/// Cost objects of a position and every position below it.
pub fn members(cfg: &Config, pos: &str) -> R<BTreeSet<Obj>> {
    let all = positions(cfg)?;
    let mut out = BTreeSet::new();
    for id in below(all, pos) {
        let Some(p) = all.get(&id) else { continue };
        out.extend(p.orders.iter().map(|o| Obj::order(o)));
        for w in direct_wbs(cfg, &id, p) {
            out.extend(crate::controlling::subtree(cfg, &w).into_iter().map(Obj::Wbs));
        }
    }
    Ok(out)
}

/// Budget of an assigned object: an order's overall budget; a project's overall budget from
/// its budget documents (project system), else from its master.
fn object_budget(cfg: &Config, st: &State, o: &Obj) -> Decimal {
    match o {
        Obj::Order(id) => crate::controlling::order_master_any(cfg, st, id).ok().and_then(|m| m.budget.overall).unwrap_or_default(),
        Obj::Wbs(w) => match st.projects.budget.get(&(w.clone(), None)) {
            Some(b) => *b,
            None => cfg.controlling.projects.get(w).and_then(|m| m.budget.overall).unwrap_or_default(),
        },
        _ => Decimal::ZERO,
    }
}

/// How a position's budget is distributed (AST-B56).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Distribution {
    pub position: String,
    pub budget: Decimal,
    /// (order or top project element, budget) assigned directly.
    pub objects: Vec<(Obj, Decimal)>,
    /// (position below, budget).
    pub children: Vec<(String, Decimal)>,
    pub distributed: Decimal,
    /// budget - distributed (negative = over-distributed).
    pub remaining: Decimal,
}

pub fn distribution(cfg: &Config, st: &State, pos: &str) -> R<Distribution> {
    let all = positions(cfg)?;
    let p = all.get(pos).ok_or_else(|| invalid(format!("unknown programme position {pos}")))?;
    let mut objects: Vec<(Obj, Decimal)> = p.orders.iter().map(|o| Obj::order(o)).map(|o| (o.clone(), object_budget(cfg, st, &o))).collect();
    objects.extend(direct_wbs(cfg, pos, p).into_iter().map(Obj::Wbs).map(|o| (o.clone(), object_budget(cfg, st, &o))));
    let children: Vec<(String, Decimal)> =
        all.iter().filter(|(_, c)| c.parent.as_deref() == Some(pos)).map(|(id, c)| (id.clone(), c.budget)).collect();
    let distributed = objects.iter().map(|(_, b)| *b).chain(children.iter().map(|(_, b)| *b)).sum::<Decimal>();
    Ok(Distribution { position: pos.to_string(), budget: p.budget, objects, children, distributed, remaining: p.budget - distributed })
}

/// The programme is consistent: parents exist and form no cycle, an object is assigned to
/// one position only, and no position distributes more than its budget (AST-B56).
pub fn validate(cfg: &Config, st: &State) -> R<()> {
    let all = positions(cfg)?;
    let mut owner: BTreeMap<Obj, String> = BTreeMap::new();
    for (id, p) in all {
        if let Some(parent) = &p.parent {
            if !all.contains_key(parent) {
                return Err(invalid(format!("position {id}: unknown parent {parent}")));
            }
            let mut cur = Some(parent.clone());
            for _ in 0..=all.len() {
                match cur {
                    Some(c) if c == *id => return Err(invalid(format!("position {id} is below itself"))),
                    Some(c) => cur = all.get(&c).and_then(|x| x.parent.clone()),
                    None => break,
                }
            }
        }
        let objs = p.orders.iter().map(|o| Obj::order(o)).chain(direct_wbs(cfg, id, p).into_iter().map(Obj::Wbs));
        for o in objs {
            if let Some(other) = owner.insert(o.clone(), id.clone()) {
                if other != *id {
                    return Err(invalid(format!("{o:?} is assigned to positions {other} and {id}")));
                }
            }
        }
    }
    for id in all.keys() {
        let d = distribution(cfg, st, id)?;
        if d.remaining < Decimal::ZERO {
            return Err(invalid(format!("position {id}: budget {} distributed {}", d.budget, d.distributed)));
        }
    }
    Ok(())
}

/// Assigned value of a position's objects (actual and commitments as the availability
/// control counts them; settlement credits and exempt elements left out), overall or for a
/// fiscal year.
pub fn assigned(cfg: &Config, st: &State, pos: &str, year: Option<i32>) -> R<Decimal> {
    let all = positions(cfg)?;
    let p = all.get(pos).ok_or_else(|| invalid(format!("unknown programme position {pos}")))?;
    Ok(members(cfg, pos)?.iter().map(|m| st.controlling.assigned(m, year, &p.exempt)).sum())
}

/// Availability control at programme level (AST-B63): called for every controlling record
/// that is not a reversal, after the object's own availability control.
pub(crate) fn check(cfg: &Config, st: &State, d: &mut Draft, rec: &ControllingRecord, fy: i32) -> R<()> {
    let Some(pc) = cfg.programmes.as_ref() else { return Ok(()) };
    for (id, p) in pc.positions.iter().filter(|(_, p)| !p.tolerances.is_empty()) {
        let objs = members(cfg, id)?;
        let delta: Decimal =
            rec.entries.iter().filter(|e| objs.contains(&e.object) && !e.settled && !p.exempt.contains(&e.element)).map(|e| e.local).sum();
        if delta <= Decimal::ZERO {
            continue;
        }
        let (year, budget) = if p.annual.is_empty() { (None, p.budget) } else { (Some(fy), p.annual.get(&fy).copied().unwrap_or_default()) };
        let before: Decimal = objs.iter().map(|m| st.controlling.assigned(m, year, &p.exempt)).sum();
        let assigned = before + delta;
        let usage = if budget.is_zero() { Decimal::MAX } else { assigned * Decimal::ONE_HUNDRED / budget };
        let hit = p.tolerances.iter().filter(|t| usage > t.percent).max_by_key(|t| t.percent);
        if let Some(t) = hit {
            match t.action {
                BudgetAction::Error => {
                    return Err(Rejection::Programme(format!("programme position {id}: assigned {assigned} exceeds budget {budget}")))
                }
                BudgetAction::Warning | BudgetAction::Mail => {
                    let code = if t.action == BudgetAction::Mail { "B56M" } else { "B56" };
                    d.messages
                        .push(engine_message(code, format!("programme position {id}: assigned {assigned} of {budget} ({}%)", usage.round_dp(1))));
                }
            }
        }
    }
    Ok(())
}

/// Costs and capitalisation of a position's objects up to a date (AST-B64).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgrammeReport {
    pub position: String,
    pub budget: Decimal,
    /// Costs posted to the objects (company currency, settlement credits apart).
    pub costs: Decimal,
    /// Settled from the objects (positive).
    pub settled: Decimal,
    /// Still on the objects (costs - settled): capital work in progress not yet settled.
    pub on_objects: Decimal,
    /// Settled to assets (asset under construction or final asset), per asset.
    pub to_assets: BTreeMap<String, Decimal>,
    /// budget - costs.
    pub available: Decimal,
}

pub fn report(cfg: &Config, st: &State, pos: &str, to: Date) -> R<ProgrammeReport> {
    let all = positions(cfg)?;
    let p = all.get(pos).ok_or_else(|| invalid(format!("unknown programme position {pos}")))?;
    let objs = members(cfg, pos)?;
    let mut r = ProgrammeReport { position: pos.to_string(), budget: p.budget, ..Default::default() };
    for n in &st.order {
        let Some(d) = st.documents.get(n).filter(|d| d.date <= to) else { continue };
        // A reversal carries no controlling record: it counts its original's, negated.
        let (rec, sign) = match (d.controlling.as_deref(), d.reverses.as_ref().and_then(|o| st.documents.get(o))) {
            (Some(rec), _) => (rec, Decimal::ONE),
            (None, Some(orig)) => match orig.controlling.as_deref() {
                Some(rec) => (rec, Decimal::NEGATIVE_ONE),
                None => continue,
            },
            (None, None) => continue,
        };
        let mut sender = false;
        for e in rec.entries.iter().filter(|e| objs.contains(&e.object) && !e.statistical) {
            if e.settled {
                r.settled -= e.local * sign;
                sender = true;
            } else {
                r.costs += e.local * sign;
            }
        }
        // Settlement to assets: the asset lines of a settlement that credits the position's
        // objects (a reversal's lines are its original's mirrored).
        if sender && rec.kind == ControllingKind::Settlement {
            for l in &d.lines {
                if let Some(a) = &l.asset {
                    *r.to_assets.entry(a.clone()).or_default() += l.local;
                }
            }
        }
    }
    r.to_assets.retain(|_, v| !v.is_zero());
    r.on_objects = r.costs - r.settled;
    r.available = p.budget - r.costs;
    Ok(r)
}
