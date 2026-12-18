//! Payables and receivables beyond plain clearing (the payables and receivables spec, WP1-WP4, WP8-WP10):
//! settings, the extra data an open item can carry, the records documents keep about items
//! (dunning levels, interest runs, data changes, bill usage), the state derived from them, the
//! checks every posting passes (`finalise`) and the dispatcher for the requests.
//!
//! Special-ledger transactions (the reference system's design): a customer or vendor line with an indicator is
//! posted to the indicator's own reconciliation account, so advances, bills, guarantees and
//! deposits stay on the partner but out of trade receivables/payables. A noted item (request)
//! carries its value in `Line::noted` with zero amounts, so it can never touch a balance; a
//! statistical item gets an automatic offsetting line.

use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

// ---------------------------------------------------------------- item data

/// Value of a noted item in document, company and group currency.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Noted {
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

impl Noted {
    pub fn negated(&self) -> Noted {
        Noted { doc: -self.doc, local: -self.local, group: -self.group }
    }
}

/// Partner data of a one-time account, kept on the document (APAR-055).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneTime {
    pub name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
}

/// Further data of a customer/vendor item. Everything is optional; unused fields are not
/// stored, so documents without them hash as before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemExtra {
    /// Alternative payee (money out) or payer (money in) (APAR-056-058).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_time: Option<OneTime>,
    /// The partner's document (invoice) date; the baseline when the terms say so (APAR-011).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_date: Option<Date>,
    /// Amount the cash discount is computed on (e.g. net of tax), signed like the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount_base: Option<Decimal>,
    /// Fixed cash discount amount (positive) granted when a discount tier is reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount_amount: Option<Decimal>,
    /// A credit memo without invoice reference follows its own terms (APAR-006).
    #[serde(default, skip_serializing_if = "is_false")]
    pub credit_follows_terms: bool,
    /// Payment block set when the item is entered (APAR-010).
    #[serde(default, skip_serializing_if = "is_false")]
    pub payment_block: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub house_bank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_bank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dunning_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dunning_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dunning_area: Option<String>,
    /// Value date of the line: the date balance interest runs from (GL-169).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_date: Option<Date>,
    /// Hedged (fixed) exchange rate the item is valued at by foreign-currency valuation (GL-201).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hedged_rate: Option<crate::fx_dims::HedgedRate>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

// ---------------------------------------------------------------- settings

/// What a special-ledger transaction is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialClass {
    /// Down payment: non-monetary, kept at its historical rate, never earns cash discount.
    DownPayment,
    /// Request (down-payment request, payment request, bill request): a noted item.
    Request,
    /// Bill of exchange (receivable or payable).
    Bill,
    /// Statistical item with an automatic offsetting line (guarantee).
    Statistical,
    /// Individual value adjustment (reserve for a doubtful item).
    ValueAdjustment,
    /// Anything else (security or rent deposit, doubtful receivables, ...).
    #[default]
    Other,
}

/// One special-ledger transaction of customers or vendors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialLedger {
    pub kind: AccountKind,
    pub indicator: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub class: SpecialClass,
    /// Normal reconciliation account -> special reconciliation account (a customer or vendor
    /// account of its own).
    pub accounts: BTreeMap<String, String>,
    /// Noted item without balance (requests are always noted).
    #[serde(default)]
    pub noted: bool,
    /// Counts in the credit exposure (APAR-052).
    #[serde(default)]
    pub credit_relevant: bool,
    /// Indicators a request of this kind turns into when paid / accepted ("" = normal item).
    #[serde(default)]
    pub targets: Vec<String>,
    /// Offsetting account of a statistical item.
    #[serde(default)]
    pub offset_account: Option<String>,
}

impl SpecialLedger {
    pub fn is_noted(&self) -> bool {
        self.noted || self.class == SpecialClass::Request
    }
}

/// Partner controls beyond the partner master (kept apart so the master stays small).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerControl {
    /// Items of this branch are managed (paid, dunned, cleared, credit) at the head office.
    #[serde(default)]
    pub head_office: Option<String>,
    /// Decentralised branch: dunned and paid by itself although it has a head office.
    #[serde(default)]
    pub decentral: bool,
    /// The same business partner on the other side (customer <-> vendor).
    #[serde(default)]
    pub linked_partner: Option<String>,
    /// Netting with the linked partner allowed (both sides must allow it).
    #[serde(default)]
    pub net_with: bool,
    /// Payments to (or from) this partner go to (come from) another partner.
    #[serde(default)]
    pub alt_payee: Option<String>,
    /// A payee/payer may be entered on documents, from this list.
    #[serde(default)]
    pub payee_in_document: bool,
    #[serde(default)]
    pub permitted_payees: Vec<String>,
    /// One-time account: partner data comes from each document.
    #[serde(default)]
    pub one_time: bool,
    #[serde(default)]
    pub posting_block: bool,
    #[serde(default)]
    pub payment_block: bool,
    /// Check for duplicate invoices (APAR-012).
    #[serde(default)]
    pub check_duplicates: bool,
    /// Bank accounts besides the master's one.
    #[serde(default)]
    pub banks: Vec<String>,
    #[serde(default)]
    pub dunning: Option<crate::dunning::PartnerDunning>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DuplicateCheck {
    #[default]
    Off,
    Warn,
    Refuse,
}

/// Exchange differences on foreign currency payments (APAR-091).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FxOnPayments {
    /// Realised at the payment (default, the reference system's standard).
    #[default]
    Post,
    /// Not posted: the bank line takes the items' book value; the bank account's valuation
    /// shows the difference later.
    Defer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AparSettings {
    #[serde(default)]
    pub special_ledger: Vec<SpecialLedger>,
    #[serde(default)]
    pub partner_controls: BTreeMap<String, PartnerControl>,
    #[serde(default)]
    pub duplicate_check: DuplicateCheck,
    /// Cash discount on the amount net of tax (APAR-020).
    #[serde(default)]
    pub discount_on_net: bool,
    /// Tax accounts: their lines are left out of the discount base when `discount_on_net`.
    #[serde(default)]
    pub tax_accounts: Vec<String>,
    #[serde(default)]
    pub fx_on_payments: FxOnPayments,
    /// Document types whose customer invoices pass the credit check when posted (APAR-179).
    #[serde(default)]
    pub credit_check_doc_types: Vec<String>,
    /// Special-ledger indicators the payment run pays (requests, bills payable; APAR-126).
    #[serde(default)]
    pub run_special: Vec<String>,
    #[serde(default)]
    pub dunning_procedures: BTreeMap<String, crate::dunning::DunningProcedure>,
    #[serde(default)]
    pub dunning_keys: BTreeMap<String, crate::dunning::DunningKey>,
    #[serde(default)]
    pub dunning_block_reasons: BTreeMap<String, String>,
    /// Posting of interest per interest terms code (APAR-173).
    #[serde(default)]
    pub interest_rules: BTreeMap<String, crate::dunning::InterestRule>,
    /// Protest / return reasons of bills of exchange (APAR-048).
    #[serde(default)]
    pub bill_return_reasons: BTreeMap<String, String>,
    /// Installment terms (APAR-017): payment term code -> installments; a partner line with
    /// such a term is posted as one open item per installment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub installment_terms: BTreeMap<String, Vec<crate::installments::Installment>>,
    /// Net method for vendor cash discount (APAR-022); none = gross method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_method: Option<crate::net_discount::NetMethod>,
    /// Dispute cases on customer items (APAR-183 to APAR-187); none = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disputes: Option<crate::dispute::DisputeSettings>,
    /// Customer deductions and claims (APAR-188 to APAR-195); none = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deductions: Option<crate::deductions::DeductionSettings>,
}

// ---------------------------------------------------------------- records and state

/// Item data that can change after posting (APAR-023). `Some("")` removes a value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub house_bank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_bank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dunning_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dunning_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
}

impl ItemData {
    fn merge(&mut self, o: &ItemData) {
        let set = |a: &mut Option<String>, b: &Option<String>| {
            if b.is_some() {
                a.clone_from(b);
            }
        };
        set(&mut self.terms, &o.terms);
        set(&mut self.payment_method, &o.payment_method);
        set(&mut self.house_bank, &o.house_bank);
        set(&mut self.partner_bank, &o.partner_bank);
        set(&mut self.dunning_block, &o.dunning_block);
        set(&mut self.dunning_key, &o.dunning_key);
        set(&mut self.assignment, &o.assignment);
        set(&mut self.payee, &o.payee);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BillUse {
    /// Sold to a bank with recourse: contingent liability until due + protest days.
    Discounted,
    /// Given to a bank to collect.
    Collection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemRecord {
    /// Data of an item changed.
    Data { item: ItemRef, data: ItemData, user: String },
    /// Dunning level reached by an item in a dunning notice.
    Dunned { item: ItemRef, level: u32 },
    /// A dunning letter to a partner (per dunning area; a letter of its own for an item with a
    /// "separate" dunning key).
    Letter {
        partner: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        area: Option<String>,
        level: u32,
        #[serde(default, skip_serializing_if = "is_false")]
        legal: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        separate: Option<ItemRef>,
    },
    /// Interest calculated on the item up to this date (APAR-173).
    InterestTo { item: ItemRef, to: Date },
    /// Balance interest of an account (and partner) calculated up to this date (GL-169); a
    /// later run finds back-valued postings entered after it.
    BalanceInterestTo {
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partner: Option<String>,
        to: Date,
    },
    /// A bill of exchange was used; `liability_line` is this document's contingent
    /// liability line.
    BillUsed { bill: ItemRef, usage: BillUse, liability_line: Option<u32> },
    /// A dispute case was opened or resolved (APAR-183 to APAR-187).
    Dispute(Box<crate::dispute::DisputeEvent>),
    /// A deduction or claim step (APAR-188 to APAR-195).
    Deduction(Box<crate::deductions::DeductionEvent>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BillUsage {
    pub usage: BillUse,
    pub document: String,
    pub liability: Option<ItemRef>,
}

/// State derived from the documents' records; rebuilt and compared by the audit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AparState {
    /// Current data overrides per item.
    pub data: BTreeMap<ItemRef, ItemData>,
    /// Dunning level and date per item.
    pub dunning: BTreeMap<ItemRef, (u32, Date)>,
    /// Last letter per partner and dunning area ("" = none): date, level.
    pub letters: BTreeMap<(String, String), (Date, u32)>,
    /// Last letter of its own per item with a "separate" dunning key: date, level. Kept apart
    /// so it does not hold back the partner's normal letter (and the other way round).
    pub separate_letters: BTreeMap<ItemRef, (Date, u32)>,
    /// Interest calculated up to, per item and posting document (reversed documents drop out).
    pub interest: BTreeMap<ItemRef, BTreeMap<String, Date>>,
    /// Bills in use (discounted or at the bank for collection).
    pub bills: BTreeMap<ItemRef, BillUsage>,
}

impl AparState {
    pub fn apply(&mut self, docs: &BTreeMap<String, Document>, d: &Document) {
        for r in &d.records {
            match r {
                ItemRecord::Data { item, data, .. } => self.data.entry(item.clone()).or_default().merge(data),
                ItemRecord::Dunned { item, level } => {
                    self.dunning.insert(item.clone(), (*level, d.date));
                }
                ItemRecord::Letter { separate: Some(item), level, .. } => {
                    self.separate_letters.insert(item.clone(), (d.date, *level));
                }
                ItemRecord::Letter { partner, area, level, separate: None, .. } => {
                    self.letters.insert((partner.clone(), area.clone().unwrap_or_default()), (d.date, *level));
                }
                ItemRecord::InterestTo { item, to } => {
                    self.interest.entry(item.clone()).or_default().insert(d.number.clone(), *to);
                }
                ItemRecord::BalanceInterestTo { .. } | ItemRecord::Dispute(_) | ItemRecord::Deduction(_) => {}
                ItemRecord::BillUsed { bill, usage, liability_line } => {
                    let liability = liability_line.map(|line| ItemRef { document: d.number.clone(), line });
                    self.bills.insert(bill.clone(), BillUsage { usage: *usage, document: d.number.clone(), liability });
                }
            }
        }
        // A reversed interest posting can be calculated again; a reversed bill usage puts the
        // bill back in the portfolio. Dunning levels stay (the letter was sent).
        if let Some(orig) = d.reverses.as_ref().and_then(|n| docs.get(n)) {
            for r in &orig.records {
                match r {
                    ItemRecord::InterestTo { item, .. } => {
                        if let Some(m) = self.interest.get_mut(item) {
                            m.remove(&orig.number);
                            if m.is_empty() {
                                self.interest.remove(item);
                            }
                        }
                    }
                    ItemRecord::BillUsed { bill, .. } if self.bills.get(bill).is_some_and(|u| u.document == orig.number) => {
                        self.bills.remove(bill);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Date interest was last calculated to for an item.
    pub fn interest_to(&self, item: &ItemRef) -> Option<Date> {
        self.interest.get(item).and_then(|m| m.values().max().copied())
    }
}

/// Rebuild the derived state from the documents (audit).
pub fn rebuild(st: &State) -> AparState {
    let mut a = AparState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            a.apply(&st.documents, d);
        }
    }
    a
}

// ---------------------------------------------------------------- lookups

pub fn ledger<'a>(cfg: &'a Config, kind: AccountKind, indicator: &str) -> Option<&'a SpecialLedger> {
    cfg.apar.special_ledger.iter().find(|s| s.kind == kind && s.indicator == indicator)
}

pub fn ledger_or_refuse<'a>(cfg: &'a Config, kind: AccountKind, indicator: &str) -> R<&'a SpecialLedger> {
    ledger(cfg, kind, indicator).ok_or_else(|| Rejection::UnknownSpecial { kind, indicator: indicator.to_string() })
}

/// The special-ledger transaction of a line (by its indicator and account kind).
pub fn ledger_of<'a>(cfg: &'a Config, l: &Line) -> Option<&'a SpecialLedger> {
    let ind = l.special.as_deref()?;
    let kind = cfg.accounts.get(&l.account)?.kind;
    ledger(cfg, kind, ind)
}

pub fn class_of(cfg: &Config, l: &Line) -> Option<SpecialClass> {
    ledger_of(cfg, l).map(|s| s.class)
}

/// Special account of an indicator for a normal reconciliation account.
pub fn special_account(cfg: &Config, kind: AccountKind, indicator: &str, normal: &str) -> R<String> {
    let sl = ledger_or_refuse(cfg, kind, indicator)?;
    if sl.accounts.values().any(|a| a == normal) {
        return Ok(normal.to_string());
    }
    sl.accounts.get(normal).cloned().ok_or_else(|| Rejection::NoSpecialAccount { indicator: indicator.to_string(), account: normal.to_string() })
}

/// The normal reconciliation account behind a special account (or the account itself).
pub fn normal_account(cfg: &Config, l: &Line) -> String {
    if let Some(sl) = ledger_of(cfg, l) {
        if let Some((n, _)) = sl.accounts.iter().find(|(_, s)| **s == l.account) {
            return n.clone();
        }
    }
    l.account.clone()
}

/// Down payments are non-monetary: no valuation, no cash discount (APAR-032, APAR-033).
pub fn is_down_payment(cfg: &Config, l: &Line) -> bool {
    class_of(cfg, l) == Some(SpecialClass::DownPayment)
}

pub fn control<'a>(cfg: &'a Config, partner: Option<&str>) -> Option<&'a PartnerControl> {
    partner.and_then(|p| cfg.apar.partner_controls.get(p))
}

/// Current data of an item after changes: `Some("")` in a change means removed.
pub fn item_data<'a>(st: &'a State, item: &ItemRef) -> Option<&'a ItemData> {
    st.apar.data.get(item)
}

fn pick(changed: Option<&String>, original: Option<&String>) -> Option<String> {
    match changed {
        Some(v) if v.is_empty() => None,
        Some(v) => Some(v.clone()),
        None => original.cloned(),
    }
}

/// Payment terms of an item, after changes.
pub fn terms_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.terms.as_ref()), l.terms.as_ref())
}

pub fn dunning_block_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.dunning_block.as_ref()), l.ext.as_ref().and_then(|e| e.dunning_block.as_ref()))
}

pub fn dunning_key_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.dunning_key.as_ref()), l.ext.as_ref().and_then(|e| e.dunning_key.as_ref()))
}

pub fn payee_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.payee.as_ref()), l.ext.as_ref().and_then(|e| e.payee.as_ref()))
}

pub fn payment_method_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.payment_method.as_ref()), l.payment_method.as_ref())
}

pub fn house_bank_of(st: &State, item: &ItemRef, l: &Line) -> Option<String> {
    pick(item_data(st, item).and_then(|x| x.house_bank.as_ref()), l.ext.as_ref().and_then(|e| e.house_bank.as_ref()))
}

/// Value of an item: its amounts, or the noted value of a noted item.
pub fn value(l: &Line) -> (Decimal, Decimal, Decimal) {
    match &l.noted {
        Some(n) => (n.doc, n.local, n.group),
        None => (l.doc, l.local, l.group),
    }
}

// ---------------------------------------------------------------- posting checks

/// Checks and completions every posting passes before the common final checks.
pub(crate) fn finalise(cfg: &Config, st: &State, d: &mut crate::engine::Draft) -> R<()> {
    let reversal = d.reverses.is_some();
    crate::partners::check_blocks(cfg, d, reversal)?;
    if reversal {
        return Ok(());
    }
    resolve_special(cfg, d)?;
    crate::partners::check_lines(cfg, st, d)?;
    crate::partners::check_document(cfg, st, d)?;
    Ok(())
}

/// Special-ledger indicators: the line goes to the indicator's special account; a line typed
/// on a special account gets its indicator; noted and statistical indicators only through
/// their own transactions.
fn resolve_special(cfg: &Config, d: &mut crate::engine::Draft) -> R<()> {
    for l in &mut d.lines {
        let Some(acc) = cfg.accounts.get(&l.account) else { continue };
        let kind = acc.kind;
        if kind == AccountKind::Gl {
            if let Some(ind) = &l.special {
                return Err(Rejection::SpecialNotAllowed { indicator: ind.clone(), reason: "only on customer or vendor lines" });
            }
            continue;
        }
        let ind = match &l.special {
            Some(i) => i.clone(),
            None => {
                let found: Vec<&SpecialLedger> =
                    cfg.apar.special_ledger.iter().filter(|s| s.kind == kind && s.accounts.values().any(|a| *a == l.account)).collect();
                match found.as_slice() {
                    [] => continue,
                    [one] => one.indicator.clone(),
                    _ => {
                        return Err(Rejection::SpecialNotAllowed {
                            indicator: String::new(),
                            reason: "account of several indicators: give the indicator",
                        })
                    }
                }
            }
        };
        let sl = ledger_or_refuse(cfg, kind, &ind)?;
        l.account = special_account(cfg, kind, &ind, &l.account)?;
        l.special = Some(ind.clone());
        if sl.is_noted() && l.noted.is_none() && !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) {
            return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "a noted item is entered as a noted item" });
        }
        if sl.class == SpecialClass::Statistical && !d.statistical {
            return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "a statistical item is entered as a statistical posting" });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemRequest {
    NotedItem(crate::special::NotedItem),
    Statistical(crate::special::StatisticalPosting),
    DownPayment(crate::special::DownPayment),
    DownPaymentClearing(crate::special::DownPaymentClearing),
    Transfer(crate::special::Transfer),
    ValueAdjustment(crate::special::ValueAdjustment),
    WriteOff(crate::special::WriteOff),
    Provision(crate::special::ProvisionRun),
    ClearingEx(crate::settle::ClearingEx),
    ResetClearing(crate::settle::ResetClearing),
    ChangeData(crate::settle::ChangeData),
    Dunning(crate::dunning::DunningNotice),
    Interest(crate::dunning::InterestPosting),
    BalanceInterest(crate::dunning::BalanceInterestPosting),
    BillReceived(crate::bills::BillReceived),
    BillUsage(crate::bills::BillUsage),
    BillLiabilityReversal(crate::bills::BillLiabilityReversal),
    BillReturned(crate::bills::BillReturned),
    BillIssued(crate::bills::BillIssued),
    /// Open or resolve a dispute case (APAR-183 to APAR-187).
    Dispute(crate::dispute::DisputeRequest),
    /// Customer deductions and claims (APAR-188 to APAR-195).
    Deduction(crate::deductions::DeductionRequest),
}

impl ItemRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            ItemRequest::NotedItem(_) => "NotedItem",
            ItemRequest::Statistical(_) => "Statistical",
            ItemRequest::DownPayment(_) => "DownPayment",
            ItemRequest::DownPaymentClearing(_) => "DownPaymentClearing",
            ItemRequest::Transfer(_) => "Transfer",
            ItemRequest::ValueAdjustment(_) => "ValueAdjustment",
            ItemRequest::WriteOff(_) => "WriteOff",
            ItemRequest::Provision(_) => "Provision",
            ItemRequest::ClearingEx(_) => "Clearing",
            ItemRequest::ResetClearing(_) => "ResetClearing",
            ItemRequest::ChangeData(_) => "ChangeItem",
            ItemRequest::Dunning(_) => "Dunning",
            ItemRequest::Interest(_) => "Interest",
            ItemRequest::BalanceInterest(_) => "BalanceInterest",
            ItemRequest::BillReceived(_) => "BillReceived",
            ItemRequest::BillUsage(_) => "BillUsage",
            ItemRequest::BillLiabilityReversal(_) => "BillLiabilityReversal",
            ItemRequest::BillReturned(_) => "BillReturned",
            ItemRequest::BillIssued(_) => "BillIssued",
            ItemRequest::Dispute(_) => "Dispute",
            ItemRequest::Deduction(_) => "Deduction",
        }
    }
}

/// A clearing with extensions gets the same tax treatment as a plain clearing: the tax part
/// of a cash discount and the tax of a difference reason with a tax code. Those are worked
/// out at the table rate in the clearing currency, so a clearing with a typed rate or items of
/// another currency that would need them is refused rather than posted with wrong tax.
pub(crate) fn clearing_ex(cfg: &Config, st: &State, x: &crate::settle::ClearingEx) -> R<crate::engine::Draft> {
    clearing_ex_checked(cfg, st, x, false)
}

/// `clearing_ex` for a workflow that already decided its write-offs (see `clearing_approved`).
pub(crate) fn clearing_ex_approved(cfg: &Config, st: &State, x: &crate::settle::ClearingEx) -> R<crate::engine::Draft> {
    clearing_ex_checked(cfg, st, x, true)
}

fn clearing_ex_checked(cfg: &Config, st: &State, x: &crate::settle::ClearingEx, approved: bool) -> R<crate::engine::Draft> {
    let mut d = if approved {
        crate::clearing::clearing_approved(cfg, st, &x.clearing, &x.extra)?
    } else {
        crate::clearing::clearing_with(cfg, st, &x.clearing, &x.extra)?
    };
    let before = (d.lines.len(), d.tax_items.len());
    crate::tax::after_clearing(cfg, st, &x.clearing, &mut d)?;
    if (d.lines.len(), d.tax_items.len()) != before {
        let mut other_currency = false;
        for it in &x.clearing.items {
            let (doc, l) = crate::terms::item_line(st, it)?;
            other_currency |= doc.line_currency(l) != x.clearing.currency;
        }
        if x.extra.rate.is_some() || other_currency {
            return Err(Rejection::Tax(crate::tax::TaxRefusal::Unsupported(
                "tax on a cash discount or difference with a typed rate or items of another currency",
            )));
        }
    }
    Ok(d)
}

pub(crate) fn build(cfg: &Config, st: &State, r: &ItemRequest) -> R<crate::engine::Draft> {
    match r {
        ItemRequest::NotedItem(x) => crate::special::noted_item(cfg, st, x),
        ItemRequest::Statistical(x) => crate::special::statistical(cfg, st, x),
        ItemRequest::DownPayment(x) => crate::special::down_payment(cfg, st, x),
        ItemRequest::DownPaymentClearing(x) => crate::special::down_payment_clearing(cfg, st, x),
        ItemRequest::Transfer(x) => crate::special::transfer(cfg, st, x),
        ItemRequest::ValueAdjustment(x) => crate::special::value_adjustment(cfg, st, x),
        ItemRequest::WriteOff(x) => crate::special::write_off(cfg, st, x),
        ItemRequest::Provision(x) => crate::special::provision(cfg, st, x),
        ItemRequest::ClearingEx(x) => clearing_ex(cfg, st, x),
        ItemRequest::ResetClearing(x) => crate::settle::reset_clearing(cfg, st, x),
        ItemRequest::ChangeData(x) => crate::settle::change_data(cfg, st, x),
        ItemRequest::Dunning(x) => crate::dunning::notice(cfg, st, x),
        ItemRequest::Interest(x) => crate::dunning::interest_posting(cfg, st, x),
        ItemRequest::BalanceInterest(x) => crate::dunning::balance_interest_posting(cfg, st, x),
        ItemRequest::BillReceived(x) => crate::bills::received(cfg, st, x),
        ItemRequest::BillUsage(x) => crate::bills::usage(cfg, st, x),
        ItemRequest::BillLiabilityReversal(x) => crate::bills::liability_reversal(cfg, st, x),
        ItemRequest::BillReturned(x) => crate::bills::returned(cfg, st, x),
        ItemRequest::BillIssued(x) => crate::bills::issued(cfg, st, x),
        ItemRequest::Dispute(x) => crate::dispute::post(cfg, st, x),
        ItemRequest::Deduction(x) => crate::deductions::post(cfg, st, x),
    }
}
