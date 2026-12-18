//! Customer deductions and claims (the payables and receivables spec APAR-188 to APAR-195).
//!
//! A customer who pays less than the invoices and says why (price, damage, shortage, promotion
//! or trade allowance, tax) takes *deductions*. Applying such a payment clears the invoices
//! and splits the short payment by reason: every deduction becomes an open customer item of
//! its own (the difference reason, without an account, stays on the item, so a disputed
//! reason keeps it out of dunning), marked with the deduction's id in the assignment. A
//! deduction up to the auto write-off limit is written off at once to its reason's write-off
//! reason instead. What the payment leaves unexplained stays open as an ordinary residual
//! item.
//!
//! Validation of a deduction ends in
//!
//! * acceptance: the item is cleared and the amount charged to the reason's write-off reason
//!   (its account and tax correction), to typed credit-memo lines, or to an accrual: a rebate
//!   agreement (the accrual is consumed and the amount counts as paid to the customer, so the
//!   final settlement does not pay or expense it again) or a trade promotion (its accrual
//!   account, by the promotion's assignment); what the accrual does not cover goes to expense;
//! * rejection: the item is cleared and charged back to the customer as a new open item
//!   (due from the resolution date by the chargeback terms);
//! * partial acceptance: part accepted as above, the rest charged back or kept open as the
//!   same deduction.
//!
//! A *claim* is raised by the customer before paying (a quality or price claim, a promotion
//! claim). It is recorded without a posting and settled by a credit note (a credit item to the
//! customer), by payment (we pay the customer), by accepting a deduction the customer took
//! for it, or rejected.
//!
//! Every step is a record on a document (`ItemRecord::Deduction`); the registers of deductions
//! and claims and the ageing of open deductions are read from the documents, so the module
//! keeps no state of its own, a reversed document drops out and its step is undone, and
//! `check::audit` covers the postings as ordinary clearings and journals. Off unless configured
//! (`AparSettings.deductions`).

use crate::engine::{check_scale, decimals, translate, Draft};
use crate::items::ItemRecord;
use crate::model::*;
use crate::settle::{ClearingEx, ClearingExtra};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

/// Prefix of the ids given to deductions that come without one.
pub const AUTO_ID_PREFIX: &str = "DED-";

/// What a deduction is about (for reporting and ageing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DeductionCategory {
    Pricing,
    Damage,
    Shortage,
    /// Promotion or trade allowance.
    Promotion,
    Tax,
    #[default]
    Other,
}

/// A difference reason used for deductions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeductionReason {
    #[serde(default)]
    pub category: DeductionCategory,
    /// Difference reason with an account (and, if the tax settings give it one, a tax code)
    /// that takes a deduction written off: accepted, or below the auto write-off limit.
    #[serde(default)]
    pub write_off_reason: Option<String>,
    /// Auto write-off limit of this reason (company currency); none = the settings' limit.
    #[serde(default)]
    pub auto_write_off: Option<Decimal>,
}

/// A trade promotion whose accrual accepted deductions and claims consume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promotion {
    /// The customer (partner) the promotion is for.
    pub customer: String,
    /// Balance-sheet account the promotion is accrued on (credit balance).
    pub accrual_account: String,
    /// Expense for what the accrual does not cover.
    pub expense_account: String,
    /// Assignment of the promotion's accrual lines; none = the promotion's id.
    #[serde(default)]
    pub assignment: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// Deduction and claim settings of the company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeductionSettings {
    /// Difference reasons usable as deduction reasons (they must have no account of their own,
    /// so the deduction stays open).
    #[serde(default)]
    pub reasons: BTreeMap<String, DeductionReason>,
    /// Deductions up to this amount (company currency) are written off when the payment is
    /// applied, if their reason has a write-off reason; none = no automatic write-off.
    #[serde(default)]
    pub auto_write_off: Option<Decimal>,
    /// Payment terms of chargeback items; none = the deduction item's terms.
    #[serde(default)]
    pub chargeback_terms: Option<String>,
    #[serde(default)]
    pub promotions: BTreeMap<String, Promotion>,
}

// ---------------------------------------------------------------- requests

/// One deduction the customer took in a payment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeductionLine {
    /// Id of the deduction; none = the next automatic id (`DED-000001`, ...).
    #[serde(default)]
    pub id: Option<String>,
    /// Deduction reason (a difference reason in the settings).
    pub reason: String,
    /// Amount deducted, in the payment currency (positive).
    pub amount: Decimal,
    /// The customer's reference (debit note, remittance line).
    #[serde(default)]
    pub customer_reference: Option<String>,
    /// The open claim the customer deducted for, if any.
    #[serde(default)]
    pub claim: Option<String>,
}

/// Apply a customer payment that carries deductions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPayment {
    /// The payment and the items it settles; posted as a residual clearing.
    pub clearing: Clearing,
    pub deductions: Vec<DeductionLine>,
    pub user: String,
}

/// Where an accepted amount is charged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Charge {
    /// The deduction reason's write-off reason (its account; its tax code corrects the tax
    /// when the deduction is cleared).
    #[default]
    WriteOff,
    /// Credit-memo lines on G/L accounts (positive = debit) adding up to the amount.
    CreditMemo(Vec<JournalLine>),
    /// Consumes the accrual of a rebate agreement (company currency); the excess goes to the
    /// agreement's expense account.
    Rebate(String),
    /// Consumes the accrual of a trade promotion (company currency); the excess goes to the
    /// promotion's expense account.
    Promotion(String),
}

/// What happens to the part of a deduction that is not accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rest {
    /// Charged back to the customer as a new open item.
    #[default]
    ChargeBack,
    /// Stays open as the same deduction (to be validated later).
    KeepOpen,
}

/// Outcome of the validation of a deduction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// The whole open amount is accepted.
    Accept { charge: Charge },
    /// Nothing is accepted: the whole open amount is charged back.
    Reject,
    /// Part is accepted; the rest is charged back or kept open.
    Partial { accepted: Decimal, charge: Charge, rest: Rest },
}

/// Resolve an open deduction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveDeduction {
    pub deduction: String,
    pub date: Date,
    pub doc_type: String,
    pub outcome: Outcome,
    pub user: String,
    #[serde(default)]
    pub text: String,
}

/// A claim the customer raises before paying.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenClaim {
    pub claim: String,
    pub date: Date,
    /// The customer (partner).
    pub partner: String,
    pub currency: String,
    /// Amount claimed (positive).
    pub amount: Decimal,
    /// Deduction reason of the claim.
    pub reason: String,
    /// The invoice the claim is about.
    #[serde(default)]
    pub invoice: Option<ItemRef>,
    #[serde(default)]
    pub customer_reference: Option<String>,
    pub user: String,
    #[serde(default)]
    pub text: String,
}

/// How a claim is settled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClaimSettlement {
    /// A credit note: the charge is debited, the customer credited (an open credit item that
    /// follows the claim's invoice).
    CreditNote { charge: Charge },
    /// We pay the customer from the bank account.
    Payment { bank: String, charge: Charge },
    /// The customer deducted the claim from a payment: the deduction is accepted for the
    /// claim's amount; any rest of the deduction is charged back or kept open.
    Deduction { deduction: String, charge: Charge, rest: Rest },
    /// The claim is not accepted: no posting.
    Rejected,
}

/// Settle an open claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettleClaim {
    pub claim: String,
    pub date: Date,
    /// Document type of the posting (unused when rejected).
    pub doc_type: String,
    /// Amount settled; none = the amount claimed.
    #[serde(default)]
    pub amount: Option<Decimal>,
    pub how: ClaimSettlement,
    pub user: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeductionRequest {
    Apply(Box<ApplyPayment>),
    Resolve(ResolveDeduction),
    OpenClaim(OpenClaim),
    SettleClaim(SettleClaim),
}

// ---------------------------------------------------------------- records

/// How a deduction was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum OutcomeKind {
    Accepted,
    Rejected,
    Partial,
}

/// How a claim was settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ClaimSettlementKind {
    CreditNote,
    Payment,
    Deduction,
    Rejected,
}

/// What a document records about deductions and claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeductionEvent {
    /// A deduction taken in a payment; its item is the line of this document with the id in
    /// the assignment and the reason (none when written off at once).
    Created {
        id: String,
        reason: String,
        category: DeductionCategory,
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partner: Option<String>,
        currency: String,
        amount: Decimal,
        #[serde(default, skip_serializing_if = "crate::model::is_false")]
        written_off: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        customer_reference: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claim: Option<String>,
        user: String,
    },
    /// A deduction validated: accepted, charged back and kept open (item currency). A kept
    /// rest is the line of this document with the id in the assignment and the reason.
    Resolved {
        id: String,
        outcome: OutcomeKind,
        accepted: Decimal,
        charged_back: Decimal,
        kept: Decimal,
        /// Rebate agreement or promotion whose accrual was consumed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accrual: Option<String>,
        user: String,
    },
    ClaimOpened {
        claim: String,
        account: String,
        partner: String,
        currency: String,
        amount: Decimal,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invoice: Option<ItemRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        customer_reference: Option<String>,
        user: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
    ClaimSettled {
        claim: String,
        kind: ClaimSettlementKind,
        /// Amount settled (zero when rejected).
        amount: Decimal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deduction: Option<String>,
        user: String,
    },
}

// ---------------------------------------------------------------- registers

/// State of a deduction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeductionStatus {
    Open,
    /// Written off when the payment was applied (below the auto write-off limit).
    WrittenOff,
    /// Accepted in full (in one or more steps).
    Accepted,
    /// Nothing accepted: charged back in full.
    Rejected,
    /// Part accepted, part charged back.
    PartlyAccepted,
    /// The item was cleared by another document (the customer paid it after all).
    Cleared,
}

/// A deduction as derived from the documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deduction {
    pub id: String,
    pub created: Date,
    /// The payment document that created it.
    pub document: String,
    pub account: String,
    pub partner: Option<String>,
    pub currency: String,
    pub reason: String,
    pub category: DeductionCategory,
    /// Amount deducted (item currency).
    pub amount: Decimal,
    /// The open item that carries it now (none once written off or resolved).
    pub item: Option<ItemRef>,
    pub accepted: Decimal,
    pub charged_back: Decimal,
    pub status: DeductionStatus,
    pub customer_reference: Option<String>,
    pub claim: Option<String>,
    /// Last resolution: date and document.
    pub resolved: Option<(Date, String)>,
}

impl Deduction {
    pub fn is_open(&self) -> bool {
        self.status == DeductionStatus::Open
    }
}

/// State of a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimStatus {
    Open,
    Settled(ClaimSettlementKind),
}

/// A claim as derived from the documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub opened: Date,
    pub opening_document: String,
    pub account: String,
    pub partner: String,
    pub currency: String,
    pub amount: Decimal,
    pub reason: String,
    pub invoice: Option<ItemRef>,
    pub customer_reference: Option<String>,
    pub status: ClaimStatus,
    /// Settlement: date, document, amount.
    pub settled: Option<(Date, String, Decimal)>,
    /// Deductions the customer took for the claim (named in the payment).
    pub deductions: Vec<String>,
}

impl Claim {
    pub fn is_open(&self) -> bool {
        self.status == ClaimStatus::Open
    }
}

fn invalid(text: &str) -> Rejection {
    Rejection::Deduction(text.to_string())
}

fn settings(cfg: &Config) -> R<&DeductionSettings> {
    cfg.apar.deductions.as_ref().ok_or_else(|| invalid("deductions are not configured"))
}

/// Documents that count: posted and not reversed, and not reversals.
fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| !st.reversed.contains(&d.number) && d.reverses.is_none())
}

fn events(d: &Document) -> impl Iterator<Item = &DeductionEvent> {
    d.records.iter().filter_map(|r| match r {
        ItemRecord::Deduction(e) => Some(e.as_ref()),
        _ => None,
    })
}

/// The line of a document that carries a deduction: partner line, id in the assignment, the
/// deduction's reason.
fn deduction_line(d: &Document, id: &str, reason: &str) -> Option<ItemRef> {
    d.lines
        .iter()
        .find(|l| l.partner.is_some() && l.assignment.as_deref() == Some(id) && l.reason.as_deref() == Some(reason))
        .map(|l| ItemRef { document: d.number.clone(), line: l.no })
}

/// Every deduction of the company, from the records of documents that are not reversed.
pub fn deductions(st: &State) -> BTreeMap<String, Deduction> {
    let mut out: BTreeMap<String, Deduction> = BTreeMap::new();
    for d in live(st) {
        for e in events(d) {
            match e {
                DeductionEvent::Created {
                    id, reason, category, account, partner, currency, amount, written_off, customer_reference, claim, ..
                } => {
                    out.entry(id.clone()).or_insert_with(|| Deduction {
                        id: id.clone(),
                        created: d.date,
                        document: d.number.clone(),
                        account: account.clone(),
                        partner: partner.clone(),
                        currency: currency.clone(),
                        reason: reason.clone(),
                        category: *category,
                        amount: *amount,
                        item: if *written_off { None } else { deduction_line(d, id, reason) },
                        accepted: if *written_off { *amount } else { Decimal::ZERO },
                        charged_back: Decimal::ZERO,
                        status: if *written_off { DeductionStatus::WrittenOff } else { DeductionStatus::Open },
                        customer_reference: customer_reference.clone(),
                        claim: claim.clone(),
                        resolved: None,
                    });
                }
                DeductionEvent::Resolved { id, accepted, charged_back, kept, .. } => {
                    if let Some(x) = out.get_mut(id) {
                        x.accepted += *accepted;
                        x.charged_back += *charged_back;
                        x.resolved = Some((d.date, d.number.clone()));
                        if kept.is_zero() {
                            x.item = None;
                            x.status = if x.accepted.is_zero() {
                                DeductionStatus::Rejected
                            } else if x.charged_back.is_zero() {
                                DeductionStatus::Accepted
                            } else {
                                DeductionStatus::PartlyAccepted
                            };
                        } else {
                            x.item = deduction_line(d, id, &x.reason);
                        }
                    }
                }
                DeductionEvent::ClaimOpened { .. } | DeductionEvent::ClaimSettled { .. } => {}
            }
        }
    }
    for x in out.values_mut() {
        if x.status == DeductionStatus::Open && x.item.as_ref().is_none_or(|it| !st.open.contains(it)) {
            x.status = DeductionStatus::Cleared;
        }
    }
    out
}

/// Every claim of the company, from the records of documents that are not reversed.
pub fn claims(st: &State) -> BTreeMap<String, Claim> {
    let mut out: BTreeMap<String, Claim> = BTreeMap::new();
    for d in live(st) {
        for e in events(d) {
            match e {
                DeductionEvent::ClaimOpened { claim, account, partner, currency, amount, reason, invoice, customer_reference, .. } => {
                    out.entry(claim.clone()).or_insert_with(|| Claim {
                        id: claim.clone(),
                        opened: d.date,
                        opening_document: d.number.clone(),
                        account: account.clone(),
                        partner: partner.clone(),
                        currency: currency.clone(),
                        amount: *amount,
                        reason: reason.clone(),
                        invoice: invoice.clone(),
                        customer_reference: customer_reference.clone(),
                        status: ClaimStatus::Open,
                        settled: None,
                        deductions: Vec::new(),
                    });
                }
                DeductionEvent::ClaimSettled { claim, kind, amount, .. } => {
                    if let Some(c) = out.get_mut(claim) {
                        c.status = ClaimStatus::Settled(*kind);
                        c.settled = Some((d.date, d.number.clone(), *amount));
                    }
                }
                DeductionEvent::Created { id, claim: Some(claim), .. } => {
                    if let Some(c) = out.get_mut(claim) {
                        c.deductions.push(id.clone());
                    }
                }
                DeductionEvent::Created { .. } | DeductionEvent::Resolved { .. } => {}
            }
        }
    }
    out
}

/// Credit balance (company currency) of a promotion's accrual: the lines on its accrual
/// account with its assignment.
pub fn promotion_available(cfg: &Config, st: &State, id: &str) -> R<Decimal> {
    let p = settings(cfg)?.promotions.get(id).ok_or_else(|| invalid("unknown promotion"))?;
    let key = p.assignment.as_deref().unwrap_or(id);
    let mut sum = Decimal::ZERO;
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in d.lines.iter().filter(|l| l.account == p.accrual_account && l.assignment.as_deref() == Some(key)) {
            sum = sum.checked_add(l.local).ok_or(Rejection::Overflow)?;
        }
    }
    Ok(-sum)
}

/// Open deductions at `key_date` by age since the payment that created them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgeingRow {
    /// Upper limit of the bucket in days (included); none = older than the last limit.
    pub up_to_days: Option<i64>,
    pub deductions: Vec<String>,
    /// Open amount in company currency (the open items' company-currency values).
    pub open_local: Decimal,
    /// The same by category.
    pub by_category: BTreeMap<DeductionCategory, Decimal>,
}

/// Ageing of open deductions: created on or before `key_date` and still open, bucketed by the
/// days since creation (`limits` ascending, e.g. 30, 60, 90).
pub fn ageing(st: &State, key_date: Date, limits: &[i64]) -> R<Vec<AgeingRow>> {
    if limits.windows(2).any(|w| matches!(w, [a, b] if a >= b)) {
        return Err(invalid("ageing limits must ascend"));
    }
    let mut rows: Vec<AgeingRow> = limits
        .iter()
        .map(|l| Some(*l))
        .chain([None])
        .map(|up_to_days| AgeingRow { up_to_days, deductions: Vec::new(), open_local: Decimal::ZERO, by_category: BTreeMap::new() })
        .collect();
    for x in deductions(st).values().filter(|x| x.is_open() && x.created <= key_date) {
        let Some(it) = &x.item else { continue };
        let (_, l) = crate::terms::item_line(st, it)?;
        let age = x.created.days_until(key_date);
        let pos = limits.iter().position(|l| age <= *l).unwrap_or(limits.len());
        if let Some(row) = rows.get_mut(pos) {
            row.deductions.push(x.id.clone());
            row.open_local += l.local;
            *row.by_category.entry(x.category).or_default() += l.local;
        }
    }
    Ok(rows)
}

// ---------------------------------------------------------------- posting

pub(crate) fn post(cfg: &Config, st: &State, r: &DeductionRequest) -> R<Draft> {
    match r {
        DeductionRequest::Apply(x) => apply(cfg, st, x),
        DeductionRequest::Resolve(x) => {
            let s = settings(cfg)?;
            let all = deductions(st);
            let ded = all.get(&x.deduction).ok_or_else(|| invalid("unknown deduction"))?;
            let (d, _) = resolve(cfg, st, s, ded, x)?;
            Ok(d)
        }
        DeductionRequest::OpenClaim(x) => open_claim(cfg, st, x),
        DeductionRequest::SettleClaim(x) => settle_claim(cfg, st, x),
    }
}

fn need_user(user: &str) -> R<()> {
    if user.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "user" });
    }
    Ok(())
}

fn deduction_reason<'a>(cfg: &Config, s: &'a DeductionSettings, code: &str) -> R<&'a DeductionReason> {
    let reason = s.reasons.get(code).ok_or_else(|| Rejection::UnknownReason(code.to_string()))?;
    let dr = cfg.difference_reasons.get(code).ok_or_else(|| Rejection::UnknownReason(code.to_string()))?;
    if dr.account.is_some() {
        return Err(invalid("a deduction reason is a difference reason without an account"));
    }
    Ok(reason)
}

/// Next automatic deduction number: one more than the deductions ever created (reversed
/// documents included, so an id is never given twice).
fn next_number(st: &State) -> u64 {
    let mut n: u64 = 0;
    for d in st.order.iter().filter_map(|n| st.documents.get(n)) {
        for e in events(d) {
            if matches!(e, DeductionEvent::Created { .. }) {
                n = n.saturating_add(1);
            }
        }
    }
    n
}

/// Mark the partner line that a difference created for a deduction with the deduction's id.
fn tag(d: &mut Draft, id: &str, reason: &str, amount: Decimal) -> R<()> {
    let l = d
        .lines
        .iter_mut()
        .find(|l| l.partner.is_some() && l.assignment.is_none() && l.reason.as_deref() == Some(reason) && l.doc == amount)
        .ok_or_else(|| Rejection::Internal("deduction line not found".into()))?;
    l.assignment = Some(id.to_string());
    Ok(())
}

fn apply(cfg: &Config, st: &State, r: &ApplyPayment) -> R<Draft> {
    let s = settings(cfg)?;
    need_user(&r.user)?;
    let c = &r.clearing;
    if cfg.accounts.get(&c.account).map(|a| a.kind) != Some(AccountKind::Customer) {
        return Err(Rejection::WrongAccountKind { account: c.account.clone(), expected: AccountKind::Customer });
    }
    if r.deductions.is_empty() {
        return Err(invalid("a payment with deductions needs deduction lines"));
    }
    let partner = c.partner.clone().filter(|p| !p.is_empty());
    let existing = deductions(st);
    let open_claims = claims(st);
    let mut next = next_number(st);
    let mut ids = BTreeSet::new();
    let mut differences = Vec::new();
    let mut created = Vec::new();
    for x in &r.deductions {
        let reason = deduction_reason(cfg, s, &x.reason)?;
        if x.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("deduction amount"));
        }
        check_scale(cfg, &c.currency, x.amount)?;
        let id = match x.id.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
            Some(i) => i.to_string(),
            None => loop {
                next = next.saturating_add(1);
                let i = format!("{AUTO_ID_PREFIX}{next:06}");
                if !existing.contains_key(&i) && !ids.contains(&i) {
                    break i;
                }
            },
        };
        if existing.contains_key(&id) || !ids.insert(id.clone()) {
            return Err(invalid("the deduction id is taken"));
        }
        if let Some(cl) = &x.claim {
            let k = open_claims.get(cl).ok_or_else(|| invalid("unknown claim"))?;
            if !k.is_open() || Some(&k.partner) != partner.as_ref() || k.currency != c.currency {
                return Err(invalid("the claim is not an open claim of this customer and currency"));
            }
        }
        let limit = reason.auto_write_off.or(s.auto_write_off);
        let written_off = match (limit, &reason.write_off_reason) {
            (Some(limit), Some(_)) => translate(cfg, x.amount, &c.currency, &cfg.local_currency, c.date)? <= limit,
            _ => false,
        };
        match (&reason.write_off_reason, written_off) {
            (Some(w), true) => differences.push((w.clone(), x.amount)),
            _ => differences.push((x.reason.clone(), x.amount)),
        }
        created.push((id, x, reason.category, written_off));
    }
    let mut cl = c.clone();
    cl.mode = ClearingMode::Residual;
    if cl.reference.is_none() {
        cl.reference = created.first().and_then(|(_, x, _, _)| x.customer_reference.clone());
    }
    let mut d =
        crate::items::clearing_ex_approved(cfg, st, &ClearingEx { clearing: cl, extra: ClearingExtra { differences, ..Default::default() } })?;
    for (id, x, category, written_off) in created {
        if !written_off {
            tag(&mut d, &id, &x.reason, x.amount)?;
        }
        d.records.push(ItemRecord::Deduction(Box::new(DeductionEvent::Created {
            id,
            reason: x.reason.clone(),
            category,
            account: c.account.clone(),
            partner: partner.clone(),
            currency: c.currency.clone(),
            amount: x.amount,
            written_off,
            customer_reference: x.customer_reference.clone(),
            claim: x.claim.clone(),
            user: r.user.clone(),
        })));
    }
    Ok(d)
}

/// The debit side of an accepted amount.
#[derive(Default)]
struct Charged {
    /// Differences (with an account) for a clearing.
    differences: Vec<(String, Decimal)>,
    /// G/L lines debited.
    lines: Vec<JournalLine>,
    sales: Option<crate::sales::SalesRecord>,
    accrual: Option<String>,
}

/// Where an accepted amount of a deduction or claim goes.
struct ChargeOf<'a> {
    reason: &'a str,
    partner: Option<&'a str>,
    currency: &'a str,
    amount: Decimal,
    /// In a clearing a write-off is a difference (with its tax correction); in a journal a
    /// line on the write-off reason's account.
    in_clearing: bool,
    assignment: &'a str,
}

fn gl_line(account: &str, amount: Decimal, assignment: &str) -> JournalLine {
    JournalLine { account: account.to_string(), amount, assignment: Some(assignment.to_string()), ..Default::default() }
}

fn charge(cfg: &Config, st: &State, s: &DeductionSettings, ch: &Charge, x: &ChargeOf) -> R<Charged> {
    let mut out = Charged::default();
    let local_only = || -> R<()> {
        if x.currency != cfg.local_currency {
            return Err(invalid("an accrual is consumed in company currency"));
        }
        Ok(())
    };
    // Accrual consumed (up to what is there) and the excess to expense.
    let split = |out: &mut Charged, available: Decimal, accrual: &str, expense: &str, key: &str| {
        let consumed = x.amount.min(available.max(Decimal::ZERO));
        if !consumed.is_zero() {
            out.lines.push(gl_line(accrual, consumed, key));
        }
        if consumed < x.amount {
            out.lines.push(gl_line(expense, x.amount - consumed, key));
        }
        consumed
    };
    match ch {
        Charge::WriteOff => {
            let reason = s.reasons.get(x.reason).ok_or_else(|| Rejection::UnknownReason(x.reason.to_string()))?;
            let w = reason.write_off_reason.as_ref().ok_or_else(|| invalid("the deduction reason has no write-off reason"))?;
            let dr = cfg.difference_reasons.get(w).ok_or_else(|| Rejection::UnknownReason(w.clone()))?;
            let acc = dr.account.as_ref().ok_or_else(|| invalid("the write-off reason has no account"))?;
            if x.in_clearing {
                out.differences.push((w.clone(), x.amount));
            } else {
                out.lines.push(gl_line(acc, x.amount, x.assignment));
            }
        }
        Charge::CreditMemo(lines) => {
            if lines.is_empty() {
                return Err(invalid("a credit memo needs lines"));
            }
            for j in lines {
                if cfg.accounts.get(&j.account).map(|a| a.kind) != Some(AccountKind::Gl) {
                    return Err(Rejection::WrongAccountKind { account: j.account.clone(), expected: AccountKind::Gl });
                }
            }
            let total: Decimal = lines.iter().map(|j| j.amount).sum();
            if total != x.amount {
                return Err(invalid("the credit memo lines add up to the accepted amount"));
            }
            out.lines = lines.clone();
        }
        Charge::Rebate(id) => {
            local_only()?;
            let a = cfg.sales.rebates.get(id).ok_or_else(|| invalid("unknown rebate agreement"))?;
            if Some(a.customer.as_str()) != x.partner {
                return Err(invalid("the rebate agreement is for another customer"));
            }
            let rs = st.sales.rebates.get(id).cloned().unwrap_or_default();
            if rs.closed {
                return Err(invalid("the rebate agreement is settled"));
            }
            let cg = crate::sales::customer_sales(cfg, &a.customer).and_then(|c| c.account_group.as_deref());
            let mg = a.material.as_deref().and_then(|m| crate::sales::material_sales(cfg, m)).and_then(|m| m.account_group.as_deref());
            let rule = crate::sales::pricing::account_rule(cfg, &a.account_key, cg, mg, None)?;
            let accrual_acc = rule.accrual_account.clone().ok_or_else(|| invalid("the rebate agreement's account key has no accrual account"))?;
            let consumed = split(&mut out, rs.accrued, &accrual_acc, &rule.account, id);
            let basis = crate::sales::rebates::basis(cfg, st, id)?;
            out.sales = Some(crate::sales::SalesRecord::Rebate(crate::sales::rebates::RebateRecord {
                agreement: id.clone(),
                accrual: -consumed,
                paid: x.amount,
                close: false,
                basis,
            }));
            out.accrual = Some(id.clone());
        }
        Charge::Promotion(id) => {
            local_only()?;
            let p = s.promotions.get(id).ok_or_else(|| invalid("unknown promotion"))?;
            if Some(p.customer.as_str()) != x.partner {
                return Err(invalid("the promotion is for another customer"));
            }
            let available = promotion_available(cfg, st, id)?;
            let key = p.assignment.clone().unwrap_or_else(|| id.clone());
            split(&mut out, available, &p.accrual_account, &p.expense_account, &key);
            out.accrual = Some(id.clone());
        }
    }
    Ok(out)
}

/// Resolve an open deduction; also used by a claim settled by a deduction. Returns the draft
/// and the amount accepted.
fn resolve(cfg: &Config, st: &State, s: &DeductionSettings, ded: &Deduction, r: &ResolveDeduction) -> R<(Draft, Decimal)> {
    need_user(&r.user)?;
    if !ded.is_open() {
        return Err(invalid("the deduction is not open"));
    }
    let item = ded.item.clone().ok_or_else(|| invalid("the deduction is not open"))?;
    if r.date < ded.created {
        return Err(invalid("a deduction is resolved on or after the day it was created"));
    }
    let (_, l) = crate::special::open_item(st, &item)?;
    let open = l.doc;
    let (accepted, ch, rest) = match &r.outcome {
        Outcome::Accept { charge } => (open, Some(charge), Rest::ChargeBack),
        Outcome::Reject => (Decimal::ZERO, None, Rest::ChargeBack),
        Outcome::Partial { accepted, charge, rest } => {
            if *accepted <= Decimal::ZERO || *accepted >= open {
                return Err(invalid("a partial acceptance is more than zero and less than the open deduction"));
            }
            check_scale(cfg, &ded.currency, *accepted)?;
            (*accepted, Some(charge), *rest)
        }
    };
    let rest_amount = open - accepted;
    let mut extra = ClearingExtra::default();
    let mut charged = Charged::default();
    if let Some(ch) = ch {
        charged = charge(
            cfg,
            st,
            s,
            ch,
            &ChargeOf {
                reason: &ded.reason,
                partner: ded.partner.as_deref(),
                currency: &ded.currency,
                amount: accepted,
                in_clearing: true,
                assignment: &ded.id,
            },
        )?;
        extra.differences.append(&mut charged.differences);
        extra.extra_lines.append(&mut charged.lines);
    }
    let (mut charged_back, mut kept) = (Decimal::ZERO, Decimal::ZERO);
    if !rest_amount.is_zero() {
        match rest {
            Rest::KeepOpen => {
                kept = rest_amount;
                extra.differences.push((ded.reason.clone(), rest_amount));
            }
            Rest::ChargeBack => {
                charged_back = rest_amount;
                extra.extra_lines.push(JournalLine {
                    account: ded.account.clone(),
                    partner: ded.partner.clone(),
                    amount: rest_amount,
                    assignment: Some(ded.id.clone()),
                    text: Some(format!("Chargeback of deduction {}", ded.id)),
                    terms: s.chargeback_terms.clone().or_else(|| l.terms.clone()),
                    baseline: Some(r.date),
                    invoice_ref: l.invoice_ref.clone(),
                    ..Default::default()
                });
            }
        }
    }
    let text = if r.text.is_empty() { format!("Deduction {} resolved", ded.id) } else { r.text.clone() };
    let cl = Clearing {
        date: r.date,
        doc_type: r.doc_type.clone(),
        currency: ded.currency.clone(),
        account: ded.account.clone(),
        partner: ded.partner.clone(),
        items: vec![item],
        bank: None,
        mode: ClearingMode::Residual,
        user_group: None,
        reason: None,
        text,
        reference: Some(ded.id.clone()),
        assignment: None,
        discount_override: Vec::new(),
        payment_run: false,
    };
    let mut d = crate::items::clearing_ex_approved(cfg, st, &ClearingEx { clearing: cl, extra })?;
    if !kept.is_zero() {
        tag(&mut d, &ded.id, &ded.reason, kept)?;
    }
    d.sales = charged.sales;
    let outcome = if charged_back.is_zero() && kept.is_zero() {
        OutcomeKind::Accepted
    } else if accepted.is_zero() {
        OutcomeKind::Rejected
    } else {
        OutcomeKind::Partial
    };
    d.records.push(ItemRecord::Deduction(Box::new(DeductionEvent::Resolved {
        id: ded.id.clone(),
        outcome,
        accepted,
        charged_back,
        kept,
        accrual: charged.accrual,
        user: r.user.clone(),
    })));
    Ok((d, accepted))
}

fn open_claim(cfg: &Config, st: &State, r: &OpenClaim) -> R<Draft> {
    let s = settings(cfg)?;
    need_user(&r.user)?;
    if r.claim.trim().is_empty() {
        return Err(invalid("a claim needs an id"));
    }
    deduction_reason(cfg, s, &r.reason)?;
    let p = cfg.partners.get(&r.partner).ok_or_else(|| invalid("unknown customer"))?;
    let account = p.account.clone().ok_or_else(|| Rejection::PartnerRequired(r.partner.clone()))?;
    if p.kind != AccountKind::Customer || cfg.accounts.get(&account).map(|a| a.kind) != Some(AccountKind::Customer) {
        return Err(invalid("a claim is raised by a customer"));
    }
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("claim amount"));
    }
    decimals(cfg, &r.currency)?;
    check_scale(cfg, &r.currency, r.amount)?;
    if claims(st).contains_key(&r.claim) {
        return Err(invalid("the claim id is taken"));
    }
    if let Some(inv) = &r.invoice {
        let (doc, l) = crate::terms::item_line(st, inv)?;
        if l.partner.as_deref() != Some(r.partner.as_str()) || l.account != account || doc.line_currency(l) != r.currency {
            return Err(Rejection::ItemMismatch { item: inv.clone(), reason: "not an item of the claim's customer and currency" });
        }
    }
    Ok(Draft {
        doc_type: DOC_CHANGE.to_string(),
        date: r.date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Claim {} raised", r.claim) } else { r.text.clone() },
        reference: Some(r.claim.clone()),
        records: vec![ItemRecord::Deduction(Box::new(DeductionEvent::ClaimOpened {
            claim: r.claim.clone(),
            account,
            partner: r.partner.clone(),
            currency: r.currency.clone(),
            amount: r.amount,
            reason: r.reason.clone(),
            invoice: r.invoice.clone(),
            customer_reference: r.customer_reference.clone(),
            user: r.user.clone(),
            text: r.text.clone(),
        }))],
        ..Draft::default()
    })
}

fn settle_claim(cfg: &Config, st: &State, r: &SettleClaim) -> R<Draft> {
    let s = settings(cfg)?;
    need_user(&r.user)?;
    let all = claims(st);
    let c = all.get(&r.claim).ok_or_else(|| invalid("unknown claim"))?;
    if !c.is_open() {
        return Err(invalid("the claim is not open"));
    }
    if r.date < c.opened {
        return Err(invalid("a claim is settled on or after the day it was raised"));
    }
    let amount = r.amount.unwrap_or(c.amount);
    if amount <= Decimal::ZERO || amount > c.amount {
        return Err(invalid("the settled amount must be positive and at most the claim"));
    }
    check_scale(cfg, &c.currency, amount)?;
    let text = if r.text.is_empty() { format!("Claim {} settled", r.claim) } else { r.text.clone() };
    let settled = |kind: ClaimSettlementKind, amount: Decimal, deduction: Option<String>| {
        ItemRecord::Deduction(Box::new(DeductionEvent::ClaimSettled { claim: r.claim.clone(), kind, amount, deduction, user: r.user.clone() }))
    };
    let of = |amount: Decimal| ChargeOf {
        reason: &c.reason,
        partner: Some(c.partner.as_str()),
        currency: &c.currency,
        amount,
        in_clearing: false,
        assignment: &c.id,
    };
    match &r.how {
        ClaimSettlement::Rejected => Ok(Draft {
            doc_type: DOC_CHANGE.to_string(),
            date: r.date,
            currency: c.currency.clone(),
            text,
            reference: Some(r.claim.clone()),
            records: vec![settled(ClaimSettlementKind::Rejected, Decimal::ZERO, None)],
            ..Draft::default()
        }),
        ClaimSettlement::CreditNote { charge: ch } | ClaimSettlement::Payment { charge: ch, .. } => {
            let charged = charge(cfg, st, s, ch, &of(amount))?;
            let mut lines = charged.lines;
            let kind = match &r.how {
                ClaimSettlement::Payment { bank, .. } => {
                    if cfg.accounts.get(bank).map(|a| a.kind) != Some(AccountKind::Gl) {
                        return Err(Rejection::WrongAccountKind { account: bank.clone(), expected: AccountKind::Gl });
                    }
                    lines.push(gl_line(bank, -amount, &c.id));
                    ClaimSettlementKind::Payment
                }
                _ => {
                    lines.push(JournalLine {
                        account: c.account.clone(),
                        partner: Some(c.partner.clone()),
                        amount: -amount,
                        assignment: Some(c.id.clone()),
                        text: Some(format!("Credit note for claim {}", c.id)),
                        invoice_ref: c.invoice.clone(),
                        ..Default::default()
                    });
                    ClaimSettlementKind::CreditNote
                }
            };
            let j = Journal {
                doc_type: r.doc_type.clone(),
                date: r.date,
                currency: c.currency.clone(),
                text,
                lines,
                import: false,
                reference: Some(r.claim.clone()),
                special_period: None,
                translation_date: None,
                rate: None,
                number: None,
            };
            let mut d = crate::engine::journal_draft(cfg, &j)?;
            d.sales = charged.sales;
            d.records.push(settled(kind, amount, None));
            Ok(d)
        }
        ClaimSettlement::Deduction { deduction, charge: ch, rest } => {
            let ded = deductions(st);
            let x = ded.get(deduction).ok_or_else(|| invalid("unknown deduction"))?;
            if x.partner.as_deref() != Some(c.partner.as_str()) || x.currency != c.currency || x.account != c.account {
                return Err(invalid("the deduction is not of the claim's customer and currency"));
            }
            let open = match &x.item {
                Some(it) if x.is_open() => crate::special::open_item(st, it)?.1.doc,
                _ => return Err(invalid("the deduction is not open")),
            };
            if amount > open {
                return Err(invalid("the claim settles at most the open deduction"));
            }
            let outcome = if amount == open {
                Outcome::Accept { charge: ch.clone() }
            } else {
                Outcome::Partial { accepted: amount, charge: ch.clone(), rest: *rest }
            };
            let rd =
                ResolveDeduction { deduction: deduction.clone(), date: r.date, doc_type: r.doc_type.clone(), outcome, user: r.user.clone(), text };
            let (mut d, accepted) = resolve(cfg, st, s, x, &rd)?;
            d.records.push(settled(ClaimSettlementKind::Deduction, accepted, Some(deduction.clone())));
            Ok(d)
        }
    }
}
