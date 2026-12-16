//! Bills of exchange on the special ledger (the payables and receivables spec WP8): a bill received from a
//! customer settles the invoices and opens a bill item due at maturity; it can be discounted
//! at a bank (with recourse: a contingent liability until due date plus protest days), sent for
//! collection or forfaited (without recourse); at maturity the liability is reversed; a
//! protested bill reopens the claim on the customer with the charges. A bill payable to a
//! vendor settles the vendor's invoices and is paid at maturity.

use crate::engine::{account, determine_side, new_line, Draft};
use crate::items::{self, BillUse, ItemRecord, SpecialClass};
use crate::model::*;
use crate::special::{amounts, mirror, open_item, partner_role};
use crate::state::State;
use crate::terms::item_line;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// Bill of exchange received from a customer (APAR-043, 044, 050) or issued to a vendor
/// (APAR-049): the invoices are settled and the bill item opens, due at `due_date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillReceived {
    pub date: Date,
    pub doc_type: String,
    pub account: String,
    pub partner: String,
    pub indicator: String,
    /// Invoices the bill settles (a smaller bill leaves the rest open on the first invoice).
    #[serde(default)]
    pub items: Vec<ItemRef>,
    /// Bill request (noted item) the bill answers; it is cleared.
    #[serde(default)]
    pub request: Option<ItemRef>,
    pub currency: String,
    /// Positive bill amount.
    pub amount: Decimal,
    pub due_date: Date,
    /// Drawee / bill number, kept as the item's assignment.
    #[serde(default)]
    pub bill_number: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// A bill payable issued to a vendor has the same data.
pub type BillIssued = BillReceived;

fn bill_ledger<'a>(cfg: &'a Config, kind: AccountKind, ind: &str) -> R<&'a items::SpecialLedger> {
    let sl = items::ledger_or_refuse(cfg, kind, ind)?;
    if sl.class != SpecialClass::Bill {
        return Err(Rejection::SpecialNotAllowed { indicator: ind.to_string(), reason: "not a bill-of-exchange indicator" });
    }
    Ok(sl)
}

pub(crate) fn received(cfg: &Config, st: &State, r: &BillReceived) -> R<Draft> {
    let kind = account(cfg, &r.account)?.kind;
    if kind == AccountKind::Gl {
        return Err(Rejection::WrongAccountKind { account: r.account.clone(), expected: AccountKind::Customer });
    }
    bill_ledger(cfg, kind, &r.indicator)?;
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    if r.items.is_empty() && r.request.is_none() {
        return Err(Rejection::NothingToClear);
    }
    let sign = if kind == AccountKind::Customer { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
    let mut lines = Vec::new();
    let mut own = Vec::new();
    let mut clears = Vec::new();
    let mut latest = r.date;
    let mut sd = Decimal::ZERO;
    for it in &r.items {
        let (d, l) = open_item(st, it)?;
        if l.account != r.account || l.partner.as_deref() != Some(r.partner.as_str()) || l.special.is_some() {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "not an item of this partner and account" });
        }
        if d.currency != r.currency {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other currency" });
        }
        latest = latest.max(d.date);
        sd += l.doc;
        clears.push(it.clone());
        own.push(lines.len());
        lines.push(mirror(l, LineRole::Clearing));
    }
    if let Some(req) = &r.request {
        let (_, rl) = open_item(st, req)?;
        let ok =
            items::ledger_of(cfg, rl).is_some_and(|s| s.class == SpecialClass::Request && (s.targets.is_empty() || s.targets.contains(&r.indicator)));
        if !ok || rl.partner.as_deref() != Some(r.partner.as_str()) {
            return Err(Rejection::ItemMismatch { item: req.clone(), reason: "not a bill request of this partner" });
        }
        clears.push(req.clone());
    }
    let (bd, bl, bg) = amounts(cfg, &r.doc_type, &r.currency, r.date, None, sign * r.amount)?;
    if !r.items.is_empty() && (sign * bd > sign * sd) {
        return Err(Rejection::ItemMismatch {
            item: r.items.first().cloned().unwrap_or(ItemRef { document: String::new(), line: 0 }),
            reason: "bill larger than the invoices",
        });
    }
    let mut b = new_line(partner_role(kind), items::special_account(cfg, kind, &r.indicator, &r.account)?);
    b.partner = Some(r.partner.clone());
    b.special = Some(r.indicator.clone());
    (b.doc, b.local, b.group) = (bd, bl, bg);
    b.baseline = Some(r.due_date);
    b.assignment = r.bill_number.clone();
    b.invoice_ref = r.items.first().cloned();
    b.text = Some(format!("Bill of exchange due {}", r.due_date));
    lines.push(b);
    if !r.items.is_empty() && sd != bd {
        // The invoices' rest stays open on the partner, referring to the first invoice; the
        // company-currency remainder of the settled part is realised.
        let rest_doc = sd - bd;
        let (_, rl, rg) = amounts(cfg, &r.doc_type, &r.currency, r.date, None, rest_doc)?;
        let mut p = new_line(partner_role(kind), r.account.clone());
        p.partner = Some(r.partner.clone());
        (p.doc, p.local, p.group) = (rest_doc, rl, rg);
        p.invoice_ref = r.items.first().cloned();
        p.baseline = Some(r.date);
        lines.push(p);
    }
    let (fl, fg) = lines.iter().fold((Decimal::ZERO, Decimal::ZERO), |s, l| (s.0 + l.local, s.1 + l.group));
    push_fx(cfg, &r.currency, &mut lines, -fl, -fg)?;
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Bill of exchange {}", r.partner) } else { r.text.clone() },
        lines,
        clears,
        clears_own: own,
        clearing_date: Some(latest),
        payment: true,
        ..Draft::default()
    })
}

pub(crate) fn issued(cfg: &Config, st: &State, r: &BillIssued) -> R<Draft> {
    received(cfg, st, r)
}

/// Company/group currency remainder of a document in foreign currency: realised difference.
fn push_fx(cfg: &Config, cur: &str, lines: &mut Vec<Line>, il: Decimal, ig: Decimal) -> R<()> {
    let (il, ig) = if cur == cfg.local_currency {
        // Company-currency document: a company-currency remainder is rounding. A group-currency
        // remainder of up to a minor unit per line is translation rounding too; a larger one
        // comes from the group rate moving since the invoices and is realised in group currency
        // only, as clearing does.
        let tolerance = crate::engine::minor(crate::engine::decimals(cfg, &cfg.group_currency)?) * Decimal::from(lines.len());
        if ig.abs() <= tolerance {
            return Ok(());
        }
        (Decimal::ZERO, ig)
    } else {
        (il, ig)
    };
    for (l, g) in [(il, Decimal::ZERO), (Decimal::ZERO, ig)] {
        if l.is_zero() && g.is_zero() {
            continue;
        }
        let credit = l < Decimal::ZERO || (l.is_zero() && g < Decimal::ZERO);
        let mut x = new_line(LineRole::ExchangeRealised, determine_side(cfg, AutoKey::RealisedExchange, None, credit)?);
        (x.local, x.group) = (l, g);
        lines.push(x);
    }
    Ok(())
}

/// How a bill is used (APAR-045, APAR-046).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Usage {
    /// Sold to the bank with recourse: money less charges; contingent liability.
    Discounting { bank: String, charges: Decimal, charges_account: String, liability_account: String },
    /// Sent to the bank to collect: the bill moves to "bills for collection"; contingent
    /// liability until paid.
    Collection { collection_account: String, liability_account: String },
    /// Sold without recourse: the bill is settled at once.
    Forfaiting { bank: String, charges: Decimal, charges_account: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillUsage {
    pub date: Date,
    pub doc_type: String,
    pub bill: ItemRef,
    pub usage: Usage,
    #[serde(default)]
    pub text: String,
}

fn bill_item<'a>(cfg: &Config, st: &'a State, it: &ItemRef) -> R<(&'a Document, &'a Line)> {
    let (d, l) = open_item(st, it)?;
    if items::class_of(cfg, l) != Some(SpecialClass::Bill) {
        return Err(Rejection::ItemMismatch { item: it.clone(), reason: "not a bill of exchange" });
    }
    Ok((d, l))
}

pub(crate) fn usage(cfg: &Config, st: &State, r: &BillUsage) -> R<Draft> {
    let (d, l) = bill_item(cfg, st, &r.bill)?;
    if l.doc <= Decimal::ZERO {
        return Err(Rejection::ItemMismatch { item: r.bill.clone(), reason: "only a bill receivable is used" });
    }
    if st.apar.bills.contains_key(&r.bill) {
        return Err(Rejection::ItemMismatch { item: r.bill.clone(), reason: "bill already in use" });
    }
    let cur = d.currency.clone();
    let line = |role: LineRole, acc: &str, doc: Decimal| -> R<Line> {
        let mut x = new_line(role, acc.to_string());
        (x.doc, x.local, x.group) = amounts(cfg, &r.doc_type, &cur, r.date, None, doc)?;
        Ok(x)
    };
    let mut lines = Vec::new();
    let mut records = Vec::new();
    let mut clears = Vec::new();
    let mut own = Vec::new();
    match &r.usage {
        Usage::Discounting { bank, charges, charges_account, liability_account } => {
            if *charges < Decimal::ZERO || *charges >= l.doc {
                return Err(Rejection::NotPositive("money received"));
            }
            lines.push(line(LineRole::Payment, bank, l.doc - *charges)?);
            if !charges.is_zero() {
                lines.push(line(LineRole::Entered, charges_account, *charges)?);
            }
            let mut li = line(LineRole::Entered, liability_account, -l.doc)?;
            li.assignment = Some(format!("{}/{}", r.bill.document, r.bill.line));
            li.partner = l.partner.clone();
            lines.push(li);
            records.push(ItemRecord::BillUsed { bill: r.bill.clone(), usage: BillUse::Discounted, liability_line: u32::try_from(lines.len()).ok() });
        }
        Usage::Collection { collection_account, liability_account } => {
            lines.push(line(LineRole::Entered, collection_account, l.doc)?);
            let mut li = line(LineRole::Entered, liability_account, -l.doc)?;
            li.assignment = Some(format!("{}/{}", r.bill.document, r.bill.line));
            li.partner = l.partner.clone();
            lines.push(li);
            records.push(ItemRecord::BillUsed { bill: r.bill.clone(), usage: BillUse::Collection, liability_line: u32::try_from(lines.len()).ok() });
        }
        Usage::Forfaiting { bank, charges, charges_account } => {
            if *charges < Decimal::ZERO || *charges >= l.doc {
                return Err(Rejection::NotPositive("money received"));
            }
            lines.push(line(LineRole::Payment, bank, l.doc - *charges)?);
            if !charges.is_zero() {
                lines.push(line(LineRole::Entered, charges_account, *charges)?);
            }
            clears.push(r.bill.clone());
            own.push(lines.len());
            lines.push(mirror(l, LineRole::Clearing));
            let (fl, fg) = lines.iter().fold((Decimal::ZERO, Decimal::ZERO), |s, x| (s.0 + x.local, s.1 + x.group));
            push_fx(cfg, &cur, &mut lines, -fl, -fg)?;
        }
    }
    for x in &lines {
        account(cfg, &x.account)?;
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cur,
        text: if r.text.is_empty() { format!("Bill {}/{} used", r.bill.document, r.bill.line) } else { r.text.clone() },
        lines,
        records,
        clearing_date: (!clears.is_empty()).then_some(r.date.max(d.date)),
        clears,
        clears_own: own,
        ..Draft::default()
    })
}

/// Reverse the contingent liability of a discounted (or collected) bill once the drawee has
/// paid (APAR-047): liability and bill item clear each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillLiabilityReversal {
    pub date: Date,
    pub doc_type: String,
    pub bill: ItemRef,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn liability_reversal(cfg: &Config, st: &State, r: &BillLiabilityReversal) -> R<Draft> {
    let (d, l) = bill_item(cfg, st, &r.bill)?;
    let u = st.apar.bills.get(&r.bill).ok_or(Rejection::ItemMismatch { item: r.bill.clone(), reason: "bill not discounted or at collection" })?;
    let li = u.liability.clone().ok_or(Rejection::ItemMismatch { item: r.bill.clone(), reason: "no contingent liability" })?;
    let due = crate::terms::item_due(cfg, st, &r.bill)?.net;
    if r.date < due {
        return Err(Rejection::ItemMismatch { item: r.bill.clone(), reason: "bill not yet due" });
    }
    let (ld, ll) = item_line(st, &li)?;
    if !st.open.contains(&li) {
        return Err(Rejection::ItemNotOpen(li));
    }
    let mut lines = vec![mirror(ll, LineRole::Clearing), mirror(l, LineRole::Clearing)];
    let (fl, fg) = lines.iter().fold((Decimal::ZERO, Decimal::ZERO), |s, x| (s.0 + x.local, s.1 + x.group));
    push_fx(cfg, &d.currency, &mut lines, -fl, -fg)?;
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: d.currency.clone(),
        text: if r.text.is_empty() { format!("Bill liability reversed {}/{}", r.bill.document, r.bill.line) } else { r.text.clone() },
        lines,
        clears: vec![li, r.bill.clone()],
        clears_own: vec![0, 1],
        clearing_date: Some(r.date.max(ld.date).max(d.date)),
        ..Draft::default()
    })
}

/// Bills whose contingent liability can be reversed on `date`: due date plus `protest_days`
/// passed (the run proposes; the caller posts).
pub fn liability_due(cfg: &Config, st: &State, date: Date, protest_days: i64, doc_type: &str) -> R<Vec<Request>> {
    let mut out = Vec::new();
    for (bill, u) in &st.apar.bills {
        if !st.open.contains(bill) || u.liability.as_ref().is_none_or(|x| !st.open.contains(x)) {
            continue;
        }
        let due = crate::terms::item_due(cfg, st, bill)?.net;
        if due.add_days(protest_days) <= date {
            out.push(Request::Items(items::ItemRequest::BillLiabilityReversal(BillLiabilityReversal {
                date,
                doc_type: doc_type.to_string(),
                bill: bill.clone(),
                text: String::new(),
            })));
        }
    }
    Ok(out)
}

/// A bill protested or returned unpaid (APAR-048): the bank takes the money back (discounted)
/// or returns the bill (collection), the liability goes, the bill item is settled and the
/// claim opens again on the customer, with the protest charges by the charge rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillReturned {
    pub date: Date,
    pub doc_type: String,
    pub bill: ItemRef,
    pub reason: String,
    /// Bank account debited by the bank (recourse and charges).
    pub bank: String,
    #[serde(default)]
    pub charges: Decimal,
    /// The customer bears the charges (default); else they go to `charges_account`.
    #[serde(default = "yes")]
    pub charges_to_customer: bool,
    #[serde(default)]
    pub charges_account: Option<String>,
    #[serde(default)]
    pub text: String,
}

fn yes() -> bool {
    true
}

pub(crate) fn returned(cfg: &Config, st: &State, r: &BillReturned) -> R<Draft> {
    if !cfg.apar.bill_return_reasons.contains_key(&r.reason) {
        return Err(Rejection::UnknownBillReason(r.reason.clone()));
    }
    let (d, l) = bill_item(cfg, st, &r.bill)?;
    if l.doc <= Decimal::ZERO {
        return Err(Rejection::ItemMismatch { item: r.bill.clone(), reason: "only a bill receivable is returned" });
    }
    if r.charges < Decimal::ZERO {
        return Err(Rejection::NotPositive("charges"));
    }
    let cur = d.currency.clone();
    let amt = |doc: Decimal| amounts(cfg, &r.doc_type, &cur, r.date, None, doc);
    let mut lines = Vec::new();
    let mut clears = Vec::new();
    let mut own = Vec::new();
    let usage = st.apar.bills.get(&r.bill);
    let mut bank_out = Decimal::ZERO;
    if let Some(u) = usage {
        if let Some(li) = u.liability.clone().filter(|x| st.open.contains(x)) {
            let (_, ll) = item_line(st, &li)?;
            clears.push(li);
            own.push(lines.len());
            lines.push(mirror(ll, LineRole::Clearing));
            match u.usage {
                // The bank takes back what it paid for the bill.
                BillUse::Discounted => bank_out += l.doc,
                // The bill comes back from collection.
                BillUse::Collection => {
                    let coll = st
                        .documents
                        .get(&u.document)
                        .and_then(|ud| ud.lines.first())
                        .map(|x| x.account.clone())
                        .ok_or_else(|| Rejection::Internal("collection line missing".into()))?;
                    let mut c = new_line(LineRole::Entered, coll);
                    (c.doc, c.local, c.group) = amt(-l.doc)?;
                    lines.push(c);
                }
            }
        }
    }
    bank_out += r.charges;
    // Bill settled; the claim is back on the customer's normal account.
    clears.push(r.bill.clone());
    own.push(lines.len());
    lines.push(mirror(l, LineRole::Clearing));
    let normal = items::normal_account(cfg, l);
    let mut claim = new_line(LineRole::Customer, normal.clone());
    claim.partner = l.partner.clone();
    (claim.doc, claim.local, claim.group) = (l.doc, l.local, l.group);
    claim.invoice_ref = l.invoice_ref.clone().or_else(|| Some(r.bill.clone()));
    claim.baseline = Some(r.date);
    claim.reason = None;
    claim.text = Some(format!(
        "Bill {}/{} returned: {}",
        r.bill.document,
        r.bill.line,
        cfg.apar.bill_return_reasons.get(&r.reason).cloned().unwrap_or_default()
    ));
    lines.push(claim);
    if !r.charges.is_zero() {
        let mut c = if r.charges_to_customer {
            let mut c = new_line(LineRole::Customer, normal);
            c.partner = l.partner.clone();
            c.invoice_ref = l.invoice_ref.clone().or_else(|| Some(r.bill.clone()));
            c.baseline = Some(r.date);
            c.text = Some("Protest charges".to_string());
            c
        } else {
            let acc = r.charges_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "charges account" })?;
            new_line(LineRole::Entered, acc)
        };
        (c.doc, c.local, c.group) = amt(r.charges)?;
        lines.push(c);
    }
    if !bank_out.is_zero() {
        let mut b = new_line(LineRole::Payment, r.bank.clone());
        (b.doc, b.local, b.group) = amt(-bank_out)?;
        lines.push(b);
    }
    let (fl, fg) = lines.iter().fold((Decimal::ZERO, Decimal::ZERO), |s, x| (s.0 + x.local, s.1 + x.group));
    push_fx(cfg, &cur, &mut lines, -fl, -fg)?;
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cur,
        text: if r.text.is_empty() { format!("Bill {}/{} returned ({})", r.bill.document, r.bill.line, r.reason) } else { r.text.clone() },
        lines,
        clears,
        clears_own: own,
        clearing_date: Some(r.date),
        payment: true,
        ..Draft::default()
    })
}
