//! Letters of credit (TRY-063 to TRY-072) and bank guarantees (TRY-073 to TRY-079), and the
//! contingent-liability register built from them.

use super::*;
use crate::engine::{div, mul};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LcKind {
    /// Opened by our bank for a supplier.
    Import,
    /// Opened by the buyer's bank in our favour.
    Export,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcOpen {
    pub id: String,
    pub product: String,
    pub kind: LcKind,
    /// Supplier (import) or customer (export).
    pub partner: String,
    pub currency: String,
    pub amount: Decimal,
    pub date: Date,
    pub expiry: Date,
    /// 0 = sight; else days from acceptance to payment.
    #[serde(default)]
    pub usance_days: u32,
    /// Margin money placed with the bank (company currency).
    #[serde(default)]
    pub margin: Decimal,
    #[serde(default)]
    pub charges: Vec<Charge>,
    #[serde(default)]
    pub bank: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcAmend {
    pub id: String,
    pub date: Date,
    #[serde(default)]
    pub amount_change: Decimal,
    #[serde(default)]
    pub expiry: Option<Date>,
    #[serde(default)]
    pub margin_change: Decimal,
    #[serde(default)]
    pub charges: Vec<Charge>,
    #[serde(default)]
    pub bank: Option<String>,
}

/// The bank pays (sight) or accepts (usance) the supplier's documents under an import LC: the
/// supplier's invoices are cleared against the bank or the acceptance liability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcRetire {
    pub id: String,
    pub date: Date,
    pub vendor_account: String,
    pub items: Vec<ItemRef>,
    /// Amount in the LC currency.
    pub amount: Decimal,
    pub bank: String,
    #[serde(default)]
    pub acceptance: bool,
    #[serde(default)]
    pub charges: Vec<Charge>,
}

/// Payment of an acceptance at maturity, with interest / discount charged by the bank.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcPay {
    pub id: String,
    pub date: Date,
    pub amount: Decimal,
    pub bank: String,
    /// Usance interest (company currency).
    #[serde(default)]
    pub interest: Decimal,
    #[serde(default)]
    pub charges: Vec<Charge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcClose {
    pub id: String,
    pub date: Date,
    /// Account the margin returns to.
    #[serde(default)]
    pub bank: Option<String>,
}

/// Export documents under an LC negotiated at our bank: with recourse the bank's advance is a
/// liability until the buyer pays; without recourse the customer is cleared at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportNegotiate {
    pub id: String,
    pub date: Date,
    pub customer_account: String,
    pub items: Vec<ItemRef>,
    /// Amount in the LC currency advanced by the bank (before discount).
    pub amount: Decimal,
    pub bank: String,
    pub recourse: bool,
    /// Discount / negotiation interest (company currency).
    #[serde(default)]
    pub discount: Decimal,
    #[serde(default)]
    pub charges: Vec<Charge>,
}

/// The buyer paid the negotiating bank: the customer's items are cleared against the
/// liability to the bank.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRealise {
    pub id: String,
    pub date: Date,
    pub customer_account: String,
    pub amount: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuaranteeKind {
    Performance,
    AdvancePayment,
    Bid,
    Financial,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guarantee {
    pub id: String,
    pub product: String,
    /// Received from a supplier's bank (true) or issued at our request (false).
    #[serde(default)]
    pub received: bool,
    pub kind: GuaranteeKind,
    /// Beneficiary (issued) or the party whose bank issued it (received).
    pub partner: String,
    pub currency: String,
    pub amount: Decimal,
    pub date: Date,
    pub expiry: Date,
    /// Last day a claim may be made (default the expiry).
    #[serde(default)]
    pub claim_until: Option<Date>,
    #[serde(default)]
    pub margin: Decimal,
    /// Commission paid in advance for the period to expiry (company currency).
    #[serde(default)]
    pub commission: Decimal,
    #[serde(default)]
    pub charges: Vec<Charge>,
    #[serde(default)]
    pub bank: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuaranteeAmend {
    pub id: String,
    pub date: Date,
    #[serde(default)]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub expiry: Option<Date>,
    /// Further commission for the extension (company currency).
    #[serde(default)]
    pub commission: Decimal,
    #[serde(default)]
    pub margin_change: Decimal,
    #[serde(default)]
    pub bank: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuaranteeInvoke {
    pub id: String,
    pub date: Date,
    /// Amount claimed (company currency).
    pub amount: Decimal,
    #[serde(default)]
    pub bank: Option<String>,
    /// Issued: the loss / claim account (default the product's claim account). Received: the
    /// partner's reconciliation account credited.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuaranteeClose {
    pub id: String,
    pub date: Date,
    #[serde(default)]
    pub bank: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LcState {
    pub open: LcOpen,
    pub amount: Decimal,
    pub expiry: Date,
    /// Used by sight payments and acceptances.
    pub utilised: Decimal,
    /// Acceptances outstanding (LC currency).
    pub accepted: Decimal,
    /// Export bills negotiated with recourse and not yet realised (LC currency) and their items.
    pub negotiated: Decimal,
    pub negotiated_items: Vec<ItemRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuaranteeState {
    pub contract: Guarantee,
    pub amount: Decimal,
    pub expiry: Date,
    pub invoked: Decimal,
    /// Commission amortisation segment: start, end, amount to spread, amortised so far.
    pub seg_start: Date,
    pub seg_end: Date,
    pub seg_amount: Decimal,
    pub seg_posted: Decimal,
    pub amortised_to: Date,
}

impl GuaranteeState {
    pub fn unamortised(&self) -> Decimal {
        self.seg_amount - self.seg_posted
    }
}

pub(crate) fn fold_lc(s: &mut Option<LcState>, e: &TrEvent) {
    match e {
        TrEvent::LcOpened(o) => {
            *s = Some(LcState {
                open: (**o).clone(),
                amount: o.amount,
                expiry: o.expiry,
                utilised: Decimal::ZERO,
                accepted: Decimal::ZERO,
                negotiated: Decimal::ZERO,
                negotiated_items: Vec::new(),
            })
        }
        TrEvent::LcAmended { amount, expiry, .. } => {
            if let Some(l) = s {
                l.amount = *amount;
                l.expiry = *expiry;
            }
        }
        TrEvent::LcUtilised { amount, acceptance, .. } => {
            if let Some(l) = s {
                l.utilised += *amount;
                if *acceptance {
                    l.accepted += *amount;
                }
            }
        }
        TrEvent::LcAcceptancePaid { amount, .. } => {
            if let Some(l) = s {
                l.accepted -= *amount;
            }
        }
        TrEvent::ExportNegotiated { amount, recourse, items, .. } => {
            if let Some(l) = s {
                l.utilised += *amount;
                if *recourse {
                    l.negotiated += *amount;
                    l.negotiated_items.extend(items.iter().cloned());
                }
            }
        }
        TrEvent::ExportRealised { amount, .. } => {
            if let Some(l) = s {
                l.negotiated -= *amount;
                if l.negotiated.is_zero() {
                    l.negotiated_items.clear();
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn fold_guarantee(s: &mut Option<GuaranteeState>, e: &TrEvent) {
    match e {
        TrEvent::GuaranteeIssued(g) => {
            *s = Some(GuaranteeState {
                contract: (**g).clone(),
                amount: g.amount,
                expiry: g.expiry,
                invoked: Decimal::ZERO,
                seg_start: g.date,
                seg_end: g.expiry,
                seg_amount: g.commission,
                seg_posted: Decimal::ZERO,
                amortised_to: g.date,
            })
        }
        TrEvent::GuaranteeAmortised { to, amount } => {
            if let Some(g) = s {
                g.seg_posted = *amount;
                g.amortised_to = *to;
            }
        }
        TrEvent::GuaranteeAmended { date, amount, expiry, commission } => {
            if let Some(g) = s {
                g.amount = *amount;
                g.expiry = *expiry;
                g.seg_start = *date;
                g.seg_end = *expiry;
                g.seg_amount = *commission;
                g.seg_posted = Decimal::ZERO;
                g.amortised_to = *date;
            }
        }
        TrEvent::GuaranteeInvoked { amount, .. } => {
            if let Some(g) = s {
                g.invoked += *amount;
            }
        }
        TrEvent::GuaranteeClosed { .. } => {
            if let Some(g) = s {
                g.seg_posted = g.seg_amount;
            }
        }
        _ => {}
    }
}

fn lc<'a>(st: &'a State, id: &str) -> R<&'a LcState> {
    st.treasury.open(id, Kind::Lc)?.lc.as_ref().ok_or_else(|| invalid(format!("LC {id} has no data")))
}

fn bank_of<'a>(cfg: &Config, given: Option<&'a String>, fallback: Option<&'a String>) -> R<&'a String> {
    let b = given.or(fallback).ok_or_else(|| invalid("a bank account is needed".into()))?;
    account(cfg, b)?;
    Ok(b)
}

/// Margin money placed (positive) or returned (negative), company currency.
fn margin_lines(cfg: &Config, product_name: &str, amount: Decimal, bank: &str, date: Date, id: &str, d: &mut Draft) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    d.lines.push(line(cfg, &acct(cfg, product_name, Role::Principal)?, &lc, amount, date, id, "Margin money")?);
    d.lines.push(line(cfg, bank, &lc, -amount, date, id, "Margin money")?);
    Ok(())
}

pub(crate) fn lc_open(cfg: &Config, st: &State, x: &LcOpen) -> R<Draft> {
    new_id(st, &x.id)?;
    product(cfg, &x.product, Kind::Lc)?;
    decimals(cfg, &x.currency)?;
    positive(x.amount, "LC amount")?;
    if x.expiry < x.date || x.margin < Decimal::ZERO {
        return Err(invalid(format!("LC {}: expiry or margin invalid", x.id)));
    }
    let lcur = cfg.local_currency.clone();
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::LcOpened(Box::new(x.clone())) };
    let text = format!("{:?} LC {} {} {} for {}", x.kind, x.id, x.amount, x.currency, x.partner);
    if x.margin.is_zero() && x.charges.iter().all(|c| c.amount.is_zero()) {
        return Ok(record_only(cfg, x.date, &lcur, text, rec));
    }
    let bank = bank_of(cfg, x.bank.as_ref(), None)?;
    let mut d = base(cfg, x.date, &lcur, text);
    margin_lines(cfg, &x.product, x.margin, bank, x.date, &x.id, &mut d)?;
    d.lines.extend(charge_lines(cfg, &x.product, &x.charges, bank, &lcur, x.date, &x.id)?);
    d.treasury.push(rec);
    Ok(d)
}

pub(crate) fn lc_amend(cfg: &Config, st: &State, x: &LcAmend) -> R<Draft> {
    let l = lc(st, &x.id)?;
    let amount = l.amount + x.amount_change;
    if amount < l.utilised || amount <= Decimal::ZERO {
        return Err(invalid(format!("LC {}: amount {amount} below the utilised {}", x.id, l.utilised)));
    }
    let expiry = x.expiry.unwrap_or(l.expiry);
    let lcur = cfg.local_currency.clone();
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::LcAmended { date: x.date, amount, expiry } };
    let text = format!("LC {} amended: {amount} {} to {expiry}", x.id, l.open.currency);
    if x.margin_change.is_zero() && x.charges.iter().all(|c| c.amount.is_zero()) {
        return Ok(record_only(cfg, x.date, &lcur, text, rec));
    }
    let bank = bank_of(cfg, x.bank.as_ref(), l.open.bank.as_ref())?;
    let mut d = base(cfg, x.date, &lcur, text);
    margin_lines(cfg, &l.open.product, x.margin_change, bank, x.date, &x.id, &mut d)?;
    d.lines.extend(charge_lines(cfg, &l.open.product, &x.charges, bank, &lcur, x.date, &x.id)?);
    d.treasury.push(rec);
    Ok(d)
}

#[allow(clippy::too_many_arguments)]
fn clearing_draft(
    cfg: &Config,
    st: &State,
    date: Date,
    cur: &str,
    account: &str,
    partner: &str,
    items: &[ItemRef],
    bank: &str,
    amount: Decimal,
    id: &str,
    text: String,
) -> R<Draft> {
    let c = Clearing {
        date,
        doc_type: cfg.treasury.doc_type.clone(),
        currency: cur.to_string(),
        account: account.to_string(),
        partner: Some(partner.to_string()),
        items: items.to_vec(),
        bank: Some((bank.to_string(), amount)),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text,
        reference: None,
        assignment: Some(id.to_string()),
        discount_override: Vec::new(),
        payment_run: false,
    };
    crate::clearing::clearing(cfg, st, &c)
}

pub(crate) fn lc_retire(cfg: &Config, st: &State, x: &LcRetire) -> R<Draft> {
    let l = lc(st, &x.id)?;
    if l.open.kind != LcKind::Import {
        return Err(invalid(format!("LC {} is not an import LC", x.id)));
    }
    positive(x.amount, "amount")?;
    if l.utilised + x.amount > l.amount {
        return Err(invalid(format!("LC {}: {} exceeds the available {}", x.id, x.amount, l.amount - l.utilised)));
    }
    if x.acceptance && l.open.usance_days == 0 {
        return Err(invalid(format!("LC {} is a sight LC", x.id)));
    }
    account(cfg, &x.bank)?;
    let target = if x.acceptance { acct(cfg, &l.open.product, Role::Acceptance)? } else { x.bank.clone() };
    let what = if x.acceptance { "accepted" } else { "paid" };
    let mut d = clearing_draft(
        cfg,
        st,
        x.date,
        &l.open.currency,
        &x.vendor_account,
        &l.open.partner,
        &x.items,
        &target,
        x.amount,
        &x.id,
        format!("Documents under LC {} {what}", x.id),
    )?;
    d.lines.extend(charge_lines(cfg, &l.open.product, &x.charges, &x.bank, &l.open.currency, x.date, &x.id)?);
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::LcUtilised { date: x.date, amount: x.amount, acceptance: x.acceptance } });
    Ok(d)
}

pub(crate) fn lc_pay(cfg: &Config, st: &State, x: &LcPay) -> R<Draft> {
    let l = lc(st, &x.id)?;
    positive(x.amount, "amount")?;
    if x.amount > l.accepted {
        return Err(invalid(format!("LC {}: {} exceeds the accepted {}", x.id, x.amount, l.accepted)));
    }
    account(cfg, &x.bank)?;
    let cur = l.open.currency.clone();
    let p = &l.open.product;
    let mut d = base(cfg, x.date, &cur, format!("Acceptance under LC {} paid", x.id));
    let a = relieve(cfg, st, &d.lines, &acct(cfg, p, Role::Acceptance)?, &x.id, &cur, x.amount, x.date, "Acceptance paid")?;
    d.lines.push(a);
    d.lines.push(line(cfg, &x.bank, &cur, -x.amount, x.date, &x.id, "Acceptance paid")?);
    realise(cfg, p, &mut d.lines, &cur, x.date, &x.id)?;
    if !x.interest.is_zero() {
        let interest = Charge { amount: x.interest, account: Some(acct(cfg, p, Role::Interest)?), text: Some("Usance interest".into()) };
        d.lines.extend(charge_lines(cfg, p, &[interest], &x.bank, &cur, x.date, &x.id)?);
    }
    d.lines.extend(charge_lines(cfg, p, &x.charges, &x.bank, &cur, x.date, &x.id)?);
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::LcAcceptancePaid { date: x.date, amount: x.amount } });
    Ok(d)
}

pub(crate) fn lc_close(cfg: &Config, st: &State, x: &LcClose) -> R<Draft> {
    let l = lc(st, &x.id)?;
    if !l.accepted.is_zero() || !l.negotiated.is_zero() {
        return Err(invalid(format!("LC {} has acceptances or negotiated bills outstanding", x.id)));
    }
    let lcur = cfg.local_currency.clone();
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::LcClosed { date: x.date } };
    let text = format!("LC {} closed; unused {} released", x.id, l.amount - l.utilised);
    let margin = if l.open.kind == LcKind::Import { balance(st, &acct(cfg, &l.open.product, Role::Principal)?, &x.id).1 } else { Decimal::ZERO };
    if margin.is_zero() {
        return Ok(record_only(cfg, x.date, &lcur, text, rec));
    }
    let bank = bank_of(cfg, x.bank.as_ref(), l.open.bank.as_ref())?;
    let mut d = base(cfg, x.date, &lcur, text);
    margin_lines(cfg, &l.open.product, -margin, bank, x.date, &x.id, &mut d)?;
    d.treasury.push(rec);
    Ok(d)
}

pub(crate) fn export_negotiate(cfg: &Config, st: &State, x: &ExportNegotiate) -> R<Draft> {
    let l = lc(st, &x.id)?;
    if l.open.kind != LcKind::Export {
        return Err(invalid(format!("LC {} is not an export LC", x.id)));
    }
    positive(x.amount, "amount")?;
    if l.utilised + x.amount > l.amount {
        return Err(invalid(format!("LC {}: {} exceeds the available {}", x.id, x.amount, l.amount - l.utilised)));
    }
    account(cfg, &x.bank)?;
    let cur = l.open.currency.clone();
    let p = &l.open.product;
    let mut d = if x.recourse {
        let mut d = base(cfg, x.date, &cur, format!("Export bills under LC {} negotiated with recourse", x.id));
        d.lines.push(line(cfg, &x.bank, &cur, x.amount, x.date, &x.id, "Bills negotiated")?);
        d.lines.push(line(cfg, &acct(cfg, p, Role::Negotiated)?, &cur, -x.amount, x.date, &x.id, "Bills negotiated with recourse")?);
        // The customer's items must exist and be open; they stay open until the buyer pays.
        for it in &x.items {
            if !st.open.contains(it) {
                return Err(Rejection::ItemNotOpen(it.clone()));
            }
        }
        d
    } else {
        clearing_draft(
            cfg,
            st,
            x.date,
            &cur,
            &x.customer_account,
            &l.open.partner,
            &x.items,
            &x.bank,
            x.amount,
            &x.id,
            format!("Export bills under LC {} purchased without recourse", x.id),
        )?
    };
    if !x.discount.is_zero() {
        let c = Charge { amount: x.discount, account: Some(acct(cfg, p, Role::Interest)?), text: Some("Negotiation discount".into()) };
        d.lines.extend(charge_lines(cfg, p, &[c], &x.bank, &cur, x.date, &x.id)?);
    }
    d.lines.extend(charge_lines(cfg, p, &x.charges, &x.bank, &cur, x.date, &x.id)?);
    d.treasury.push(TrRecord {
        id: x.id.clone(),
        event: TrEvent::ExportNegotiated {
            date: x.date,
            amount: x.amount,
            recourse: x.recourse,
            items: x.items.clone(),
            partner: l.open.partner.clone(),
            currency: cur,
        },
    });
    Ok(d)
}

pub(crate) fn export_realise(cfg: &Config, st: &State, x: &ExportRealise) -> R<Draft> {
    let l = lc(st, &x.id)?;
    positive(x.amount, "amount")?;
    if x.amount != l.negotiated {
        return Err(invalid(format!("LC {}: the buyer's payment {} must equal the negotiated {}", x.id, x.amount, l.negotiated)));
    }
    let cur = l.open.currency.clone();
    let p = &l.open.product;
    let neg = acct(cfg, p, Role::Negotiated)?;
    let mut d = clearing_draft(
        cfg,
        st,
        x.date,
        &cur,
        &x.customer_account,
        &l.open.partner,
        &l.negotiated_items,
        &neg,
        x.amount,
        &x.id,
        format!("Buyer paid bills under LC {}", x.id),
    )?;
    // The liability was booked at the negotiation rate: the company-currency difference to
    // today's rate is realised.
    let (bd, bl, bg) = balance_with(st, &d.lines, &neg, &x.id);
    if bd.is_zero() && !(bl.is_zero() && bg.is_zero()) {
        let mut a = line(cfg, &neg, &cur, Decimal::ZERO, x.date, &x.id, "Realised exchange difference")?;
        (a.local, a.group) = (-bl, -bg);
        d.lines.push(a);
        let side = if bl > Decimal::ZERO { Role::Loss } else { Role::Gain };
        let acc = acct(cfg, p, Role::Realised).or_else(|_| acct(cfg, p, side))?;
        let mut b = line(cfg, &acc, &cur, Decimal::ZERO, x.date, &x.id, "Realised exchange difference")?;
        (b.local, b.group) = (bl, bg);
        d.lines.push(b);
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::ExportRealised { date: x.date, amount: x.amount } });
    Ok(d)
}

// ---------------------------------------------------------------- guarantees

fn guarantee<'a>(st: &'a State, id: &str) -> R<&'a GuaranteeState> {
    st.treasury.open(id, Kind::Guarantee)?.guarantee.as_ref().ok_or_else(|| invalid(format!("guarantee {id} has no data")))
}

pub(crate) fn guarantee_issue(cfg: &Config, st: &State, x: &Guarantee) -> R<Draft> {
    new_id(st, &x.id)?;
    product(cfg, &x.product, Kind::Guarantee)?;
    decimals(cfg, &x.currency)?;
    positive(x.amount, "guarantee amount")?;
    if x.expiry <= x.date || x.margin < Decimal::ZERO || x.commission < Decimal::ZERO {
        return Err(invalid(format!("guarantee {}: expiry, margin or commission invalid", x.id)));
    }
    let lcur = cfg.local_currency.clone();
    let what = if x.received { "received from" } else { "issued for" };
    let text = format!("{:?} guarantee {} {what} {}: {} {}", x.kind, x.id, x.partner, x.amount, x.currency);
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::GuaranteeIssued(Box::new(x.clone())) };
    if x.margin.is_zero() && x.commission.is_zero() && x.charges.iter().all(|c| c.amount.is_zero()) {
        return Ok(record_only(cfg, x.date, &lcur, text, rec));
    }
    if x.received {
        return Err(invalid("a guarantee received carries no margin or commission of ours".into()));
    }
    let bank = bank_of(cfg, x.bank.as_ref(), None)?;
    let mut d = base(cfg, x.date, &lcur, text);
    margin_lines(cfg, &x.product, x.margin, bank, x.date, &x.id, &mut d)?;
    if !x.commission.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &x.product, Role::Prepaid)?, &lcur, x.commission, x.date, &x.id, "Guarantee commission paid in advance")?);
        d.lines.push(line(cfg, bank, &lcur, -x.commission, x.date, &x.id, "Guarantee commission paid in advance")?);
    }
    d.lines.extend(charge_lines(cfg, &x.product, &x.charges, bank, &lcur, x.date, &x.id)?);
    d.treasury.push(rec);
    Ok(d)
}

/// Commission amortised straight-line by days over the segment, rounded cumulatively.
fn amortisation_lines(cfg: &Config, g: &GuaranteeState, date: Date, d: &mut Draft) -> R<()> {
    if date <= g.amortised_to || g.seg_amount.is_zero() {
        return Ok(());
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let end = date.min(g.seg_end);
    let total_days = g.seg_start.days_until(g.seg_end);
    let cum = if total_days <= 0 || end >= g.seg_end {
        g.seg_amount
    } else {
        round_to(div(mul(g.seg_amount, Decimal::from(g.seg_start.days_until(end)))?, Decimal::from(total_days))?, dl)
    };
    let diff = cum - g.seg_posted;
    let c = &g.contract;
    let lcur = cfg.local_currency.clone();
    if !diff.is_zero() {
        let text = format!("Guarantee {} commission to {date}", c.id);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Commission)?, &lcur, diff, date, &c.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Prepaid)?, &lcur, -diff, date, &c.id, &text)?);
    }
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::GuaranteeAmortised { to: date, amount: cum } });
    Ok(())
}

pub(crate) fn guarantee_amortise(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let g = guarantee(st, id)?;
    if date <= g.amortised_to {
        return Err(invalid(format!("guarantee {id} is amortised up to {} already", g.amortised_to)));
    }
    if g.seg_amount.is_zero() {
        return Err(invalid(format!("guarantee {id} has no commission to amortise")));
    }
    let mut d = base(cfg, date, &cfg.local_currency, format!("Guarantee {id} commission"));
    amortisation_lines(cfg, g, date, &mut d)?;
    Ok(d)
}

pub(crate) fn guarantee_amend(cfg: &Config, st: &State, x: &GuaranteeAmend) -> R<Draft> {
    let g = guarantee(st, &x.id)?;
    let c = &g.contract;
    let amount = x.amount.unwrap_or(g.amount);
    let expiry = x.expiry.unwrap_or(g.expiry);
    positive(amount, "guarantee amount")?;
    if expiry <= x.date || x.commission < Decimal::ZERO {
        return Err(invalid(format!("guarantee {}: expiry or commission invalid", x.id)));
    }
    let lcur = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &lcur, format!("Guarantee {} amended: {amount} to {expiry}", x.id));
    amortisation_lines(cfg, g, x.date, &mut d)?;
    let posted = d
        .treasury
        .iter()
        .find_map(|r| if let TrEvent::GuaranteeAmortised { amount, .. } = r.event { Some(amount) } else { None })
        .unwrap_or(g.seg_posted);
    let rest = g.seg_amount - posted;
    if !x.commission.is_zero() || !x.margin_change.is_zero() {
        let bank = bank_of(cfg, x.bank.as_ref(), c.bank.as_ref())?;
        if !x.commission.is_zero() {
            d.lines.push(line(
                cfg,
                &acct(cfg, &c.product, Role::Prepaid)?,
                &lcur,
                x.commission,
                x.date,
                &x.id,
                "Extension commission paid in advance",
            )?);
            d.lines.push(line(cfg, bank, &lcur, -x.commission, x.date, &x.id, "Extension commission paid in advance")?);
        }
        margin_lines(cfg, &c.product, x.margin_change, bank, x.date, &x.id, &mut d)?;
    }
    d.treasury
        .push(TrRecord { id: x.id.clone(), event: TrEvent::GuaranteeAmended { date: x.date, amount, expiry, commission: rest + x.commission } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

pub(crate) fn guarantee_invoke(cfg: &Config, st: &State, x: &GuaranteeInvoke) -> R<Draft> {
    let g = guarantee(st, &x.id)?;
    let c = &g.contract;
    positive(x.amount, "claim")?;
    if x.amount > g.amount - g.invoked {
        return Err(invalid(format!("guarantee {}: claim {} exceeds the open {}", x.id, x.amount, g.amount - g.invoked)));
    }
    if x.date > c.claim_until.unwrap_or(g.expiry) {
        return Err(invalid(format!("guarantee {}: the claim period has ended", x.id)));
    }
    let lcur = cfg.local_currency.clone();
    let bank = bank_of(cfg, x.bank.as_ref(), c.bank.as_ref())?;
    let mut d = base(cfg, x.date, &lcur, format!("Guarantee {} invoked: {}", x.id, x.amount));
    if c.received {
        // We call the supplier's guarantee: the bank pays us; the claim settles against the
        // supplier's account.
        let acc = x.account.clone().ok_or_else(|| invalid("the partner's account is needed".into()))?;
        account(cfg, &acc)?;
        d.lines.push(line(cfg, bank, &lcur, x.amount, x.date, &x.id, "Guarantee proceeds")?);
        let mut p = line(cfg, &acc, &lcur, -x.amount, x.date, &x.id, "Guarantee invoked")?;
        p.partner = Some(c.partner.clone());
        p.role = LineRole::Vendor;
        d.lines.push(p);
    } else {
        let claim = match &x.account {
            Some(a) => {
                account(cfg, a)?;
                a.clone()
            }
            None => acct(cfg, &c.product, Role::Claim)?,
        };
        let margin_acc = acct(cfg, &c.product, Role::Principal)?;
        let margin = balance(st, &margin_acc, &x.id).1.max(Decimal::ZERO);
        let from_margin = margin.min(x.amount);
        d.lines.push(line(cfg, &claim, &lcur, x.amount, x.date, &x.id, "Guarantee invoked by the beneficiary")?);
        if !from_margin.is_zero() {
            d.lines.push(line(cfg, &margin_acc, &lcur, -from_margin, x.date, &x.id, "Margin applied")?);
        }
        if x.amount > from_margin {
            d.lines.push(line(cfg, bank, &lcur, -(x.amount - from_margin), x.date, &x.id, "Debited by the bank")?);
        }
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::GuaranteeInvoked { date: x.date, amount: x.amount } });
    Ok(d)
}

pub(crate) fn guarantee_close(cfg: &Config, st: &State, x: &GuaranteeClose) -> R<Draft> {
    let g = guarantee(st, &x.id)?;
    let c = &g.contract;
    let lcur = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &lcur, format!("Guarantee {} released", x.id));
    // Commission not yet expensed is expensed now (the bank does not refund it).
    if let Ok(prepaid) = acct(cfg, &c.product, Role::Prepaid) {
        let rest = balance(st, &prepaid, &x.id).1;
        if !rest.is_zero() {
            d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Commission)?, &lcur, rest, x.date, &x.id, "Unamortised commission expensed")?);
            d.lines.push(line(cfg, &prepaid, &lcur, -rest, x.date, &x.id, "Unamortised commission expensed")?);
        }
    }
    if let Ok(margin_acc) = acct(cfg, &c.product, Role::Principal) {
        let margin = balance(st, &margin_acc, &x.id).1;
        if !margin.is_zero() {
            let bank = bank_of(cfg, x.bank.as_ref(), c.bank.as_ref())?;
            margin_lines(cfg, &c.product, -margin, bank, x.date, &x.id, &mut d)?;
        }
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::GuaranteeClosed { date: x.date } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

/// One open commitment in the contingent-liability register (TRY-072, TRY-079).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContingentRow {
    pub id: String,
    pub what: String,
    pub partner: String,
    pub currency: String,
    pub amount: Decimal,
    pub expiry: Option<Date>,
    /// Margin held against it (company currency).
    pub margin: Decimal,
}

/// Guarantees issued and not released, import LCs not utilised, export bills negotiated with
/// recourse and not yet paid by the buyer, at a key date.
pub fn contingent_liabilities(cfg: &Config, st: &State, date: Date) -> Vec<ContingentRow> {
    let mut out = Vec::new();
    for (id, i) in &st.treasury.instruments {
        if i.created > date || i.closed.is_some_and(|c| c <= date) {
            continue;
        }
        let mut margin = acct(cfg, &i.product, Role::Principal).map(|a| balance(st, &a, id).1).unwrap_or_default();
        // Deposits under lien for this LC or guarantee (TRY-042) count as margin.
        for dep in st.treasury.instruments.values().filter(|x| x.closed.is_none_or(|c| c > date) && x.created <= date) {
            if let Some(ds) = dep.deposit.as_ref().filter(|ds| ds.contract.lien.as_deref() == Some(id.as_str())) {
                margin += translate(cfg, ds.contract.principal, &ds.contract.currency, &cfg.local_currency, date).unwrap_or_default();
            }
        }
        if let Some(g) = &i.guarantee {
            let c = &g.contract;
            if !c.received && c.claim_until.unwrap_or(g.expiry) >= date && g.amount > g.invoked {
                out.push(ContingentRow {
                    id: id.clone(),
                    what: format!("{:?} guarantee issued", c.kind),
                    partner: c.partner.clone(),
                    currency: c.currency.clone(),
                    amount: g.amount - g.invoked,
                    expiry: Some(c.claim_until.unwrap_or(g.expiry)),
                    margin,
                });
            }
        }
        if let Some(l) = &i.lc {
            if l.open.kind == LcKind::Import && l.amount > l.utilised && l.expiry >= date {
                out.push(ContingentRow {
                    id: id.clone(),
                    what: "Import letter of credit".into(),
                    partner: l.open.partner.clone(),
                    currency: l.open.currency.clone(),
                    amount: l.amount - l.utilised,
                    expiry: Some(l.expiry),
                    margin,
                });
            }
            if l.negotiated > Decimal::ZERO {
                out.push(ContingentRow {
                    id: id.clone(),
                    what: "Export bills negotiated with recourse".into(),
                    partner: l.open.partner.clone(),
                    currency: l.open.currency.clone(),
                    amount: l.negotiated,
                    expiry: None,
                    margin: Decimal::ZERO,
                });
            }
        }
    }
    out
}
