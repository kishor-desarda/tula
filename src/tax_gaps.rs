//! Common tax options that the first build left open (the tax spec):
//! expected input tax on the GR/IR regrouping (TAX-033), deferred tax only when a bill or
//! cheque is honoured (TAX-103), tax type of use (TAX-022), single-market indicators and the
//! recapitulative statement of supplies (TAX-064).

use crate::engine::{decimals, new_line, translate_rt};
use crate::model::*;
use crate::state::State;
use crate::tax::{compute, TaxPosting};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// Expected input tax on goods received not invoiced (TAX-033): per order with a
/// received-not-invoiced GR/IR balance, the deductible input tax of the order line's code
/// (else the configured code) on that balance, debited to the expected-tax account and
/// credited to the received-not-invoiced liability, so the liability shows the gross amount.
/// Reversed with the regrouping. Nothing without `tax.grir_expected_tax`.
pub(crate) fn grir_expected_tax(cfg: &Config, st: &State, date: Date, liability: &str) -> R<Vec<Line>> {
    let Some(account) = cfg.tax.grir_expected_tax.as_ref() else { return Ok(Vec::new()) };
    grir_expected_tax_on(cfg, st, date, liability, account)
}

/// The expected input tax lines of `grir_expected_tax` on a given account: the one
/// implementation, also used by the extended regrouping run (MAT-152, GL-151).
pub(crate) fn grir_expected_tax_on(cfg: &Config, st: &State, date: Date, liability: &str, account: &str) -> R<Vec<Line>> {
    let dp = decimals(cfg, &cfg.local_currency)?;
    let mut total = Decimal::ZERO;
    for (key, (local, _)) in crate::materials::grir_as_of(st, date) {
        if local <= Decimal::ZERO {
            continue;
        }
        let code = st.logistics.order_line(&key).and_then(|(_, l)| l.tax_code.clone()).or_else(|| cfg.tax.grir_tax_code.clone());
        let Some(code) = code else { continue };
        for t in compute(cfg, &code, date, local, None, dp)? {
            if t.posting == TaxPosting::Separate {
                total = add(total, t.tax)?;
            }
        }
    }
    if total.is_zero() {
        return Ok(Vec::new());
    }
    let group = translate_rt(cfg, &cfg.rate_type, total, &cfg.local_currency, &cfg.group_currency, date)?;
    let mut dr = new_line(LineRole::Entered, account.to_string());
    (dr.doc, dr.local, dr.group) = (total, total, group);
    dr.text = Some(format!("Expected input tax on goods received not invoiced at {date}"));
    let mut cr = dr.clone();
    cr.account = liability.to_string();
    (cr.doc, cr.local, cr.group) = (-total, -total, -group);
    Ok(vec![dr, cr])
}

/// Paid share of a document for the deferred-tax transfer (TAX-100..103): as
/// `tax_gst::paid_fraction`; with `tax.deferred_on_encashment`, an item cleared by a bill of
/// exchange whose bill item is still open, or by a cheque not yet cashed, does not count.
pub(crate) fn paid_fraction(cfg: &Config, st: &State, d: &Document, date: Date) -> Decimal {
    let f = crate::tax_gst::paid_fraction(st, d, date);
    if !cfg.tax.deferred_on_encashment {
        return f;
    }
    let mut gross = Decimal::ZERO;
    let mut pending = Decimal::ZERO;
    for l in
        d.lines.iter().filter(|l| l.open_item && l.partner.is_some() && matches!(l.role, LineRole::Customer | LineRole::Vendor | LineRole::Entered))
    {
        gross = gross.saturating_add(l.doc.abs());
        let r = ItemRef { document: d.number.clone(), line: l.no };
        if let Some((by, on)) = st.cleared.get(&r) {
            if *on <= date && !honoured(cfg, st, by, date) {
                pending = pending.saturating_add(l.doc.abs());
            }
        }
    }
    match pending.checked_div(gross) {
        Some(p) if !gross.is_zero() => f.saturating_sub(p).max(Decimal::ZERO),
        _ => f,
    }
}

/// A clearing document is final at `date`: every bill item it opened is cleared by then and
/// every cheque that paid it is cashed by then.
fn honoured(cfg: &Config, st: &State, by: &str, date: Date) -> bool {
    let Some(doc) = st.documents.get(by) else { return true };
    for l in &doc.lines {
        if crate::items::class_of(cfg, l) == Some(crate::items::SpecialClass::Bill) {
            let it = ItemRef { document: doc.number.clone(), line: l.no };
            if !st.cleared.get(&it).is_some_and(|(_, on)| *on <= date) {
                return false;
            }
        }
    }
    for c in st.register.cheques.values().filter(|c| c.payment.as_deref() == Some(by)) {
        if !crate::cheques::cashed(st, c).is_some_and(|on| on <= date) {
            return false;
        }
    }
    true
}

/// Tax type of use of a code (TAX-022). A consumer use tax is self-assessed: the code carries
/// an input component and a liability component with opposite sign (the reverse-charge
/// mechanism), so the vendor is paid the net amount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TaxUse {
    #[default]
    Sales,
    Use,
    Service,
    Lease,
}

/// Tax type of use of a code: configured, else sales.
pub fn tax_use(cfg: &Config, code: &str) -> TaxUse {
    cfg.tax.uses.get(code).copied().unwrap_or_default()
}

fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// Tax due (output tax and self-assessed liability) per tax type of use and component key
/// for tax dates in `from..=to`: (use, key) -> (base, tax), both positive for a liability.
pub fn tax_due_by_use(cfg: &Config, st: &State, from: Date, to: Date) -> BTreeMap<(TaxUse, String), (Decimal, Decimal)> {
    let mut out: BTreeMap<(TaxUse, String), (Decimal, Decimal)> = BTreeMap::new();
    for d in live(st) {
        for t in d.tax_items.iter().filter(|t| t.tax_date >= from && t.tax_date <= to && t.item != crate::tax::ItemKind::Settlement) {
            if t.tax_local >= Decimal::ZERO {
                continue;
            }
            let e = out.entry((tax_use(cfg, &t.code), t.key.clone())).or_default();
            e.0 = e.0.saturating_add(t.base_local.abs());
            e.1 = e.1.saturating_sub(t.tax_local);
        }
    }
    out
}

/// Single-market indicator of a code (TAX-064).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MarketIndicator {
    /// Supply or acquisition of goods.
    Goods,
    /// Services taxed where the customer is.
    Services,
    /// Triangular transaction (the middle party's supply).
    Triangular,
    /// Acquisition whose tax and input credit net to zero (reverse charge).
    ZeroBalance,
}

/// One row of the recapitulative statement: partner, its tax number and country, indicator,
/// value of the supplies (company currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecapRow {
    pub partner: String,
    pub tax_number: Option<String>,
    pub country: Option<String>,
    pub indicator: MarketIndicator,
    pub value: Decimal,
}

/// Recapitulative statement of supplies to other member states (TAX-064): output tax items of
/// codes with a single-market indicator, tax date in `from..=to`, summed per partner and
/// indicator. Only the items of the code's first component count, so each line's base counts
/// once however many components the code has.
pub fn recapitulative_statement(cfg: &Config, st: &State, from: Date, to: Date) -> Vec<RecapRow> {
    let mut sums: BTreeMap<(String, MarketIndicator), Decimal> = BTreeMap::new();
    for d in live(st) {
        let Some(partner) = d.lines.iter().find_map(|l| l.partner.clone()) else { continue };
        for t in d.tax_items.iter().filter(|t| t.tax_date >= from && t.tax_date <= to && t.kind == crate::tax::TaxKind::Output) {
            let Some(ind) = cfg.tax.single_market.get(&t.code) else { continue };
            let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).map(|c| c.key.as_str());
            if t.item == crate::tax::ItemKind::Settlement || first != Some(t.key.as_str()) {
                continue;
            }
            let e = sums.entry((partner.clone(), *ind)).or_default();
            *e = e.saturating_sub(t.base_local);
        }
    }
    sums.into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((partner, indicator), value)| {
            let pt = cfg.tax.partners.get(&partner);
            RecapRow { tax_number: pt.and_then(|p| p.gstin.clone()), country: pt.and_then(|p| p.country.clone()), partner, indicator, value }
        })
        .collect()
}
