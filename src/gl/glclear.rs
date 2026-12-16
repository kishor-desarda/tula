//! G/L open items: tolerance profiles per G/L account (GL-135), realised exchange accounts per
//! account (GL-191, GL-098), clearing of items of any currency in company currency and of
//! accounts managed in company currency only (GL-137, GL-038), automatic clearing by up to
//! five line fields (GL-139), and reset of a clearing (GL-070, GL-071).
//!
//! `reset_clearing` is the one function for resetting clearings of any account type
//! (G/L, customer, vendor): payables/receivables reach it through
//! `Request::Gl(GlRequest::ResetClearing(..))`.

use super::model::*;
use crate::engine::{account, decimals, determine_side, div, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

/// The G/L tolerance profile of an open-item G/L account, if it has one; it must exist.
pub(crate) fn gl_tolerance<'a>(cfg: &'a Config, acc: &Account) -> R<Option<&'a ToleranceGroup>> {
    if acc.kind != AccountKind::Gl {
        return Ok(None);
    }
    match &acc.tolerance_group {
        None => Ok(None),
        Some(g) => cfg.gl.gl_tolerances.get(g).map(Some).ok_or_else(|| Rejection::NoToleranceGroup(format!("G/L group '{g}'"))),
    }
}

/// Realised exchange account for a cleared account and currency: the translation-difference
/// account for a group-only remainder when configured, else the account's own realised
/// accounts; None = the company-wide automatic key.
pub(crate) fn realised_account(cfg: &Config, account: &str, currency: &str, credit: bool, group_only: bool) -> Option<String> {
    if group_only {
        if let Some(t) = &cfg.gl.translation_difference {
            return Some(if credit { t.gain.clone() } else { t.loss.clone() });
        }
    }
    let of = |c: Option<&str>| cfg.gl.realised_fx_accounts.iter().find(|r| r.account == account && r.currency.as_deref() == c);
    of(Some(currency)).or_else(|| of(None)).map(|r| if credit { r.gain.clone() } else { r.loss.clone() })
}

fn min_opt(a: Option<Decimal>, b: Option<Decimal>) -> Option<Decimal> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

/// Clear open items of a G/L account in company currency. Items may be in any currency; one
/// clearing line per currency settles them at their booked amounts. Their value today is the
/// booked company-currency amount for accounts managed in company currency (or when the
/// company posts no exchange difference on local clearing), else the items translated at
/// the clearing date - the gap to the booked amount is a realised exchange difference. The
/// gap between value and bank amount is a payment difference within the G/L tolerance.
pub(crate) fn gl_clear(cfg: &Config, st: &State, r: &GlClear) -> R<Draft> {
    let acc = account(cfg, &r.account)?;
    if acc.kind != AccountKind::Gl || !acc.open_items {
        return Err(Rejection::NotOpenItemAccount(r.account.clone()));
    }
    if r.items.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    let reason = match &r.reason {
        Some(c) => Some(cfg.difference_reasons.get(c).ok_or_else(|| Rejection::UnknownReason(c.clone()))?),
        None => None,
    };
    let lc = cfg.local_currency.as_str();
    let dl = decimals(cfg, lc)?;
    let rt = rt_for(cfg, &r.doc_type);
    let (ug, pg) = crate::clearing::tolerance_groups(cfg, None, r.user_group.as_deref())?;
    let pg = gl_tolerance(cfg, acc)?.unwrap_or(pg);
    let mut seen = BTreeSet::new();
    let mut per_cur: BTreeMap<String, (Decimal, Decimal, Decimal)> = BTreeMap::new();
    let mut last_date = r.date;
    let (mut dr, mut cr) = (Decimal::ZERO, Decimal::ZERO);
    for it in &r.items {
        if !seen.insert(it.clone()) {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "listed twice" });
        }
        if !st.open.contains(it) {
            return Err(match st.cleared.get(it) {
                Some((by, _)) => Rejection::ItemCleared { item: it.clone(), by: by.clone() },
                None => Rejection::ItemNotOpen(it.clone()),
            });
        }
        let (d, l) = crate::terms::item_line(st, it)?;
        if l.account != r.account {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other account" });
        }
        let e = per_cur.entry(d.line_currency(l).to_string()).or_default();
        e.0 += l.doc;
        e.1 += l.local;
        e.2 += l.group;
        last_date = last_date.max(d.date);
        if l.local > Decimal::ZERO {
            dr += l.local;
        } else {
            cr -= l.local;
        }
    }
    let booked: Decimal = per_cur.values().map(|v| v.1).sum();
    let at_booked = acc.local_only || cfg.gl.no_exchange_difference_local_clearing;
    let mut value = Decimal::ZERO;
    for (c, v) in &per_cur {
        value += if at_booked || c == lc { v.1 } else { translate_rt(cfg, rt, v.0, c, lc, r.date)? };
    }
    let mut lines = Vec::new();
    let mut own = Vec::new();
    for (c, v) in &per_cur {
        if v.0.is_zero() && v.1.is_zero() && v.2.is_zero() {
            continue;
        }
        let mut l = new_line(LineRole::Clearing, r.account.clone());
        if c != lc {
            l.currency = Some(c.clone());
        }
        (l.doc, l.local, l.group) = (-v.0, -v.1, -v.2);
        own.push(lines.len());
        lines.push(l);
    }
    let local_line = |role: LineRole, acct: String, amount: Decimal| -> R<Line> {
        let mut l = new_line(role, acct);
        (l.doc, l.local) = (amount, amount);
        l.group = to_group(cfg, rt, amount, amount, lc, r.date)?;
        Ok(l)
    };
    let mut paid = Decimal::ZERO;
    if let Some((bank, amount)) = &r.bank {
        if *amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("payment amount"));
        }
        crate::engine::check_scale(cfg, lc, *amount)?;
        // Debit items (we are owed) bring money in.
        paid = if booked >= Decimal::ZERO { *amount } else { -*amount };
        let mut b = local_line(LineRole::Payment, bank.clone(), paid)?;
        b.text = Some(r.text.clone()).filter(|t| !t.is_empty());
        lines.push(b);
    }
    // Realised exchange difference: value today against booked (credit = gain on debit items).
    let fx = -(value - booked);
    // Payment difference: value against money; debit = loss.
    let diff = value - paid;
    if !diff.is_zero() {
        let loss = diff > Decimal::ZERO;
        let (abs, pct) = if loss {
            (min_opt(ug.loss_abs, pg.loss_abs), min_opt(ug.loss_pct, pg.loss_pct))
        } else {
            (min_opt(ug.gain_abs, pg.gain_abs), min_opt(ug.gain_pct, pg.gain_pct))
        };
        if let Some(a) = abs {
            if diff.abs() > a {
                return Err(Rejection::OutsideTolerance { difference: diff, limit: a });
            }
        }
        let base = dr.max(cr);
        if let Some(p) = pct {
            if !base.is_zero() && div(mul(diff.abs(), Decimal::ONE_HUNDRED)?, base)? > p {
                return Err(Rejection::OutsideTolerance { difference: diff, limit: p });
            }
        }
        let acct = match reason.and_then(|x| x.account.clone()) {
            Some(a) => a,
            None => determine_side(cfg, AutoKey::PaymentDifference, None, !loss)?,
        };
        let mut l = local_line(LineRole::PaymentDifference, acct, diff)?;
        l.reason = r.reason.clone();
        l.text = reason.map(|x| x.text.clone());
        lines.push(l);
    }
    let fx_cur = per_cur.keys().find(|c| c.as_str() != lc).cloned().unwrap_or_else(|| lc.to_string());
    let fx_account = |credit: bool, group_only: bool| -> R<String> {
        match realised_account(cfg, &r.account, &fx_cur, credit, group_only) {
            Some(a) => Ok(a),
            None => determine_side(cfg, AutoKey::RealisedExchange, None, credit),
        }
    };
    if !fx.is_zero() {
        let l = local_line(LineRole::ExchangeRealised, fx_account(fx < Decimal::ZERO, false)?, round_to(fx, dl))?;
        lines.push(l);
    }
    // What is left in group currency belongs to the exchange line (the group value of the
    // items settled is their booked group value); without one, or with translation-difference
    // accounts, it is a group-only line.
    let rem: Decimal = -lines.iter().map(|l| l.group).sum::<Decimal>();
    if !rem.is_zero() {
        let fits = cfg.gl.translation_difference.is_none();
        let at = lines.iter().rposition(|l| l.role == LineRole::ExchangeRealised && fits);
        if let Some(l) = at.and_then(|i| lines.get_mut(i)) {
            l.group += rem;
        } else {
            let mut l = new_line(LineRole::ExchangeRealised, fx_account(rem < Decimal::ZERO, true)?);
            l.group = rem;
            lines.push(l);
        }
    }
    if let Some(max) = ug.max_per_document {
        let total: Decimal = lines.iter().map(|l| l.local).filter(|x| *x > Decimal::ZERO).sum();
        if total > max {
            return Err(Rejection::AmountAboveUserLimit { amount: total, max });
        }
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: lc.to_string(),
        text: if r.text.is_empty() { format!("Clearing {}", r.account) } else { r.text.clone() },
        lines,
        clears: r.items.clone(),
        clears_own: own,
        clearing_date: Some(last_date),
        payment: true,
        ..Draft::default()
    })
}

/// Reset a clearing. Reset only: every item the document cleared opens again and the
/// document stays (a payment's own partner line becomes an open item on account); refused
/// when the clearing posted values that belong to it (discount, payment or exchange
/// difference) - those need reset and reverse. With a reversal reason: reset and reverse in
/// one step (the reversal re-opens the items and mirrors every line, differences included).
pub(crate) fn reset_clearing(cfg: &Config, st: &State, r: &ResetClearing) -> R<Draft> {
    let d = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    if let Some(reason) = &r.reverse_reason {
        return crate::engine::reversal(cfg, st, &Reversal { date: r.date, document: r.document.clone(), reason: reason.clone() });
    }
    reset_only(cfg, st, d, r.date, None)
}

/// Lines that force a clearing to be reset and reversed together (GL-070, APAR-105): realised
/// exchange differences, withholding deducted at payment and a net-method discount clearing.
/// A gross cash discount and payment differences do not: they stay booked.
fn forces_reversal(l: &Line) -> bool {
    matches!(
        l.role,
        LineRole::ExchangeRealised | LineRole::ExchangeDifference | LineRole::Withholding | LineRole::DiscountClearing | LineRole::DiscountLost
    )
}

/// Reset only, for G/L, customer and vendor clearings alike (GL-070, APAR-104/105): nothing is
/// posted. The items the document cleared open again, the clearing document keeps all its lines
/// (a gross cash discount and payment differences stay booked) and its own open-item line (e.g.
/// the partner line of a payment) opens again at its full amount.
pub(crate) fn reset_only(cfg: &Config, st: &State, d: &Document, date: Date, text: Option<String>) -> R<Draft> {
    if d.reverses.is_some() {
        return Err(Rejection::GlInvalid(format!("{} is a reversal, not a clearing", d.number)));
    }
    if st.reversed.contains(&d.number) {
        return Err(Rejection::AlreadyReversed(d.number.clone()));
    }
    if d.clears.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    let still: Vec<ItemRef> = d.clears.iter().filter(|it| st.cleared.get(*it).is_some_and(|(by, _)| *by == d.number)).cloned().collect();
    if still.is_empty() {
        return Err(Rejection::GlInvalid(format!("the clearing of {} was already reset", d.number)));
    }
    if d.lines.iter().any(forces_reversal) {
        return Err(Rejection::GlInvalid(format!(
            "{} posted exchange differences, withholding at payment or a net-method discount; reset and reverse it",
            d.number
        )));
    }
    if date < d.date {
        return Err(Rejection::ReversalBeforeOriginal { original: d.date });
    }
    let text = text.unwrap_or_else(|| format!("Reset of clearing {}", d.number));
    let mut e = super::event_draft(cfg, date, text, GlEvent::ResetClearing { document: d.number.clone() });
    e.reopens = still;
    Ok(e)
}

/// Line fields automatic clearing can group by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MatchField {
    Assignment,
    Reference,
    Text,
    CostCenter,
    Partner,
    DocType,
}

/// Automatic clearing rule for a G/L account range: items with equal values in up to five
/// fields that net to zero clear together; `local_currency` matches on company-currency
/// amounts across currencies (GL-139).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoClearRule {
    pub from_account: String,
    pub to_account: String,
    pub fields: Vec<MatchField>,
    #[serde(default)]
    pub local_currency: bool,
}

/// Clearing requests for open G/L items up to a date, and the problems found (rules with
/// more than five fields).
pub fn auto_clear_plan(cfg: &Config, st: &State, rules: &[AutoClearRule], date: Date, doc_type: &str) -> (Vec<Request>, Vec<String>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for rule in rules {
        if rule.fields.len() > 5 {
            problems.push(format!("rule {}-{}: at most five fields", rule.from_account, rule.to_account));
            continue;
        }
        type Key = (String, Option<String>, Vec<Option<String>>);
        let mut groups: BTreeMap<Key, Vec<(ItemRef, Decimal, Decimal)>> = BTreeMap::new();
        for ((acc, cur), items) in &st.open_by_account {
            if acc.as_str() < rule.from_account.as_str() || acc.as_str() > rule.to_account.as_str() {
                continue;
            }
            if !cfg.accounts.get(acc).is_some_and(|a| a.kind == AccountKind::Gl && a.open_items) {
                continue;
            }
            for it in items {
                let Some(d) = st.documents.get(&it.document) else { continue };
                if d.date > date {
                    continue;
                }
                let Some(l) = super::changes::effective_line(st, &it.document, it.line) else { continue };
                let vals = rule
                    .fields
                    .iter()
                    .map(|f| match f {
                        MatchField::Assignment => l.assignment.clone(),
                        MatchField::Reference => d.reference.clone(),
                        MatchField::Text => l.text.clone(),
                        MatchField::CostCenter => l.cost_center.clone(),
                        MatchField::Partner => l.partner.clone(),
                        MatchField::DocType => Some(d.doc_type.clone()),
                    })
                    .collect();
                let c = if rule.local_currency { None } else { Some(cur.clone()) };
                groups.entry((acc.clone(), c, vals)).or_default().push((it.clone(), l.doc, l.local));
            }
        }
        for ((acc, cur, _), items) in groups {
            let (sd, sl) = items.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, x| (a.0 + x.1, a.1 + x.2));
            let both = items.iter().any(|x| x.2 > Decimal::ZERO) && items.iter().any(|x| x.2 < Decimal::ZERO);
            if items.len() < 2 || !both {
                continue;
            }
            let refs: Vec<ItemRef> = items.into_iter().map(|x| x.0).collect();
            match cur {
                Some(c) if sd.is_zero() => out.push(Request::Clearing(Clearing {
                    date,
                    doc_type: doc_type.to_string(),
                    currency: c,
                    account: acc,
                    partner: None,
                    items: refs,
                    bank: None,
                    mode: ClearingMode::Full,
                    user_group: None,
                    reason: None,
                    text: String::new(),
                    reference: None,
                    assignment: None,
                    discount_override: Vec::new(),
                    payment_run: false,
                })),
                None if sl.is_zero() => out.push(Request::Gl(GlRequest::Clear(GlClear {
                    date,
                    doc_type: doc_type.to_string(),
                    account: acc,
                    items: refs,
                    bank: None,
                    user_group: None,
                    reason: None,
                    text: String::new(),
                }))),
                _ => {}
            }
        }
    }
    (out, problems)
}
