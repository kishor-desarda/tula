//! E-invoice and e-way bill completeness (STA-031..036).

use super::*;
use crate::tax::{GstDocKind, ItemKind, PartnerClass, TaxKind};

/// What is missing or wrong on a document.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    NoReference,
    RecipientGstin,
    PlaceOfSupply,
    Hsn,
    /// Reference generated more than 30 days after the document date.
    LateReference {
        days: i64,
    },
    /// A goods item without quantity (STA-032; checked with `einvoice_item_data`).
    Quantity,
    /// An export of goods without shipping bill number, date and port (STA-032; checked with
    /// `einvoice_item_data`).
    ExportDetails,
    NoEwayBill,
    EwayExpired {
        valid_until: Date,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GapRow {
    pub document: String,
    pub date: Date,
    pub gaps: Vec<Gap>,
}

/// Documents that need an e-invoice reference (B2B invoices, exports, SEZ supplies, credit
/// and debit notes to them) and what they lack, for documents dated in [from, to].
pub fn einvoice_gaps(cfg: &Config, st: &State, from: Date, to: Date) -> Vec<GapRow> {
    if !cfg.statutory.einvoice {
        return Vec::new();
    }
    let reg = crate::trade::report::register(st);
    let shipped: BTreeMap<&str, &str> =
        reg.sbs.values().flat_map(|(_, _, s)| s.invoices.iter().map(move |i| (i.document.as_str(), s.port.as_str()))).collect();
    let mut out = Vec::new();
    for d in live(st) {
        if d.date < from || d.date > to {
            continue;
        }
        let Some(td) = &d.tax_data else { continue };
        if !matches!(td.doc_kind, Some(GstDocKind::TaxInvoice | GstDocKind::ExportInvoice | GstDocKind::CreditNote | GstDocKind::DebitNote)) {
            continue;
        }
        let items: Vec<_> = d.tax_items.iter().filter(|t| t.kind == TaxKind::Output && t.item == ItemKind::Normal).collect();
        if items.is_empty() {
            continue;
        }
        let pt = td.partner.as_ref().and_then(|p| cfg.tax.partners.get(p));
        let export = pt.is_some_and(|p| {
            matches!(p.class, PartnerClass::Overseas | PartnerClass::Sez) || p.country.as_ref().is_some_and(|c| *c != cfg.tax.country)
        });
        let gstin = td.partner_gstin.clone().or_else(|| pt.and_then(|p| p.gstin.clone()));
        let b2b = gstin.is_some() || pt.is_some_and(|p| p.class == PartnerClass::Registered && p.gstin.is_some());
        if !b2b && !export {
            continue;
        }
        let mut gaps = Vec::new();
        match st.tax.einvoice.get(&d.number) {
            Some(e) if e.cancelled.is_none() => {
                let days = d.date.days_until(e.ack.date);
                if cfg.statutory.einvoice_30_days && days > 30 {
                    gaps.push(Gap::LateReference { days });
                }
            }
            _ => gaps.push(Gap::NoReference),
        }
        if !export && gstin.as_deref().is_none_or(str::is_empty) {
            gaps.push(Gap::RecipientGstin);
        }
        if !export && td.place_of_supply.is_none() && pt.and_then(|p| p.state.as_ref()).is_none() {
            gaps.push(Gap::PlaceOfSupply);
        }
        if items.iter().any(|t| t.hsn.as_deref().is_none_or(|h| h.trim().len() < 4)) {
            gaps.push(Gap::Hsn);
        }
        if cfg.statutory.einvoice_item_data {
            let goods = |t: &crate::tax::TaxItem| t.hsn.as_deref().is_some_and(|h| !h.starts_with("99"));
            if items.iter().filter(|t| goods(t)).any(|t| t.quantity.is_none_or(|q| q.is_zero())) {
                gaps.push(Gap::Quantity);
            }
            let foreign = pt.is_some_and(|p| p.class == PartnerClass::Overseas || p.country.as_ref().is_some_and(|c| *c != cfg.tax.country));
            if foreign && items.iter().any(|t| goods(t)) && !shipped.get(d.number.as_str()).is_some_and(|port| !port.is_empty()) {
                gaps.push(Gap::ExportDetails);
            }
        }
        if !gaps.is_empty() {
            out.push(GapRow { document: d.number.clone(), date: d.date, gaps });
        }
    }
    out
}

/// Goods documents (HSN not a service code) with a consignment value above the limit
/// and no active e-way bill; e-way bills that expired before `today` (STA-034, 035).
pub fn eway_gaps(cfg: &Config, st: &State, from: Date, to: Date, today: Date) -> Vec<GapRow> {
    let limit = cfg.statutory.eway_limit.or(cfg.trade.eway_limit).unwrap_or_else(|| Decimal::new(50_000, 0));
    let reg = crate::trade::report::register(st);
    let mut out = Vec::new();
    for d in live(st) {
        if d.date < from || d.date > to {
            continue;
        }
        let items: Vec<_> = d.tax_items.iter().filter(|t| t.kind == TaxKind::Output && t.item == ItemKind::Normal).collect();
        let goods = items.iter().any(|t| t.hsn.as_deref().is_some_and(|h| !h.starts_with("99")));
        if !goods {
            continue;
        }
        let value: Decimal =
            d.lines.iter().filter(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer)).map(|l| l.local).sum();
        // Rule 138(1): required where the consignment value exceeds the limit; a credit note
        // (negative value) moves no goods out.
        if value <= limit {
            continue;
        }
        let active = reg.eway.values().map(|x| &x.1).find(|e| e.document == d.number && !reg.eway_cancelled.contains_key(&e.number));
        let gaps = match active {
            None => vec![Gap::NoEwayBill],
            Some(e) if e.valid_until < today => vec![Gap::EwayExpired { valid_until: e.valid_until }],
            Some(_) => vec![],
        };
        if !gaps.is_empty() {
            out.push(GapRow { document: d.number.clone(), date: d.date, gaps });
        }
    }
    out
}
