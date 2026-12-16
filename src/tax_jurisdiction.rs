//! Tax jurisdictions and an external tax engine (the tax spec TAX-020, TAX-021).
//!
//! Jurisdiction: a line may name a jurisdiction (`LineTax::jurisdiction`); the jurisdiction
//! gives its own rates for the components (levels) it names, by component key and valid-from
//! date. Components it does not name keep the code's rates. A line with a jurisdiction is
//! taxed on its own (line by line), never merged with other lines of the same code.
//!
//! External engine: the kernel stays pure, so an external engine's result reaches it as the
//! request's manual tax amounts. Per code the company says who decides the tax: the kernel
//! (default: manual amounts are checked against the calculation within the code's tolerance),
//! the external engine always (every component of the code on the document must come as a
//! manual amount, accepted without the deviation check) or never (manual amounts for the code
//! are refused; the kernel's calculation stands).
//!
//! The tax item keeps the line's jurisdiction (`TaxItem::jurisdiction`), so a return can be
//! read per jurisdiction and level ([`jurisdiction_return`]): each component key belongs to a
//! level (`TaxConfig::jurisdiction_levels`, e.g. state, county, city) and each jurisdiction
//! names the authority of each level (`Config.localization.jurisdictions`). Cash discount
//! rules per jurisdiction: the cash discount on the gross amount or on the amount net of tax,
//! and the tax base reduced by the cash discount or not; a jurisdiction that sets neither
//! follows the company's rules.

use crate::engine::{decimals, div, mul, round_to};
use crate::model::{Config, Date, ItemRef, Line, Rejection};
use crate::state::State;
use crate::tax::{DiscountBase, ItemKind, TaxItem, TaxKind, TaxPosting, TaxRef, TaxRefusal};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Rates of one tax jurisdiction (TAX-020).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Jurisdiction {
    /// Component key (one per level, e.g. state, county, city) -> rates by valid-from date;
    /// the latest on or before the rate date applies.
    pub rates: BTreeMap<String, Vec<(Date, Decimal)>>,
    /// Cash discount of items taxed in this jurisdiction on the gross amount or on the
    /// amount net of tax; none: the company's `TaxConfig::discount_base`.
    pub discount_base: Option<DiscountBase>,
    /// Tax base of lines in this jurisdiction reduced by the first cash discount; none: the
    /// company's `TaxConfig::tax_base_net_of_discount`.
    pub tax_base_net_of_discount: Option<bool>,
}

/// Who decides the tax of a code (TAX-021).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalRelevance {
    /// The kernel calculates; manual amounts are checked against the calculation.
    #[default]
    Kernel,
    /// An external engine decides: manual amounts are required and taken as given.
    Always,
    /// Never decided outside: manual amounts are refused.
    Never,
}

/// The jurisdiction a line names, refused when it is not configured.
pub(crate) fn jurisdiction<'a>(jurisdictions: &'a BTreeMap<String, Jurisdiction>, id: Option<&str>) -> Result<Option<&'a Jurisdiction>, Rejection> {
    match id {
        None => Ok(None),
        Some(j) => jurisdictions.get(j).map(Some).ok_or_else(|| Rejection::Tax(TaxRefusal::NotFound(format!("tax jurisdiction {j}")))),
    }
}

/// The jurisdiction's rate for a component key on `date`: none when the jurisdiction does
/// not name the key (the code's rate applies); a refusal when it names it but has no rate yet.
pub(crate) fn rate(jur: Option<&Jurisdiction>, code: &str, key: &str, date: Date) -> Option<Result<Decimal, Rejection>> {
    let rates = jur?.rates.get(key)?;
    Some(
        rates
            .iter()
            .filter(|(d, _)| *d <= date)
            .max_by_key(|(d, _)| *d)
            .map(|(_, r)| *r)
            .ok_or_else(|| Rejection::Tax(TaxRefusal::NoRate { code: code.to_string(), key: key.to_string(), date })),
    )
}

// ---------------------------------------------------------------- cash discount

/// The tax base of a line in `jur` is reduced by the cash discount.
pub(crate) fn base_net_of_discount(cfg: &Config, jur: Option<&Jurisdiction>) -> bool {
    jur.and_then(|j| j.tax_base_net_of_discount).unwrap_or(cfg.tax.tax_base_net_of_discount)
}

/// Some jurisdiction reduces the tax base by the cash discount.
pub(crate) fn any_base_net_of_discount(cfg: &Config) -> bool {
    cfg.tax.jurisdictions.values().any(|j| j.tax_base_net_of_discount == Some(true))
}

fn own_discount_base(cfg: &Config, t: &TaxItem) -> Option<DiscountBase> {
    t.jurisdiction.as_ref().and_then(|j| cfg.tax.jurisdictions.get(j)).and_then(|j| j.discount_base)
}

/// Discount base of a tax item: its jurisdiction's, else the company's.
pub(crate) fn item_discount_base(cfg: &Config, t: &TaxItem) -> DiscountBase {
    own_discount_base(cfg, t).unwrap_or(cfg.tax.discount_base)
}

/// Discount base of an open item whose document carries tax of a jurisdiction with its own
/// discount base: the gross amount less its share of the tax of the items whose discount base
/// is net. None: no such jurisdiction on the document (the company's rule applies).
pub(crate) fn discount_basis(cfg: &Config, st: &State, it: &ItemRef, l: &Line) -> Result<Option<Decimal>, Rejection> {
    let Some(d) = st.documents.get(&it.document) else { return Ok(None) };
    let counted = |t: &&TaxItem| t.item == ItemKind::Normal && t.posting != TaxPosting::NoPosting && !t.reverse_charge;
    if !d.tax_items.iter().filter(counted).any(|t| own_discount_base(cfg, t).is_some()) {
        return Ok(None);
    }
    let tax: Decimal = d.tax_items.iter().filter(counted).filter(|t| item_discount_base(cfg, t) == DiscountBase::Net).map(|t| t.tax_doc).sum();
    let partner_total: Decimal = d.lines.iter().filter(|x| x.open_item && x.account == l.account).map(|x| x.doc).sum();
    if tax.is_zero() || partner_total.is_zero() {
        return Ok(Some(l.doc));
    }
    let dd = decimals(cfg, &d.currency)?;
    Ok(Some(l.doc + round_to(div(mul(tax, l.doc)?, partner_total)?, dd)))
}

// ---------------------------------------------------------------- return

/// One row of the return by jurisdiction: tax of one code at one level of one authority.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JurisdictionRow {
    /// Level of the component key (e.g. "state"); the key itself when no level is configured.
    pub level: String,
    /// Authority at that level (e.g. the state of a city jurisdiction); the jurisdiction
    /// itself when its levels are not configured.
    pub authority: String,
    pub code: String,
    pub kind: TaxKind,
    /// Company currency.
    pub base: Decimal,
    pub tax: Decimal,
    /// Group currency.
    pub base_group: Decimal,
    pub tax_group: Decimal,
    pub items: Vec<TaxRef>,
}

/// The return by jurisdiction (TAX-020): tax items with a jurisdiction and a tax date from
/// `from` (inclusive, none: from the start) to `to` (inclusive), per level, authority and code
/// in that order; settlement legs and tax still on interim accounts are left out, as in the
/// tax return. A reversal's items net the original's.
pub fn jurisdiction_return(cfg: &Config, st: &State, from: Option<Date>, to: Date) -> Vec<JurisdictionRow> {
    let mut rows: BTreeMap<(String, String, String), JurisdictionRow> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for (i, t) in d.tax_items.iter().enumerate() {
            let Some(j) = &t.jurisdiction else { continue };
            if t.item == ItemKind::Settlement || t.deferred.is_some() || t.tax_date > to || from.is_some_and(|f| t.tax_date < f) {
                continue;
            }
            let level = cfg.tax.jurisdiction_levels.get(&t.key).cloned().unwrap_or_else(|| t.key.clone());
            let authority = cfg.localization.level_code(j, &level).unwrap_or(j.as_str()).to_string();
            let row = rows.entry((level.clone(), authority.clone(), t.code.clone())).or_insert_with(|| JurisdictionRow {
                level,
                authority,
                code: t.code.clone(),
                kind: t.kind,
                ..JurisdictionRow::default()
            });
            row.base += t.base_local;
            row.tax += t.tax_local;
            row.base_group += t.base_group;
            row.tax_group += t.tax_group;
            row.items.push(TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) });
        }
    }
    rows.into_values().collect()
}
