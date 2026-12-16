//! Foreign-currency valuation by profit centre and segment, and at a hedged rate per item
//! (the general-ledger spec GL-200, GL-201).
//!
//! Profit centre and segment: the valuation of an open item is posted on the item's profit
//! centre and segment, the adjustment line and the gain or loss line alike; an item split over
//! several profit centres (balance splitting) is valued part by part in proportion to its
//! parts. A balance-valued account is valued per profit centre and segment of its balance. The
//! reversal at the start of the next period mirrors the lines and keeps their characteristics.
//! This is standard practice's default; a method can turn it off (`FxMethod.split_by_dims`
//! = false: one line pair without characteristics, the earlier behaviour).
//!
//! Hedged rate: an item can carry a hedged (fixed) exchange rate (`ItemExtra.hedged_rate`). Its
//! hedged amount (all of it when no amount is given) is valued at that rate instead of the
//! key-date rate; the rest of the item at the key-date rate. The hedged rate is a rate into
//! company currency; group currency follows its own source (from the document currency at the
//! key-date rate, or translated from the company-currency value).

use crate::dims::{gl_view, Dims};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Hedged (fixed) exchange rate of an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HedgedRate {
    /// Company-currency units per unit of the item's currency.
    pub rate: Decimal,
    /// Hedged amount in the item's currency (unsigned); none: the whole item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
}

/// Does a valuation method split by profit centre and segment? Default yes (standard practice).
pub(crate) fn splits(m: &FxMethod) -> bool {
    m.split_by_dims != Some(false)
}

/// Weights of an item line by characteristic (its parts, or the line itself), in the item's
/// currency. Empty when the line carries no characteristic.
pub(crate) fn item_parts(l: &Line) -> Vec<(Dims, Decimal)> {
    let parts: Vec<(Dims, Decimal)> = gl_view(l).into_iter().map(|p| (p.dims(), p.doc)).collect();
    if parts.iter().all(|(k, _)| k.0.is_none() && k.1.is_none()) {
        return Vec::new();
    }
    parts
}

/// Hedged part of an item: (hedged amount in the item's currency with the item's sign, rate).
pub(crate) fn hedge_of(l: &Line, foreign: Decimal) -> R<Option<(Decimal, Decimal)>> {
    let Some(h) = l.ext.as_ref().and_then(|e| e.hedged_rate.as_ref()) else { return Ok(None) };
    if h.rate <= Decimal::ZERO {
        return Err(Rejection::NotPositive("hedged rate"));
    }
    let amount = match h.amount {
        Some(a) if a < Decimal::ZERO => return Err(Rejection::NotPositive("hedged amount")),
        Some(a) => a.min(foreign.abs()),
        None => foreign.abs(),
    };
    let signed = if foreign < Decimal::ZERO { -amount } else { amount };
    Ok(Some((signed, h.rate)))
}

/// Balance of an account in one currency on the key date per profit centre and segment:
/// (characteristics, foreign, company, group). None when the balance carries no
/// characteristic (the caller keeps its single position).
pub(crate) fn balance_parts(st: &State, account: &str, currency: &str, key: Date) -> Option<Vec<(Dims, Decimal, Decimal, Decimal)>> {
    let mut per: BTreeMap<Dims, (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= key) {
        for l in d.lines.iter().filter(|l| l.account == account && d.line_currency(l) == currency) {
            for p in gl_view(l) {
                let e = per.entry(p.dims()).or_default();
                (e.0, e.1, e.2) = (e.0 + p.doc, e.1 + p.local, e.2 + p.group);
            }
        }
    }
    per.retain(|_, v| !(v.0.is_zero() && v.1.is_zero() && v.2.is_zero()));
    if per.keys().all(|k| k.0.is_none() && k.1.is_none()) {
        return None;
    }
    Some(per.into_iter().map(|(k, (f, l, g))| (k, f, l, g)).collect())
}

/// Key of a balance position by characteristic in the run records ("" without one).
pub(crate) fn dims_key(k: &Dims) -> String {
    match k {
        (None, None) => String::new(),
        (p, s) => format!("dims:{}/{}", p.as_deref().unwrap_or(""), s.as_deref().unwrap_or("")),
    }
}

/// A difference shared over the parts of a position by their weights (the largest part takes
/// the rounding remainder). No parts: one share without characteristics.
pub(crate) fn share_out(diff: Decimal, parts: &[(Dims, Decimal)], dp: u32) -> R<Vec<(Dims, Decimal)>> {
    if parts.is_empty() || diff.is_zero() {
        return Ok(vec![((None, None), diff)]);
    }
    if let [(k, _)] = parts {
        return Ok(vec![(k.clone(), diff)]);
    }
    let w: Vec<Decimal> = parts.iter().map(|(_, w)| *w).collect();
    if w.iter().copied().sum::<Decimal>().is_zero() {
        return Ok(vec![((None, None), diff)]);
    }
    let shares = crate::dims::split::spread(diff, &w, dp)?;
    Ok(parts.iter().map(|(k, _)| k.clone()).zip(shares).collect())
}
