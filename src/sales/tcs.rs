//! Tax collected at source on sales invoices (SAL-033). A payer assigned to a collection type
//! of the withholding area (`WhtType.collect`) is charged the tax on top of the invoice: the
//! customer item is increased and the tax is credited to the collection account, with a
//! withholding item for the quarterly return. The base, rate, thresholds and rounding are the
//! withholding area's (TAX-163); a billing only hands its customer items over.
//!
//! Only with `SalesConfig.collect_at_source` (off by default, so a company that posts the
//! collection by journal is not charged twice). Invoices and debit memos collect; cash and card sales and final invoices that clear down
//! payments are left to the withholding area's journal entry (the advance carried the tax).
//! A cancellation reverses the collection with the document.

use super::*;

pub(crate) fn collect(cfg: &Config, st: &State, d: &mut Draft, bt: &BillingType, req: &BillingRequest) -> R<()> {
    if !cfg.sales.collect_at_source
        || !matches!(bt.category, Category::Invoice | Category::DebitMemo)
        || bt.cash
        || req.card.is_some()
        || !d.clears.is_empty()
    {
        return Ok(());
    }
    if cfg.tax.withholding.types.values().all(|t| !t.collect) {
        return Ok(());
    }
    let wht = crate::withholding::on_draft(cfg, st, d, &crate::tax::TaxHeader::default())?;
    d.wht_items.extend(wht);
    Ok(())
}
