//! Output GST on the sale of an asset to a customer, worked out by the tax module (tax codes,
//! determination by place of supply, tax lines and tax items for the return) instead of tax
//! lines typed on the request.
//!
//! The tax code comes from the request, else from the company default for asset sales; when
//! neither names a code, it is determined from the item tax class, the customer and the place
//! of supply like any other outward supply. The tax base is the sale value (the net revenue);
//! the gain or loss on disposal stays on that net amount. Reversing the sale mirrors the tax
//! items like any other taxed document.
//!
//! Used capital goods: with `used_goods` the tax payable is the higher of the tax on the sale
//! value by the code and the input tax credit taken on the goods reduced by the configured
//! rule (`AssetConfig::used_goods_rule`, `super::gst`; e.g. the Indian 5 points per quarter
//! or part).
//! When the reduced credit is higher, the code's components carry it in proportion to their
//! rates (the rounding remainder on the last), on the sale value as base, so the return shows
//! the tax actually charged.

use crate::engine::{decimals, div, mul, new_line, round_to, to_group, Draft};
use crate::model::*;
use crate::tax::{self, LineTax, TaxContext, TaxData, TaxHeader, TaxItem, TaxKind, TaxRefusal};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

/// Output tax of an asset sale by the tax module. On the request every field given wins over
/// the company default (`AssetConfig::sale_tax`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaleTax {
    /// Output tax code; none = determined from `class`, the customer and the place of supply.
    pub code: Option<String>,
    /// Item tax class for the determination (e.g. "G18").
    pub class: Option<String>,
    /// HSN code of the goods (required when the company requires HSN on GST lines).
    pub hsn: Option<String>,
    /// Place of supply (state code) when it differs from the customer's state.
    pub place_of_supply: Option<String>,
    /// Business place (own registration) selling; none = the company default.
    pub business_place: Option<String>,
    /// Letter of undertaking / bond reference of a zero-rated supply.
    pub lut: Option<String>,
    /// Sale of used capital goods: the tax payable is the higher of the tax on the value by
    /// the code and the input tax credit taken reduced by `AssetConfig::used_goods_rule`
    /// (AST-117). On the request or the company default.
    pub used_goods: bool,
}

impl SaleTax {
    /// Fields of `self` (request) over those of `default` (company).
    fn over(&self, default: &SaleTax) -> SaleTax {
        SaleTax {
            code: self.code.clone().or_else(|| default.code.clone()),
            class: self.class.clone().or_else(|| default.class.clone()),
            hsn: self.hsn.clone().or_else(|| default.hsn.clone()),
            place_of_supply: self.place_of_supply.clone().or_else(|| default.place_of_supply.clone()),
            business_place: self.business_place.clone().or_else(|| default.business_place.clone()),
            lut: self.lut.clone().or_else(|| default.lut.clone()),
            used_goods: self.used_goods || default.used_goods,
        }
    }
}

/// The output tax a retirement takes from the tax module, if any.
///
/// - Given on the request: only with a sale to a customer and without typed tax lines or the
///   used-goods computation (one source of tax per sale); otherwise refused.
/// - Else the company default applies to a sale to a customer that has neither typed tax lines
///   nor the used-goods computation; such sales keep their earlier behaviour.
pub(crate) fn wanted(cfg: &Config, r: &super::Retirement) -> R<Option<SaleTax>> {
    let (customer, typed) = match &r.proceeds {
        super::Proceeds::Customer { tax, .. } => (true, !tax.is_empty()),
        _ => (false, false),
    };
    let default = cfg.assets.sale_tax.clone().unwrap_or_default();
    match &r.output_tax {
        Some(t) => {
            if !customer {
                return super::fail(super::AssetError::Other("output tax needs a sale to a customer".into()));
            }
            if typed || r.used_goods_gst.is_some() {
                return super::fail(super::AssetError::Other("output tax by tax code together with typed tax lines or used-goods tax".into()));
            }
            Ok(Some(t.over(&default)))
        }
        None if customer && !typed && r.used_goods_gst.is_none() => Ok(cfg.assets.sale_tax.clone()),
        None => Ok(None),
    }
}

/// Tax lines, items and document data of a sale.
pub(crate) struct Taxed {
    /// Tax lines (credit, document = company currency).
    pub lines: Vec<Line>,
    pub items: Vec<TaxItem>,
    pub data: TaxData,
    /// Total tax (positive), added to the customer's line.
    pub total: Decimal,
}

/// Output tax on selling for `amount` (net, company currency) to `partner` on `customer_account`.
pub(crate) fn compute(cfg: &Config, rt: &str, date: Date, customer_account: &str, partner: &str, amount: Decimal, t: &SaleTax) -> R<Taxed> {
    let cur = cfg.local_currency.as_str();
    let bp = t.business_place.clone().or_else(|| cfg.tax.default_business_place.clone());
    let pos = t.place_of_supply.clone();
    let code = match &t.code {
        Some(c) => c.clone(),
        None => {
            crate::tax_gst::determine_code(cfg, TaxKind::Output, bp.as_deref(), Some(partner), pos.as_deref(), t.class.as_deref(), t.lut.is_some())?
        }
    };
    let tc = tax::tax_code(cfg, &code)?;
    if tc.kind != TaxKind::Output {
        return Err(Rejection::Tax(TaxRefusal::CodeNotAllowed { account: customer_account.to_string(), code, reason: "not an output tax code" }));
    }
    if tc.reverse_charge {
        return Err(Rejection::Tax(TaxRefusal::CodeNotAllowed { account: customer_account.to_string(), code, reason: "reverse charge on a sale" }));
    }
    if tc.valid_to.is_some_and(|v| date > v) || tc.valid_from.is_some_and(|v| date < v) {
        return Err(Rejection::Tax(TaxRefusal::CodeNotValid { code, date }));
    }
    tax::check_tax_period(cfg, date)?;
    let lut = if tc.lut_required {
        match t.lut.as_deref() {
            Some(x) if !x.trim().is_empty() => Some(x.to_string()),
            _ => return Err(Rejection::Tax(TaxRefusal::DataRequired("LUT / bond reference"))),
        }
    } else {
        None
    };

    // Base: the sale value on the revenue side (credit).
    let mut base = new_line(LineRole::Entered, String::new());
    base.doc = -amount;
    base.local = -amount;
    base.group = to_group(cfg, rt, -amount, -amount, cur, date)?;
    base.tax_code = Some(code.clone());
    let lt = LineTax { code: Some(code.clone()), class: t.class.clone(), hsn: t.hsn.clone(), ..LineTax::default() };
    let codes: BTreeSet<String> = [code.clone()].into_iter().collect();
    if tc.gst {
        crate::tax_gst::check_gst_data(cfg, bp.as_deref(), Some(partner), pos.as_deref(), &codes, std::slice::from_ref(&base), &[Some(lt.clone())])?;
    }
    let mut cust = new_line(LineRole::Customer, customer_account.to_string());
    cust.doc = amount;
    let doc_kind = crate::tax_gst::doc_kind(cfg, &TaxHeader::default(), &[cust], &codes, false)?;
    let ctx = TaxContext {
        currency: cur,
        rt,
        translation_date: date,
        tax_date: date,
        rate_date: date,
        tax_factor: None,
        business_place: bp.clone(),
        doc_kind,
        down_payment: false,
        discount_pct: None,
    };
    let mut work = vec![base];
    let res = tax::apply_to_lines(cfg, &ctx, &mut work, &[], &[Some(lt)], &[])?;
    if work.iter().any(|l| l.doc != -amount) {
        // Output tax is never distributed onto the base.
        return Err(Rejection::Tax(TaxRefusal::Unsupported("tax distributed onto an asset sale")));
    }
    let total = -res.lines.iter().map(|l| l.doc).sum::<Decimal>();
    let pt = cfg.tax.partners.get(partner);
    let data = TaxData {
        tax_date: date,
        rate_date: None,
        business_place: bp.clone(),
        registration: tax::registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
        partner: Some(partner.to_string()),
        partner_gstin: pt.and_then(|p| p.gstin.clone()),
        place_of_supply: pos.or_else(|| pt.and_then(|p| p.state.clone())),
        doc_kind,
        lut,
        original: None,
    };
    Ok(Taxed { lines: res.lines, items: res.items, data, total })
}

/// Raise the tax of a sale to `payable` (positive, company currency) when it is higher than
/// the tax by the code: the code's components share it in proportion to their rates, the
/// rounding remainder on the last; tax items and tax lines follow, the base stays.
pub(crate) fn raise_to(cfg: &Config, rt: &str, date: Date, taxed: &mut Taxed, payable: Decimal) -> R<()> {
    if payable <= taxed.total {
        return Ok(());
    }
    let cur = cfg.local_currency.clone();
    let dl = decimals(cfg, &cur)?;
    let rates: Vec<Decimal> = taxed.items.iter().map(|t| t.rate.max(Decimal::ZERO)).collect();
    let sum: Decimal = rates.iter().copied().sum();
    if taxed.items.is_empty() || sum.is_zero() {
        return Err(Rejection::Tax(TaxRefusal::Unsupported("used-goods tax on a code without a tax rate")));
    }
    let mut given = Decimal::ZERO;
    let last = taxed.items.len() - 1;
    for (i, (item, rate)) in taxed.items.iter_mut().zip(rates).enumerate() {
        let share = if i == last { payable - given } else { round_to(div(mul(payable, rate)?, sum)?, dl) };
        given += share;
        if share.is_zero() {
            continue;
        }
        // Output tax on a credit base is a credit.
        let new = if item.base_local > Decimal::ZERO { share } else { -share };
        let group = to_group(cfg, rt, new, new, &cur, date)?;
        let (dd, dloc, dg) = (new - item.tax_doc, new - item.tax_local, group - item.tax_group);
        let Some(acc) = item.account.clone() else {
            return Err(Rejection::Tax(TaxRefusal::Unsupported("used-goods tax on a component not posted separately")));
        };
        let Some(l) = taxed.lines.iter_mut().find(|l| l.account == acc && l.tax_code.as_deref() == Some(item.code.as_str())) else {
            return Err(Rejection::Tax(TaxRefusal::Unsupported("used-goods tax on a component not posted separately")));
        };
        l.doc += dd;
        l.local += dloc;
        l.group += dg;
        item.tax_doc = new;
        item.tax_local = new;
        item.tax_group = group;
    }
    taxed.total = -taxed.lines.iter().map(|l| l.doc).sum::<Decimal>();
    Ok(())
}

/// Put the tax items and document data on the retirement's draft.
pub(crate) fn attach(d: &mut Draft, items: Vec<TaxItem>, data: TaxData) {
    d.tax_items = items;
    d.tax_data = Some(data);
}
