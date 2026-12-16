//! Amendments in the outward statement (STA-010): a document of an earlier tax period that
//! was already reported in a return is corrected in the current period. Returns are not
//! reopened; the correction is reported in the current statement against the original.
//!
//! A correction is posted as a reversal of the original (in the current period) and, unless
//! the invoice is cancelled outright, a revised invoice that names the original
//! (`TaxHeader::original`). The revised invoice leaves the invoice tables of its period and
//! is shown here with the original as reported and the difference.

use super::gst::{head_of, Heads, Period};
use super::*;
use crate::tax::{GstDocKind, ItemKind, PartnerClass, TaxKind};

/// The statement table the original (or revised) invoice belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AmendedTable {
    B2b,
    B2cLarge,
    /// Small B2C supplies: amended by place of supply and rate (summary table).
    B2cSmall,
    Export,
    Sez,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmendmentRow {
    pub original: String,
    /// Tax date of the original (its return period).
    pub original_date: Date,
    pub table: AmendedTable,
    pub gstin: Option<String>,
    pub place_of_supply: Option<String>,
    /// The original as reported.
    pub reported: Heads,
    /// The revised invoice; none = cancelled.
    pub revised: Option<String>,
    pub revised_heads: Heads,
    /// Revised less reported: the change of the liability reported in this period.
    pub difference: Heads,
}

fn is_invoice(d: &Document) -> bool {
    matches!(d.tax_data.as_ref().and_then(|t| t.doc_kind), Some(GstDocKind::TaxInvoice | GstDocKind::ExportInvoice))
}

/// Output supply heads of a document (taxable counted once per code), positive for a supply.
fn heads(cfg: &Config, d: &Document) -> Heads {
    let mut h = Heads::default();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for t in d.tax_items.iter().filter(|t| t.kind == TaxKind::Output && t.item == ItemKind::Normal && t.deferred.is_none()) {
        let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
        if first && seen.insert(t.code.as_str()) {
            h.taxable = h.taxable.saturating_sub(t.base_local);
        }
        h.add_tax(&head_of(t), -t.tax_local);
    }
    h
}

fn reported(st: &State, number: &str) -> bool {
    st.tax.reported.keys().any(|r| r.document == number)
}

fn tax_date(d: &Document) -> Date {
    d.tax_items.first().map_or(d.date, |t| t.tax_date)
}

/// Is `d` a revised invoice that amends an invoice already reported (STA-010)?
pub(crate) fn is_revision(st: &State, d: &Document) -> bool {
    is_invoice(d)
        && d.tax_data.as_ref().and_then(|t| t.original.as_ref()).and_then(|o| st.documents.get(o)).is_some_and(|o| {
            let month = Date::new(tax_date(d).y, tax_date(d).m, 1);
            is_invoice(o) && reported(st, &o.number) && tax_date(o) < month
        })
}

/// Is `d` a revised invoice of an invoice reported for a period before `from`? Such a
/// revision is reported as an amendment in the period starting at `from` and leaves the
/// invoice tables and the supply totals of that period.
pub(crate) fn amends_before(st: &State, d: &Document, from: Date) -> bool {
    is_revision(st, d) && d.tax_data.as_ref().and_then(|t| t.original.as_ref()).and_then(|o| st.documents.get(o)).is_some_and(|o| tax_date(o) < from)
}

fn classify(cfg: &Config, d: &Document, value: Decimal) -> (AmendedTable, Option<String>, Option<String>) {
    let td = d.tax_data.as_ref();
    let ptax = td.and_then(|t| t.partner.as_ref()).and_then(|p| cfg.tax.partners.get(p));
    let gstin = td.and_then(|t| t.partner_gstin.clone()).or_else(|| ptax.and_then(|x| x.gstin.clone()));
    let pos = td.and_then(|t| t.place_of_supply.clone()).or_else(|| ptax.and_then(|x| x.state.clone()));
    let reg_state: Option<String> = d.tax_items.first().and_then(|t| t.registration.as_deref()).map(|g| g.chars().take(2).collect());
    let inter = pos.is_some() && pos != reg_state;
    let foreign = ptax.is_some_and(|x| x.class == PartnerClass::Overseas || x.country.as_ref().is_some_and(|c| *c != cfg.tax.country));
    let limit = cfg.statutory.b2cl_limit.unwrap_or_else(|| Decimal::new(100_000, 0));
    let table = if foreign {
        AmendedTable::Export
    } else if ptax.is_some_and(|x| x.class == PartnerClass::Sez) {
        AmendedTable::Sez
    } else if gstin.is_some() {
        AmendedTable::B2b
    } else if inter && value > limit {
        AmendedTable::B2cLarge
    } else {
        AmendedTable::B2cSmall
    };
    (table, gstin, pos)
}

/// Amendments reported in the period: revised invoices dated in the period that name a
/// reported invoice of an earlier period, and reported invoices of an earlier period
/// reversed in the period without a revised invoice (cancelled).
pub fn amendments(cfg: &Config, st: &State, p: &Period) -> Vec<AmendmentRow> {
    let mut out: Vec<AmendmentRow> = Vec::new();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let in_reg = |d: &Document| p.registration.as_ref().is_none_or(|g| d.tax_items.first().and_then(|t| t.registration.as_ref()) == Some(g));
    let row = |orig: &Document, revised: Option<&Document>| -> AmendmentRow {
        let reported_h = heads(cfg, orig);
        let revised_h = revised.map(|r| heads(cfg, r)).unwrap_or_default();
        let basis = revised.unwrap_or(orig);
        let h = if revised.is_some() { &revised_h } else { &reported_h };
        let (table, gstin, pos) = classify(cfg, basis, h.taxable.saturating_add(h.tax()));
        let sub = |x: Decimal, y: Decimal| x.saturating_sub(y);
        let difference = Heads {
            taxable: sub(revised_h.taxable, reported_h.taxable),
            igst: sub(revised_h.igst, reported_h.igst),
            cgst: sub(revised_h.cgst, reported_h.cgst),
            sgst: sub(revised_h.sgst, reported_h.sgst),
            cess: sub(revised_h.cess, reported_h.cess),
        };
        AmendmentRow {
            original: orig.number.clone(),
            original_date: tax_date(orig),
            table,
            gstin,
            place_of_supply: pos,
            reported: reported_h,
            revised: revised.map(|r| r.number.clone()),
            revised_heads: revised_h,
            difference,
        }
    };
    // Revised invoices of the period.
    for d in live(st) {
        if !is_revision(st, d) || !in_reg(d) {
            continue;
        }
        let td = tax_date(d);
        if td < p.from || td > p.to {
            continue;
        }
        let Some(orig) = d.tax_data.as_ref().and_then(|t| t.original.as_ref()).and_then(|o| st.documents.get(o)) else { continue };
        if tax_date(orig) >= p.from {
            continue;
        }
        if done.insert(orig.number.clone()) {
            out.push(row(orig, Some(d)));
        }
    }
    // Reported invoices of earlier periods reversed in the period without a revised invoice.
    for n in &st.order {
        let Some(rev) = st.documents.get(n) else { continue };
        let Some(orig) = rev.reverses.as_ref().and_then(|o| st.documents.get(o)) else { continue };
        if rev.date < p.from || rev.date > p.to || !is_invoice(orig) || !reported(st, &orig.number) || !in_reg(orig) {
            continue;
        }
        if tax_date(orig) >= p.from || done.contains(&orig.number) {
            continue;
        }
        let revised = live(st).any(|d| is_revision(st, d) && d.tax_data.as_ref().and_then(|t| t.original.as_ref()) == Some(&orig.number));
        if !revised && done.insert(orig.number.clone()) {
            out.push(row(orig, None));
        }
    }
    out
}
