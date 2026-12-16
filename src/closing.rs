//! Period end: foreign currency valuation (backlog 23) and balance carry forward (24).
//!
//! Valuation is the classic method: a document on the key date posts the difference between
//! the closing-rate value and the book value, and is reversed on the next day, so the next
//! period starts again from book values and clearing computes realised differences on the
//! original amounts. Each run therefore computes the full difference and can be repeated.
//!
//! Carry forward is derived, not posted: opening balances of a year are computed from the
//! journal, so a late posting into the old year changes the opening balance by itself.

use crate::engine::{account, decimals, factor, fiscal, mul, new_line, round_to, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::Serialize;
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

// ---------------------------------------------------------------- valuation

/// Clearing in effect at the end of the day. Backdated clearings can overlap
/// earlier intervals, so prefer the last applicable clearing in posting order.
pub(crate) fn cleared_at<'a>(st: &'a State, item: &ItemRef, key: Date) -> Option<&'a (String, Date)> {
    st.cleared
        .get(item)
        .filter(|(_, on)| *on <= key)
        .or_else(|| st.clearing_history.get(item)?.iter().rev().find_map(|(prior, reopened)| (prior.1 <= key && key < *reopened).then_some(prior)))
}

/// Was the item posted and open at the end of `key` (V3, L1)?
pub fn open_at(st: &State, item: &ItemRef, key: Date) -> bool {
    let Some(d) = st.documents.get(&item.document) else { return false };
    d.date <= key && (st.open.contains(item) || st.cleared.contains_key(item)) && cleared_at(st, item, key).is_none()
}

/// The accounts for valuing `account` in `currency`: exact currency first, then any (V20).
pub fn fx_rule<'a>(cfg: &'a Config, acc: &str, currency: &str) -> Option<&'a FxAccountRule> {
    let of = |c: Option<&str>| cfg.fx_accounts.iter().find(|r| r.account == acc && r.currency.as_deref() == c);
    of(Some(currency)).or_else(|| of(None))
}

/// Accounts valued item by item: customers, vendors and open-item G/L accounts.
fn item_based(a: &Account) -> bool {
    matches!(a.kind, AccountKind::Customer | AccountKind::Vendor) || a.open_items
}

#[derive(Default)]
struct Pos {
    item: Option<ItemRef>,
    partner: Option<String>,
    group_key: String,
    foreign: Decimal,
    local: Decimal,
    group: Decimal,
    diff_l: Decimal,
    diff_g: Decimal,
    /// Profit centre and segment with their weights (GL-200); empty: none.
    parts: Vec<(crate::dims::Dims, Decimal)>,
    /// Hedged amount (signed, valued currency) and hedged rate (GL-201).
    hedge: Option<(Decimal, Decimal)>,
    /// A balance position of one characteristic (GL-200).
    balance_dims: Option<crate::dims::Dims>,
}

/// An item of the account in the currency, posted by the key date, open on it.
fn any_open_item(st: &State, r: &FxValuation) -> bool {
    let ac = (r.account.clone(), r.currency.clone());
    let from = (r.account.clone(), r.currency.clone(), r.key_date.add_days(1));
    let to = (r.account.clone(), r.currency.clone(), Date::new(i32::MAX, 12, 31));
    st.open_by_account
        .get(&ac)
        .into_iter()
        .flatten()
        .chain(st.cleared_on.range(from..=to).flat_map(|(_, s)| s.iter()))
        .any(|item| st.documents.get(&item.document).is_some_and(|d| d.date <= r.key_date) && open_at(st, item, r.key_date))
}

/// Valuation document for one account in one currency (V2-V5, V9-V25, V29).
pub(crate) fn fx_valuation(cfg: &Config, st: &State, r: &FxValuation) -> R<Draft> {
    let m = cfg.fx_methods.get(&r.method).ok_or_else(|| Rejection::UnknownFxMethod(r.method.clone()))?;
    let acc = account(cfg, &r.account)?;
    let rule = match fx_rule(cfg, &r.account, &r.currency) {
        Some(x) => x,
        // Nothing open on a customer or vendor account at the key date: nothing to value,
        // whether or not the account has valuation accounts (a run plans every customer and
        // vendor account it saw posted; G/L accounts only with valuation accounts).
        None if matches!(acc.kind, AccountKind::Customer | AccountKind::Vendor) && !any_open_item(st, r) => return Err(Rejection::NothingToValue),
        None => return Err(Rejection::NoFxAccounts { account: r.account.clone(), currency: r.currency.clone() }),
    };
    let by_item = item_based(acc);
    let split_dims = crate::fx_dims::splits(m);
    // GR/IR in foreign currency (GL-148, company setting): valued per order against an
    // adjustment account.
    let grir = cfg.gl.grir_fx_valuation && !by_item && rule.adjustment.is_some() && is_grir_account(cfg, &r.account);
    // Accounts managed in company currency only carry no foreign-currency value (GL-038).
    if acc.local_only {
        return Err(Rejection::NothingToValue);
    }
    if !by_item && acc.pl_type.is_some() {
        // Only balance-sheet accounts carry a value at the closing date (V9).
        return Err(Rejection::NothingToValue);
    }
    let key = r.key_date;
    let value_local = r.currency != cfg.local_currency;
    let value_group = match cfg.group_translation.source {
        GroupSource::Document => r.currency != cfg.group_currency,
        GroupSource::Local => value_local,
    };
    if !value_local && !value_group {
        return Err(Rejection::NothingToValue);
    }
    // A key date is valued once per method; repeat it after reversing the earlier run.
    let run_key = (r.method.clone(), r.account.clone(), r.currency.clone(), key);
    let active = st
        .fx_runs
        .get(&run_key)
        .filter(|n| !st.reversed.contains(*n))
        .or_else(|| st.fx_overlapping_runs.get(&run_key).and_then(|runs| runs.iter().rev().find(|n| !st.reversed.contains(*n))));
    if let Some(n) = active {
        return Err(Rejection::AlreadyValued(n.clone()));
    }

    // Positions: open items on the key date, or the account balance in the currency.
    let mut pos: Vec<Pos> = Vec::new();
    if by_item {
        // Open now, or cleared after the key date (index by clearing date).
        let ac = (r.account.clone(), r.currency.clone());
        let mut candidates: Vec<&ItemRef> = st.open_by_account.get(&ac).into_iter().flatten().collect();
        let from = (r.account.clone(), r.currency.clone(), key.add_days(1));
        let to = (r.account.clone(), r.currency.clone(), Date::new(i32::MAX, 12, 31));
        candidates.extend(st.cleared_on.range(from..=to).flat_map(|(_, s)| s.iter()));
        candidates.sort();
        candidates.dedup();
        for item in candidates {
            let Some(d) = st.documents.get(&item.document) else { continue };
            if d.date > key {
                continue;
            }
            // Down payments stay at their historical rate (non-monetary, APAR-032).
            for l in d.lines.iter().filter(|l| {
                l.no == item.line
                    && l.account == r.account
                    && l.open_item
                    && d.line_currency(l) == r.currency
                    && l.noted.is_none()
                    && !crate::items::is_down_payment(cfg, l)
            }) {
                let item = item.clone();
                if !open_at(st, &item, key) {
                    continue;
                }
                let group_key = match m.level {
                    FxLevel::Account => String::new(),
                    FxLevel::Invoice => {
                        let inv = l.invoice_ref.as_ref().unwrap_or(&item);
                        format!("{}/{}", inv.document, inv.line)
                    }
                };
                pos.push(Pos {
                    item: Some(item),
                    partner: l.partner.clone(),
                    group_key,
                    foreign: l.doc,
                    local: l.local,
                    group: l.group,
                    parts: if split_dims { crate::fx_dims::item_parts(l) } else { Vec::new() },
                    hedge: if value_local { crate::fx_dims::hedge_of(l, l.doc)? } else { None },
                    ..Pos::default()
                });
            }
        }
    } else if grir {
        pos.extend(grir_positions(st, r)?);
    } else if let Some(per) = split_dims.then(|| crate::fx_dims::balance_parts(st, &r.account, &r.currency, key)).flatten() {
        // The balance per profit centre and segment, each valued on its own (GL-200).
        for (k, f, lo, gr) in per {
            pos.push(Pos {
                group_key: String::new(),
                foreign: f,
                local: lo,
                group: gr,
                parts: vec![(k.clone(), Decimal::ONE)],
                balance_dims: Some(k),
                ..Pos::default()
            });
        }
    } else {
        let (mut f, mut lo, mut gr) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        if let Some(days) = st.daily.get(&(r.account.clone(), r.currency.clone())) {
            for (_, t) in days.range(..=key) {
                f += t.0;
                lo += t.1;
                gr += t.2;
            }
        }
        pos.push(Pos { item: None, partner: None, group_key: String::new(), foreign: f, local: lo, group: gr, ..Pos::default() });
    }
    // Valuations that stand on the items (posted without planned reversal, GL-146, GL-149):
    // every run counts them, and a non-reversing run takes them out for cleared items.
    let standing_map = if by_item { standing_valuations(st, r)? } else { BTreeMap::new() };
    let carried = by_item && standing_valuation(m);
    let resets = if carried { cleared_resets(st, r, &standing_map) } else { Vec::new() };
    if pos.iter().all(|p| p.foreign.is_zero() && p.local.is_zero() && p.group.is_zero()) && resets.is_empty() {
        return Err(Rejection::NothingToValue);
    }

    // Rate type by the side of the position that decides (V11): the account total at account
    // level, the invoice group at invoice level.
    let mut side: BTreeMap<String, Decimal> = BTreeMap::new();
    for p in &pos {
        *side.entry(p.group_key.clone()).or_default() += p.foreign;
    }
    let debit_rt = m.rate_type_debit.clone().unwrap_or_else(|| cfg.rate_type.clone());
    let credit_rt = m.rate_type_credit.clone().unwrap_or_else(|| debit_rt.clone());
    let rt_of = |k: &str| if side.get(k).copied().unwrap_or_default() < Decimal::ZERO { credit_rt.as_str() } else { debit_rt.as_str() };
    let (lc, gc) = (cfg.local_currency.as_str(), cfg.group_currency.as_str());
    // Rate factors are looked up once per run, not per item.
    let (dl, dg) = (decimals(cfg, lc)?, decimals(cfg, gc)?);
    let factors = |rt: &str| -> R<(Decimal, Decimal)> {
        let fl = if r.currency == lc { Decimal::ONE } else { factor(cfg, rt, &r.currency, lc, key)? };
        let fg = match cfg.group_translation.source {
            GroupSource::Document if r.currency == gc => Decimal::ONE,
            GroupSource::Document => factor(cfg, rt, &r.currency, gc, key)?,
            GroupSource::Local => factor(cfg, rt, lc, gc, key)?,
        };
        Ok((fl, fg))
    };
    let (fd, fc) = (factors(&debit_rt)?, factors(&credit_rt)?);
    let target = |rt: &str, foreign: Decimal| -> R<(Decimal, Decimal)> {
        let (fl, fg) = if rt == credit_rt && credit_rt != debit_rt { fc } else { fd };
        let tl = round_to(mul(foreign, fl)?, dl);
        let tg = match cfg.group_translation.source {
            GroupSource::Document => round_to(mul(foreign, fg)?, dg),
            GroupSource::Local => round_to(mul(tl, fg)?, dg),
        };
        Ok((tl, tg))
    };
    // Hedged part of an item at its hedged rate, the rest at the key-date rate (GL-201); group
    // currency from its own source.
    let fg_local = match cfg.group_translation.source {
        GroupSource::Local => Some(fd.1),
        GroupSource::Document => None,
    };
    let hedged_target = |rt: &str, foreign: Decimal, hedge: Option<(Decimal, Decimal)>| -> R<(Decimal, Decimal)> {
        let Some((hf, rate)) = hedge else { return target(rt, foreign) };
        let (rest_l, _) = target(rt, foreign - hf)?;
        let tl = rest_l + round_to(mul(hf, rate)?, dl);
        let tg = match fg_local {
            Some(fg) => round_to(mul(tl, fg)?, dg),
            None => target(rt, foreign)?.1,
        };
        Ok((tl, tg))
    };
    for p in &mut pos {
        let (tl, tg) = hedged_target(rt_of(&p.group_key), p.foreign, p.hedge)?;
        if value_local {
            p.diff_l = tl - p.local;
        }
        if value_group {
            p.diff_g = tg - p.group;
        }
    }
    // Account level: the item differences add up to the difference of the account total;
    // the rounding gap goes to the item with the largest difference (V17).
    if m.level == FxLevel::Account && pos.len() > 1 {
        let total_f: Decimal = pos.iter().map(|p| p.foreign).sum();
        let (mut tl, mut tg) = target(rt_of(""), total_f)?;
        if pos.iter().any(|p| p.hedge.is_some()) {
            // Hedged parts keep their hedged values; the rest is valued as one total.
            let hedged_f: Decimal = pos.iter().filter_map(|p| p.hedge.map(|h| h.0)).sum();
            let mut hedged_l = Decimal::ZERO;
            for (hf, rate) in pos.iter().filter_map(|p| p.hedge) {
                hedged_l += round_to(mul(hf, rate)?, dl);
            }
            tl = target(rt_of(""), total_f - hedged_f)?.0 + hedged_l;
            if let Some(fg) = fg_local {
                tg = round_to(mul(tl, fg)?, dg);
            }
        }
        let gap_l = tl - pos.iter().map(|p| p.local + p.diff_l).sum::<Decimal>();
        let gap_g = tg - pos.iter().map(|p| p.group + p.diff_g).sum::<Decimal>();
        if value_local && !gap_l.is_zero() {
            if let Some(p) = pos.iter_mut().max_by_key(|p| p.diff_l.abs()) {
                p.diff_l += gap_l;
            }
        }
        if value_group && !gap_g.is_zero() {
            if let Some(p) = pos.iter_mut().max_by_key(|p| p.diff_g.abs()) {
                p.diff_g += gap_g;
            }
        }
    }
    // Minimum difference (V13), in company currency and translated for the group currency.
    let min_l = m.min_difference;
    let min_g = translate_rt(cfg, &debit_rt, min_l, lc, gc, key)?;
    for p in &mut pos {
        if p.diff_l.abs() <= min_l {
            p.diff_l = Decimal::ZERO;
        }
        if p.diff_g.abs() <= min_g {
            p.diff_g = Decimal::ZERO;
        }
    }

    // Valuation principle per group (V14, V15). Strict lowest value keeps the loss of the
    // previous run when the new loss is smaller.
    let standing = |p: &Pos| p.item.as_ref().and_then(|i| standing_map.get(i)).copied().unwrap_or_default();
    let prior = match m.principle {
        FxPrinciple::StrictLowestValue if carried => standing_map.iter().map(|(i, v)| (format!("{}/{}", i.document, i.line), *v)).collect(),
        FxPrinciple::StrictLowestValue => previous_run(st, r),
        _ => BTreeMap::new(),
    };
    let mut groups: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for p in &pos {
        let e = groups.entry(p.group_key.clone()).or_default();
        e.0 += p.diff_l;
        e.1 += p.diff_g;
    }
    let item_key = |p: &Pos| match (&p.item, &p.balance_dims) {
        (Some(i), _) => format!("{}/{}", i.document, i.line),
        (None, Some(k)) => crate::fx_dims::dims_key(k),
        (None, None) => String::new(),
    };
    let prior_of = |p: &Pos, group: bool| prior.get(&item_key(p)).map(|v| if group { v.1 } else { v.0 }).unwrap_or_default();
    for (k, (sl, sg)) in &groups {
        for group in [false, true] {
            let s = if group { *sg } else { *sl };
            let ps: Decimal = pos.iter().filter(|p| &p.group_key == k).map(|p| prior_of(p, group)).sum();
            // None: keep the new differences; Some(true): the previous run's; Some(false): zero.
            let replace = match m.principle {
                FxPrinciple::Always => None,
                FxPrinciple::LowestValue if s < Decimal::ZERO => None,
                FxPrinciple::RevalueOnly if s > Decimal::ZERO => None,
                FxPrinciple::StrictLowestValue if s < Decimal::ZERO && s <= ps => None,
                FxPrinciple::StrictLowestValue if ps < Decimal::ZERO => Some(true),
                _ => Some(false),
            };
            let Some(use_prior) = replace else { continue };
            let values: Vec<Decimal> = pos.iter().map(|p| if use_prior { prior_of(p, group) } else { Decimal::ZERO }).collect();
            for (p, v) in pos.iter_mut().zip(values) {
                if &p.group_key != k {
                    continue;
                }
                if group {
                    p.diff_g = v;
                } else {
                    p.diff_l = v;
                }
            }
        }
    }
    for p in &mut pos {
        p.diff_l = round_to(p.diff_l, dl);
        p.diff_g = round_to(p.diff_g, dg);
        // Post only the change against the standing valuation (GL-146).
        let (sl, sg) = standing(p);
        p.diff_l = p.diff_l.checked_sub(sl).ok_or(Rejection::Overflow)?;
        p.diff_g = p.diff_g.checked_sub(sg).ok_or(Rejection::Overflow)?;
    }
    pos.extend(resets);
    if !split_dims {
        for p in &mut pos {
            p.parts.clear();
        }
    }
    if pos.iter().all(|p| p.diff_l.is_zero() && p.diff_g.is_zero()) && carried {
        return Err(Rejection::NothingToValue);
    }

    // Lines: adjustment (open items: the adjustment account, never the reconciliation
    // account; balances: the account itself) against unrealised gain or loss (V19-V24).
    let adjustment = if by_item || grir {
        rule.adjustment.clone().ok_or_else(|| Rejection::NoFxAccounts { account: r.account.clone(), currency: r.currency.clone() })?
    } else {
        r.account.clone()
    };
    account(cfg, &adjustment)?;
    account(cfg, &rule.gain)?;
    account(cfg, &rule.loss)?;
    let mut lines: Vec<Line> = Vec::new();
    // The line pairs of one position (or partner total) on one profit centre and segment:
    // adjustment and gain or loss both carry the characteristics (GL-200).
    let mut push = |p: Option<&Pos>, k: &crate::dims::Dims, dl: Decimal, dg: Decimal| {
        for (l, g) in [(dl, Decimal::ZERO), (Decimal::ZERO, dg)] {
            if l.is_zero() && g.is_zero() {
                continue;
            }
            let mut a = new_line(LineRole::FxValuation, adjustment.clone());
            a.local = l;
            a.group = g;
            if let Some(p) = p {
                a.partner = p.partner.clone();
                if let Some(i) = &p.item {
                    a.assignment = Some(format!("{}/{}", i.document, i.line));
                    a.text = Some(format!("Valuation of {}/{} at {key}", i.document, i.line));
                }
            }
            (a.profit_center, a.segment) = k.clone();
            let gain = l + g > Decimal::ZERO;
            let mut o = new_line(LineRole::FxValuation, if gain { rule.gain.clone() } else { rule.loss.clone() });
            o.local = -l;
            o.group = -g;
            o.assignment = a.assignment.clone();
            (o.profit_center, o.segment) = k.clone();
            lines.push(a);
            lines.push(o);
        }
    };
    // Each position's differences by characteristic, in proportion to its parts.
    let shares = |p: &Pos| -> R<Vec<(crate::dims::Dims, Decimal, Decimal)>> {
        let sl = crate::fx_dims::share_out(p.diff_l, &p.parts, dl)?;
        let sg = crate::fx_dims::share_out(p.diff_g, &p.parts, dg)?;
        let mut per: BTreeMap<crate::dims::Dims, (Decimal, Decimal)> = BTreeMap::new();
        for (k, v) in sl {
            per.entry(k).or_default().0 += v;
        }
        for (k, v) in sg {
            per.entry(k).or_default().1 += v;
        }
        Ok(per.into_iter().map(|(k, (l, g))| (k, l, g)).collect())
    };
    if m.per_item {
        for p in &pos {
            for (k, l, g) in shares(p)? {
                push(Some(p), &k, l, g);
            }
        }
    } else {
        // One line pair per partner (and profit centre and segment); the item detail stays in
        // the document's valuation records (hashed with it), so the audit trail is kept
        // without thousands of lines.
        let mut by_partner: BTreeMap<(Option<String>, crate::dims::Dims), (Decimal, Decimal)> = BTreeMap::new();
        for p in &pos {
            for (k, l, g) in shares(p)? {
                let e = by_partner.entry((p.partner.clone(), k)).or_default();
                e.0 += l;
                e.1 += g;
            }
        }
        for ((partner, k), (l, g)) in by_partner {
            let p = Pos { partner, diff_l: l, diff_g: g, ..Pos::default() };
            push(Some(&p), &k, l, g);
        }
    }
    if lines.is_empty() {
        return Err(Rejection::NothingToValue);
    }
    let fx_values = pos
        .iter()
        .map(|p| FxValue {
            item: p.item.clone(),
            account: r.account.clone(),
            partner: p.partner.clone(),
            currency: r.currency.clone(),
            method: r.method.clone(),
            key_date: key,
            foreign: p.foreign,
            booked_local: p.local,
            booked_group: p.group,
            diff_local: p.diff_l,
            diff_group: p.diff_g,
            profit_center: p.balance_dims.as_ref().and_then(|k| k.0.clone()),
            segment: p.balance_dims.as_ref().and_then(|k| k.1.clone()),
        })
        .collect();
    let date = r.posting_date.unwrap_or(key);
    let reverse = if by_item || grir { !standing_valuation(m) } else { m.reverse_balances && !m.delta };
    let reverse_on = if reverse {
        // A deferred posting can fall after the default reversal date. Same-day reversals are valid.
        let on = r.reversal_date.unwrap_or_else(|| key.add_days(1));
        fiscal(cfg, date)?;
        fiscal(cfg, on)?;
        if on < date {
            return Err(Rejection::ReversalBeforeOriginal { original: date });
        }
        Some(on)
    } else {
        None
    };
    Ok(Draft {
        doc_type: m.doc_type.clone(),
        date,
        currency: r.currency.clone(),
        text: format!("FX valuation {} {} at {key}", r.account, r.currency),
        lines,
        fx_values,
        reverse_on,
        ..Draft::default()
    })
}

/// Is `acc` a GR/IR clearing account (the account of any valuation category)?
fn is_grir_account(cfg: &Config, acc: &str) -> bool {
    cfg.account_determination.iter().any(|r| r.key == AutoKey::GrIr && r.account == acc)
}

/// Open GR/IR per purchase order on the key date in the valued currency, in the account's
/// sign (goods received, not invoiced: credit). Lines without an order form one position.
fn grir_positions(st: &State, r: &FxValuation) -> R<Vec<Pos>> {
    let mut per: BTreeMap<String, (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= r.key_date) {
        for l in d.lines.iter().filter(|l| l.account == r.account && d.line_currency(l) == r.currency) {
            let e = per.entry(l.po.clone().unwrap_or_default()).or_default();
            *e = (add(e.0, l.doc)?, add(e.1, l.local)?, add(e.2, l.group)?);
        }
    }
    Ok(per
        .into_iter()
        .filter(|(_, (f, l, g))| !(f.is_zero() && l.is_zero() && g.is_zero()))
        .map(|(po, (f, l, g))| Pos {
            item: None,
            partner: None,
            group_key: if po.is_empty() { String::from("no order") } else { format!("PO {po}") },
            foreign: f,
            local: l,
            group: g,
            ..Pos::default()
        })
        .collect())
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// Methods whose open-item valuations are not reversed, so a later run starts from the
/// valuation standing on the item (delta mode GL-146; no reversal GL-149).
fn standing_valuation(m: &FxMethod) -> bool {
    m.delta || m.reverse_items == Some(false)
}

/// Valuations standing on the items of the account and currency at the key date: those of
/// valuation documents posted without a planned reversal (any method), net of their own
/// reversals dated by the key date. A reversing run's own valuations never stand (they are
/// reversed the next day), so classic runs keep starting from the booked amounts.
fn standing_valuations(st: &State, r: &FxValuation) -> R<BTreeMap<ItemRef, (Decimal, Decimal)>> {
    let mut out: BTreeMap<ItemRef, (Decimal, Decimal)> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= r.key_date && !d.fx_values.is_empty()) {
        let original = match &d.reverses {
            Some(o) => st.documents.get(o),
            None => Some(d),
        };
        if original.is_none_or(|o| o.reverse_on.is_some()) {
            continue;
        }
        for v in d.fx_values.iter().filter(|v| v.account == r.account && v.currency == r.currency) {
            let Some(i) = &v.item else { continue };
            let e = out.entry(i.clone()).or_default();
            *e = (add(e.0, v.diff_local)?, add(e.1, v.diff_group)?);
        }
    }
    out.retain(|_, v| !(v.0.is_zero() && v.1.is_zero()));
    Ok(out)
}

/// Items cleared by the key date that still carry a standing valuation: a non-reversing run
/// takes it out again (reset of cleared items).
fn cleared_resets(st: &State, r: &FxValuation, standing: &BTreeMap<ItemRef, (Decimal, Decimal)>) -> Vec<Pos> {
    let mut out = Vec::new();
    for (item, (sl, sg)) in standing {
        let Some(d) = st.documents.get(&item.document) else { continue };
        if d.date > r.key_date || open_at(st, item, r.key_date) {
            continue;
        }
        let Some(l) = d.lines.iter().find(|l| l.no == item.line) else { continue };
        out.push(Pos {
            item: Some(item.clone()),
            partner: l.partner.clone(),
            group_key: String::new(),
            foreign: Decimal::ZERO,
            local: l.local,
            group: l.group,
            diff_l: -*sl,
            diff_g: -*sg,
            parts: crate::fx_dims::item_parts(l),
            ..Pos::default()
        });
    }
    out
}

/// Differences posted by the latest earlier run of the same method for the account and
/// currency, by item ("" for a balance).
fn previous_run(st: &State, r: &FxValuation) -> BTreeMap<String, (Decimal, Decimal)> {
    let lo = (r.method.clone(), r.account.clone(), r.currency.clone(), Date::new(i32::MIN, 1, 1));
    let hi = (r.method.clone(), r.account.clone(), r.currency.clone(), r.key_date);
    let best = st.fx_runs.range(lo..hi).next_back().and_then(|(_, n)| st.documents.get(n));
    let mut out = BTreeMap::new();
    if let Some(d) = best {
        for v in d.fx_values.iter().filter(|v| v.account == r.account && v.currency == r.currency) {
            let k = match &v.item {
                Some(i) => format!("{}/{}", i.document, i.line),
                None => crate::fx_dims::dims_key(&(v.profit_center.clone(), v.segment.clone())),
            };
            out.insert(k, (v.diff_local, v.diff_group));
        }
    }
    out
}

/// A valuation run over several accounts (V1, V2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FxRun {
    pub method: String,
    pub key_date: Date,
    pub posting_date: Option<Date>,
    pub reversal_date: Option<Date>,
    pub customers: bool,
    pub vendors: bool,
    /// Open-item G/L accounts that have valuation accounts (others, such as clearing
    /// accounts, are never valued: V7).
    pub gl_items: bool,
    /// Balances of G/L accounts that have valuation accounts.
    pub balances: bool,
}

/// One request per account and currency with something to value. Each is posted on its own,
/// so a missing account setting stops only that one (V22).
pub fn fx_plan(cfg: &Config, st: &State, run: &FxRun) -> Vec<Request> {
    let mut pairs: std::collections::BTreeSet<(String, String)> = Default::default();
    for d in st.documents.values().filter(|d| d.date <= run.key_date) {
        for l in &d.lines {
            let Some(a) = cfg.accounts.get(&l.account) else { continue };
            if a.local_only || l.noted.is_some() || crate::items::is_down_payment(cfg, l) {
                continue; // local-only accounts; down payments keep their historical rate (APAR-032)
            }
            let currency = d.line_currency(l);
            let wanted = match a.kind {
                AccountKind::Customer => run.customers,
                AccountKind::Vendor => run.vendors,
                AccountKind::Gl if a.open_items => run.gl_items && fx_rule(cfg, &l.account, currency).is_some(),
                AccountKind::Gl => run.balances && a.pl_type.is_none() && fx_rule(cfg, &l.account, currency).is_some(),
            };
            if wanted {
                pairs.insert((l.account.clone(), currency.to_string()));
            }
        }
    }
    pairs
        .into_iter()
        .map(|(account, currency)| {
            Request::FxValuation(FxValuation {
                method: run.method.clone(),
                key_date: run.key_date,
                posting_date: run.posting_date,
                reversal_date: run.reversal_date,
                account,
                currency,
            })
        })
        .collect()
}

/// Reversals due on or before `upto` for documents that carry a reversal date (V25, G10),
/// ledger-group documents included (issue 206).
pub fn due_reversals(st: &State, upto: Date, reason: &str) -> Vec<Request> {
    crate::dims::ledgers::due_for_reversal(st, upto)
        .into_iter()
        .map(|(d, on)| Request::Reversal(Reversal { date: on, document: d.number.clone(), reason: reason.to_string() }))
        .collect()
}

/// Valuation difference recorded for an item up to a date (L12 valuated amount).
pub fn valuation_of(st: &State, item: &ItemRef, upto: Date) -> (Decimal, Decimal) {
    let mut out = (Decimal::ZERO, Decimal::ZERO);
    for (on, l, g) in st.fx_items.get(item).map_or(&[][..], Vec::as_slice) {
        if *on <= upto {
            out.0 += *l;
            out.1 += *g;
        }
    }
    out
}

// ---------------------------------------------------------------- carry forward

/// One opening balance of a year (C2, C9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpeningLine {
    pub account: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    pub currency: String,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    pub year: i32,
    pub lines: Vec<OpeningLine>,
    /// SHA-256 of the opening lines: a snapshot auditors can compare with later (Q6).
    pub hash: String,
    pub warnings: Vec<String>,
}

/// Account, partner, currency.
type OpeningKey = (String, Option<String>, String);

/// First day of a fiscal year.
pub fn year_start(cfg: &Config, year: i32) -> Date {
    if let Some(start) = crate::gl::fiscal::year_start(cfg, year) {
        return start;
    }
    Date::new(year, cfg.fiscal_year_start_month, 1)
}

/// Settings problems that stop a carry forward (C4).
pub fn carry_forward_problems(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    let mut types: std::collections::BTreeSet<&str> = Default::default();
    for (no, a) in &cfg.accounts {
        if let Some(t) = &a.pl_type {
            types.insert(t.as_str());
            if !matches!(a.kind, AccountKind::Gl) {
                out.push(format!("account {no}: a customer or vendor account cannot be a P&L account"));
            }
        }
    }
    for t in types {
        let Some(re) = cfg.retained_earnings.get(t) else {
            out.push(format!("P&L account type {t} has no retained earnings account"));
            continue;
        };
        match cfg.accounts.get(re) {
            None => out.push(format!("retained earnings account {re} (type {t}) does not exist")),
            Some(a) => {
                if a.pl_type.is_some() {
                    out.push(format!("retained earnings account {re} is a P&L account"));
                }
                if !matches!(a.kind, AccountKind::Gl) {
                    out.push(format!("retained earnings account {re} is not a G/L account"));
                }
                if a.currency.as_deref().is_some_and(|c| c != cfg.local_currency) {
                    out.push(format!("retained earnings account {re} is not kept in company currency"));
                }
                if a.open_items {
                    out.push(format!("retained earnings account {re} is managed by open items"));
                }
            }
        }
    }
    out
}

/// Opening balances of `year`, derived from every document dated before it (C1-C12, C18).
/// Balance-sheet accounts open with their balance per partner and currency; P&L accounts,
/// and the retained earnings accounts themselves, go to retained earnings in company currency
/// only. Nothing is posted: a later posting into the old year changes the result by itself.
pub fn carry_forward(cfg: &Config, st: &State, year: i32, today: Option<Date>) -> Result<Opening, Vec<String>> {
    let problems = carry_forward_problems(cfg);
    if !problems.is_empty() {
        return Err(problems);
    }
    let start = year_start(cfg, year);
    let re_accounts: std::collections::BTreeSet<&String> = cfg.retained_earnings.values().collect();
    let mut acc: BTreeMap<OpeningKey, (Decimal, Decimal, Decimal)> = BTreeMap::new();
    let mut problems = Vec::new();
    for d in st.documents.values().filter(|d| d.date < start) {
        for l in &d.lines {
            let Some(a) = cfg.accounts.get(&l.account) else {
                problems.push(format!("account {} has postings but no master data", l.account));
                continue;
            };
            let to_re = a.pl_type.as_ref().and_then(|t| cfg.retained_earnings.get(t)).or_else(|| re_accounts.get(&l.account).copied());
            let (key, doc) = match to_re {
                Some(re) => ((re.clone(), None, cfg.local_currency.clone()), l.local),
                None => ((l.account.clone(), l.partner.clone(), d.line_currency(l).to_string()), l.doc),
            };
            let e = acc.entry(key).or_default();
            e.0 += doc;
            e.1 += l.local;
            e.2 += l.group;
        }
    }
    if !problems.is_empty() {
        problems.sort();
        problems.dedup();
        return Err(problems);
    }
    let lines: Vec<OpeningLine> = acc
        .into_iter()
        .filter(|(_, (d, l, g))| !(d.is_zero() && l.is_zero() && g.is_zero()))
        .map(|((account, partner, currency), (doc, local, group))| OpeningLine { account, partner, currency, doc, local, group })
        .collect();
    let mut warnings = Vec::new();
    if let Some(t) = today {
        if let Ok((this_year, _)) = fiscal(cfg, t) {
            if year > this_year {
                warnings.push(format!("C15: carrying forward into {year}, after the current fiscal year {this_year}"));
            }
        }
    }
    let hash = {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let bytes = serde_json::to_vec(&lines).unwrap_or_default();
        let mut s = String::with_capacity(64);
        for b in Sha256::digest(bytes) {
            let _ = write!(s, "{b:02x}");
        }
        s
    };
    Ok(Opening { year, lines, hash, warnings })
}

/// One row of a trial balance: opening, movements of the year up to a date, closing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrialRow {
    pub account: String,
    pub opening: Decimal,
    pub debit: Decimal,
    pub credit: Decimal,
    pub closing: Decimal,
}

/// Trial balance in company currency for `year` up to `to`.
pub fn trial_balance(cfg: &Config, st: &State, year: i32, to: Date) -> Result<Vec<TrialRow>, Vec<String>> {
    let open = carry_forward(cfg, st, year, None)?;
    let start = year_start(cfg, year);
    let mut rows: BTreeMap<String, TrialRow> = BTreeMap::new();
    fn row<'a>(rows: &'a mut BTreeMap<String, TrialRow>, a: &str) -> &'a mut TrialRow {
        let z = Decimal::ZERO;
        rows.entry(a.to_string()).or_insert_with(|| TrialRow { account: a.to_string(), opening: z, debit: z, credit: z, closing: z })
    }
    for l in &open.lines {
        row(&mut rows, &l.account).opening += l.local;
    }
    for d in st.documents.values().filter(|d| d.date >= start && d.date <= to) {
        for l in &d.lines {
            // Same sides as the account turnover: a negative posting reduces its own side.
            let mut t = crate::state::Turnover::default();
            t.add(l);
            let r = row(&mut rows, &l.account);
            r.debit += t.debit;
            r.credit += t.credit;
        }
    }
    let mut out: Vec<TrialRow> = rows.into_values().collect();
    for r in &mut out {
        r.closing = r.opening + r.debit - r.credit;
    }
    Ok(out)
}
