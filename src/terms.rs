//! Payment terms: baseline date, day limits, discount tiers and due dates of open items.

use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Due dates of an item. Discount tiers are absent when the term has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueDates {
    pub baseline: Date,
    pub discount1: Option<(Date, Decimal)>,
    pub discount2: Option<(Date, Decimal)>,
    pub net: Date,
}

impl DueDates {
    pub fn immediate(baseline: Date) -> Self {
        Self { baseline, discount1: None, discount2: None, net: baseline }
    }

    /// Discount percent available when paying on `on`, with `grace` extra days per tier.
    pub fn discount_pct(&self, on: Date, grace: u32) -> Decimal {
        let g = i64::from(grace);
        for (d, p) in [self.discount1, self.discount2].into_iter().flatten() {
            if on <= d.add_days(g) {
                return p;
            }
        }
        Decimal::ZERO
    }
}

pub fn term<'a>(cfg: &'a Config, code: &str) -> R<&'a PaymentTerm> {
    cfg.payment_terms.get(code).ok_or_else(|| Rejection::UnknownTerms(code.to_string()))
}

/// Terms may be limited to customers or vendors.
pub fn check_kind(cfg: &Config, code: &str, kind: AccountKind) -> R<()> {
    let t = term(cfg, code)?;
    if (t.customers_only && kind != AccountKind::Customer) || (t.vendors_only && kind != AccountKind::Vendor) {
        return Err(Rejection::TermNotAllowed { terms: code.to_string(), kind });
    }
    Ok(())
}

/// Due dates for a term and baseline. The first day-limit entry whose limit covers the
/// baseline's day of month applies; it may move the baseline to a fixed day some months on
/// (clamped to the month end). Days count from the (moved) baseline.
pub fn due_dates(cfg: &Config, code: &str, baseline: Date) -> R<DueDates> {
    let t = term(cfg, code)?;
    let e = t.entries.iter().find(|e| baseline.d <= e.up_to_day).ok_or(Rejection::NoDayLimit { terms: code.to_string(), day: baseline.d })?;
    let base = if e.fixed_day.is_some() || e.add_months > 0 { baseline.add_months(e.add_months, e.fixed_day) } else { baseline };
    let tier = |x: Option<(u32, Decimal)>| x.map(|(days, pct)| (base.add_days(i64::from(days)), pct));
    // A term with discount tiers but no net days is due net on its last discount day (the
    // second tier's, else the first's), never before its own discount dates.
    let net_days = if e.net_days > 0 { e.net_days } else { e.discount2.or(e.discount1).map_or(0, |x| x.0) };
    Ok(DueDates { baseline: base, discount1: tier(e.discount1), discount2: tier(e.discount2), net: base.add_days(i64::from(net_days)) })
}

/// The line behind an item reference.
pub fn item_line<'a>(st: &'a State, r: &ItemRef) -> R<(&'a Document, &'a Line)> {
    let d = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    let l = d.lines.iter().find(|l| l.no == r.line).ok_or_else(|| Rejection::NotAnItem(r.clone()))?;
    Ok((d, l))
}

/// Normal direction of an invoice on the account kind: customers owe us (debit), we owe
/// vendors (credit).
fn is_invoice_side(kind: AccountKind, l: &Line) -> bool {
    match kind {
        AccountKind::Customer => l.local > Decimal::ZERO || (l.local.is_zero() && l.doc > Decimal::ZERO),
        AccountKind::Vendor => l.local < Decimal::ZERO || (l.local.is_zero() && l.doc < Decimal::ZERO),
        AccountKind::Gl => true,
    }
}

/// Due dates of an open item. A credit memo (opposite side) that refers to an invoice
/// follows the invoice; one without a reference is due at once at its baseline.
pub fn item_due(cfg: &Config, st: &State, r: &ItemRef) -> R<DueDates> {
    let (d, l) = item_line(st, r)?;
    let kind = cfg.accounts.get(&l.account).map_or(AccountKind::Gl, |a| a.kind);
    let baseline = st.baselines.get(r).copied().or(l.baseline).unwrap_or(d.date);
    // Terms after changes of the item's data (APAR-023).
    let terms = crate::items::terms_of(st, r, l);
    if !is_invoice_side(kind, l) {
        if let Some(inv) = &l.invoice_ref {
            if inv != r {
                return item_due(cfg, st, inv);
            }
        }
        // A credit memo may be marked to follow its own terms (APAR-006).
        let own = l.ext.as_ref().is_some_and(|e| e.credit_follows_terms);
        return match (&terms, own) {
            (Some(t), true) => due_dates(cfg, t, baseline),
            _ => Ok(DueDates::immediate(baseline)),
        };
    }
    match &terms {
        Some(t) => due_dates(cfg, t, baseline),
        None => Ok(DueDates::immediate(baseline)),
    }
}

/// Discount percent for an item paid on `on`. A credit memo with an invoice reference gets
/// the invoice's tier; one without reference gets the first tier of its own terms.
pub fn item_discount_pct(cfg: &Config, st: &State, r: &ItemRef, on: Date, grace: u32) -> R<Decimal> {
    let (d, l) = item_line(st, r)?;
    // Down payments and noted items never earn cash discount (APAR-033).
    if l.noted.is_some() || crate::items::is_down_payment(cfg, l) {
        return Ok(Decimal::ZERO);
    }
    let kind = cfg.accounts.get(&l.account).map_or(AccountKind::Gl, |a| a.kind);
    if is_invoice_side(kind, l) || l.invoice_ref.as_ref().is_some_and(|i| i != r) || l.ext.as_ref().is_some_and(|e| e.credit_follows_terms) {
        return Ok(item_due(cfg, st, r)?.discount_pct(on, grace));
    }
    let baseline = st.baselines.get(r).copied().or(l.baseline).unwrap_or(d.date);
    Ok(match &crate::items::terms_of(st, r, l) {
        Some(t) => due_dates(cfg, t, baseline)?.discount1.map_or(Decimal::ZERO, |x| x.1),
        None => Decimal::ZERO,
    })
}
