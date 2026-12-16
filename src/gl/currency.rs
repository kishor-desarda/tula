//! Currency completeness: date basis of the group currency (GL-089), alternative rate types
//! (GL-096), spread rate types (GL-095), fixed rates and other configuration changes that
//! must be checked against the ledger (GL-093, GL-036), and translation of balances into the
//! group currency (GL-100).

use super::model::*;
use crate::engine::{account, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Date whose rate translates into the group currency.
pub fn group_date(cfg: &Config, posting: Date, document: Option<Date>, translation: Date) -> Date {
    match cfg.gl.group_date_basis {
        DateBasis::TranslationDate => translation,
        DateBasis::PostingDate => posting,
        DateBasis::DocumentDate => document.unwrap_or(posting),
    }
}

/// Alternative rate type for a pair (either direction) valid at `date`.
pub(crate) fn alternative_type<'a>(cfg: &'a Config, rt: &str, from: &str, to: &str, date: Date) -> Option<&'a str> {
    cfg.gl
        .alternative_rate_types
        .iter()
        .filter(|a| a.rate_type == rt && a.use_type != rt && a.valid_from <= date)
        .filter(|a| (a.from == from && a.to == to) || (a.from == to && a.to == from))
        .max_by_key(|a| a.valid_from)
        .map(|a| a.use_type.as_str())
}

fn has_rows(cfg: &Config, rt: &str, from: &str, to: &str) -> bool {
    cfg.rates.iter().any(|r| r.rate_type == rt && ((r.from == from && r.to == to) || (r.from == to && r.to == from)))
}

/// A spread rate type: the base type's quoted rate plus the spread, for pairs that have no
/// rows of their own. The spread applies in the direction the base rate is stored.
pub(crate) fn spread_factor(cfg: &Config, rt: &str, from: &str, to: &str, date: Date) -> R<Option<Decimal>> {
    let Some(sp) = cfg.gl.rate_spreads.get(rt) else { return Ok(None) };
    if sp.base_type == rt || from == to || has_rows(cfg, rt, from, to) {
        return Ok(None);
    }
    let direct = cfg.rates.iter().any(|r| r.rate_type == sp.base_type && r.from == from && r.to == to);
    let inverse = cfg.rates.iter().any(|r| r.rate_type == sp.base_type && r.from == to && r.to == from);
    if direct {
        return Ok(Some(crate::engine::factor(cfg, &sp.base_type, from, to, date)? + sp.spread));
    }
    if inverse {
        let f = crate::engine::factor(cfg, &sp.base_type, to, from, date)? + sp.spread;
        if f <= Decimal::ZERO {
            return Err(Rejection::Internal(format!("spread type {rt} gives no positive rate")));
        }
        return Ok(Some(crate::engine::div(Decimal::ONE, f)?));
    }
    Ok(None)
}

/// Problems with a configuration change against the ledger (to be checked before the new
/// configuration is used): open-item management or company-currency-only switched for an
/// account with postings that do not allow it (GL-036, GL-038), fixed rates changed after
/// use (GL-093).
pub fn config_change_problems(old: &Config, new: &Config, st: &State) -> Vec<String> {
    let mut out = Vec::new();
    for (no, a) in &new.accounts {
        let Some(o) = old.accounts.get(no) else { continue };
        let posted = st.turnover.contains_key(no);
        if o.open_items != a.open_items && posted {
            let b = st.balance(no);
            if o.open_items {
                if st.open_by_account.keys().any(|(acc, _)| acc == no) {
                    out.push(format!("account {no}: open items exist; clear them before switching open-item management off"));
                }
            } else if !b.local.is_zero()
                || !b.group.is_zero()
                || st.daily.iter().any(|((acc, _), days)| acc == no && !days.values().map(|t| t.0).sum::<Decimal>().is_zero())
            {
                out.push(format!("account {no}: balance not zero; open-item management can be switched on only at zero balance"));
            }
        }
        if o.local_only != a.local_only && st.open_by_account.keys().any(|(acc, _)| acc == no) {
            out.push(format!("account {no}: open items exist; company-currency-only management cannot change"));
        }
    }
    let last_posting = st.documents.values().map(|d| d.date).max();
    for rt in &new.gl.fixed_rate_types {
        let rows = |c: &Config| -> Vec<Rate> { c.rates.iter().filter(|r| &r.rate_type == rt).cloned().collect() };
        let (before, after) = (rows(old), rows(new));
        for r in &before {
            if !after.contains(r) && last_posting.is_some_and(|l| r.valid_from <= l) {
                out.push(format!("fixed rate {rt} {}->{} from {} changed after use", r.from, r.to, r.valid_from));
            }
        }
        for r in &after {
            if !before.contains(r) && last_posting.is_some_and(|l| r.valid_from <= l) {
                out.push(format!("fixed rate {rt} {}->{} from {} added for a period already posted", r.from, r.to, r.valid_from));
            }
        }
    }
    out
}

/// Rate class of an account for translation.
pub fn rate_class(cfg: &Config, no: &str) -> RateClass {
    let default = match cfg.accounts.get(no) {
        Some(a) if a.pl_type.is_some() => RateClass::Average,
        _ => RateClass::Closing,
    };
    cfg.gl.translation.as_ref().and_then(|t| t.classes.get(no).copied()).unwrap_or(default)
}

/// Translation of company-currency balances into the group currency at the key-date rate:
/// the group amount of each closing-rate G/L account (without open items) is brought to
/// balance x rate, against translation gain or loss; reversed on the reversal date (GL-100).
pub(crate) fn translation(cfg: &Config, st: &State, t: &Translation) -> R<Draft> {
    let s = cfg.gl.translation.as_ref().ok_or_else(|| Rejection::GlInvalid("no translation settings".into()))?;
    if !t.key_date.valid() {
        return Err(Rejection::BadDate(t.key_date));
    }
    account(cfg, &s.gain)?;
    account(cfg, &s.loss)?;
    let (lc, gc) = (cfg.local_currency.as_str(), cfg.group_currency.as_str());
    let grt = cfg.group_translation.rate_type.clone().unwrap_or_else(|| cfg.rate_type.clone());
    let candidates: Vec<String> = if t.accounts.is_empty() { cfg.accounts.keys().cloned().collect() } else { t.accounts.clone() };
    let mut lines = Vec::new();
    for no in candidates {
        let a = account(cfg, &no)?;
        if a.kind != AccountKind::Gl || a.open_items || rate_class(cfg, &no) != RateClass::Closing || no == s.gain || no == s.loss {
            continue;
        }
        let (mut local, mut group) = (Decimal::ZERO, Decimal::ZERO);
        for ((acc, _), days) in st.daily.range((no.clone(), String::new())..) {
            if *acc != no {
                break;
            }
            for (_, v) in days.range(..=t.key_date) {
                local += v.1;
                group += v.2;
            }
        }
        let target = translate_rt(cfg, &grt, local, lc, gc, t.key_date)?;
        let diff = target - group;
        if diff.is_zero() {
            continue;
        }
        let mut adj = crate::engine::new_line(LineRole::FxValuation, no.clone());
        adj.group = diff;
        adj.text = Some(format!("Translation at {}", t.key_date));
        let mut off = crate::engine::new_line(LineRole::FxValuation, if diff > Decimal::ZERO { s.gain.clone() } else { s.loss.clone() });
        off.group = -diff;
        off.assignment = Some(no.clone());
        lines.push(adj);
        lines.push(off);
    }
    if lines.is_empty() {
        return Err(Rejection::NothingToValue);
    }
    Ok(Draft {
        doc_type: s.doc_type.clone(),
        date: t.key_date,
        currency: lc.to_string(),
        text: format!("Group currency translation at {}", t.key_date),
        lines,
        reverse_on: Some(t.reversal_date.unwrap_or(t.key_date.add_days(1))),
        ..Draft::default()
    })
}

/// Translation under fixed euro conversion rates (GL-094): legacy currency to euro divides by
/// the fixed rate, euro to legacy multiplies, legacy to legacy goes through a euro amount
/// rounded to 3 decimals (no inverse rates, no direct cross rate). `None` when the pair is not
/// covered. The result is rounded to `dp` decimals.
pub fn fixed_euro(cfg: &Config, amount: Decimal, from: &str, to: &str, dp: u32) -> Result<Option<Decimal>, Rejection> {
    let rates = &cfg.gl.fixed_euro_rates;
    if rates.is_empty() || from == to {
        return Ok(None);
    }
    let rate = |c: &str| -> Option<Decimal> { rates.get(c).copied().filter(|r| *r > Decimal::ZERO) };
    let to_euro = |a: Decimal, r: Decimal| crate::engine::div(a, r);
    let out = match (from, to, rate(from), rate(to)) {
        (_, EURO, Some(rf), _) => to_euro(amount, rf)?,
        (EURO, _, _, Some(rt)) => crate::engine::mul(amount, rt)?,
        (_, _, Some(rf), Some(rt)) => crate::engine::mul(crate::engine::round_to(to_euro(amount, rf)?, 3), rt)?,
        _ => return Ok(None),
    };
    Ok(Some(crate::engine::round_to(out, dp)))
}

const EURO: &str = "EUR";
