//! Sales through the tax module and the special-ledger framework (the sales spec SAL-004,
//! SAL-030 to SAL-033, SAL-060 to SAL-064; the tax spec TAX-051).
//!
//! Billing items whose tax code the tax module knows are taxed by its calculation
//! (`tax::compute`, rates by date, rounding, tax on tax), one tax line per tax account, code and
//! tax account key, each with its tax item (base and tax in three currencies) so that returns,
//! settlement and the tax audit see sales tax like any other output tax. Without a code on the
//! item, the code is determined from the material's tax class and the payer (`tax_gst::
//! determine_code`, TAX-018). A sales code mapped onto a tax-module code
//! (`SalesConfig.tax_code_map`, issue #267) is taxed as that code. Codes neither mapped nor
//! known to the tax module keep the interim table (`SalesConfig.tax_codes`), unless
//! `SalesConfig.tax_module_only` refuses them.
//!
//! Down payments go to the special-ledger indicator of `DownPaymentConfig.indicator` (its
//! special reconciliation account for the payer's normal account) when one is set.

use super::*;
use crate::engine::new_line;
use crate::items::{self, SpecialClass};
use crate::tax::{self, ItemKind, TaxData, TaxItem, TaxKind, TaxPosting};

/// Tax-module code a sales tax code stands for: its mapping, else the code itself.
pub(crate) fn resolve<'a>(cfg: &'a Config, code: &'a str) -> &'a str {
    cfg.sales.tax_code_map.get(code).map_or(code, String::as_str)
}

/// The tax module taxes this code: it is mapped, is the target of a mapping (billed items
/// carry the resolved code), or the tax module knows it (else the interim table applies).
pub(crate) fn module_code(cfg: &Config, code: &str) -> bool {
    cfg.sales.tax_code_map.contains_key(code) || cfg.tax.codes.contains_key(code) || cfg.sales.tax_code_map.values().any(|v| v == code)
}

/// Tax of a code from the interim table (neither mapped nor a tax-module code); refused when
/// the company takes tax from the tax module only.
pub(crate) fn interim(cfg: &Config, code: &str, base: Decimal, dp: u32) -> R<Vec<TaxPart>> {
    if cfg.sales.tax_module_only {
        return Err(sales_err(SalesRejection::Unknown { what: "tax-module tax code", id: code.to_string() }));
    }
    cfg.sales.tax(code, base, dp)
}

/// Tax of one billing item on `base` (document currency) at `date`.
pub(crate) fn parts(cfg: &Config, code: &str, base: Decimal, dp: u32, date: Date) -> R<Vec<TaxPart>> {
    if !module_code(cfg, code) {
        return interim(cfg, code, base, dp);
    }
    let code = resolve(cfg, code);
    let c = tax::tax_code(cfg, code)?;
    if c.valid_from.is_some_and(|f| date < f) || c.valid_to.is_some_and(|t| date > t) {
        return Err(Rejection::Tax(tax::TaxRefusal::CodeNotValid { code: code.to_string(), date }));
    }
    let mut out = Vec::new();
    for a in tax::compute(cfg, code, date, base, None, dp)? {
        let account =
            if a.posting == TaxPosting::NoPosting { String::new() } else { tax::tax_account(cfg, &a.key, code, c.kind == TaxKind::Output)? };
        out.push(TaxPart { code: code.to_string(), account, amount: a.tax, key: Some(a.key), rate: a.rate, base: a.base });
    }
    Ok(out)
}

/// Amount of the parts that is charged (statistical components are not).
pub(crate) fn charged(parts: &[TaxPart]) -> Decimal {
    parts.iter().filter(|t| t.key.is_none() || !t.account.is_empty()).map(|t| t.amount).sum()
}

/// Tax code of an order item: as entered, else determined from the material's tax class and
/// the payer (supply type from the place of supply; export under undertaking when the order's
/// export data carries "LUT").
pub(crate) fn item_code(cfg: &Config, o: &SalesOrder, oi: &OrderItem) -> R<Option<String>> {
    if let Some(c) = &oi.tax_code {
        return Ok(Some(resolve(cfg, c).to_string()));
    }
    let Some(class) = cfg.sales.materials.get(&oi.material).and_then(|m| m.tax_class.as_deref()) else { return Ok(None) };
    if cfg.tax.determination.is_empty() {
        return Ok(None);
    }
    let payer = o.payer.as_deref().unwrap_or(&o.sold_to);
    let lut = o.export.get("LUT").is_some_and(|x| !x.trim().is_empty());
    let pos = o.export.get("PLACE_OF_SUPPLY").map(String::as_str);
    let code = crate::tax_gst::determine_code(cfg, TaxKind::Output, cfg.tax.default_business_place.as_deref(), Some(payer), pos, Some(class), lut)?;
    Ok(Some(code))
}

/// Tax of a billing document collected per (account, code, key): signed tax and base in
/// document currency and the rate.
#[derive(Default)]
pub(crate) struct TaxAcc {
    m: BTreeMap<(String, String, String), (Decimal, Decimal, Decimal)>,
}

impl TaxAcc {
    pub fn add(&mut self, parts: &[TaxPart], sign: Decimal) {
        for t in parts {
            let e = self.m.entry((t.account.clone(), t.code.clone(), t.key.clone().unwrap_or_default())).or_default();
            e.0 += sign * t.amount;
            e.1 += sign * t.base;
            e.2 = t.rate;
        }
    }

    /// Signed tax charged (statistical components left out).
    pub fn total(&self) -> Decimal {
        self.m.iter().filter(|((a, _, k), _)| k.is_empty() || !a.is_empty()).map(|(_, v)| v.0).sum()
    }

    /// Tax lines (credit = minus the signed tax) and the tax items of the tax module's codes.
    pub fn emit(&self, cfg: &Config, fx: &Fx, date: Date, doc_kind: Option<tax::GstDocKind>) -> R<(Vec<Line>, Vec<TaxItem>)> {
        let mut lines = Vec::new();
        let mut out = Vec::new();
        let bp = cfg.tax.default_business_place.clone();
        for ((account, code, key), (amount, base, rate)) in &self.m {
            if key.is_empty() {
                // Interim table: a plain sales line, no tax item.
                if !amount.is_zero() {
                    let mut l = new_line(LineRole::Sales, account.clone());
                    fx.fill(&mut l, -*amount)?;
                    l.text = Some(code.clone());
                    lines.push(l);
                }
                continue;
            }
            let c = tax::tax_code(cfg, code)?;
            let (tl, tg) = fx.amt(-*amount)?;
            let (bl, bg) = fx.amt(-*base)?;
            let posted = !account.is_empty();
            if posted && !amount.is_zero() {
                let mut l = new_line(LineRole::Tax, account.clone());
                (l.doc, l.local, l.group) = (-*amount, tl, tg);
                l.tax_code = Some(code.clone());
                lines.push(l);
            }
            let comp = c.components.iter().find(|x| x.key == *key);
            out.push(TaxItem {
                code: code.clone(),
                key: key.clone(),
                head: comp.and_then(|x| x.head.clone()),
                kind: c.kind,
                rate: rate.normalize(),
                base_doc: -*base,
                base_local: bl,
                base_group: bg,
                tax_doc: -*amount,
                tax_local: tl,
                tax_group: tg,
                account: posted.then_some(account.clone()),
                posting: comp.map_or(TaxPosting::Separate, |x| x.posting),
                tax_date: date,
                registration: tax::registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
                business_place: bp.clone(),
                item: ItemKind::Normal,
                supply: c.supply,
                reverse_charge: c.reverse_charge,
                cash_only: false,
                deferred: None,
                manual: false,
                hsn: None,
                quantity: None,
                source: None,
                advance: None,
                offset_account: None,
                doc_kind,
                jurisdiction: None,
            });
        }
        Ok((lines, out))
    }
}

/// Statutory data of a sales document with tax items (registration, customer GSTIN, place of
/// supply, undertaking).
pub(crate) fn tax_data(cfg: &Config, date: Date, payer: &str, o: Option<&SalesOrder>, doc_kind: Option<tax::GstDocKind>) -> TaxData {
    let bp = cfg.tax.default_business_place.clone();
    let pt = cfg.tax.partners.get(payer);
    let export = |k: &str| o.and_then(|o| o.export.get(k)).filter(|x| !x.trim().is_empty()).cloned();
    TaxData {
        tax_date: date,
        rate_date: None,
        registration: tax::registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
        business_place: bp,
        partner: Some(payer.to_string()),
        partner_gstin: pt.and_then(|p| p.gstin.clone()),
        place_of_supply: export("PLACE_OF_SUPPLY").or_else(|| pt.and_then(|p| p.state.clone())),
        doc_kind,
        lut: export("LUT"),
        original: o.and_then(|o| o.reference_invoice.clone()),
    }
}

/// A code that requires an undertaking is refused without one (TAX-014 via sales).
pub(crate) fn check_lut(cfg: &Config, code: &str, o: &SalesOrder) -> R<()> {
    if module_code(cfg, code) && tax::tax_code(cfg, resolve(cfg, code))?.lut_required && !o.export.get("LUT").is_some_and(|x| !x.trim().is_empty()) {
        return Err(Rejection::Tax(tax::TaxRefusal::DataRequired("letter of undertaking (LUT)")));
    }
    Ok(())
}

/// Down-payment account of a customer reconciliation account and the special-ledger indicator
/// it carries: the indicator's special account when sales down payments use the special
/// ledger, else the interim map `SalesConfig.down_payment_accounts`.
pub(crate) fn down_payment_account(cfg: &Config, reconciliation: &str) -> R<(String, Option<String>)> {
    if let Some(ind) = cfg.sales.down_payments.as_ref().and_then(|d| d.indicator.clone()) {
        let sl = items::ledger_or_refuse(cfg, AccountKind::Customer, &ind)?;
        if sl.class != SpecialClass::DownPayment {
            return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "not a down-payment indicator" });
        }
        return Ok((items::special_account(cfg, AccountKind::Customer, &ind, reconciliation)?, Some(ind)));
    }
    cfg.sales.down_payment_account(reconciliation).map(|a| (a, None)).ok_or(sales_err(SalesRejection::NotConfigured("down payment account")))
}
