//! Configuration of the payment program, house banks, cheques and cash journals
//! (the payables and receivables spec WP5-WP7), kept in one structure so the company configuration gains a
//! single field. Plus the MSME rule on vendor payment terms.

use crate::model::*;
use crate::terms;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Banking {
    /// Company country (ISO code). Partners and partner banks in another country are foreign.
    #[serde(default)]
    pub country: Option<String>,
    /// More controls per payment method code. A method without an entry keeps the basic checks
    /// of `PaymentMethod` (currencies, amount band, bank details) and pays out.
    #[serde(default)]
    pub methods: BTreeMap<String, MethodControls>,
    /// Bank selection: house bank accounts in order of preference per method and currency.
    #[serde(default)]
    pub ranking: Vec<BankRank>,
    /// Amount available for outgoing payments per house bank account (document currency of
    /// the payments drawn on it). An account without an entry is not limited.
    #[serde(default)]
    pub available: BTreeMap<String, Decimal>,
    /// Smallest outgoing payment of the company (company currency); smaller ones wait.
    #[serde(default)]
    pub min_outgoing: Option<Decimal>,
    /// Smallest incoming payment (collection) of the company (company currency).
    #[serde(default)]
    pub min_incoming: Option<Decimal>,
    /// Payment data of partners (allowed methods, mandate, address, country, flags).
    #[serde(default)]
    pub partners: BTreeMap<String, PartnerPayment>,
    /// Cheque number lots per house bank account (the account the cheque payment posts to).
    #[serde(default)]
    pub cheque_lots: Vec<ChequeLot>,
    /// Reasons a cheque may be voided (code -> text).
    #[serde(default)]
    pub void_reasons: BTreeMap<String, String>,
    /// Days a cheque can be presented; none = cheques do not go stale (a country's rule is
    /// configuration, e.g. the India pack's three months).
    #[serde(default)]
    pub cheque_validity_days: Option<i64>,
    /// Difference reason whose account takes bank charges deducted on statement lines.
    #[serde(default)]
    pub charges_reason: Option<String>,
    /// Charges on a returned payment are passed on to the partner (else they stay as bank
    /// charges of the company).
    #[serde(default)]
    pub return_charges_to_partner: bool,
    /// Cash journal business transactions by code.
    #[serde(default)]
    pub cash_transactions: BTreeMap<String, CashTransaction>,
    /// Days a customer whose payment is on the statement but not yet cleared is kept out of
    /// dunning; default 14.
    #[serde(default)]
    pub dunning_block_days: Option<i64>,
    /// Longest payment period agreed with a partner flagged `PartnerPayment::msme`; none = no
    /// limit (a country's limit is configuration, e.g. the India pack's 45 days).
    #[serde(default)]
    pub msme_max_days: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodControls {
    /// Incoming method (direct debit, collection); else outgoing.
    #[serde(default)]
    pub incoming: bool,
    /// Pays by cheque: the payment gets a number from a cheque lot.
    #[serde(default)]
    pub cheque: bool,
    #[serde(default)]
    pub needs_address: bool,
    /// Direct debit needs the partner's mandate.
    #[serde(default)]
    pub needs_mandate: bool,
    /// Partners in another country allowed.
    #[serde(default)]
    pub foreign_partner: bool,
    /// Payments in a currency other than the company currency allowed.
    #[serde(default)]
    pub foreign_currency: bool,
    /// Partner banks in another country allowed.
    #[serde(default)]
    pub bank_abroad: bool,
    /// One payment per due date.
    #[serde(default)]
    pub per_due_day: bool,
    /// Payments above this amount are split by items.
    #[serde(default)]
    pub split_above: Option<Decimal>,
    /// Always send a payment advice.
    #[serde(default)]
    pub advice_always: bool,
    /// Items the payment form itself carries; more go on a separate advice (default 10).
    #[serde(default)]
    pub items_per_form: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankRank {
    pub method: String,
    pub currency: String,
    pub banks: Vec<HouseBank>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HouseBank {
    /// Bank G/L account (or its outgoing clearing account) the payment posts to.
    pub account: String,
    /// Days from the payment to its value date at this bank.
    #[serde(default)]
    pub value_days: i64,
    /// Who bears the bank charges (passed to the payment medium).
    #[serde(default)]
    pub charges: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerPayment {
    /// Methods the partner may be paid or collected with (empty = any method of the run).
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub bank_country: Option<String>,
    /// Direct-debit mandate reference.
    #[serde(default)]
    pub mandate: Option<String>,
    /// Each item is paid separately.
    #[serde(default)]
    pub individual_payment: bool,
    /// Micro or small enterprise (MSMED Act): payment terms at most `msme_max_days`.
    #[serde(default)]
    pub msme: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChequeLot {
    pub id: String,
    /// Account the cheque payments of this lot post to (outgoing cheque clearing account).
    pub bank_account: String,
    pub from: u64,
    pub to: u64,
    /// Printed width of the number (leading zeros).
    #[serde(default)]
    pub digits: usize,
}

impl ChequeLot {
    pub fn format(&self, n: u64) -> String {
        format!("{n:0width$}", width = self.digits)
    }

    pub fn contains(&self, number: &str) -> Option<u64> {
        let n: u64 = number.parse().ok()?;
        (self.from <= n && n <= self.to).then_some(n)
    }
}

/// Kind of a cash journal business transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CashKind {
    /// Cash spent against a G/L account (money out).
    Expense,
    /// Cash received against a G/L account (money in).
    Revenue,
    /// Cash drawn from the bank (money in).
    FromBank,
    /// Cash paid into the bank (money out).
    ToBank,
    /// Customer pays or is paid in cash.
    Customer,
    /// Vendor is paid or pays in cash.
    Vendor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashTransaction {
    pub kind: CashKind,
    /// G/L account (expense, revenue) or bank account (to/from bank). Not used for partners.
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub text: String,
}

impl Banking {
    pub fn controls(&self, method: &str) -> Option<&MethodControls> {
        self.methods.get(method)
    }

    pub fn partner(&self, id: &str) -> Option<&PartnerPayment> {
        self.partners.get(id)
    }
}

/// A supplier flagged `msme` may not be given more payment days from the baseline than
/// `msme_max_days` (when configured). Checked on every vendor item that carries payment terms.
pub(crate) fn msme_check(cfg: &Config, kind: AccountKind, l: &Line) -> R<()> {
    if kind != AccountKind::Vendor || l.local > Decimal::ZERO || (l.local.is_zero() && l.doc >= Decimal::ZERO) {
        return Ok(());
    }
    let Some(p) = l.partner.as_deref().and_then(|p| cfg.banking.partner(p)) else { return Ok(()) };
    let (Some(t), Some(b)) = (&l.terms, l.baseline) else { return Ok(()) };
    let Some(max) = cfg.banking.msme_max_days else { return Ok(()) };
    if !p.msme {
        return Ok(());
    }
    let days = b.days_until(terms::due_dates(cfg, t, b)?.net);
    if days > max {
        return Err(Rejection::MsmeTermsTooLong { terms: t.clone(), days });
    }
    Ok(())
}
