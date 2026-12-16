//! Payment of the cash due from the tax settlement to the authority (the tax spec
//! TAX-124): the settlement leaves the cash to pay per head on the payable account
//! (`PAY-<head>`); this posting pays it from the bank together with the interest for late
//! payment and the late fee per head. Interest is simple interest on the tax paid for the days
//! after the due date at the rate given on the request (a country's rate is a compliance
//! pack's value, e.g. the India pack's 18 % a year; the kernel has no default and refuses a
//! late payment without a rate), late fee is an amount per day of delay per head with an
//! optional cap. Interest and fee go to the accounts determined by the
//! tax keys `INT-<head>` (else `INT`) and `FEE-<head>` (else `FEE`).

use crate::engine::{decimals, div, mul, new_line, round_to, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use crate::tax::{refuse, tax_account, TaxRefusal};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

/// Late fee of one head: amount per day of delay, at most `cap`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LateFee {
    pub per_day: Decimal,
    #[serde(default)]
    pub cap: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxPaymentToAuthority {
    pub date: Date,
    pub doc_type: String,
    /// Bank account paid from.
    pub bank: String,
    /// Due date of the payment; interest and fee run from the day after.
    pub due: Date,
    /// Tax paid per head (e.g. "CGST" -> 9,000).
    pub heads: BTreeMap<String, Decimal>,
    /// Interest rate in % a year; required when the payment is late (no default).
    #[serde(default)]
    pub interest_pct: Option<Decimal>,
    /// Late fee per head.
    #[serde(default)]
    pub late_fee: BTreeMap<String, LateFee>,
    /// Payment reference of the authority (challan identification number).
    #[serde(default)]
    pub reference: Option<String>,
}

fn line(cfg: &Config, role: LineRole, account: &str, local: Decimal, date: Date, text: String) -> R<Line> {
    let mut l = new_line(role, account.to_string());
    l.doc = local;
    l.local = local;
    l.group = translate_rt(cfg, &cfg.rate_type, local, &cfg.local_currency, &cfg.group_currency, date)?;
    l.text = Some(text);
    Ok(l)
}

fn account_of(cfg: &Config, prefix: &str, head: &str) -> R<String> {
    tax_account(cfg, &format!("{prefix}-{head}"), "", false).or_else(|_| tax_account(cfg, prefix, "", false))
}

/// Interest and late fee of one head for `days` of delay (company currency, rounded).
pub fn charges(cfg: &Config, r: &TaxPaymentToAuthority, head: &str, amount: Decimal) -> R<(Decimal, Decimal)> {
    let dp = decimals(cfg, &cfg.local_currency)?;
    let late = r.due.days_until(r.date).max(0);
    let days = Decimal::from(late);
    let pct = match r.interest_pct {
        Some(p) => p,
        None if late == 0 => Decimal::ZERO,
        None => return refuse(TaxRefusal::DataRequired("interest rate for a payment after the due date")),
    };
    let interest = round_to(div(mul(mul(amount, pct)?, days)?, Decimal::from(36500))?, dp);
    let fee = match r.late_fee.get(head) {
        Some(f) => {
            let x = mul(f.per_day, days)?;
            round_to(f.cap.map_or(x, |c| x.min(c)), dp)
        }
        None => Decimal::ZERO,
    };
    Ok((interest, fee))
}

pub(crate) fn post(cfg: &Config, st: &State, r: &TaxPaymentToAuthority) -> R<Draft> {
    if r.heads.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    if r.heads.values().any(|v| *v <= Decimal::ZERO) || r.interest_pct.is_some_and(|p| p < Decimal::ZERO) {
        return refuse(TaxRefusal::DataRequired("positive tax amount and interest rate"));
    }
    if r.late_fee.values().any(|f| f.per_day < Decimal::ZERO || f.cap.is_some_and(|c| c < Decimal::ZERO)) {
        return refuse(TaxRefusal::DataRequired("late fee not negative"));
    }
    crate::engine::account(cfg, &r.bank)?;
    let reference = r.reference.clone().unwrap_or_default();
    let mut lines = Vec::new();
    let mut owed: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut total = Decimal::ZERO;
    for (head, amount) in &r.heads {
        let acc = tax_account(cfg, &format!("PAY-{head}"), "", true)?;
        let o = owed.entry(acc.clone()).or_default();
        *o = add(*o, *amount)?;
        lines.push(line(cfg, LineRole::Tax, &acc, *amount, r.date, format!("{head} paid {reference}"))?);
        let (interest, fee) = charges(cfg, r, head, *amount)?;
        if !interest.is_zero() {
            lines.push(line(cfg, LineRole::Entered, &account_of(cfg, "INT", head)?, interest, r.date, format!("{head} interest"))?);
        }
        if !fee.is_zero() {
            lines.push(line(cfg, LineRole::Entered, &account_of(cfg, "FEE", head)?, fee, r.date, format!("{head} late fee"))?);
        }
        total = add(add(add(total, *amount)?, interest)?, fee)?;
    }
    // Never more than the cash due on the payable account.
    for (acc, paid) in &owed {
        let mut due = Decimal::ZERO;
        for l in st.order.iter().filter_map(|n| st.documents.get(n)).flat_map(|d| d.lines.iter()).filter(|l| l.account == *acc) {
            due = sub(due, l.local)?;
        }
        if *paid > due {
            return refuse(TaxRefusal::Pending(format!("payment {paid} on {acc} is more than the {due} due")));
        }
    }
    // The bank line takes the group-currency rounding, so the document balances in every
    // currency.
    let mut bank = line(cfg, LineRole::Payment, &r.bank, -total, r.date, format!("Tax payment {reference}"))?;
    let mut group = Decimal::ZERO;
    for l in &lines {
        group = sub(group, l.group)?;
    }
    bank.group = group;
    lines.push(bank);
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Tax payment to the authority {reference}"),
        reference: r.reference.clone(),
        lines,
        ..Draft::default()
    })
}
