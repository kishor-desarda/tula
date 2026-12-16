//! Tax on lease payments (LSE-041). A contract may carry `payment_tax`: every payment that
//! becomes due (at commencement or by `Pay`) is then a taxed invoice of the lessor (lessee) or
//! to the lessee (lessor). The rent is the tax base; the tax module (`tax::apply_to_lines`)
//! computes the tax of the configured code by its components, rates, rounding and accounts
//! (input tax for a lessee, output tax for a lessor; reverse charge and non-deductible parts as
//! the code says) and the partner item carries the gross amount. The tax never enters the lease
//! liability, the receivable or the right-of-use asset; a non-deductible part is expensed
//! (`LRole::NonDeductibleTax`, fallback variable lease expense). With `withholding`, the
//! invoice-time withholding types assigned to the partner in the tax data are deducted from
//! the partner item by the withholding module (base, rate, thresholds and rounding as
//! configured there); payment-time types apply when the item is paid, as for any invoice.
//! Nothing here knows a country: codes and withholding types are configuration.

use super::*;
use crate::tax::{TaxContext, TaxHeader, TaxKind};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentTax {
    /// Tax code of the rent: an input-tax code for a lessee, an output-tax code for a lessor.
    #[serde(default)]
    pub tax_code: Option<String>,
    /// Deduct the partner's invoice-time withholding types from each payment.
    #[serde(default)]
    pub withholding: bool,
}

/// Tax and withholding on the payment whose partner line is `d.lines[pi]` (no-op without
/// `payment_tax`).
pub(super) fn apply(cfg: &Config, st: &State, c: &LeaseContract, date: Date, d: &mut Draft, pi: usize) -> R<()> {
    let Some(pt) = &c.payment_tax else { return Ok(()) };
    let Some(partner) = d.lines.get(pi).cloned() else { return Ok(()) };
    let mut items = Vec::new();
    if let Some(code) = &pt.tax_code {
        let tc = crate::tax::tax_code(cfg, code)?;
        let wanted = if c.role == LeaseRole::Lessee { TaxKind::Input } else { TaxKind::Output };
        if tc.kind != wanted {
            return Err(invalid(format!("lease {}: tax code {code} is not a {wanted:?} tax code", c.id)));
        }
        crate::tax::check_tax_period(cfg, date)?;
        // The rent (the other side of the partner item) is the base.
        let mut base = new_line(LineRole::Entered, String::new());
        (base.doc, base.local, base.group) = (-partner.doc, -partner.local, -partner.group);
        base.tax_code = Some(code.clone());
        let before = (base.doc, base.local, base.group);
        let ctx = TaxContext {
            currency: &c.currency,
            rt: &cfg.rate_type,
            translation_date: date,
            tax_date: date,
            rate_date: date,
            tax_factor: None,
            business_place: cfg.tax.default_business_place.clone(),
            doc_kind: None,
            down_payment: false,
            discount_pct: None,
        };
        let mut work = vec![base];
        let res = crate::tax::apply_to_lines(cfg, &ctx, &mut work, &[], &[], &[])?;
        let (mut td, mut tl, mut tg) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for l in &res.lines {
            td += l.doc;
            tl += l.local;
            tg += l.group;
        }
        d.lines.extend(res.lines);
        // Non-deductible tax handed back onto the base: expensed.
        if let Some(w) = work.first() {
            let dist = (w.doc - before.0, w.local - before.1, w.group - before.2);
            if !(dist.0.is_zero() && dist.1.is_zero() && dist.2.is_zero()) {
                let acc = acct(cfg, c, LRole::NonDeductibleTax).or_else(|_| acct(cfg, c, LRole::VariableExpense))?;
                let mut l = line(cfg, &acc, &c.currency, dist.0, date, &c.id, "Non-deductible tax on lease payment")?;
                (l.local, l.group) = (dist.1, dist.2);
                d.lines.push(l);
                td += dist.0;
                tl += dist.1;
                tg += dist.2;
            }
        }
        if let Some(p) = d.lines.get_mut(pi) {
            p.doc -= td;
            p.local -= tl;
            p.group -= tg;
        }
        items = res.items;
        d.tax_items.extend(items.iter().cloned());
    }
    if pt.withholding {
        // Withholding on this partner item only (other partner lines of the document, such as
        // a security deposit, are not rent).
        let Some(p) = d.lines.get(pi).cloned() else { return Ok(()) };
        let mut tmp =
            Draft { doc_type: d.doc_type.clone(), date, currency: d.currency.clone(), lines: vec![p], tax_items: items, ..Draft::default() };
        let wht = crate::withholding::on_draft(cfg, st, &mut tmp, &TaxHeader::default())?;
        let mut lines = tmp.lines.into_iter();
        if let (Some(p), Some(slot)) = (lines.next(), d.lines.get_mut(pi)) {
            *slot = p;
        }
        let base_len = u32::try_from(d.lines.len()).map_err(|_| Rejection::Overflow)?;
        d.lines.extend(lines);
        for mut w in wht {
            // Line numbers of the temporary document (partner first) moved to this one.
            w.line = w.line.map(|n| n.saturating_add(base_len).saturating_sub(1));
            d.wht_items.push(w);
        }
    }
    Ok(())
}
