//! Further company currencies (GL-090): beside the company and group currency a company may
//! keep up to two more currencies, such as a hard currency, an index currency or a global
//! company currency. Every line carries its amount in each of them. The amount is translated
//! from the company-currency amount or from the line's own currency at the posting date,
//! and each document balances in each of them through the rounding line. Reversals mirror
//! the original amounts exactly.

use crate::engine::{decimals, minor, round_to, translate_rt, Draft, MAX_AMOUNT};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// What a further currency is kept for (reporting only; translation is the same).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtraKind {
    /// A stable currency for a company in a high-inflation economy.
    #[default]
    Hard,
    /// An index currency for inflation-adjusted figures.
    Index,
    /// The currency of a global group view beside the group currency.
    Global,
}

/// What the amount is translated from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtraBasis {
    /// The line's company-currency amount.
    #[default]
    Company,
    /// The line's amount in its own (document) currency.
    Document,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraCurrency {
    #[serde(default)]
    pub kind: ExtraKind,
    pub currency: String,
    /// Rate type; none = the company rate type.
    #[serde(default)]
    pub rate_type: Option<String>,
    #[serde(default)]
    pub basis: ExtraBasis,
}

/// Fill and balance the further currencies of a draft's lines (called by the engine once the
/// company and group currencies balance). Lines that already carry them (a reversal's mirror)
/// keep them.
pub(crate) fn translate(cfg: &Config, d: &mut Draft) -> R<()> {
    let list = &cfg.gl.extra_currencies;
    if list.is_empty() {
        return Ok(());
    }
    if list.len() > 2 {
        return Err(Rejection::GlInvalid("at most two further company currencies".into()));
    }
    let mut dps = Vec::with_capacity(list.len());
    for x in list {
        dps.push(decimals(cfg, &x.currency)?);
    }
    for l in &mut d.lines {
        if l.extra.len() == list.len() {
            continue;
        }
        let mut extra = Vec::with_capacity(list.len());
        for x in list {
            let rt = x.rate_type.as_deref().unwrap_or(&cfg.rate_type);
            let amount = match x.basis {
                ExtraBasis::Company => translate_rt(cfg, rt, l.local, &cfg.local_currency, &x.currency, d.date)?,
                ExtraBasis::Document => {
                    let from = l.currency.as_deref().unwrap_or(&d.currency);
                    translate_rt(cfg, rt, l.doc, from, &x.currency, d.date)?
                }
            };
            if amount.abs() > MAX_AMOUNT {
                return Err(Rejection::Overflow);
            }
            extra.push(amount);
        }
        l.extra = extra;
    }
    let n = Decimal::from(d.lines.len());
    for (k, x) in list.iter().enumerate() {
        let dp = dps.get(k).copied().unwrap_or_default();
        let sum =
            d.lines.iter().try_fold(Decimal::ZERO, |s, l| s.checked_add(l.extra.get(k).copied().unwrap_or_default()).ok_or(Rejection::Overflow))?;
        if sum.is_zero() {
            continue;
        }
        // Translation rounding: at most one minor unit per line, else something is wrong.
        if sum.abs() > n * minor(dp) {
            return Err(Rejection::RoundingTooLarge { currency: x.currency.clone(), difference: sum });
        }
        let at = match d.lines.iter().position(|l| l.role == LineRole::Rounding) {
            Some(i) => i,
            None => {
                crate::engine::account(cfg, &cfg.rounding_account)?;
                let dd = decimals(cfg, &d.currency)?;
                let mut r = crate::engine::new_line(LineRole::Rounding, cfg.rounding_account.clone());
                r.doc = round_to(Decimal::ZERO, dd);
                r.local = round_to(Decimal::ZERO, decimals(cfg, &cfg.local_currency)?);
                r.group = round_to(Decimal::ZERO, decimals(cfg, &cfg.group_currency)?);
                r.extra = dps.iter().map(|dp| round_to(Decimal::ZERO, *dp)).collect();
                d.lines.push(r);
                d.lines.len() - 1
            }
        };
        if let Some(v) = d.lines.get_mut(at).and_then(|l| l.extra.get_mut(k)) {
            *v = round_to(*v - sum, dp);
        }
    }
    Ok(())
}

/// Every document balances in each further currency it carries.
pub fn audit(st: &State) -> Result<(), String> {
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let width = d.lines.iter().map(|l| l.extra.len()).max().unwrap_or(0);
        if width == 0 {
            continue;
        }
        if d.lines.iter().any(|l| l.extra.len() != width) {
            return Err(format!("document {n}: lines carry different further currencies"));
        }
        for k in 0..width {
            let sum: Decimal = d.lines.iter().filter_map(|l| l.extra.get(k)).sum();
            if !sum.is_zero() {
                return Err(format!("document {n}: further currency {} does not balance ({sum})", k + 1));
            }
        }
    }
    Ok(())
}

/// Balance of an account in the further currency at position `k` of `gl.extra_currencies`.
pub fn balance(st: &State, account: &str, k: usize) -> Decimal {
    st.order
        .iter()
        .filter_map(|n| st.documents.get(n))
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.account == account)
        .filter_map(|l| l.extra.get(k))
        .sum()
}
