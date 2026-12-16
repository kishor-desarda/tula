//! Award budget control with commitments (the grants spec GM-023).
//!
//! When the company keeps encumbrances (`Config.encumbrance`), the budget check of a received
//! award in company currency counts, besides the cost charged to it, the award's open
//! commitments:
//!
//! * encumbrance lines (pre-commitments, obligations, manual encumbrances) whose fund
//!   (`EncLine.fund`, the line attribute `fund`) is the award id;
//! * with `purchasing`, the open commitments of account-assigned purchase-order lines and
//!   requisitions whose object is an order or project element among the award's cost objects
//!   (`Award.cost`).
//!
//! A commitment's budget category is the one the award maps its account to
//! (`Award.commitment_categories`); an account without a mapping is a category of its own
//! (named by the account), which has no budget unless the award gives one.
//!
//! The check runs once on the whole document, after it is built: a document that raises a
//! category's use (charged cost plus open commitments) above its budget is refused (block) or
//! posted with message GRT-B (warn); control off checks nothing. A settlement that charges
//! the invoice to the award and relieves the encumbrance in the same document consumes only
//! the difference; a relief or cancellation frees the budget by what it relieves, and a
//! reversal restores both sides (reversals are not checked). A purchasing receipt or invoice
//! relieves the order's commitment; its cost then counts as received not charged (GM-026,
//! below) until it is charged to the award. Without encumbrance accounting, or for an award in
//! another currency (encumbrances are kept in company currency), only the charged cost counts,
//! as before.
//!
//! **Received not charged (GM-026).** With `purchasing`, the check also counts the actual cost
//! on the award's orders and project elements that is not yet charged to the award: ledger lines of
//! the main ledger on a primary cost type whose order or project element is one of the
//! award's cost objects and that carry no award as assignment (a goods receipt or invoice on
//! an account-assigned purchase order, a journal on the order). It is derived from the ledger,
//! never stored, per budget category (`category_of` the line's account), and never below zero.
//! Charging that cost to the award is a cost transfer (`Charge` with the expense account as
//! offset and the order or project element as `offset_cost`): the debit carries the award and
//! counts as charged, the credit takes the same amount off the received-not-charged cost, so
//! the cost counts once. A receipt therefore turns a commitment into received-not-charged cost
//! without freeing the budget, and its reversal turns it back.

use super::{fold_award, invalid, Award, AwardItem, BudgetControl};
use crate::controlling::{ElementCategory, Obj};
use crate::encumbrance::EncEvent;
use crate::engine::{engine_message, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

/// The award's budget check counts commitments: encumbrance accounting is configured and the
/// award is kept in company currency.
pub(super) fn counted(cfg: &Config, a: &Award) -> bool {
    cfg.encumbrance.is_some() && a.currency == cfg.local_currency
}

fn purchasing(cfg: &Config) -> bool {
    cfg.encumbrance.as_deref().is_some_and(|x| x.purchasing)
}

/// Budget category of a commitment on an account.
pub fn category_of(a: &Award, account: &str) -> String {
    a.commitment_categories.get(account).cloned().unwrap_or_else(|| account.to_string())
}

/// A purchasing commitment on this object belongs to the award.
fn carries(a: &Award, obj: &Obj) -> bool {
    match obj {
        Obj::Order(o) => a.cost.iter().any(|c| c.order.as_deref() == Some(o.as_str())),
        Obj::Wbs(w) => a.cost.iter().any(|c| c.wbs.as_deref() == Some(w.as_str())),
        _ => false,
    }
}

/// The award counts received-not-charged cost on its orders and project elements.
fn receives(cfg: &Config, a: &Award) -> bool {
    counted(cfg, a) && purchasing(cfg) && a.cost.iter().any(|c| c.order.is_some() || c.wbs.is_some())
}

/// Adds the lines' cost on the award's orders and project elements that is not charged to an award
/// (company currency, per budget category, unclamped).
fn received_lines<'a>(cfg: &Config, st: &State, a: &Award, lines: impl Iterator<Item = &'a Line>, m: &mut BTreeMap<String, Decimal>) -> R<()> {
    for l in lines {
        if l.assignment.as_deref().is_some_and(|x| x == a.id || st.grants.awards.contains_key(x)) {
            continue;
        }
        if !cfg.controlling.cost_elements.get(&l.account).is_some_and(|e| e.category == ElementCategory::Primary) {
            continue;
        }
        let Some(co) = l.controlling.as_ref() else { continue };
        let on = co.order.as_deref().is_some_and(|o| carries(a, &Obj::order(o))) || co.wbs.as_deref().is_some_and(|w| carries(a, &Obj::wbs(w)));
        if on {
            put(m, category_of(a, &l.account), l.local)?;
        }
    }
    Ok(())
}

/// Received-not-charged cost of the award on the ledger, per category, unclamped.
fn received_raw(cfg: &Config, st: &State, a: &Award) -> R<BTreeMap<String, Decimal>> {
    let mut m = BTreeMap::new();
    if receives(cfg, a) {
        let lines = st.documents.values().filter(|d| crate::dims::in_leading(d)).flat_map(|d| d.lines.iter());
        received_lines(cfg, st, a, lines, &mut m)?;
    }
    Ok(m)
}

/// Actual cost on a received award's orders and project elements not yet charged to it, per budget
/// category (company currency, never below zero); empty when it is not counted (GM-026).
pub fn received(cfg: &Config, st: &State, id: &str) -> R<BTreeMap<String, Decimal>> {
    let Some(a) = st.grants.awards.get(id) else { return Ok(BTreeMap::new()) };
    let mut m = received_raw(cfg, st, &a.award)?;
    m.retain(|_, v| *v > Decimal::ZERO);
    Ok(m)
}

fn put(m: &mut BTreeMap<String, Decimal>, k: String, v: Decimal) -> R<()> {
    let e = m.entry(k).or_default();
    *e = e.checked_add(v).ok_or(Rejection::Overflow)?;
    Ok(())
}

fn get(m: &BTreeMap<String, Decimal>, k: &str) -> Decimal {
    m.get(k).copied().unwrap_or_default()
}

/// Open commitments of a received award per budget category (company currency); empty when
/// they are not counted.
pub fn commitments(cfg: &Config, st: &State, id: &str) -> R<BTreeMap<String, Decimal>> {
    let mut m = BTreeMap::new();
    let Some(a) = st.grants.awards.get(id).map(|i| &i.award).filter(|a| counted(cfg, a)) else { return Ok(m) };
    for e in st.encumbrance.encumbrances.values() {
        for l in e.lines.values().filter(|l| l.point.fund.as_deref() == Some(id) && !l.open.is_zero()) {
            put(&mut m, category_of(a, &l.point.account), l.open)?;
        }
    }
    if purchasing(cfg) && a.cost.iter().any(|c| c.order.is_some() || c.wbs.is_some()) {
        for (_, (obj, el, _, v)) in crate::controlling::order_commit::commitments_by_source(cfg, st) {
            if carries(a, &obj) {
                put(&mut m, category_of(a, &el), v)?;
            }
        }
    }
    m.retain(|_, v| !v.is_zero());
    Ok(m)
}

/// Award budget check of a built document with commitments (called by the engine for every
/// document; a no-op unless grants and encumbrance accounting are both in use).
pub(crate) fn check(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    if cfg.encumbrance.is_none() || st.grants.awards.is_empty() || d.reverses.is_some() || d.dims.as_deref().is_some_and(|m| m.not_leading) {
        return Ok(());
    }
    let award_of = |id: &str| st.grants.awards.get(id).filter(|i| counted(cfg, &i.award));
    // Change of each award's open commitments per category made by the document.
    let mut change: BTreeMap<String, BTreeMap<String, Decimal>> = BTreeMap::new();
    // Change of each award's received-not-charged cost per category made by the document.
    let mut received_change: BTreeMap<String, BTreeMap<String, Decimal>> = BTreeMap::new();
    if let Some(rec) = &d.encumbrance {
        for ev in &rec.events {
            match ev {
                EncEvent::Open { lines, .. } => {
                    for l in lines {
                        if let Some(i) = l.point.fund.as_deref().and_then(award_of) {
                            put(change.entry(i.award.id.clone()).or_default(), category_of(&i.award, &l.point.account), l.amount)?;
                        }
                    }
                }
                EncEvent::Delta { id, line, amount, .. } => {
                    let Some(l) = st.encumbrance.encumbrances.get(id).and_then(|e| e.lines.get(line)) else { continue };
                    if let Some(i) = l.point.fund.as_deref().and_then(award_of) {
                        put(change.entry(i.award.id.clone()).or_default(), category_of(&i.award, &l.point.account), *amount)?;
                    }
                }
                _ => {}
            }
        }
    }
    if purchasing(cfg) {
        let ordered: Vec<&AwardItem> = st
            .grants
            .awards
            .values()
            .filter(|i| counted(cfg, &i.award) && i.award.cost.iter().any(|c| c.order.is_some() || c.wbs.is_some()))
            .collect();
        if !ordered.is_empty() {
            for (obj, el, _, v) in crate::controlling::order_commit::doc_deltas(cfg, st, d)? {
                for i in ordered.iter().filter(|i| carries(&i.award, &obj)) {
                    put(change.entry(i.award.id.clone()).or_default(), category_of(&i.award, &el), v)?;
                }
            }
            for i in &ordered {
                let mut m = BTreeMap::new();
                received_lines(cfg, st, &i.award, d.lines.iter(), &mut m)?;
                m.retain(|_, v| !v.is_zero());
                if !m.is_empty() {
                    received_change.insert(i.award.id.clone(), m);
                }
            }
        }
    }
    let mut ids: BTreeSet<String> = change.keys().chain(received_change.keys()).cloned().collect();
    ids.extend(d.grants.iter().filter(|r| award_of(&r.award).is_some()).map(|r| r.award.clone()));
    let mut messages = Vec::new();
    for id in ids {
        let Some(before) = award_of(&id) else { continue };
        let mut after = before.clone();
        for r in d.grants.iter().filter(|r| r.award == id) {
            fold_award(&mut after, &r.event);
        }
        if after.award.budget.is_empty() || after.award.control == BudgetControl::Off {
            continue;
        }
        let open = commitments(cfg, st, &id)?;
        let none = BTreeMap::new();
        let delta = change.get(&id).unwrap_or(&none);
        let recv = received_raw(cfg, st, &before.award)?;
        let recv_delta = received_change.get(&id).unwrap_or(&none);
        let cats: BTreeSet<&String> =
            before.used.keys().chain(after.used.keys()).chain(open.keys()).chain(delta.keys()).chain(recv.keys()).chain(recv_delta.keys()).collect();
        for cat in cats {
            let committed_before = get(&open, cat);
            let committed = committed_before.checked_add(get(delta, cat)).ok_or(Rejection::Overflow)?;
            // Received not charged, never below zero, before and after the document.
            let received_before = get(&recv, cat).max(Decimal::ZERO);
            let received = get(&recv, cat).checked_add(get(recv_delta, cat)).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
            let used_before =
                get(&before.used, cat).checked_add(committed_before).and_then(|x| x.checked_add(received_before)).ok_or(Rejection::Overflow)?;
            let used = get(&after.used, cat).checked_add(committed).and_then(|x| x.checked_add(received)).ok_or(Rejection::Overflow)?;
            let budget = get(&after.award.budget, cat);
            // Only a document that raises the category's use above its budget is checked.
            if used <= used_before || used <= budget {
                continue;
            }
            let (u, c, b) = (used.normalize(), committed.normalize(), budget.normalize());
            let text = if received.is_zero() {
                format!("award {id}: {cat} uses {u} (open commitments {c}), budget {b}")
            } else {
                let r = received.normalize();
                format!("award {id}: {cat} uses {u} (open commitments {c}, received not charged {r}), budget {b}")
            };
            match after.award.control {
                BudgetControl::Block => return Err(invalid(format!("{text}: budget exceeded"))),
                _ => messages.push(engine_message("GRT-B", text)),
            }
        }
    }
    d.messages.extend(messages);
    Ok(())
}
