//! Commitments on orders and cost centres (AST-B12) and budget availability control with
//! commitments (AST-B11).
//!
//! The design is the project system's (`projects::commit`): a commitment is derived, never stored.
//! An account-assigned purchase-order line whose object is an internal, maintenance or
//! production order commits on that order, a line with a cost centre and no object on the cost
//! centre: the open quantity (ordered less received for a valuated receipt, less invoiced
//! otherwise) at the order price in company currency, nothing once delivery is completed. A
//! purchase requisition assigned the same way commits its open quantity (requested less
//! ordered) at its valuation price (none: the price of its fixed source of supply). The
//! commitment date is the line's delivery date (requisition: its delivery date), the reference
//! design; `co.commitment_by_order_date` dates by the order date (requisition: its release
//! date) instead. Its fiscal year is the year of that date.
//!
//! Availability control compares, for each order with budget settings, the actual costs
//! (not settlement credits, not exempt cost types) plus the commitments with the budget,
//! after each document that increases them, and acts on the highest tolerance exceeded. A
//! receipt that turns a commitment into actual cost changes nothing in the check.

use super::*;
use crate::engine::{mul, round_to, translate};
use crate::logistics::{line_key, AccountAssignment, LineStatus, OrderLine, PurchaseOrder};
use crate::planning::{PlanningRecord, Requisition};

/// One open commitment: object, cost type, commitment date, value (company currency).
pub type Commitment = (Obj, String, Date, Decimal);

fn is_order(cfg: &Config, st: &State, o: &str) -> bool {
    cfg.controlling.orders.contains_key(o) || st.maint.orders.contains_key(o) || st.controlling.production.contains_key(o)
}

/// Object an account assignment commits on: an order named as object, else the cost centre
/// when there is no object (project elements commit in the project system).
fn object_of(cfg: &Config, st: &State, aa: &AccountAssignment) -> Option<Obj> {
    match aa.object.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
        Some(o) => is_order(cfg, st, o).then(|| Obj::order(o)),
        None => aa.cost_center.as_deref().filter(|c| !c.trim().is_empty()).map(Obj::cc),
    }
}

fn element_of(aa: &AccountAssignment) -> String {
    aa.account.clone().unwrap_or_default()
}

/// Commitment date of a requisition: its delivery date (standard practice), or its release
/// date with `co.commitment_by_order_date`.
pub(crate) fn requisition_date(cfg: &Config, r: &Requisition) -> Date {
    if cfg.controlling.commitment_by_order_date {
        r.release
    } else {
        r.delivery
    }
}

/// Commitment of one order line (object, element, value) after the given line status.
fn line_commitment(cfg: &Config, st: &State, o: &PurchaseOrder, l: &OrderLine, ls: &LineStatus) -> R<Option<(Obj, String, Decimal)>> {
    let Some(aa) = l.account_assignment.as_ref() else { return Ok(None) };
    let Some(obj) = object_of(cfg, st, aa) else { return Ok(None) };
    let v = crate::projects::commit::line_value(cfg, o, l, ls)?;
    Ok(Some((obj, element_of(aa), v)))
}

/// Open value of a requisition in company currency (open quantity at its valuation price).
pub(crate) fn requisition_value(cfg: &Config, r: &Requisition) -> R<Decimal> {
    let p = r.purchase.as_deref();
    let (price, cur) = match p.and_then(|p| p.price.map(|x| (x, p.currency.clone()))) {
        Some(x) => x,
        // No valuation price: the price of the fixed (or only) source of supply.
        None => match crate::planning::mrp::fixed_source(cfg, &r.material, &r.plant, r.release) {
            Some(s) if !r.material.is_empty() => (s.price, Some(s.currency.clone())),
            _ => return Ok(Decimal::ZERO),
        },
    };
    let open = r.open().max(Decimal::ZERO);
    if open.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let cur = cur.unwrap_or_else(|| cfg.local_currency.clone());
    let value = round_to(mul(open, price)?, decimals(cfg, &cur)?);
    let local = if cur == cfg.local_currency { value } else { translate(cfg, value, &cur, &cfg.local_currency, r.release)? };
    Ok(round_to(local, decimals(cfg, &cfg.local_currency)?))
}

fn requisition_commitment(cfg: &Config, st: &State, r: &Requisition) -> R<Option<(Obj, String, Decimal)>> {
    let Some(aa) = r.purchase.as_deref().and_then(|p| p.assignment.as_ref()) else { return Ok(None) };
    let Some(obj) = object_of(cfg, st, aa) else { return Ok(None) };
    Ok(Some((obj, element_of(aa), requisition_value(cfg, r)?)))
}

/// All open commitments on orders and cost centres.
pub fn commitments(cfg: &Config, st: &State) -> Vec<Commitment> {
    commitments_by_source(cfg, st).into_iter().map(|(_, c)| c).collect()
}

/// All open commitments on orders and cost centres, each marked `true` when it comes from a
/// requisition (pre-commitment) and `false` when from a purchase-order line (obligation).
pub fn commitments_by_source(cfg: &Config, st: &State) -> Vec<(bool, Commitment)> {
    let mut out = Vec::new();
    for o in st.logistics.orders.values() {
        for l in &o.lines {
            let ls = st.logistics.line(&line_key(&o.po, l.item));
            // A line whose value cannot be computed was refused when it was ordered.
            if let Ok(Some((obj, el, v))) = line_commitment(cfg, st, o, l, &ls) {
                if !v.is_zero() {
                    out.push((false, (obj, el, crate::projects::commit::line_date(cfg, o, l), v)));
                }
            }
        }
    }
    for r in st.planning.requisitions.values() {
        if let Ok(Some((obj, el, v))) = requisition_commitment(cfg, st, r) {
            if !v.is_zero() {
                out.push((true, (obj, el, requisition_date(cfg, r), v)));
            }
        }
    }
    out
}

/// Open commitment of an object, optionally of one fiscal year, without exempt elements.
pub fn commitment_of(cfg: &Config, st: &State, o: &Obj, year: Option<i32>, exempt: &BTreeSet<String>) -> Decimal {
    commitments(cfg, st)
        .into_iter()
        .filter(|(obj, el, d, _)| obj == o && !exempt.contains(el) && year.is_none_or(|y| fiscal(cfg, *d).ok().map(|f| f.0) == Some(y)))
        .map(|(_, _, _, v)| v)
        .sum()
}

fn push(per: &mut BTreeMap<(Obj, String, Date), Decimal>, k: (Obj, String, Date), v: Decimal) -> R<()> {
    let e = per.entry(k).or_default();
    *e = e.checked_add(v).ok_or(Rejection::Overflow)?;
    Ok(())
}

/// Commitment changes a document makes on orders and cost centres: the order itself (new or
/// changed lines), the line changes of receipts and invoices, and requisitions created,
/// changed, ordered or deleted.
pub(crate) fn doc_deltas(cfg: &Config, st: &State, d: &Draft) -> R<Vec<Commitment>> {
    let mut per: BTreeMap<(Obj, String, Date), Decimal> = BTreeMap::new();
    if let Some(lrec) = d.logistics.as_ref() {
        let new_order = lrec.order.as_ref();
        let mut keys: BTreeSet<(String, u32)> = BTreeSet::new();
        if let Some(o) = new_order {
            keys.extend(o.lines.iter().map(|l| (o.po.clone(), l.item)));
            if let Some(old) = st.logistics.orders.get(&o.po) {
                keys.extend(old.lines.iter().map(|l| (old.po.clone(), l.item)));
            }
        }
        for x in &lrec.lines {
            if let Some((po, item)) = x.key.rsplit_once('/').and_then(|(po, i)| i.parse::<u32>().ok().map(|i| (po.to_string(), i))) {
                keys.insert((po, item));
            }
        }
        for (po, item) in &keys {
            let key = line_key(po, *item);
            let before = st.logistics.line(&key);
            let mut after = before.clone();
            for x in lrec.lines.iter().filter(|x| x.key == key) {
                after = crate::projects::commit::with_delta(&after, x)?;
            }
            let old = st.logistics.orders.get(po);
            let new = new_order.filter(|o| &o.po == po).or(old);
            if let Some((o, l)) = new.and_then(|o| o.lines.iter().find(|l| l.item == *item).map(|l| (o, l))) {
                if let Some((obj, el, v)) = line_commitment(cfg, st, o, l, &after)? {
                    push(&mut per, (obj, el, crate::projects::commit::line_date(cfg, o, l)), v)?;
                }
            }
            if let Some((o, l)) = old.and_then(|o| o.lines.iter().find(|l| l.item == *item).map(|l| (o, l))) {
                if let Ok(Some((obj, el, v))) = line_commitment(cfg, st, o, l, &before) {
                    push(&mut per, (obj, el, crate::projects::commit::line_date(cfg, o, l)), -v)?;
                }
            }
        }
    }
    if let Some(prec) = d.planning.as_deref() {
        for (before, after) in requisition_changes(st, prec)? {
            if let Some(r) = &after {
                if let Some((obj, el, v)) = requisition_commitment(cfg, st, r)? {
                    push(&mut per, (obj, el, requisition_date(cfg, r)), v)?;
                }
            }
            if let Some(r) = before {
                if let Ok(Some((obj, el, v))) = requisition_commitment(cfg, st, r) {
                    push(&mut per, (obj, el, requisition_date(cfg, r)), -v)?;
                }
            }
        }
    }
    Ok(per.into_iter().filter(|(_, v)| !v.is_zero()).map(|((o, el, d), v)| (o, el, d, v)).collect())
}

/// The requisitions a planning record creates, changes, orders or deletes: each as it was
/// before the document and as it is after it (none: deleted or new).
pub(crate) fn requisition_changes<'a>(st: &'a State, prec: &PlanningRecord) -> R<Vec<(Option<&'a Requisition>, Option<Requisition>)>> {
    let mut numbers: BTreeSet<&String> = BTreeSet::new();
    numbers.extend(prec.delete_requisitions.iter());
    numbers.extend(prec.requisitions.iter().map(|r| &r.number));
    numbers.extend(prec.ordered.iter().map(|(n, _)| n));
    let mut out = Vec::new();
    for n in numbers {
        let before = st.planning.requisitions.get(n);
        let mut after = before.cloned();
        if prec.delete_requisitions.contains(n) {
            after = None;
        }
        if let Some(r) = prec.requisitions.iter().find(|r| &r.number == n) {
            after = Some(r.clone());
        }
        if let Some(a) = after.as_mut() {
            for (_, q) in prec.ordered.iter().filter(|(x, _)| x == n) {
                a.ordered = a.ordered.checked_add(*q).ok_or(Rejection::Overflow)?;
            }
        }
        out.push((before, after));
    }
    Ok(out)
}

/// Account-assigned purchase-order lines whose object is an internal order charge that order
/// (receipt and invoice); a real order replaces the cost centre, a statistical one goes beside
/// it (AST-B12).
pub(crate) fn before_controlling(cfg: &Config, d: &mut Draft) {
    if cfg.controlling.orders.is_empty() || d.reverses.is_some() {
        return;
    }
    for l in &mut d.lines {
        if l.role == LineRole::AccountAssignment && l.controlling.as_ref().is_none_or(ControllingAssign::is_empty) {
            if let Some((o, m)) = l.assignment.as_deref().and_then(|a| cfg.controlling.orders.get_key_value(a)) {
                l.controlling = Some(ControllingAssign::order(o));
                if !m.statistical {
                    l.cost_center = None;
                }
            }
        }
    }
}

/// Budget availability control (B11) with commitments (B12): for each budgeted object the
/// document increases (actual entries and commitments), compare the assigned value (actual
/// costs, not settlement credits, without exempt elements, plus open commitments) with the
/// budget and act on the highest tolerance exceeded. project elements are checked at every
/// budgeted level above as well (values of the whole subtree).
pub(crate) fn availability(cfg: &Config, st: &State, d: &mut Draft, fy: i32) -> R<()> {
    if d.reverses.is_some() {
        return Ok(());
    }
    let entries: Vec<ControllingEntry> = d.controlling.as_ref().map(|r| r.entries.clone()).unwrap_or_default();
    let commits = if cfg.controlling.orders.is_empty() && st.maint.orders.is_empty() && st.controlling.production.is_empty() {
        Vec::new()
    } else {
        doc_deltas(cfg, st, d)?
    };
    let mut levels: BTreeSet<Obj> = BTreeSet::new();
    for e in &entries {
        levels.insert(e.object.clone());
        if let Obj::Wbs(w) = &e.object {
            levels.extend(ancestors(cfg, w).into_iter().map(Obj::Wbs));
        }
    }
    levels.extend(commits.iter().map(|c| c.0.clone()));
    for level in levels {
        let Some(b) = budget_of(cfg, st, &level) else { continue };
        let Some(pid) = &b.profile else { continue };
        let p = cfg
            .controlling
            .budget_profiles
            .get(pid)
            .ok_or_else(|| err(ControllingRejection::Unknown { what: "budget settings", id: pid.clone() }))?;
        let members: BTreeSet<Obj> = match &level {
            Obj::Wbs(w) => subtree(cfg, w).into_iter().map(Obj::Wbs).collect(),
            o => [o.clone()].into_iter().collect(),
        };
        // Increase per key (fiscal year, or none for the overall budget).
        let mut deltas: BTreeMap<Option<i32>, Decimal> = BTreeMap::new();
        let key = |y: i32| if p.annual { Some(y) } else { None };
        for e in entries.iter().filter(|e| members.contains(&e.object) && !e.settled && !p.exempt.contains(&e.element)) {
            let x = deltas.entry(key(fy)).or_default();
            *x = x.checked_add(e.local).ok_or(Rejection::Overflow)?;
        }
        for (_, _, date, v) in commits.iter().filter(|(o, el, _, _)| members.contains(o) && !p.exempt.contains(el)) {
            let x = deltas.entry(key(fiscal(cfg, *date)?.0)).or_default();
            *x = x.checked_add(*v).ok_or(Rejection::Overflow)?;
        }
        for (year, delta) in deltas {
            if delta <= Decimal::ZERO {
                continue;
            }
            let before: Decimal =
                members.iter().map(|m| st.controlling.assigned(m, year, &p.exempt) + commitment_of(cfg, st, m, year, &p.exempt)).sum();
            let budget = match year {
                Some(y) => b.annual.get(&y).copied().unwrap_or_default(),
                None => b.overall.unwrap_or_default(),
            };
            let assigned = before.checked_add(delta).ok_or(Rejection::Overflow)?;
            let usage = if budget.is_zero() {
                Decimal::MAX
            } else {
                assigned.checked_mul(Decimal::ONE_HUNDRED).and_then(|x| x.checked_div(budget)).unwrap_or(Decimal::MAX)
            };
            let hit = p.tolerances.iter().filter(|t| usage > t.percent).max_by_key(|t| t.percent);
            if let Some(t) = hit {
                match t.action {
                    BudgetAction::Error => return Err(err(ControllingRejection::BudgetExceeded { object: level, budget, assigned })),
                    BudgetAction::Warning | BudgetAction::Mail => {
                        let code = if t.action == BudgetAction::Mail { "B11M" } else { "B11" };
                        d.messages
                            .push(engine_message(code, format!("budget of {level:?}: assigned {assigned} of {budget} ({}%)", usage.round_dp(1))));
                    }
                }
            }
        }
    }
    Ok(())
}
