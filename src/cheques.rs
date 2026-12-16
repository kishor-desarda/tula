//! Cheque register (the payables and receivables spec WP6/WP7: APAR-102, 136-141, 156, 157).
//!
//! Outgoing cheques: numbers come from lots per house bank account and are given to a payment
//! when it posts (payment with cheque) or afterwards (cheque written by hand). A cheque is
//! voided with a reason (unused leaf, spoiled print, lost cheque), reissued under a new number
//! for the same payment, or cancelled together with its payment (reversal). It is cashed when
//! the bank statement clears its payment line on the outgoing clearing account, and stale when
//! it has not been cashed within its validity.
//!
//! Incoming cheques: post-dated cheques are held in the register (no posting, like a noted
//! item) until their date; a deposit posts the customer payment against the cheques-in-hand
//! account and records the cheque number, so a return can find it.
//!
//! Every register change is an event on a document (non-value events on a change document),
//! so the register is re-derived from the documents like everything else.

use crate::engine::{reversal, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChequeKey {
    pub lot: String,
    pub number: String,
}

/// A post-dated cheque received from a partner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pdc {
    pub id: String,
    /// Date received.
    pub date: Date,
    /// Customer (or vendor) account and partner who gave the cheque.
    pub account: String,
    pub partner: String,
    pub cheque: String,
    /// Drawer's bank.
    #[serde(default)]
    pub bank: Option<String>,
    pub amount: Decimal,
    pub currency: String,
    /// Date on the cheque: it may not be deposited before.
    pub due: Date,
    /// Items it is meant to pay.
    #[serde(default)]
    pub items: Vec<ItemRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChequeEvent {
    Issued {
        lot: String,
        number: String,
        /// Payment document; None = the document carrying the event.
        #[serde(default)]
        payment: Option<String>,
        amount: Decimal,
        currency: String,
        #[serde(default)]
        partner: Option<String>,
        /// Written by hand.
        #[serde(default)]
        manual: bool,
    },
    Voided {
        lot: String,
        number: String,
        reason: String,
    },
    PdcReceived(Pdc),
    PdcCancelled {
        id: String,
        reason: String,
    },
    /// A received cheque deposited with this document (from the post-dated register or not).
    Deposited {
        cheque: String,
        #[serde(default)]
        pdc: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChequeRequest {
    /// Payment with cheque: the clearing posts the payment (money out); the cheque gets the
    /// given number or the next free one of the lot (default: the first lot of the payment's
    /// bank account with a free number).
    Pay {
        clearing: Clearing,
        #[serde(default)]
        lot: Option<String>,
        #[serde(default)]
        number: Option<String>,
        /// Deduct the partner's payment-time withholding: the cheque is written for what is
        /// left after the tax (as the payment run's proposal shows it).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        withholding: bool,
    },
    /// A cheque written by hand for a payment already posted.
    Manual { payment: String, lot: String, number: String, date: Date },
    /// Void a leaf that pays nothing (unused, spoiled in printing, page overflow).
    Void { lot: String, number: String, reason: String, date: Date },
    /// Void an issued, uncashed cheque and give its payment a new number.
    Reissue {
        lot: String,
        number: String,
        reason: String,
        date: Date,
        #[serde(default)]
        new_lot: Option<String>,
        #[serde(default)]
        new_number: Option<String>,
    },
    /// Void an issued, uncashed cheque and reverse its payment: the paid items open again.
    Cancel { lot: String, number: String, reason: String, reversal_reason: String, date: Date },
    /// Hold a post-dated cheque received (no posting).
    PdcReceive(Pdc),
    /// Give a post-dated cheque back / cancel it.
    PdcCancel { id: String, reason: String, date: Date },
    /// Deposit a received cheque: the clearing posts the partner payment against the
    /// cheques-in-hand account (the clearing's bank account).
    Deposit {
        clearing: Clearing,
        cheque: String,
        #[serde(default)]
        pdc: Option<String>,
    },
    /// A received cheque that is also a bill of exchange (APAR-050): posted as a bill received
    /// (the invoices move to the bill indicator's special account, the cheque number as the
    /// bill's assignment) and entered in the cheque register. A bounced cheque/bill is
    /// reversed with its document: the invoices open again and the register forgets it.
    ChequeBill { bill: crate::bills::BillReceived, cheque: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cheque {
    pub key: ChequeKey,
    pub payment: Option<String>,
    pub amount: Decimal,
    pub currency: String,
    pub partner: Option<String>,
    pub issued: Option<Date>,
    pub manual: bool,
    /// Date and reason.
    pub voided: Option<(Date, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdcEntry {
    pub pdc: Pdc,
    /// Deposit document.
    pub deposited: Option<String>,
    pub cancelled: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Register {
    pub cheques: BTreeMap<ChequeKey, Cheque>,
    /// The live (not voided) cheque of each payment document.
    pub by_payment: BTreeMap<String, ChequeKey>,
    pub pdcs: BTreeMap<String, PdcEntry>,
    /// Deposit documents per received cheque number.
    pub received: BTreeMap<String, Vec<String>>,
}

pub const REVERSED: &str = "payment reversed";

impl Register {
    pub fn apply(&mut self, d: &Document) {
        for e in &d.cheques {
            match e {
                ChequeEvent::Issued { lot, number, payment, amount, currency, partner, manual } => {
                    let key = ChequeKey { lot: lot.clone(), number: number.clone() };
                    let payment = payment.clone().unwrap_or_else(|| d.number.clone());
                    self.by_payment.insert(payment.clone(), key.clone());
                    self.cheques.insert(
                        key.clone(),
                        Cheque {
                            key,
                            payment: Some(payment),
                            amount: *amount,
                            currency: currency.clone(),
                            partner: partner.clone(),
                            issued: Some(d.date),
                            manual: *manual,
                            voided: None,
                        },
                    );
                }
                ChequeEvent::Voided { lot, number, reason } => {
                    let key = ChequeKey { lot: lot.clone(), number: number.clone() };
                    let c = self.cheques.entry(key.clone()).or_insert_with(|| Cheque {
                        key: key.clone(),
                        payment: None,
                        amount: Decimal::ZERO,
                        currency: d.currency.clone(),
                        partner: None,
                        issued: None,
                        manual: false,
                        voided: None,
                    });
                    c.voided = Some((d.date, reason.clone()));
                    if let Some(p) = &c.payment {
                        if self.by_payment.get(p) == Some(&key) {
                            self.by_payment.remove(p);
                        }
                    }
                }
                ChequeEvent::PdcReceived(p) => {
                    self.pdcs.insert(p.id.clone(), PdcEntry { pdc: p.clone(), deposited: None, cancelled: None });
                }
                ChequeEvent::PdcCancelled { id, reason } => {
                    if let Some(e) = self.pdcs.get_mut(id) {
                        e.cancelled = Some(reason.clone());
                    }
                }
                ChequeEvent::Deposited { cheque, pdc } => {
                    self.received.entry(cheque.clone()).or_default().push(d.number.clone());
                    if let Some(e) = pdc.as_ref().and_then(|id| self.pdcs.get_mut(id)) {
                        e.deposited = Some(d.number.clone());
                    }
                }
            }
        }
        // A payment reversed by any route takes its cheque with it; a reversed deposit puts a
        // post-dated cheque back on hold.
        if let Some(orig) = &d.reverses {
            if let Some(key) = self.by_payment.remove(orig) {
                if let Some(c) = self.cheques.get_mut(&key) {
                    c.voided.get_or_insert((d.date, REVERSED.to_string()));
                }
            }
            for docs in self.received.values_mut() {
                docs.retain(|x| x != orig);
            }
            self.received.retain(|_, v| !v.is_empty());
            for e in self.pdcs.values_mut() {
                if e.deposited.as_deref() == Some(orig.as_str()) {
                    e.deposited = None;
                }
            }
        }
    }

    pub fn live(&self, key: &ChequeKey) -> Option<&Cheque> {
        self.cheques.get(key).filter(|c| c.voided.is_none() && c.payment.is_some())
    }

    /// Live cheques with this number (any lot).
    pub fn by_number(&self, number: &str) -> Vec<&Cheque> {
        self.cheques.values().filter(|c| c.key.number == number && c.voided.is_none() && c.payment.is_some()).collect()
    }
}

/// The register re-derived from the documents agrees with the state's.
pub fn audit(st: &State) -> Result<(), String> {
    let mut r = Register::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        r.apply(d);
    }
    if r != st.register {
        return Err("cheque register differs from the documents".into());
    }
    for (p, k) in &r.by_payment {
        if !st.documents.contains_key(p) {
            return Err(format!("cheque {k:?} pays a missing document {p}"));
        }
    }
    Ok(())
}

/// The payment line (bank side) of a payment document.
pub fn payment_line(st: &State, payment: &str) -> Option<ItemRef> {
    let d = st.documents.get(payment)?;
    d.lines.iter().find(|l| l.role == LineRole::Payment).map(|l| ItemRef { document: d.number.clone(), line: l.no })
}

/// Cashed: the payment line on the outgoing clearing account was cleared by the bank
/// statement (not by a reversal). Date of encashment.
pub fn cashed(st: &State, c: &Cheque) -> Option<Date> {
    let it = payment_line(st, c.payment.as_deref()?)?;
    let (by, on) = st.cleared.get(&it)?;
    st.documents.get(by).filter(|d| d.reverses.is_none()).map(|_| *on)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChequeState {
    Issued,
    Cashed(Date),
    Voided,
    /// Issued, not cashed and older than its validity.
    Stale,
}

pub fn state_of(cfg: &Config, st: &State, c: &Cheque, on: Date) -> ChequeState {
    if c.voided.is_some() || c.payment.is_none() {
        return ChequeState::Voided;
    }
    if let Some(d) = cashed(st, c) {
        return ChequeState::Cashed(d);
    }
    match (c.issued, cfg.banking.cheque_validity_days) {
        (Some(i), Some(validity)) if i.add_days(validity) < on => ChequeState::Stale,
        _ => ChequeState::Issued,
    }
}

/// Cheques issued and not cashed beyond their validity: to be cancelled (APAR-141).
pub fn stale<'a>(cfg: &Config, st: &'a State, on: Date) -> Vec<&'a Cheque> {
    st.register.cheques.values().filter(|c| state_of(cfg, st, c, on) == ChequeState::Stale).collect()
}

/// Post-dated cheques on hold whose date has come (to be deposited).
pub fn pdc_due(st: &State, on: Date) -> Vec<&Pdc> {
    st.register.pdcs.values().filter(|e| e.deposited.is_none() && e.cancelled.is_none() && e.pdc.due <= on).map(|e| &e.pdc).collect()
}

fn err(number: &str, reason: &'static str) -> Rejection {
    Rejection::Cheque { number: number.to_string(), reason }
}

fn lot<'a>(cfg: &'a Config, id: &str) -> R<&'a crate::banking::ChequeLot> {
    cfg.banking.cheque_lots.iter().find(|l| l.id == id).ok_or_else(|| err(id, "unknown cheque lot")).and_then(printable)
}

/// A lot whose printed width is beyond any document number is a configuration error, refused
/// before it reaches the formatter (which panics on very large widths; docs/robustness.md).
fn printable(l: &crate::banking::ChequeLot) -> R<&crate::banking::ChequeLot> {
    if l.digits > crate::engine::MAX_NUMBER_DIGITS as usize {
        return Err(err(&l.id, "cheque lot printed with more than 64 digits"));
    }
    Ok(l)
}

/// Number formatted as the lot prints it, if it is in the lot and was never used.
fn free(st: &State, l: &crate::banking::ChequeLot, number: &str) -> R<String> {
    let n = l.contains(number).ok_or_else(|| err(number, "not in the lot"))?;
    let f = l.format(n);
    if st.register.cheques.contains_key(&ChequeKey { lot: l.id.clone(), number: f.clone() }) {
        return Err(err(number, "number already used"));
    }
    Ok(f)
}

fn next_free(st: &State, l: &crate::banking::ChequeLot) -> Option<String> {
    (l.from..=l.to).map(|n| l.format(n)).find(|f| !st.register.cheques.contains_key(&ChequeKey { lot: l.id.clone(), number: f.clone() }))
}

/// Lot and number for a new cheque on `account`.
fn assign(cfg: &Config, st: &State, account: &str, lot_id: Option<&str>, number: Option<&str>) -> R<(String, String)> {
    let lots: Vec<&crate::banking::ChequeLot> = match lot_id {
        Some(id) => {
            let l = lot(cfg, id)?;
            if l.bank_account != account {
                return Err(err(id, "lot of another bank account"));
            }
            vec![l]
        }
        None => cfg.banking.cheque_lots.iter().filter(|l| l.bank_account == account).collect(),
    };
    if lots.is_empty() {
        return Err(err(account, "no cheque lot for the bank account"));
    }
    for l in lots {
        let l = printable(l)?;
        match number {
            Some(n) => return Ok((l.id.clone(), free(st, l, n)?)),
            None => {
                if let Some(n) = next_free(st, l) {
                    return Ok((l.id.clone(), n));
                }
            }
        }
    }
    Err(err(account, "cheque lot used up"))
}

fn reason_known(cfg: &Config, number: &str, reason: &str) -> R<()> {
    if cfg.banking.void_reasons.contains_key(reason) {
        Ok(())
    } else {
        Err(err(number, "unknown void reason"))
    }
}

/// Issued, uncashed cheque (for reissue and cancel).
fn open_cheque<'a>(st: &'a State, lot: &str, number: &str) -> R<&'a Cheque> {
    let key = ChequeKey { lot: lot.to_string(), number: number.to_string() };
    let c = st.register.live(&key).ok_or_else(|| err(number, "not an issued cheque"))?;
    if cashed(st, c).is_some() {
        return Err(err(number, "already cashed"));
    }
    Ok(c)
}

fn event_draft(date: Date, currency: &str, text: String, events: Vec<ChequeEvent>) -> Draft {
    Draft { doc_type: DOC_CHANGE.to_string(), date, currency: currency.to_string(), text, cheques: events, ..Draft::default() }
}

pub(crate) fn post(cfg: &Config, st: &State, r: &ChequeRequest) -> R<Draft> {
    match r {
        ChequeRequest::Pay { clearing, lot, number, withholding } => {
            let mut d = if *withholding {
                let tp =
                    crate::tax::TaxPayment { clearing: clearing.clone(), charges: vec![], withholding: true, wht_base: None, customer_wht: vec![] };
                crate::tax::post(cfg, st, &crate::tax::TaxRequest::Payment(Box::new(tp)))?
            } else {
                crate::clearing::clearing(cfg, st, clearing)?
            };
            let currency = d.currency.clone();
            let bank = d
                .lines
                .iter_mut()
                .find(|l| l.role == LineRole::Payment && l.doc < Decimal::ZERO)
                .ok_or_else(|| err("", "a cheque pays money out"))?;
            let (lot, number) = assign(cfg, st, &bank.account, lot.as_deref(), number.as_deref())?;
            // The cheque number is the assignment of the payment line: the statement finds it.
            bank.assignment.get_or_insert_with(|| number.clone());
            let amount = -bank.doc;
            d.cheques.push(ChequeEvent::Issued { lot, number, payment: None, amount, currency, partner: clearing.partner.clone(), manual: false });
            Ok(d)
        }
        ChequeRequest::Manual { payment, lot, number, date } => {
            let doc = st.documents.get(payment).ok_or_else(|| Rejection::DocumentNotFound(payment.clone()))?;
            if doc.reverses.is_some() || st.reversed.contains(payment) {
                return Err(err(number, REVERSED));
            }
            let b = doc
                .lines
                .iter()
                .find(|l| l.role == LineRole::Payment && l.doc < Decimal::ZERO)
                .ok_or_else(|| err(number, "not an outgoing payment"))?;
            if st.register.by_payment.contains_key(payment) {
                return Err(err(number, "the payment already has a cheque"));
            }
            let (lot, number) = assign(cfg, st, &b.account, Some(lot), Some(number))?;
            let partner = doc.lines.iter().find_map(|l| l.partner.clone());
            let text = format!("Cheque {number} for payment {payment}");
            let ev = ChequeEvent::Issued {
                lot,
                number,
                payment: Some(payment.clone()),
                amount: -b.doc,
                currency: doc.currency.clone(),
                partner,
                manual: true,
            };
            Ok(event_draft(*date, &doc.currency, text, vec![ev]))
        }
        ChequeRequest::Void { lot: lot_id, number, reason, date } => {
            reason_known(cfg, number, reason)?;
            let l = lot(cfg, lot_id)?;
            let n = l.contains(number).ok_or_else(|| err(number, "not in the lot"))?;
            let key = ChequeKey { lot: lot_id.clone(), number: l.format(n) };
            if let Some(c) = st.register.cheques.get(&key) {
                if c.voided.is_some() {
                    return Err(err(number, "already void"));
                }
                return Err(err(number, "issued: reissue it or cancel the payment"));
            }
            let text = format!("Cheque {} void", key.number);
            let ev = ChequeEvent::Voided { lot: key.lot, number: key.number, reason: reason.clone() };
            Ok(event_draft(*date, &cfg.local_currency, text, vec![ev]))
        }
        ChequeRequest::Reissue { lot, number, reason, date, new_lot, new_number } => {
            reason_known(cfg, number, reason)?;
            let c = open_cheque(st, lot, number)?;
            let payment = c.payment.clone().unwrap_or_default();
            let account = payment_line(st, &payment)
                .and_then(|it| crate::terms::item_line(st, &it).ok().map(|(_, l)| l.account.clone()))
                .ok_or_else(|| err(number, "not an outgoing payment"))?;
            let (nl, nn) = assign(cfg, st, &account, Some(new_lot.as_deref().unwrap_or(lot)), new_number.as_deref())?;
            let text = format!("Cheque {number} reissued as {nn}");
            let evs = vec![
                ChequeEvent::Voided { lot: lot.clone(), number: number.clone(), reason: reason.clone() },
                ChequeEvent::Issued {
                    lot: nl,
                    number: nn,
                    payment: Some(payment),
                    amount: c.amount,
                    currency: c.currency.clone(),
                    partner: c.partner.clone(),
                    manual: false,
                },
            ];
            Ok(event_draft(*date, &c.currency, text, evs))
        }
        ChequeRequest::Cancel { lot, number, reason, reversal_reason, date } => {
            reason_known(cfg, number, reason)?;
            let c = open_cheque(st, lot, number)?;
            let payment = c.payment.clone().unwrap_or_default();
            let mut d = reversal(cfg, st, &Reversal { date: *date, document: payment, reason: reversal_reason.clone() })?;
            d.cheques.push(ChequeEvent::Voided { lot: lot.clone(), number: number.clone(), reason: reason.clone() });
            Ok(d)
        }
        ChequeRequest::PdcReceive(p) => {
            if p.amount <= Decimal::ZERO {
                return Err(Rejection::NotPositive("cheque amount"));
            }
            if p.id.trim().is_empty() || p.cheque.trim().is_empty() {
                return Err(Rejection::HeaderFieldRequired { field: "cheque" });
            }
            if st.register.pdcs.contains_key(&p.id) {
                return Err(err(&p.cheque, "post-dated cheque already recorded"));
            }
            let acc = crate::engine::account(cfg, &p.account)?;
            if acc.kind == AccountKind::Gl {
                return Err(Rejection::WrongAccountKind { account: p.account.clone(), expected: AccountKind::Customer });
            }
            crate::engine::check_scale(cfg, &p.currency, p.amount)?;
            for it in &p.items {
                if !st.open.contains(it) {
                    return Err(Rejection::ItemNotOpen(it.clone()));
                }
                let (d, l) = crate::terms::item_line(st, it)?;
                if l.account != p.account || l.partner.as_deref() != Some(p.partner.as_str()) || d.currency != p.currency {
                    return Err(Rejection::ItemMismatch { item: it.clone(), reason: "not an item of the cheque's partner" });
                }
            }
            let text = format!("Post-dated cheque {} of {} due {}", p.cheque, p.partner, p.due);
            Ok(event_draft(p.date, &p.currency, text, vec![ChequeEvent::PdcReceived(p.clone())]))
        }
        ChequeRequest::PdcCancel { id, reason, date } => {
            let e = st.register.pdcs.get(id).ok_or_else(|| err(id, "no such post-dated cheque"))?;
            if e.deposited.is_some() || e.cancelled.is_some() {
                return Err(err(&e.pdc.cheque, "post-dated cheque not on hold"));
            }
            let text = format!("Post-dated cheque {} returned", e.pdc.cheque);
            Ok(event_draft(*date, &e.pdc.currency, text, vec![ChequeEvent::PdcCancelled { id: id.clone(), reason: reason.clone() }]))
        }
        ChequeRequest::Deposit { clearing, cheque, pdc } => {
            if cheque.trim().is_empty() {
                return Err(Rejection::HeaderFieldRequired { field: "cheque" });
            }
            if let Some(id) = pdc {
                let e = st.register.pdcs.get(id).ok_or_else(|| err(cheque, "no such post-dated cheque"))?;
                if e.deposited.is_some() || e.cancelled.is_some() {
                    return Err(err(cheque, "post-dated cheque not on hold"));
                }
                if clearing.date < e.pdc.due {
                    return Err(err(cheque, "post-dated cheque not yet due"));
                }
                let amount = clearing.bank.as_ref().map(|b| b.1);
                if e.pdc.cheque != *cheque
                    || e.pdc.partner != clearing.partner.clone().unwrap_or_default()
                    || e.pdc.account != clearing.account
                    || e.pdc.currency != clearing.currency
                    || amount != Some(e.pdc.amount)
                {
                    return Err(err(cheque, "deposit differs from the post-dated cheque"));
                }
            }
            let mut d = crate::clearing::clearing(cfg, st, clearing)?;
            let bank = d
                .lines
                .iter_mut()
                .find(|l| l.role == LineRole::Payment && l.doc > Decimal::ZERO)
                .ok_or_else(|| err(cheque, "a deposit brings money in"))?;
            bank.text.get_or_insert_with(|| format!("Cheque {cheque}"));
            d.cheques.push(ChequeEvent::Deposited { cheque: cheque.clone(), pdc: pdc.clone() });
            Ok(d)
        }
        ChequeRequest::ChequeBill { bill, cheque } => {
            if cheque.trim().is_empty() {
                return Err(Rejection::HeaderFieldRequired { field: "cheque" });
            }
            if st.register.received.contains_key(cheque) {
                return Err(err(cheque, "cheque already received"));
            }
            let mut b = bill.clone();
            b.bill_number.get_or_insert_with(|| cheque.clone());
            let mut d = crate::bills::received(cfg, st, &b)?;
            if let Some(l) = d.lines.iter_mut().find(|l| l.special.as_deref() == Some(bill.indicator.as_str())) {
                l.text = Some(format!("Cheque/bill {cheque} due {}", bill.due_date));
            }
            d.cheques.push(ChequeEvent::Deposited { cheque: cheque.clone(), pdc: None });
            Ok(d)
        }
    }
}

/// Deposit slip: one deposit request per cheque (each cheque its own document, so a returned
/// cheque reverses alone); all carry the slip id as assignment of the cheques-in-hand line,
/// so the bank credit for the slip clears them together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositSlip {
    pub id: String,
    pub date: Date,
    pub doc_type: String,
    pub currency: String,
    /// Cheques-in-hand (incoming cheque clearing) account.
    pub account: String,
    pub cheques: Vec<DepositCheque>,
    #[serde(default)]
    pub user_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositCheque {
    pub cheque: String,
    pub account: String,
    pub partner: String,
    pub amount: Decimal,
    /// Items paid; none = payment on account.
    #[serde(default)]
    pub items: Vec<ItemRef>,
    #[serde(default)]
    pub pdc: Option<String>,
}

pub fn deposit_requests(slip: &DepositSlip) -> Vec<Request> {
    slip.cheques
        .iter()
        .map(|c| {
            Request::Cheque(ChequeRequest::Deposit {
                clearing: Clearing {
                    date: slip.date,
                    doc_type: slip.doc_type.clone(),
                    currency: slip.currency.clone(),
                    account: c.account.clone(),
                    partner: Some(c.partner.clone()),
                    items: c.items.clone(),
                    bank: Some((slip.account.clone(), c.amount)),
                    mode: if c.items.is_empty() { ClearingMode::OnAccount } else { ClearingMode::Full },
                    user_group: slip.user_group.clone(),
                    reason: None,
                    text: format!("Cheque {}", c.cheque),
                    reference: Some(c.cheque.clone()),
                    assignment: Some(slip.id.clone()),
                    discount_override: vec![],
                    payment_run: false,
                },
                cheque: c.cheque.clone(),
                pdc: c.pdc.clone(),
            })
        })
        .collect()
}
