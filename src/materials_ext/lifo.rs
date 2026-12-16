//! LIFO valuation (MAT-094): a balance-sheet valuation next to the moving and standard price,
//! as standard practice builds it. The stock keeps its moving or standard price; at the
//! end of each LIFO period (fiscal year by default, or every period) a pool of materials is
//! valued by layers, and the difference to the book value is held as the LIFO reserve.
//!
//! * The base layer is the pool's stock (quantity and book value) at the end of its start date.
//! * At the end of each LIFO period after that, a net increase in quantity becomes a new
//!   layer, valued at the period's average receipt price (receipts = stock increases of the
//!   period; without receipts, the book value per unit at the period end). A net decrease
//!   consumes the newest layers first, each at its own value per unit.
//! * LIFO value = the sum of the layers; reserve needed = book value - LIFO value (in company
//!   and group currency). The run posts the change against the reserve held: expense (or
//!   income) against the reserve account, both lines assigned `LIFO <pool>`. A negative reserve
//!   (LIFO above the book value) is posted the same way.
//! * Layers are not stored: each run derives them from the documents, so the same history
//!   always gives the same layers; the run's document shows them (`LifoRecord`).
//! * Pool quantities add the base quantities of its materials: a pool holds materials of one
//!   unit.

use super::MaterialsRecord;
use crate::engine::{account, decimals, fiscal, new_line, share, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifoSettings {
    pub pools: BTreeMap<String, LifoPool>,
    /// Contra-inventory account holding the LIFO reserve.
    pub reserve_account: String,
    /// Expense (income) account for changes of the reserve.
    pub expense_account: String,
    /// Layers per period instead of per fiscal year.
    #[serde(default)]
    pub per_period: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifoPool {
    pub materials: Vec<String>,
    /// Plants of the pool; empty = every plant.
    #[serde(default)]
    pub plants: Vec<String>,
    /// The base layer is the stock at the end of this date.
    pub start: Date,
}

/// LIFO valuation of one pool at the end of a LIFO period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifoRun {
    pub date: Date,
    pub pool: String,
}

/// A layer: quantity and value in company and group currency.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    /// End of the LIFO period that built it (the start date for the base layer).
    pub period_end: Date,
    pub quantity: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifoRecord {
    pub pool: String,
    pub layers: Vec<Layer>,
    /// Book value (company, group) and LIFO value of the pool at the key date.
    pub book: (Decimal, Decimal),
    pub lifo: (Decimal, Decimal),
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

/// Assignment of the reserve lines of a pool.
pub fn tag(pool: &str) -> String {
    format!("LIFO {pool}")
}

fn in_pool(p: &LifoPool, d: &StockDelta) -> bool {
    p.materials.contains(&d.material) && (p.plants.is_empty() || p.plants.iter().any(|x| x == crate::valuation::real_plant(&d.plant)))
}

/// Ends of the LIFO periods after `start` up to `date` (inclusive).
fn period_ends(cfg: &Config, s: &LifoSettings, start: Date, date: Date) -> R<Vec<Date>> {
    let mut out = Vec::new();
    let mut at = start.add_days(1);
    // At most one end per day examined, and periods are at least a day long.
    while at <= date {
        let (fy, p) = fiscal(cfg, at)?;
        let end = if s.per_period {
            crate::gl::fiscal::period_end(cfg, fy, p)
        } else {
            crate::gl::fiscal::period_end(cfg, fy, crate::gl::fiscal::last_period(cfg, fy))
        };
        let Some(end) = end.filter(|e| *e >= at) else { return Err(rule("LIFO", "the fiscal calendar has no end for this period")) };
        if end > date {
            break;
        }
        out.push(end);
        at = end.add_days(1);
    }
    Ok(out)
}

/// Layers and book value of a pool at the end of `date`.
pub fn layers(cfg: &Config, st: &State, pool: &str, date: Date) -> R<(Vec<Layer>, (Decimal, Decimal))> {
    let s = cfg.materials_options.lifo.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "LIFO settings" })?;
    let p = s.pools.get(pool).ok_or_else(|| rule(pool, "unknown LIFO pool"))?;
    if date < p.start {
        return Err(rule(pool, "key date before the start of the pool"));
    }
    let ends = period_ends(cfg, s, p.start, date)?;
    if ends.last() != Some(&date) {
        return Err(rule(pool, "LIFO valuation is at the end of a LIFO period"));
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    // Movements of the pool by date.
    let mut moves: Vec<(Date, &StockDelta)> = Vec::new();
    for d in st.documents.values().filter(|d| d.date <= date) {
        for x in d.stock.iter().filter(|x| in_pool(p, x)) {
            moves.push((d.date, x));
        }
    }
    let upto = |e: Date| {
        moves
            .iter()
            .filter(|(d, _)| *d <= e)
            .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, (_, x)| (a.0 + x.quantity, a.1 + x.local, a.2 + x.group))
    };
    let base = upto(p.start);
    let mut out = vec![Layer { period_end: p.start, quantity: base.0, local: base.1, group: base.2 }];
    let mut before = base;
    let mut from = p.start;
    for e in ends {
        let now = upto(e);
        let dq = now.0 - before.0;
        if dq > Decimal::ZERO {
            // Average receipt price of the period.
            let rc = moves
                .iter()
                .filter(|(d, x)| *d > from && *d <= e && x.quantity > Decimal::ZERO)
                .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, (_, x)| (a.0 + x.quantity, a.1 + x.local, a.2 + x.group));
            let (bq, bl, bg) = if rc.0 > Decimal::ZERO { rc } else { now };
            if bq <= Decimal::ZERO {
                return Err(rule(pool, "no value for a new LIFO layer"));
            }
            out.push(Layer { period_end: e, quantity: dq, local: share(bl, dq, bq, dl)?, group: share(bg, dq, bq, dg)? });
        } else if dq < Decimal::ZERO {
            let mut left = -dq;
            for l in out.iter_mut().rev() {
                if left <= Decimal::ZERO {
                    break;
                }
                let take = left.min(l.quantity);
                if take <= Decimal::ZERO {
                    continue;
                }
                let (tl, tg) = if take == l.quantity {
                    (l.local, l.group)
                } else {
                    (share(l.local, take, l.quantity, dl)?, share(l.group, take, l.quantity, dg)?)
                };
                l.quantity -= take;
                l.local -= tl;
                l.group -= tg;
                left -= take;
            }
            if left > Decimal::ZERO {
                return Err(rule(pool, "pool quantity below zero"));
            }
            out.retain(|l| !l.quantity.is_zero() || l.period_end == p.start);
        }
        before = now;
        from = e;
    }
    Ok((out, (before.1, before.2)))
}

/// Reserve held for a pool on the ledger (company, group): credit balance of its lines.
pub fn reserve_held(st: &State, s: &LifoSettings, pool: &str) -> (Decimal, Decimal) {
    let t = tag(pool);
    st.documents
        .values()
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.account == s.reserve_account && l.assignment.as_deref() == Some(t.as_str()))
        .fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 - l.local, a.1 - l.group))
}

pub(crate) fn run(cfg: &Config, st: &State, r: &LifoRun) -> R<Draft> {
    let s = cfg.materials_options.lifo.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "LIFO settings" })?;
    account(cfg, &s.reserve_account)?;
    account(cfg, &s.expense_account)?;
    let (ls, book) = layers(cfg, st, &r.pool, r.date)?;
    let lifo = ls.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.local, a.1 + l.group));
    let need = (book.0 - lifo.0, book.1 - lifo.1);
    let held = reserve_held(st, s, &r.pool);
    let (cl, cg) = (need.0 - held.0, need.1 - held.1);
    if cl.is_zero() && cg.is_zero() {
        return Err(Rejection::NothingToChange);
    }
    let mk = |role: LineRole, acc: &str, l: Decimal, g: Decimal| {
        let mut x = new_line(role, acc.to_string());
        x.assignment = Some(tag(&r.pool));
        (x.doc, x.local, x.group) = (l, l, g);
        x
    };
    let lines = vec![mk(LineRole::Offsetting, &s.expense_account, cl, cg), mk(LineRole::WriteDownAllowance, &s.reserve_account, -cl, -cg)];
    let rec = LifoRecord { pool: r.pool.clone(), layers: ls, book, lifo };
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("LIFO valuation {} at {}-{:02}-{:02}", r.pool, r.date.y, r.date.m, r.date.d),
        lines: lines.into_iter().filter(|l| !(l.local.is_zero() && l.group.is_zero())).collect(),
        materials: Some(Box::new(MaterialsRecord { lifo: Some(rec), ..MaterialsRecord::default() })),
        ..Draft::default()
    })
}

/// LIFO valuation requests for every pool at `date` (the end of a LIFO period).
pub fn run_requests(cfg: &Config, st: &State, date: Date) -> Vec<Request> {
    let Some(s) = &cfg.materials_options.lifo else { return vec![] };
    s.pools
        .keys()
        .filter(|p| run(cfg, st, &LifoRun { date, pool: (*p).clone() }).is_ok())
        .map(|p| Request::Materials(Box::new(super::MaterialsRequest::Lifo(LifoRun { date, pool: p.clone() }))))
        .collect()
}
