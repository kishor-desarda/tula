//! Read API for compliance packs and reports (docs/localization.md): read-only views of posted
//! documents, their tax and withholding items, and master data with its neutral attributes.
//! Everything borrows from the configuration and state; nothing is copied and nothing changes.

use crate::locale::Attrs;
use crate::model::*;
use crate::state::State;
use crate::tax::TaxItem;
use crate::withholding::WhtItem;
use std::collections::BTreeMap;

/// Documents posted in a fiscal year and period, in posting order (parallel-ledger documents
/// are not included).
pub fn documents(st: &State, fiscal_year: i32, period: u32) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(move |d| d.fiscal_year == fiscal_year && d.period == period)
}

/// Tax items of the documents of a period, with their document, in posting order.
pub fn tax_items(st: &State, fiscal_year: i32, period: u32) -> impl Iterator<Item = (&Document, &TaxItem)> {
    documents(st, fiscal_year, period).flat_map(|d| d.tax_items.iter().map(move |t| (d, t)))
}

/// Withholding items of the documents of a period, with their document, in posting order.
pub fn withholding_items(st: &State, fiscal_year: i32, period: u32) -> impl Iterator<Item = (&Document, &WhtItem)> {
    documents(st, fiscal_year, period).flat_map(|d| d.wht_items.iter().map(move |w| (d, w)))
}

/// A level of a jurisdiction a tax item was levied for: (level, code at that level), e.g.
/// ("county", "C1").
pub type JurisdictionKey = (String, String);

/// Tax items of a period per jurisdiction level, from the components' jurisdictions in
/// `Config.localization`. Items of components without a jurisdiction are left out.
pub fn tax_items_by_jurisdiction<'a>(
    cfg: &Config,
    st: &'a State,
    fiscal_year: i32,
    period: u32,
) -> BTreeMap<JurisdictionKey, Vec<(&'a Document, &'a TaxItem)>> {
    let loc = &cfg.localization;
    let mut out: BTreeMap<JurisdictionKey, Vec<(&Document, &TaxItem)>> = BTreeMap::new();
    for (d, t) in tax_items(st, fiscal_year, period) {
        let Some(cj) = loc.component_jurisdiction(&t.code, &t.key) else { continue };
        let code = loc.level_code(&cj.jurisdiction, &cj.level).unwrap_or(&cj.jurisdiction);
        out.entry((cj.level.clone(), code.to_string())).or_default().push((d, t));
    }
    out
}

/// A partner's master data with its neutral attributes.
#[derive(Clone, Copy, Debug)]
pub struct PartnerData<'a> {
    pub id: &'a str,
    pub partner: &'a Partner,
    /// Neutral attributes (`Config.localization.partners`); none when not configured.
    pub attrs: Option<&'a Attrs>,
}

impl<'a> PartnerData<'a> {
    /// One attribute of the partner.
    pub fn attr(&self, key: &str) -> Option<&'a str> {
        self.attrs.and_then(|a| a.get(key)).map(String::as_str)
    }
}

/// Master data of one partner.
pub fn partner<'a>(cfg: &'a Config, id: &str) -> Option<PartnerData<'a>> {
    let (id, partner) = cfg.partners.get_key_value(id)?;
    Some(PartnerData { id, partner, attrs: cfg.localization.partners.get(id) })
}

/// Master data of every partner, by id.
pub fn partners(cfg: &Config) -> impl Iterator<Item = PartnerData<'_>> {
    cfg.partners.iter().map(|(id, partner)| PartnerData { id, partner, attrs: cfg.localization.partners.get(id) })
}

/// One attribute of the company.
pub fn company_attr<'a>(cfg: &'a Config, key: &str) -> Option<&'a str> {
    cfg.localization.company.get(key).map(String::as_str)
}

/// One attribute of a material.
pub fn material_attr<'a>(cfg: &'a Config, material: &str, key: &str) -> Option<&'a str> {
    cfg.localization.materials.get(material)?.get(key).map(String::as_str)
}

/// One attribute of a plant.
pub fn plant_attr<'a>(cfg: &'a Config, plant: &str, key: &str) -> Option<&'a str> {
    cfg.localization.plants.get(plant)?.get(key).map(String::as_str)
}
