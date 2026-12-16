//! Functional area on profit-and-loss lines (cost-of-sales P&L, GL-189).
//!
//! Active only when the company keeps a functional-area master (`DimSettings::functional_areas`).
//! Balance-sheet lines get no functional area. A typed value stands, unless the company asks
//! to derive always; then the derived value replaces it (a company rule may still set it
//! afterwards). Derivation order: the account's functional area, then the one of the cost
//! centre valid on the posting date.

use super::err;
use crate::model::*;

type R<T> = Result<T, Rejection>;

/// The company keeps functional areas.
pub fn active(cfg: &Config) -> bool {
    !cfg.dims.functional_areas.is_empty()
}

/// Functional area derived for a P&L line on `account` with cost centre `cost_center` on
/// `date`: account default first, then the cost centre's master data.
pub fn functional_area_of(cfg: &Config, account: &str, cost_center: Option<&str>, date: Date) -> R<Option<String>> {
    if let Some(fa) = cfg.dims.account_functional_areas.get(account) {
        return Ok(Some(fa.clone()));
    }
    match cost_center.filter(|c| !c.is_empty()) {
        Some(cc) if !cfg.dims.cost_centers.is_empty() => Ok(super::derive::cost_center_at(cfg, cc, date)?.functional_area.clone()),
        _ => Ok(None),
    }
}

fn is_pl(cfg: &Config, account: &str) -> bool {
    cfg.accounts.get(account).is_some_and(|a| a.pl_type.is_some())
}

/// Derive and check the functional area of every line. `first`: the pass before the company
/// rules (where "derive always" replaces a typed value).
pub(crate) fn derive_lines(cfg: &Config, date: Date, lines: &mut [Line], first: bool) -> R<()> {
    if !active(cfg) {
        return Ok(());
    }
    for l in lines {
        derive_line(cfg, date, l, first && cfg.dims.functional_area_always)?;
    }
    Ok(())
}

/// Derive and check the functional area of one line (the company keeps functional areas).
/// `replace`: a derived value replaces a typed one.
pub(crate) fn derive_line(cfg: &Config, date: Date, l: &mut Line, replace: bool) -> R<()> {
    if l.functional_area.as_deref().is_some_and(|s| s.trim().is_empty()) {
        l.functional_area = None;
    }
    let replace = l.functional_area.is_none() || replace;
    if replace && is_pl(cfg, &l.account) {
        if let Some(fa) = functional_area_of(cfg, &l.account, l.cost_center.as_deref(), date)? {
            l.functional_area = Some(fa);
        }
    }
    if let Some(fa) = &l.functional_area {
        if !cfg.dims.functional_areas.contains_key(fa) {
            return Err(err(format!("line {}: unknown functional area {fa}", l.no)));
        }
    }
    Ok(())
}
