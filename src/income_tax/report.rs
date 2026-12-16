//! Effective tax rate reconciliation (the income-tax spec, ITX-020), read-only.
//!
//! Expected tax = accounting profit before tax x the authority's rate; reconciling items: the
//! tax effect of permanent differences given by the caller (amount x rate; positive raises
//! taxable profit, e.g. expenses not deductible), current tax adjustments of prior years,
//! remeasurement of deferred tax for a change in the rate, deferred tax assets not recognised
//! (movement of the recognition limit), and the remaining difference. Tax expense in profit or
//! loss is read from the fiscal year's documents by their tax keys.

use super::deferred::{LIMIT_ITEM, RATE_CHANGE_TEXT};
use super::*;

/// A permanent difference in profit terms (positive: adds to taxable profit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permanent {
    pub text: String,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EtrRequest {
    pub authority: String,
    pub fiscal_year: i32,
    /// Date whose rate is the applicable rate (normally the year end).
    pub date: Date,
    pub profit_before_tax: Decimal,
    #[serde(default)]
    pub permanent: Vec<Permanent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EtrLine {
    pub text: String,
    pub tax: Decimal,
}

/// Reconciliation of an authority's tax expense of a fiscal year (company currency, expense
/// positive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EtrReport {
    pub profit_before_tax: Decimal,
    pub rate: Decimal,
    pub expected: Decimal,
    /// Reconciling items from the expected tax to the tax expense; they add up exactly.
    pub lines: Vec<EtrLine>,
    /// Current tax of the year.
    pub current: Decimal,
    /// Current tax adjustments of prior years posted in the year.
    pub prior_years: Decimal,
    /// Deferred tax in profit or loss.
    pub deferred: Decimal,
    pub total: Decimal,
    /// Tax expense / profit before tax in percent, two decimals; none without a profit.
    pub effective_rate: Option<Decimal>,
}

pub const PRIOR_YEARS_TEXT: &str = "Current tax of prior years";
pub const RATE_TEXT: &str = "Change in tax rate";
pub const LIMIT_TEXT: &str = "Deferred tax assets not recognised";
pub const OTHER_TEXT: &str = "Other differences";

pub fn reconciliation(cfg: &Config, st: &State, r: &EtrRequest) -> R<EtrReport> {
    check_id(&r.authority)?;
    let (_, a) = authority(cfg, &r.authority)?;
    let x = &a.accounts;
    let rate = rate(a, &r.authority, r.date)?;
    let expected = pct(cfg, r.profit_before_tax, rate)?;
    let ct = format!("CT:{}:", r.authority);
    let dt = deferred_key(&r.authority, "");
    let this_year = r.fiscal_year.to_string();
    let current_accounts = [x.current_expense.as_str(), x.prior_years.as_deref().unwrap_or(&x.current_expense)];
    let deferred_accounts = [x.deferred_expense.as_str(), x.rate_change.as_deref().unwrap_or(&x.deferred_expense)];
    let (mut current, mut prior, mut deferred, mut rc, mut limit) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for d in st.documents.values().filter(|d| d.fiscal_year == r.fiscal_year && crate::dims::in_leading(d)) {
        for l in &d.lines {
            let Some(k) = l.assignment.as_deref() else { continue };
            if let Some(year) = k.strip_prefix(ct.as_str()) {
                if current_accounts.contains(&l.account.as_str()) {
                    if year == this_year {
                        current = add(current, l.local)?;
                    } else {
                        prior = add(prior, l.local)?;
                    }
                }
            } else if let Some(item) = k.strip_prefix(dt.as_str()) {
                if deferred_accounts.contains(&l.account.as_str()) {
                    deferred = add(deferred, l.local)?;
                    if l.text.as_deref() == Some(RATE_CHANGE_TEXT) {
                        rc = add(rc, l.local)?;
                    } else if item == LIMIT_ITEM {
                        limit = add(limit, l.local)?;
                    }
                }
            }
        }
    }
    let total = add(add(current, prior)?, deferred)?;
    let mut lines = Vec::new();
    let mut explained = expected;
    for p in &r.permanent {
        let tax = pct(cfg, p.amount, rate)?;
        explained = add(explained, tax)?;
        lines.push(EtrLine { text: p.text.clone(), tax });
    }
    for (text, tax) in [(PRIOR_YEARS_TEXT, prior), (RATE_TEXT, rc), (LIMIT_TEXT, limit)] {
        explained = add(explained, tax)?;
        lines.push(EtrLine { text: text.to_string(), tax });
    }
    lines.push(EtrLine { text: OTHER_TEXT.to_string(), tax: sub(total, explained)? });
    let effective_rate = if r.profit_before_tax.is_zero() {
        None
    } else {
        Some(round_to(crate::engine::div(crate::engine::mul(total, Decimal::ONE_HUNDRED)?, r.profit_before_tax)?, 2))
    };
    Ok(EtrReport { profit_before_tax: r.profit_before_tax, rate, expected, lines, current, prior_years: prior, deferred, total, effective_rate })
}
