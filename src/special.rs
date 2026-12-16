//! Special-ledger transactions (the payables and receivables spec WP1, WP2, WP10): noted items and
//! requests, statistical postings (guarantees), down payments and their clearing against the
//! final invoice, transfers between special accounts (doubtful receivables), individual value
//! adjustments, write-off, the lump-sum provision run, and the payment run's special items.

use crate::engine::{account, decimals, div, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft};
use crate::items::{self, Noted, SpecialClass};
use crate::model::*;
use crate::state::State;
use crate::terms::item_line;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// Document, company and group amounts of a document-currency amount (typed rate optional).
pub(crate) fn amounts(cfg: &Config, doc_type: &str, cur: &str, date: Date, rate: Option<Decimal>, doc: Decimal) -> R<(Decimal, Decimal, Decimal)> {
    let rt = rt_for(cfg, doc_type);
    crate::engine::check_scale(cfg, cur, doc)?;
    let local = match rate {
        Some(r) => round_to(mul(doc, r)?, decimals(cfg, &cfg.local_currency)?),
        None => translate_rt(cfg, rt, doc, cur, &cfg.local_currency, date)?,
    };
    Ok((doc, local, to_group(cfg, rt, doc, local, cur, date)?))
}

pub(crate) fn partner_role(kind: AccountKind) -> LineRole {
    match kind {
        AccountKind::Customer => LineRole::Customer,
        AccountKind::Vendor => LineRole::Vendor,
        AccountKind::Gl => LineRole::Entered,
    }
}

fn partner_kind(cfg: &Config, acc: &str) -> R<AccountKind> {
    let kind = account(cfg, acc)?.kind;
    if kind == AccountKind::Gl {
        return Err(Rejection::WrongAccountKind { account: acc.to_string(), expected: AccountKind::Customer });
    }
    Ok(kind)
}

fn positive(a: Decimal) -> R<()> {
    if a <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    Ok(())
}

/// An open item, refused with the usual reasons when it is not open.
pub(crate) fn open_item<'a>(st: &'a State, it: &ItemRef) -> R<(&'a Document, &'a Line)> {
    if !st.open.contains(it) {
        return Err(match st.cleared.get(it) {
            Some((by, _)) => Rejection::ItemCleared { item: it.clone(), by: by.clone() },
            None => Rejection::ItemNotOpen(it.clone()),
        });
    }
    item_line(st, it)
}

/// The line mirrored (all three amounts negated), to clear `l` within the same document.
pub(crate) fn mirror(l: &Line, role: LineRole) -> Line {
    let mut m = new_line(role, l.account.clone());
    m.partner = l.partner.clone();
    m.special = l.special.clone();
    (m.doc, m.local, m.group) = (-l.doc, -l.local, -l.group);
    m.noted = l.noted.as_ref().map(Noted::negated);
    m
}

// ---------------------------------------------------------------- noted items

/// A noted item: down-payment request, payment request, bill request or a hand-entered
/// noted item (APAR-025, 026, 036, 042, 044). No balance changes; the value is shown on the
/// item and the item can be paid (down payment), accepted (bill) or reversed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotedItem {
    pub date: Date,
    pub doc_type: String,
    pub currency: String,
    /// Normal reconciliation account of the partner.
    pub account: String,
    pub partner: String,
    pub indicator: String,
    /// Positive: what the customer is asked to pay / what we are asked to pay the vendor.
    pub amount: Decimal,
    /// Due date (baseline of the item); default: the posting date.
    #[serde(default)]
    pub due_date: Option<Date>,
    #[serde(default)]
    pub payment_method: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
    /// Tax due with the request (down-payment requests only, TAX-082): posted now against the
    /// down-payment tax clearing account and taken over by the down payment that pays it.
    /// Empty: the request posts nothing, as before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tax: Vec<DownPaymentTax>,
}

pub(crate) fn noted_item(cfg: &Config, _st: &State, r: &NotedItem) -> R<Draft> {
    let kind = partner_kind(cfg, &r.account)?;
    let sl = items::ledger_or_refuse(cfg, kind, &r.indicator)?;
    if !sl.is_noted() {
        return Err(Rejection::SpecialNotAllowed { indicator: r.indicator.clone(), reason: "not a noted-item indicator" });
    }
    positive(r.amount)?;
    let signed = if kind == AccountKind::Customer { r.amount } else { -r.amount };
    let (d, l, g) = amounts(cfg, &r.doc_type, &r.currency, r.date, None, signed)?;
    let mut n = new_line(partner_role(kind), items::special_account(cfg, kind, &r.indicator, &r.account)?);
    n.partner = Some(r.partner.clone());
    n.special = Some(r.indicator.clone());
    n.noted = Some(Noted { doc: d, local: l, group: g });
    n.baseline = Some(r.due_date.unwrap_or(r.date));
    n.payment_method = r.payment_method.clone();
    n.text = Some(r.text.clone()).filter(|t| !t.is_empty());
    let mut lines = vec![n];
    let mut tax_items = Vec::new();
    if !r.tax.is_empty() {
        let dp_request = sl.class == SpecialClass::Request
            && !sl.targets.is_empty()
            && sl.targets.iter().all(|t| items::ledger_or_refuse(cfg, kind, t).is_ok_and(|x| x.class == SpecialClass::DownPayment));
        if !dp_request {
            return Err(Rejection::SpecialNotAllowed { indicator: r.indicator.clone(), reason: "tax only on a down-payment request" });
        }
        let (tl, ti) = crate::request_tax::on_request(cfg, &r.doc_type, &r.currency, r.date, signed, &r.tax)?;
        lines.extend(tl);
        tax_items = ti;
    }
    Ok(Draft {
        tax_data: dp_tax_data(cfg, &tax_items, r.date, &r.partner),
        tax_items,
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Noted item {} {}", r.indicator, r.partner) } else { r.text.clone() },
        reference: r.reference.clone(),
        lines,
        payment: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- statistical postings

/// Statistical posting (guarantee given or received, APAR-037): the partner line on the
/// indicator's account and the automatic offsetting line. Released by reversal (APAR-038).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatisticalPosting {
    pub date: Date,
    pub doc_type: String,
    pub currency: String,
    pub account: String,
    pub partner: String,
    pub indicator: String,
    /// Signed like the partner line (debit positive).
    pub amount: Decimal,
    /// Expiry of the guarantee (baseline of the item).
    #[serde(default)]
    pub due_date: Option<Date>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
}

pub(crate) fn statistical(cfg: &Config, _st: &State, r: &StatisticalPosting) -> R<Draft> {
    let kind = partner_kind(cfg, &r.account)?;
    let sl = items::ledger_or_refuse(cfg, kind, &r.indicator)?;
    if sl.class != SpecialClass::Statistical {
        return Err(Rejection::SpecialNotAllowed { indicator: r.indicator.clone(), reason: "not a statistical indicator" });
    }
    let offset = sl.offset_account.clone().ok_or(Rejection::SpecialNotAllowed { indicator: r.indicator.clone(), reason: "no offsetting account" })?;
    if r.amount.is_zero() {
        return Err(Rejection::ZeroAmount { line: 1 });
    }
    let (d, l, g) = amounts(cfg, &r.doc_type, &r.currency, r.date, None, r.amount)?;
    let mut p = new_line(partner_role(kind), items::special_account(cfg, kind, &r.indicator, &r.account)?);
    p.partner = Some(r.partner.clone());
    p.special = Some(r.indicator.clone());
    (p.doc, p.local, p.group) = (d, l, g);
    p.baseline = Some(r.due_date.unwrap_or(r.date));
    let mut o = new_line(LineRole::Entered, offset);
    (o.doc, o.local, o.group) = (-d, -l, -g);
    o.text = Some(format!("Statistical offset {} {}", r.indicator, r.partner));
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Statistical posting {} {}", r.indicator, r.partner) } else { r.text.clone() },
        reference: r.reference.clone(),
        lines: vec![p, o],
        payment: true,
        statistical: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- down payments

/// Tax on a down payment. `amount: None` asks the tax area's calculation (hook
/// `down_payment_tax_amount`); a given amount is posted as typed. Posted against the
/// down-payment tax clearing account; reversed in proportion when the advance is used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPaymentTax {
    pub code: String,
    #[serde(default)]
    pub amount: Option<Decimal>,
    /// Output tax (customers) or input tax (vendors) account.
    pub tax_account: String,
    /// Down-payment tax clearing account (the other side).
    pub clearing_account: String,
}

/// Tax contained in a gross down payment for a tax code, by the tax module's calculation
/// (TAX-080, TAX-083): the base is extracted from the gross amount and every posted component
/// counts. A code the tax module does not know is refused (`NoTaxCalculation`) rather than
/// posted without tax.
pub fn down_payment_tax_amount(cfg: &Config, code: &str, gross: Decimal, currency: &str, date: Date) -> R<Decimal> {
    if !cfg.tax.codes.contains_key(code) {
        return Err(Rejection::NoTaxCalculation(code.to_string()));
    }
    let dp = decimals(cfg, currency)?;
    let (_, taxes) = crate::tax::extract(cfg, code, date, gross, None, dp)?;
    Ok(taxes.iter().filter(|t| t.posting != crate::tax::TaxPosting::NoPosting).map(|t| t.tax).sum())
}

/// Tax items of a down payment's tax (one per posted component of the code; the company and
/// group amounts are split by the document-currency tax, the last component taking the
/// remainder so the items add up to the tax line exactly). `base` and `tax` carry the tax
/// account's sign.
pub(crate) fn dp_tax_items(
    cfg: &Config,
    t: &DownPaymentTax,
    date: Date,
    base: (Decimal, Decimal, Decimal),
    tax: (Decimal, Decimal, Decimal),
    currency: &str,
) -> R<Vec<crate::tax::TaxItem>> {
    use crate::tax::{ItemKind, TaxItem, TaxPosting};
    let code = crate::tax::tax_code(cfg, &t.code)?;
    let (dd, dl, dg) = (decimals(cfg, currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let comps = crate::tax::compute(cfg, &t.code, date, base.0, None, dd)?;
    let posted: Vec<_> = comps.into_iter().filter(|c| c.posting != TaxPosting::NoPosting).collect();
    let total: Decimal = posted.iter().map(|c| c.tax).sum();
    let n = posted.len();
    let mut used = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut out = Vec::with_capacity(n);
    for (i, c) in posted.into_iter().enumerate() {
        let share = |v: Decimal, dp: u32, u: Decimal| -> R<Decimal> {
            if i + 1 == n {
                Ok(v - u)
            } else if total.is_zero() {
                Ok(Decimal::ZERO)
            } else {
                Ok(round_to(div(mul(v, c.tax)?, total)?, dp))
            }
        };
        let (d, l, g) = (share(tax.0, dd, used.0)?, share(tax.1, dl, used.1)?, share(tax.2, dg, used.2)?);
        used = (used.0 + d, used.1 + l, used.2 + g);
        out.push(TaxItem {
            code: t.code.clone(),
            key: c.key.clone(),
            head: c.head.clone(),
            kind: code.kind,
            rate: c.rate.normalize(),
            base_doc: base.0,
            base_local: base.1,
            base_group: base.2,
            tax_doc: d,
            tax_local: l,
            tax_group: g,
            account: Some(t.tax_account.clone()),
            posting: TaxPosting::Separate,
            tax_date: date,
            registration: crate::tax::registration(cfg, cfg.tax.default_business_place.as_deref()).map(|r| r.gstin.clone()),
            business_place: cfg.tax.default_business_place.clone(),
            item: ItemKind::DownPayment,
            supply: code.supply,
            reverse_charge: code.reverse_charge,
            cash_only: false,
            deferred: None,
            manual: t.amount.is_some(),
            hsn: None,
            quantity: None,
            source: None,
            advance: None,
            offset_account: Some(t.clearing_account.clone()),
            doc_kind: None,
            jurisdiction: None,
        });
    }
    Ok(out)
}

/// Statutory tax data of a down-payment document that carries tax items.
fn dp_tax_data(cfg: &Config, items: &[crate::tax::TaxItem], date: Date, partner: &str) -> Option<crate::tax::TaxData> {
    if items.is_empty() {
        return None;
    }
    let bp = cfg.tax.default_business_place.clone();
    let pt = cfg.tax.partners.get(partner);
    Some(crate::tax::TaxData {
        tax_date: date,
        rate_date: None,
        registration: crate::tax::registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
        business_place: bp,
        partner: Some(partner.to_string()),
        partner_gstin: pt.and_then(|p| p.gstin.clone()),
        place_of_supply: pt.and_then(|p| p.state.clone()),
        doc_kind: None,
        lut: None,
        original: None,
    })
}

/// Down payment received from a customer or made to a vendor (APAR-027, 028, 029): money
/// against the partner's down-payment account, optionally paying a request (which it clears;
/// a part not paid stays requested).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPayment {
    pub date: Date,
    pub doc_type: String,
    pub currency: String,
    pub account: String,
    pub partner: String,
    /// Indicator of the down payment; default the request's first target.
    #[serde(default)]
    pub indicator: Option<String>,
    /// Positive amount paid.
    pub amount: Decimal,
    /// Bank G/L account.
    pub bank: String,
    #[serde(default)]
    pub request: Option<ItemRef>,
    #[serde(default)]
    pub tax: Vec<DownPaymentTax>,
    /// Typed rate (1 document currency = rate company currency).
    #[serde(default)]
    pub rate: Option<Decimal>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
}

pub(crate) fn down_payment(cfg: &Config, st: &State, r: &DownPayment) -> R<Draft> {
    let kind = partner_kind(cfg, &r.account)?;
    positive(r.amount)?;
    let mut messages = Vec::new();
    if let Some(rate) = r.rate {
        crate::settle::check_typed_rate(cfg, rt_for(cfg, &r.doc_type), &r.currency, r.date, rate, &mut messages)?;
    }
    let mut lines = Vec::new();
    let mut clears = Vec::new();
    let mut indicator = r.indicator.clone();
    let mut rest: Option<Line> = None;
    let mut taken_over: (Vec<Line>, Vec<crate::tax::TaxItem>) = (Vec::new(), Vec::new());
    if let Some(req) = &r.request {
        let (rd, rl) = open_item(st, req)?;
        let rs = items::ledger_of(cfg, rl).filter(|s| s.class == SpecialClass::Request && rl.noted.is_some());
        let Some(rs) = rs else {
            return Err(Rejection::ItemMismatch { item: req.clone(), reason: "not a request" });
        };
        if rl.partner.as_deref() != Some(r.partner.as_str()) || items::normal_account(cfg, rl) != r.account {
            return Err(Rejection::ItemMismatch { item: req.clone(), reason: "other partner" });
        }
        if rd.currency != r.currency {
            return Err(Rejection::ItemMismatch { item: req.clone(), reason: "other currency" });
        }
        let ind = indicator.clone().or_else(|| rs.targets.first().cloned()).unwrap_or_default();
        if !rs.targets.is_empty() && !rs.targets.contains(&ind) {
            return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "not a target of the request" });
        }
        indicator = Some(ind);
        let requested = items::value(rl).0.abs();
        if r.amount > requested {
            return Err(Rejection::ItemMismatch { item: req.clone(), reason: "more than requested" });
        }
        clears.push(req.clone());
        // Tax posted with the request is taken over by the down payment (TAX-082).
        if crate::request_tax::request_has_tax(st, req) {
            if !r.tax.is_empty() {
                return Err(Rejection::ItemMismatch { item: req.clone(), reason: "the request already carries the tax" });
            }
            taken_over = crate::request_tax::move_to_payment(cfg, st, req, r.amount, requested, r.date)?;
        }
        // The request is cleared; what is not paid stays requested as a new noted item.
        if r.amount < requested {
            let signed = if kind == AccountKind::Customer { requested - r.amount } else { r.amount - requested };
            let (d, l, g) = amounts(cfg, &r.doc_type, &r.currency, rd.date, None, signed)?;
            let mut n = mirror(rl, partner_role(kind));
            n.noted = Some(Noted { doc: d, local: l, group: g });
            n.baseline = rl.baseline;
            n.payment_method = rl.payment_method.clone();
            n.invoice_ref = Some(req.clone());
            n.text = Some(format!("Rest of request {}/{}", req.document, req.line));
            rest = Some(n);
        }
    }
    let ind = indicator.ok_or(Rejection::SpecialNotAllowed { indicator: String::new(), reason: "indicator required" })?;
    let into_special = !ind.is_empty();
    if into_special {
        let sl = items::ledger_or_refuse(cfg, kind, &ind)?;
        if sl.is_noted() || sl.class == SpecialClass::Statistical {
            return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "not a payable special-ledger transaction" });
        }
    }
    let inflow = kind == AccountKind::Customer;
    let (d, l, g) = amounts(cfg, &r.doc_type, &r.currency, r.date, r.rate, if inflow { r.amount } else { -r.amount })?;
    let mut b = new_line(LineRole::Payment, r.bank.clone());
    (b.doc, b.local, b.group) = (d, l, g);
    let mut p = new_line(partner_role(kind), if into_special { items::special_account(cfg, kind, &ind, &r.account)? } else { r.account.clone() });
    p.partner = Some(r.partner.clone());
    p.special = Some(ind.clone()).filter(|x| !x.is_empty());
    (p.doc, p.local, p.group) = (-d, -l, -g);
    p.baseline = Some(r.date);
    p.invoice_ref = r.request.clone();
    p.text = Some(r.text.clone()).filter(|t| !t.is_empty());
    lines.push(b);
    lines.push(p);
    lines.extend(rest);
    lines.extend(taken_over.0);
    // Tax on the down payment (output tax on advances received, input tax on advances paid).
    let mut tax_items = taken_over.1;
    for t in &r.tax {
        let amt = match t.amount {
            Some(a) => a,
            None => down_payment_tax_amount(cfg, &t.code, r.amount, &r.currency, r.date)?,
        };
        positive(amt)?;
        let signed = if inflow { amt } else { -amt };
        let (td, tl, tg) = amounts(cfg, &r.doc_type, &r.currency, r.date, r.rate, signed)?;
        let mut c = new_line(LineRole::DownPaymentTax, t.clearing_account.clone());
        (c.doc, c.local, c.group) = (td, tl, tg);
        c.assignment = Some(t.code.clone());
        let mut x = new_line(LineRole::DownPaymentTax, t.tax_account.clone());
        (x.doc, x.local, x.group) = (-td, -tl, -tg);
        x.assignment = Some(t.code.clone());
        lines.push(c);
        lines.push(x);
        // A code the tax module knows gives tax items (returns, audit), typed or calculated.
        if cfg.tax.codes.contains_key(&t.code) {
            let gross = amounts(cfg, &r.doc_type, &r.currency, r.date, r.rate, if inflow { r.amount } else { -r.amount })?;
            tax_items.extend(dp_tax_items(cfg, t, r.date, (-gross.0 + td, -gross.1 + tl, -gross.2 + tg), (-td, -tl, -tg), &r.currency)?);
        }
    }
    Ok(Draft {
        tax_data: dp_tax_data(cfg, &tax_items, r.date, &r.partner),
        tax_items,
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Down payment {} {}", ind, r.partner) } else { r.text.clone() },
        reference: r.reference.clone(),
        lines,
        clears,
        clearing_date: r.request.as_ref().map(|_| r.date),
        payment: true,
        messages,
        ..Draft::default()
    })
}

/// Clear down payments against the final invoice (APAR-030, 031, 032): each advance used is
/// transferred to the normal account at its historical amounts (no exchange difference), as a
/// credit (customer) or debit (vendor) item referring to the invoice; a partly used advance
/// leaves its rest open; tax on the used part is reversed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPaymentClearing {
    pub date: Date,
    pub doc_type: String,
    pub account: String,
    pub partner: String,
    pub invoice: ItemRef,
    /// Advances and the amount used of each (None = all of it), document currency.
    pub advances: Vec<(ItemRef, Option<Decimal>)>,
    #[serde(default)]
    pub text: String,
}

/// The down payment an advance item comes from (a rest left by an earlier clearing refers to
/// it).
fn root_advance(cfg: &Config, st: &State, it: &ItemRef) -> ItemRef {
    let mut cur = it.clone();
    for _ in 0..64 {
        let Ok((_, l)) = item_line(st, &cur) else { break };
        match &l.invoice_ref {
            Some(r) if items::is_down_payment(cfg, l) && item_line(st, r).is_ok_and(|(_, x)| items::is_down_payment(cfg, x)) => cur = r.clone(),
            _ => break,
        }
    }
    cur
}

pub(crate) fn down_payment_clearing(cfg: &Config, st: &State, r: &DownPaymentClearing) -> R<Draft> {
    let kind = partner_kind(cfg, &r.account)?;
    let (id, il) = open_item(st, &r.invoice)?;
    if il.partner.as_deref() != Some(r.partner.as_str()) || il.account != r.account || il.special.is_some() {
        return Err(Rejection::ItemMismatch { item: r.invoice.clone(), reason: "not an invoice of this partner and account" });
    }
    if r.advances.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut lines = Vec::new();
    let mut own = Vec::new();
    let mut clears = Vec::new();
    let mut latest = r.date.max(id.date);
    let mut seen = std::collections::BTreeSet::new();
    let mut tax_items = Vec::new();
    for (adv, used) in &r.advances {
        if !seen.insert(adv.clone()) {
            return Err(Rejection::ItemMismatch { item: adv.clone(), reason: "listed twice" });
        }
        let (ad, al) = open_item(st, adv)?;
        if !items::is_down_payment(cfg, al) || al.partner.as_deref() != Some(r.partner.as_str()) || items::normal_account(cfg, al) != r.account {
            return Err(Rejection::ItemMismatch { item: adv.clone(), reason: "not a down payment of this partner" });
        }
        if ad.currency != id.currency {
            return Err(Rejection::ItemMismatch { item: adv.clone(), reason: "other currency" });
        }
        latest = latest.max(ad.date);
        let full = al.doc.abs();
        let a = used.unwrap_or(full);
        positive(a)?;
        crate::engine::check_scale(cfg, &id.currency, a)?;
        if a > full {
            return Err(Rejection::ItemMismatch { item: adv.clone(), reason: "more than the down payment" });
        }
        let sign = if al.doc < Decimal::ZERO { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
        let part = |v: Decimal, dp: u32| -> R<Decimal> {
            if a == full {
                Ok(v)
            } else {
                Ok(round_to(div(mul(v, a)?, full)?, dp))
            }
        };
        let (ud, ul, ug) = (sign * a, part(al.local, dl)?, part(al.group, dg)?);
        // Clear the advance with its mirror; a rest stays open as a new advance item.
        clears.push(adv.clone());
        own.push(lines.len());
        lines.push(mirror(al, LineRole::Clearing));
        if a < full {
            let mut rest = new_line(partner_role(kind), al.account.clone());
            rest.partner = al.partner.clone();
            rest.special = al.special.clone();
            (rest.doc, rest.local, rest.group) = (al.doc - ud, al.local - ul, al.group - ug);
            rest.baseline = al.baseline;
            rest.invoice_ref = Some(adv.clone());
            rest.text = Some(format!("Rest of down payment {}/{}", adv.document, adv.line));
            lines.push(rest);
        }
        // The used part moves to the normal account, against the invoice.
        let mut n = new_line(partner_role(kind), r.account.clone());
        n.partner = Some(r.partner.clone());
        (n.doc, n.local, n.group) = (ud, ul, ug);
        n.invoice_ref = Some(r.invoice.clone());
        n.text = Some(format!("Down payment {}/{} set off", adv.document, adv.line));
        lines.push(n);
        // Tax on the used part of the advance is reversed (the invoice carries the full tax).
        let root = root_advance(cfg, st, adv);
        let (rd, rl) = item_line(st, &root)?;
        let root_full = rl.doc.abs();
        let remaining_after = full - a;
        for t in rd.lines.iter().filter(|x| x.role == LineRole::DownPaymentTax) {
            let done = st
                .order
                .iter()
                .filter_map(|n| st.documents.get(n))
                .filter(|d| !st.reversed.contains(&d.number) && d.reverses.is_none())
                .flat_map(|d| d.lines.iter())
                .filter(|x| x.role == LineRole::DownPaymentTax && x.invoice_ref.as_ref() == Some(&root) && x.account == t.account)
                .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |s, x| (s.0 + x.doc, s.1 + x.local, s.2 + x.group));
            let (td, tl, tgg) = if remaining_after.is_zero() {
                (-t.doc - done.0, -t.local - done.1, -t.group - done.2)
            } else {
                let p = |v: Decimal, dp: u32| -> R<Decimal> { Ok(round_to(div(mul(-v, a)?, root_full)?, dp)) };
                (p(t.doc, decimals(cfg, &id.currency)?)?, p(t.local, dl)?, p(t.group, dg)?)
            };
            if td.is_zero() && tl.is_zero() && tgg.is_zero() {
                continue;
            }
            let mut x = new_line(LineRole::DownPaymentTax, t.account.clone());
            (x.doc, x.local, x.group) = (td, tl, tgg);
            x.assignment = t.assignment.clone();
            x.invoice_ref = Some(root.clone());
            x.text = Some("Tax on down payment reversed".to_string());
            lines.push(x);
            // Tax items of the advance on this tax account are reversed in the same share.
            let src: Vec<&crate::tax::TaxItem> =
                rd.tax_items.iter().filter(|i| i.item == crate::tax::ItemKind::DownPayment && i.account.as_ref() == Some(&t.account)).collect();
            let weight: Decimal = src.iter().map(|i| i.tax_doc).sum();
            let mut used = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
            let dd = decimals(cfg, &id.currency)?;
            for (k, i) in src.iter().enumerate() {
                let sh = |v: Decimal, dp: u32, u: Decimal| -> R<Decimal> {
                    if k + 1 == src.len() {
                        Ok(v - u)
                    } else if weight.is_zero() {
                        Ok(Decimal::ZERO)
                    } else {
                        Ok(round_to(div(mul(v, i.tax_doc)?, weight)?, dp))
                    }
                };
                let (a, b, c) = (sh(td, dd, used.0)?, sh(tl, dl, used.1)?, sh(tgg, dg, used.2)?);
                used = (used.0 + a, used.1 + b, used.2 + c);
                let scale = |v: Decimal, dp: u32| -> R<Decimal> {
                    if i.tax_doc.is_zero() {
                        Ok(Decimal::ZERO)
                    } else {
                        Ok(round_to(div(mul(v, a)?, i.tax_doc)?, dp))
                    }
                };
                tax_items.push(crate::tax::TaxItem {
                    base_doc: scale(i.base_doc, dd)?,
                    base_local: scale(i.base_local, dl)?,
                    base_group: scale(i.base_group, dg)?,
                    tax_doc: a,
                    tax_local: b,
                    tax_group: c,
                    item: crate::tax::ItemKind::AdvanceReversal,
                    advance: Some(root.document.clone()),
                    tax_date: r.date,
                    manual: false,
                    ..(*i).clone()
                });
            }
        }
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: id.currency.clone(),
        text: if r.text.is_empty() { format!("Down payments set off against {}", r.invoice.document) } else { r.text.clone() },
        lines,
        clears,
        clears_own: own,
        clearing_date: Some(latest),
        payment: true,
        tax_data: dp_tax_data(cfg, &tax_items, r.date, &r.partner),
        tax_items,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- transfers

/// Move open items of a partner to another special-ledger indicator or back to the normal
/// account, at their historical amounts, keeping terms and the invoice link (transfer to
/// doubtful receivables, APAR-180).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub date: Date,
    pub doc_type: String,
    pub items: Vec<ItemRef>,
    /// Target indicator; None = the normal account.
    #[serde(default)]
    pub to_indicator: Option<String>,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn transfer(cfg: &Config, st: &State, r: &Transfer) -> R<Draft> {
    let mut lines = Vec::new();
    let mut own = Vec::new();
    let mut currency: Option<String> = None;
    let mut latest = r.date;
    if r.items.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    for it in &r.items {
        let (d, l) = open_item(st, it)?;
        if matches!(items::class_of(cfg, l), Some(SpecialClass::DownPayment | SpecialClass::Request | SpecialClass::Bill | SpecialClass::Statistical))
            || l.noted.is_some()
        {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "has its own transaction" });
        }
        if currency.get_or_insert_with(|| d.currency.clone()) != &d.currency {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other currency" });
        }
        latest = latest.max(d.date);
        let kind = partner_kind(cfg, &l.account)?;
        let normal = items::normal_account(cfg, l);
        let target = match &r.to_indicator {
            Some(i) => {
                let sl = items::ledger_or_refuse(cfg, kind, i)?;
                if sl.class != SpecialClass::Other {
                    return Err(Rejection::SpecialNotAllowed { indicator: i.clone(), reason: "transfers go to an 'other' indicator" });
                }
                items::special_account(cfg, kind, i, &normal)?
            }
            None => normal,
        };
        own.push(lines.len());
        lines.push(mirror(l, LineRole::Clearing));
        let mut n = new_line(partner_role(kind), target);
        n.partner = l.partner.clone();
        n.special = r.to_indicator.clone();
        (n.doc, n.local, n.group) = (l.doc, l.local, l.group);
        n.terms = items::terms_of(st, it, l);
        n.baseline = st.baselines.get(it).copied().or(l.baseline);
        n.invoice_ref = Some(l.invoice_ref.clone().unwrap_or_else(|| it.clone()));
        n.reason = l.reason.clone();
        n.ext = l.ext.clone();
        n.text = Some(format!("Transfer of {}/{}", it.document, it.line));
        lines.push(n);
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: currency.unwrap_or_default(),
        text: if r.text.is_empty() { "Transfer of open items".to_string() } else { r.text.clone() },
        lines,
        clears: r.items.clone(),
        clears_own: own,
        clearing_date: Some(latest),
        payment: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- value adjustments

/// Individual value adjustment of a doubtful item (APAR-051): bad-debt expense against a
/// value-adjustment item on the customer, referring to the invoice. Released by write-off or
/// by reversal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueAdjustment {
    pub date: Date,
    pub doc_type: String,
    pub account: String,
    pub partner: String,
    pub indicator: String,
    /// The doubtful item.
    pub invoice: ItemRef,
    /// Positive amount provided, document currency of the invoice.
    pub amount: Decimal,
    pub expense_account: String,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn value_adjustment(cfg: &Config, st: &State, r: &ValueAdjustment) -> R<Draft> {
    let kind = partner_kind(cfg, &r.account)?;
    let sl = items::ledger_or_refuse(cfg, kind, &r.indicator)?;
    if sl.class != SpecialClass::ValueAdjustment {
        return Err(Rejection::SpecialNotAllowed { indicator: r.indicator.clone(), reason: "not a value-adjustment indicator" });
    }
    let (id, il) = open_item(st, &r.invoice)?;
    if il.partner.as_deref() != Some(r.partner.as_str()) {
        return Err(Rejection::ItemMismatch { item: r.invoice.clone(), reason: "other partner" });
    }
    if items::normal_account(cfg, il) != r.account {
        return Err(Rejection::ItemMismatch { item: r.invoice.clone(), reason: "other account" });
    }
    positive(r.amount)?;
    // Value adjustments still open on the invoice already provide part of it.
    let mut provided = r.amount;
    for v in &st.open {
        let Ok((_, l)) = item_line(st, v) else { continue };
        if items::class_of(cfg, l) == Some(SpecialClass::ValueAdjustment) && l.invoice_ref.as_ref() == Some(&r.invoice) {
            provided = provided.checked_add(l.doc.abs()).ok_or(Rejection::Overflow)?;
        }
    }
    if provided > il.doc.abs() {
        return Err(Rejection::ItemMismatch { item: r.invoice.clone(), reason: "more than the item" });
    }
    let signed = if il.doc > Decimal::ZERO { -r.amount } else { r.amount };
    let (d, l, g) = amounts(cfg, &r.doc_type, &id.currency, r.date, None, signed)?;
    let mut v = new_line(partner_role(kind), items::special_account(cfg, kind, &r.indicator, &r.account)?);
    v.partner = Some(r.partner.clone());
    v.special = Some(r.indicator.clone());
    (v.doc, v.local, v.group) = (d, l, g);
    v.invoice_ref = Some(r.invoice.clone());
    v.baseline = Some(r.date);
    let mut e = new_line(LineRole::Entered, r.expense_account.clone());
    (e.doc, e.local, e.group) = (-d, -l, -g);
    e.text = Some(format!("Value adjustment of {}/{}", r.invoice.document, r.invoice.line));
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: id.currency.clone(),
        text: if r.text.is_empty() { format!("Individual value adjustment {}", r.partner) } else { r.text.clone() },
        lines: vec![e, v],
        payment: true,
        ..Draft::default()
    })
}

/// Write off items (APAR-182): the items and their open individual value adjustments are
/// cleared; the rest is the loss. Lines for a tax correction can be added (tax area hook).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteOff {
    pub date: Date,
    pub doc_type: String,
    pub items: Vec<ItemRef>,
    pub loss_account: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Tax correction lines (e.g. output tax recovered), in the items' currency.
    #[serde(default)]
    pub tax_lines: Vec<JournalLine>,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn write_off(cfg: &Config, st: &State, r: &WriteOff) -> R<Draft> {
    if r.items.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    if let Some(code) = &r.reason {
        if !cfg.difference_reasons.contains_key(code) {
            return Err(Rejection::UnknownReason(code.clone()));
        }
    }
    let mut all: Vec<ItemRef> = r.items.clone();
    let mut currency: Option<String> = None;
    let mut partner: Option<Option<String>> = None;
    let mut latest = r.date;
    for it in &r.items {
        let (d, l) = open_item(st, it)?;
        if l.noted.is_some()
            || matches!(
                items::class_of(cfg, l),
                Some(SpecialClass::DownPayment | SpecialClass::Request | SpecialClass::Statistical | SpecialClass::ValueAdjustment)
            )
        {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "not a receivable or payable" });
        }
        if currency.get_or_insert_with(|| d.currency.clone()) != &d.currency {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other currency" });
        }
        if partner.get_or_insert_with(|| l.partner.clone()) != &l.partner {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other partner" });
        }
        latest = latest.max(d.date);
    }
    // Open value adjustments of the items (directly or through their invoice) are released.
    let targets: Vec<ItemRef> = r
        .items
        .iter()
        .flat_map(|it| {
            let inv = item_line(st, it).ok().and_then(|(_, l)| l.invoice_ref.clone());
            std::iter::once(it.clone()).chain(inv)
        })
        .collect();
    for v in &st.open {
        let Ok((d, l)) = item_line(st, v) else { continue };
        if items::class_of(cfg, l) == Some(SpecialClass::ValueAdjustment)
            && l.invoice_ref.as_ref().is_some_and(|x| targets.contains(x))
            && !all.contains(v)
        {
            if currency.as_deref() != Some(d.currency.as_str()) {
                return Err(Rejection::ItemMismatch { item: v.clone(), reason: "other currency" });
            }
            latest = latest.max(d.date);
            all.push(v.clone());
        }
    }
    let cur = currency.unwrap_or_default();
    let mut lines = Vec::new();
    let mut own = Vec::new();
    for it in &all {
        let (_, l) = item_line(st, it)?;
        own.push(lines.len());
        lines.push(mirror(l, LineRole::Clearing));
    }
    for j in &r.tax_lines {
        let mut t = crate::settle::extra_line(cfg, j)?;
        (t.doc, t.local, t.group) = amounts(cfg, &r.doc_type, &cur, r.date, None, j.amount)?;
        lines.push(t);
    }
    let (sd, sl, sg) = lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |s, l| (s.0 + l.doc, s.1 + l.local, s.2 + l.group));
    let mut loss = new_line(LineRole::PaymentDifference, r.loss_account.clone());
    (loss.doc, loss.local, loss.group) = (-sd, -sl, -sg);
    loss.reason = r.reason.clone();
    loss.text = Some("Written off".to_string());
    lines.push(loss);
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cur,
        text: if r.text.is_empty() { "Write-off".to_string() } else { r.text.clone() },
        lines,
        clears: all,
        clears_own: own,
        clearing_date: Some(latest),
        payment: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- lump-sum provision

/// One ageing band: items at least `from_days` past their net due date get `pct`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgeBand {
    pub from_days: i64,
    pub pct: Decimal,
}

/// Lump-sum (ageing) value adjustment at a key date, reversed the next day (APAR-181).
/// Customer receivables open at the key date on normal and doubtful accounts; items with an
/// individual value adjustment are left out (they are provided individually).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionRun {
    pub key_date: Date,
    pub doc_type: String,
    pub bands: Vec<AgeBand>,
    pub expense_account: String,
    pub provision_account: String,
    #[serde(default)]
    pub reversal_date: Option<Date>,
}

/// Per band: (from days, base, percent, provision), company currency.
pub fn provision_plan(cfg: &Config, st: &State, r: &ProvisionRun) -> R<Vec<(i64, Decimal, Decimal, Decimal)>> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut bands = r.bands.clone();
    bands.sort_by_key(|b| b.from_days);
    let mut base: Vec<Decimal> = vec![Decimal::ZERO; bands.len()];
    let adjusted: std::collections::BTreeSet<ItemRef> = st
        .documents
        .values()
        .flat_map(|d| d.lines.iter().map(move |l| (d, l)))
        .filter(|(d, l)| {
            l.open_item
                && items::class_of(cfg, l) == Some(SpecialClass::ValueAdjustment)
                && crate::closing::open_at(st, &ItemRef { document: d.number.clone(), line: l.no }, r.key_date)
        })
        .filter_map(|(_, l)| l.invoice_ref.clone())
        .collect();
    for d in st.documents.values().filter(|d| d.date <= r.key_date) {
        for l in d.lines.iter().filter(|l| l.open_item && l.local > Decimal::ZERO) {
            if !cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer)
                || !matches!(items::class_of(cfg, l), None | Some(SpecialClass::Other))
            {
                continue;
            }
            let it = ItemRef { document: d.number.clone(), line: l.no };
            if !crate::closing::open_at(st, &it, r.key_date) || adjusted.contains(&it) || l.invoice_ref.as_ref().is_some_and(|x| adjusted.contains(x))
            {
                continue;
            }
            let days = crate::terms::item_due(cfg, st, &it)?.net.days_until(r.key_date);
            if let Some(i) = bands.iter().rposition(|b| days >= b.from_days) {
                if let Some(x) = base.get_mut(i) {
                    *x += l.local;
                }
            }
        }
    }
    bands.iter().zip(base).map(|(b, x)| Ok((b.from_days, x, b.pct, round_to(div(mul(x, b.pct)?, Decimal::ONE_HUNDRED)?, dl)))).collect()
}

pub(crate) fn provision(cfg: &Config, st: &State, r: &ProvisionRun) -> R<Draft> {
    let plan = provision_plan(cfg, st, r)?;
    let total: Decimal = plan.iter().map(|x| x.3).sum();
    if total.is_zero() {
        return Err(Rejection::NothingToPost);
    }
    let lc = cfg.local_currency.clone();
    let (d, l, g) = amounts(cfg, &r.doc_type, &lc, r.key_date, None, total)?;
    let mut e = new_line(LineRole::Entered, r.expense_account.clone());
    (e.doc, e.local, e.group) = (d, l, g);
    e.text =
        Some(plan.iter().filter(|x| !x.3.is_zero()).map(|x| format!("{}+ days: {} x {}% = {}", x.0, x.1, x.2, x.3)).collect::<Vec<_>>().join("; "));
    let mut p = new_line(LineRole::Entered, r.provision_account.clone());
    (p.doc, p.local, p.group) = (-d, -l, -g);
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.key_date,
        currency: lc,
        text: format!("Lump-sum value adjustment at {}", r.key_date),
        lines: vec![e, p],
        reverse_on: Some(r.reversal_date.unwrap_or(r.key_date.add_days(1))),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- payment run

/// Special-ledger items the payment run pays (APAR-053, APAR-126): vendor requests listed in
/// `run_special` become down payments (clearing the request); other listed special items
/// (bills payable) are paid by clearing at maturity. Due and unblocked items only.
pub fn run_requests(cfg: &Config, st: &State, run: &crate::payments::PaymentRun) -> R<Vec<Request>> {
    let mut out = Vec::new();
    let tol = cfg.payment_tolerance_days;
    for it in &st.open {
        let (d, l) = item_line(st, it)?;
        let Some(ind) = l.special.as_deref() else { continue };
        if !cfg.apar.run_special.iter().any(|x| x == ind) || !cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor) {
            continue;
        }
        let normal = items::normal_account(cfg, l);
        if !run.accounts.is_empty() && !run.accounts.contains(&normal) {
            continue;
        }
        if !st.blocks_of(it).is_empty() || crate::partners::payment_blocked(cfg, l.partner.as_deref()) {
            continue;
        }
        let due = crate::terms::item_due(cfg, st, it)?.net;
        if due.add_days(tol) >= run.next_date {
            continue;
        }
        let method = items::payment_method_of(st, it, l).filter(|m| run.methods.contains(m)).or_else(|| run.methods.first().cloned());
        let Some(bank) = method.and_then(|m| cfg.payment_methods.iter().find(|x| x.code == m)).map(|m| m.bank_account.clone()) else { continue };
        let Some(sl) = items::ledger_of(cfg, l) else { continue };
        let partner = l.partner.clone().unwrap_or_default();
        if l.noted.is_some() {
            out.push(Request::Items(items::ItemRequest::DownPayment(DownPayment {
                date: run.date,
                doc_type: run.doc_type.clone(),
                currency: d.currency.clone(),
                account: normal,
                partner,
                indicator: sl.targets.first().cloned(),
                amount: items::value(l).0.abs(),
                bank,
                request: Some(it.clone()),
                tax: vec![],
                rate: None,
                text: format!("Payment run {}", run.date),
                reference: None,
            })));
        } else if l.doc < Decimal::ZERO {
            out.push(Request::Clearing(Clearing {
                date: run.date,
                doc_type: run.doc_type.clone(),
                currency: d.currency.clone(),
                account: l.account.clone(),
                partner: l.partner.clone(),
                items: vec![it.clone()],
                bank: Some((bank, -l.doc)),
                mode: ClearingMode::Full,
                user_group: run.user_group.clone(),
                reason: None,
                text: format!("Payment run {}", run.date),
                reference: None,
                assignment: None,
                discount_override: vec![(it.clone(), Decimal::ZERO)],
                payment_run: true,
            }));
        }
    }
    Ok(out)
}
