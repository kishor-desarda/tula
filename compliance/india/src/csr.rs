//! Corporate social responsibility under s.135 of the Companies Act 2013 and the CSR Policy
//! Rules 2014 (the statutory spec STA-099).
//!
//! * The obligation of a financial year is 2 % of the average net profit of the three
//!   immediately preceding financial years (s.135(5)); none when that average is not positive
//!   ([`obligation`]).
//! * At the year end the amount not spent is recognised as a liability against CSR expense
//!   ([`year_end`]): the part for ongoing projects on the unspent-CSR liability, the rest on the
//!   liability to a fund of Schedule VII.
//! * The unspent amount of ongoing projects is transferred to the Unspent CSR Account, a
//!   separate bank account, within thirty days from the end of the year (s.135(6))
//!   ([`transfer_to_unspent_account`]); the rest is paid to a Schedule VII fund within six
//!   months from the end of the year (second proviso to s.135(5)) ([`transfer_to_fund`]).
//!   A transfer after its time limit is refused unless recorded expressly as late.
//! * Spending on the ongoing project later is paid from the Unspent CSR Account against the
//!   liability ([`spend_from_unspent_account`]); [`status`] shows whether the amount due was
//!   transferred in time.
//!
//! All postings are kernel journals; the module only builds them and checks the time limits.

use ledger_kernel::locale::{refuse, ConfigFragment};
use ledger_kernel::state::State;
use ledger_kernel::{Account, AccountKind, Config, Date, Journal, JournalLine, Rejection, Request};
use rust_decimal::Decimal;

/// Accounts of the CSR postings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsrAccounts {
    /// CSR expense (statement of profit and loss).
    pub expense: String,
    /// Liability for the unspent amount of ongoing projects.
    pub unspent_liability: String,
    /// Liability to pay the rest to a Schedule VII fund.
    pub fund_payable: String,
    /// The company's bank account the transfers are paid from.
    pub bank: String,
    /// The Unspent CSR Account (a separate bank account).
    pub unspent_bank: String,
}

/// Accounts for the CSR postings (general ledger accounts without open items).
pub fn configure(acc: &CsrAccounts) -> ConfigFragment {
    let mut f = ConfigFragment::default();
    for (no, name) in [
        (&acc.expense, "CSR expenditure"),
        (&acc.unspent_liability, "Unspent CSR (ongoing projects)"),
        (&acc.fund_payable, "CSR payable to Schedule VII fund"),
        (&acc.unspent_bank, "Unspent CSR Account (bank)"),
    ] {
        f.accounts.insert(no.clone(), Account::new(name, AccountKind::Gl, false));
    }
    f
}

/// 2 % of the average of three net profits (company currency, rounded to the paisa); zero
/// when the average is not positive.
pub fn obligation(profits: [Decimal; 3]) -> Decimal {
    let total = profits.iter().fold(Decimal::ZERO, |a, p| a.saturating_add(*p));
    let average = total / Decimal::from(3);
    if average <= Decimal::ZERO {
        Decimal::ZERO
    } else {
        (average * Decimal::from(2) / Decimal::ONE_HUNDRED).round_dp(2)
    }
}

/// Last day of the financial year starting `fy_start`.
pub fn year_end_date(fy_start: Date) -> Date {
    fy_start.add_months(12, None).add_days(-1)
}

/// Last day to transfer the unspent amount of ongoing projects to the Unspent CSR Account:
/// thirty days from the end of the year.
pub fn unspent_transfer_due(fy_start: Date) -> Date {
    year_end_date(fy_start).add_days(30)
}

/// Last day to pay the other unspent amount to a Schedule VII fund: six months from the end of
/// the year.
pub fn fund_transfer_due(fy_start: Date) -> Date {
    year_end_date(fy_start).add_months(6, None)
}

/// One year's CSR figures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsrYear {
    pub fy_start: Date,
    /// 2 % obligation ([`obligation`]).
    pub obligation: Decimal,
    /// Spent in the year (already in CSR expense).
    pub spent: Decimal,
    /// Of the amount not spent, the part committed to ongoing projects.
    pub ongoing: Decimal,
}

impl CsrYear {
    /// Amount not spent (never below zero; an excess spent is set off in later years).
    pub fn unspent(&self) -> Decimal {
        (self.obligation - self.spent).max(Decimal::ZERO)
    }
}

fn journal(doc_type: &str, date: Date, currency: &str, text: String, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: doc_type.to_string(),
        date,
        currency: currency.to_string(),
        text,
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

fn line(account: &str, amount: Decimal) -> JournalLine {
    JournalLine { account: account.to_string(), amount, ..Default::default() }
}

/// Year-end provision of the amount not spent, dated the last day of the year: Dr CSR expense,
/// Cr unspent-CSR liability (ongoing part) and Cr fund payable (rest). None when all was spent.
pub fn year_end(cfg: &Config, y: &CsrYear, acc: &CsrAccounts, doc_type: &str) -> Result<Option<Request>, Rejection> {
    if y.obligation < Decimal::ZERO || y.spent < Decimal::ZERO || y.ongoing < Decimal::ZERO {
        return Err(refuse(crate::ID, "CSR amounts cannot be negative"));
    }
    let unspent = y.unspent();
    if y.ongoing > unspent {
        return Err(refuse(crate::ID, format!("ongoing projects {} are more than the unspent {unspent}", y.ongoing)));
    }
    if unspent.is_zero() {
        return Ok(None);
    }
    let mut lines = vec![line(&acc.expense, unspent)];
    if !y.ongoing.is_zero() {
        lines.push(line(&acc.unspent_liability, -y.ongoing));
    }
    let rest = unspent - y.ongoing;
    if !rest.is_zero() {
        lines.push(line(&acc.fund_payable, -rest));
    }
    Ok(Some(journal(doc_type, year_end_date(y.fy_start), &cfg.local_currency, format!("CSR unspent {}", y.fy_start.y), lines)))
}

#[allow(clippy::too_many_arguments)]
fn transfer(
    cfg: &Config,
    debit: &str,
    credit: &str,
    date: Date,
    amount: Decimal,
    due: Date,
    late: bool,
    doc_type: &str,
    text: String,
) -> Result<Request, Rejection> {
    if amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("CSR transfer"));
    }
    if date > due && !late {
        return Err(refuse(crate::ID, format!("CSR transfer on {date:?} is after its time limit {due:?}; record it as late")));
    }
    Ok(journal(doc_type, date, &cfg.local_currency, text, vec![line(debit, amount), line(credit, -amount)]))
}

/// Transfer of the unspent amount of ongoing projects of the year starting `fy_start` to the
/// Unspent CSR Account: Dr unspent bank, Cr bank. Refused after thirty days from the year end
/// unless `late`.
pub fn transfer_to_unspent_account(
    cfg: &Config,
    acc: &CsrAccounts,
    fy_start: Date,
    date: Date,
    amount: Decimal,
    late: bool,
    doc_type: &str,
) -> Result<Request, Rejection> {
    let text = format!("Transfer to Unspent CSR Account {}", fy_start.y);
    transfer(cfg, &acc.unspent_bank, &acc.bank, date, amount, unspent_transfer_due(fy_start), late, doc_type, text)
}

/// Payment of the other unspent amount to a Schedule VII fund: Dr fund payable, Cr bank.
/// Refused after six months from the year end unless `late`.
pub fn transfer_to_fund(
    cfg: &Config,
    acc: &CsrAccounts,
    fy_start: Date,
    date: Date,
    amount: Decimal,
    late: bool,
    doc_type: &str,
) -> Result<Request, Rejection> {
    let text = format!("CSR unspent {} to Schedule VII fund", fy_start.y);
    transfer(cfg, &acc.fund_payable, &acc.bank, date, amount, fund_transfer_due(fy_start), late, doc_type, text)
}

/// Spending on an ongoing project from the Unspent CSR Account: Dr unspent-CSR liability,
/// Cr unspent bank.
pub fn spend_from_unspent_account(cfg: &Config, acc: &CsrAccounts, date: Date, amount: Decimal, doc_type: &str) -> Result<Request, Rejection> {
    if amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("CSR spending"));
    }
    Ok(journal(
        doc_type,
        date,
        &cfg.local_currency,
        "CSR spent from the Unspent CSR Account".to_string(),
        vec![line(&acc.unspent_liability, amount), line(&acc.unspent_bank, -amount)],
    ))
}

/// Whether the unspent amount of ongoing projects was moved in time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnspentStatus {
    pub due: Date,
    /// Amount required (the ongoing part of the year).
    pub required: Decimal,
    /// Transferred to the Unspent CSR Account after the year end up to the due date.
    pub in_time: Decimal,
    /// Transferred after the due date up to `as_of`.
    pub late: Decimal,
    /// Required and not yet transferred at `as_of`.
    pub outstanding: Decimal,
}

/// Transfers to the Unspent CSR Account for the year (debits on the unspent bank account
/// after the year end, from documents that are neither reversed nor reversals).
pub fn status(st: &State, acc: &CsrAccounts, y: &CsrYear, as_of: Date) -> UnspentStatus {
    let end = year_end_date(y.fy_start);
    let due = unspent_transfer_due(y.fy_start);
    let (mut in_time, mut late) = (Decimal::ZERO, Decimal::ZERO);
    for d in st.documents.values().filter(|d| d.date > end && d.date <= as_of && d.reverses.is_none() && !st.reversed.contains(&d.number)) {
        let x: Decimal = d.lines.iter().filter(|l| l.account == acc.unspent_bank && l.local > Decimal::ZERO).map(|l| l.local).sum();
        if d.date <= due {
            in_time += x;
        } else {
            late += x;
        }
    }
    UnspentStatus { due, required: y.ongoing, in_time, late, outstanding: (y.ongoing - in_time - late).max(Decimal::ZERO) }
}
