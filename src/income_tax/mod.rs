//! The company's own income tax (the income-tax spec): current tax and deferred tax.
//!
//! Country-neutral: taxing authorities, their enacted rates by validity date and the accounts
//! are configuration (`Config.income_tax`); a company that does not configure it is not
//! affected, and every function here refuses.
//!
//! The module plans postings and reports; it keeps no state of its own. Each planning
//! function reads the configuration and the posted documents and returns a balanced
//! `Request::Journal` that the caller posts through `engine::post` like any other request, so
//! the documents remain the only record and `check::audit` covers them as ordinary journals.
//!
//! The documents carry the tax keys in the line assignment:
//! * current tax `CT:<authority>:<fiscal year>` (see [`current_key`]) on the provision,
//!   prepayment and charge lines of a year;
//! * deferred tax `DT:<authority>:<item>` (see [`deferred_key`]) on the deferred tax asset and
//!   liability lines and on their counter lines in profit or loss, other comprehensive income
//!   or equity.
//!
//! Parts: [`current`] (provision, true-up of a prior year, set-off of prepayments),
//! [`deferred`] (temporary differences, remeasurement on a rate change, recognition limit,
//! offset per authority) and [`report`] (effective tax rate reconciliation, read-only).

pub mod current;
pub mod deferred;
pub mod report;

use crate::engine::{decimals, round_to};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use current::{provision, set_off, true_up, CurrentTax, SetOff, TaxAmount};
pub use deferred::{deferred, AssetBases, Basis, Carrying, Channel, DeferredResult, DeferredRun, ItemResult, TempItem, LIMIT_ITEM, RATE_CHANGE_TEXT};
pub use report::{reconciliation, EtrLine, EtrReport, EtrRequest, Permanent};

pub(crate) type R<T> = Result<T, Rejection>;

/// Income tax settings of the company: the document type of its postings and the taxing
/// authorities (e.g. a national and a regional income tax), each with its rates and accounts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomeTaxConfig {
    /// Document type of the planned journals (must have a number range).
    pub doc_type: String,
    pub authorities: BTreeMap<String, Authority>,
}

/// One taxing authority: enacted rates by validity date, whether its deferred tax assets and
/// liabilities are offset, and its accounts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authority {
    #[serde(default)]
    pub name: String,
    /// Enacted (or substantively enacted) rates, each valid from its date until the next one.
    /// The rate of a measurement is the one valid at its date; a rate announced for a later
    /// year is entered from the date it is substantively enacted.
    pub rates: Vec<RateFrom>,
    /// The company has a legally enforceable right to set off current tax assets and
    /// liabilities of this authority: its deferred tax assets and liabilities are presented
    /// net, on one account. Otherwise each item is presented gross on its own side.
    #[serde(default = "yes")]
    pub offset: bool,
    pub accounts: IncomeTaxAccounts,
}

fn yes() -> bool {
    true
}

/// A tax rate in percent valid from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateFrom {
    pub from: Date,
    pub percent: Decimal,
}

/// Accounts of an authority. Every account must be open for manual journals.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomeTaxAccounts {
    /// Current tax expense of the year (profit or loss).
    pub current_expense: String,
    /// Current tax adjustments of prior years (true-up); default the current tax expense.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_years: Option<String>,
    /// Provision for current tax (liability).
    pub provision: String,
    /// Advance tax paid for the year (asset).
    pub advance: String,
    /// Tax withheld at source on the company's income by its customers and banks (asset).
    pub withheld: String,
    /// Refund due when prepayments of a year exceed its tax (asset); none = the excess stays
    /// on the prepayment accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund: Option<String>,
    /// Deferred tax expense or income (profit or loss).
    pub deferred_expense: String,
    /// Deferred tax from a change in the tax rate (profit or loss); default the deferred tax
    /// expense.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_change: Option<String>,
    /// Deferred tax on items of other comprehensive income.
    pub deferred_oci: String,
    /// Deferred tax on items recognised directly in equity.
    pub deferred_equity: String,
    /// Deferred tax asset.
    pub deferred_asset: String,
    /// Deferred tax liability.
    pub deferred_liability: String,
}

/// Assignment key of the current tax lines of an authority's fiscal year. Prepayments posted
/// by the caller (advance tax, opening balances) carry it to be attributed to that year.
pub fn current_key(authority: &str, fiscal_year: i32) -> String {
    format!("CT:{authority}:{fiscal_year}")
}

/// Assignment key of the deferred tax lines of an item of an authority.
pub fn deferred_key(authority: &str, item: &str) -> String {
    format!("DT:{authority}:{item}")
}

pub(crate) fn invalid(text: impl Into<String>) -> Rejection {
    Rejection::GlInvalid(format!("income tax: {}", text.into()))
}

/// The configuration and one authority, or a refusal when income tax is not configured.
pub(crate) fn authority<'a>(cfg: &'a Config, id: &str) -> R<(&'a IncomeTaxConfig, &'a Authority)> {
    let it = cfg.income_tax.as_ref().ok_or_else(|| invalid("not configured"))?;
    let a = it.authorities.get(id).ok_or_else(|| Rejection::UnknownId(id.to_string()))?;
    Ok((it, a))
}

/// The rate (percent) of an authority valid at a date.
pub fn rate_at(a: &Authority, date: Date) -> Option<Decimal> {
    a.rates.iter().filter(|r| r.from <= date).max_by_key(|r| r.from).map(|r| r.percent)
}

pub(crate) fn rate(a: &Authority, id: &str, date: Date) -> R<Decimal> {
    rate_at(a, date).ok_or_else(|| invalid(format!("authority {id} has no rate valid on {}-{:02}-{:02}", date.y, date.m, date.d)))
}

pub(crate) fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

pub(crate) fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

/// `amount` x `percent` / 100, rounded to the company currency.
pub(crate) fn pct(cfg: &Config, amount: Decimal, percent: Decimal) -> R<Decimal> {
    let dp = decimals(cfg, &cfg.local_currency)?;
    Ok(round_to(crate::engine::div(crate::engine::mul(amount, percent)?, Decimal::ONE_HUNDRED)?, dp))
}

/// Lines of posted documents of the main ledger dated on or before `date`.
pub(crate) fn lines_upto(st: &State, date: Date) -> impl Iterator<Item = (&Document, &Line)> {
    st.documents.values().filter(move |d| d.date <= date && crate::dims::in_leading(d)).flat_map(|d| d.lines.iter().map(move |l| (d, l)))
}

/// Balance (company currency, debit positive) of an account at a date.
pub(crate) fn balance_at(st: &State, account: &str, date: Date) -> R<Decimal> {
    let mut b = Decimal::ZERO;
    for (_, l) in lines_upto(st, date).filter(|(_, l)| l.account == account) {
        b = add(b, l.local)?;
    }
    Ok(b)
}

/// Journal line in company currency.
pub(crate) fn line(account: &str, amount: Decimal, key: &str, text: &str) -> JournalLine {
    JournalLine { account: account.to_string(), amount, assignment: Some(key.to_string()), text: Some(text.to_string()), ..JournalLine::default() }
}

/// A journal in company currency, or `NothingToPost` when no line has an amount.
pub(crate) fn journal(cfg: &Config, it: &IncomeTaxConfig, date: Date, text: &str, lines: Vec<JournalLine>) -> R<Request> {
    let lines: Vec<JournalLine> = lines.into_iter().filter(|l| !l.amount.is_zero()).collect();
    if lines.is_empty() {
        return Err(Rejection::NothingToPost);
    }
    Ok(Request::Journal(Journal {
        doc_type: it.doc_type.clone(),
        date,
        currency: cfg.local_currency.clone(),
        text: text.to_string(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }))
}

/// Refuse authority identifiers that would make the assignment keys ambiguous.
pub(crate) fn check_id(id: &str) -> R<()> {
    if id.is_empty() || id.contains(':') {
        return Err(invalid(format!("authority id {id:?} must be non-empty and contain no ':'")));
    }
    Ok(())
}
