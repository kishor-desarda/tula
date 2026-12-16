//! Withholding on invoices against purchase-order lines (found by the end-to-end company year,
//! docs/HANDOVER.md "Integration gaps"): the vendor's invoice-time withholding types apply to a
//! logistics invoice as to a taxed journal; a vendor without types is not touched.

mod materials_common;
mod tax_common;

use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common as matc;
use tax_common as tx;

/// The tax test company; V-1 deducted under 194Q (purchase of goods) at 0.1 %.
fn kernel_q() -> Kernel {
    let mut c = tx::cfg();
    c.tax.withholding.types.insert(tx::s("194Q"), tx::wtype("194Q", "0.1"));
    c.account_determination.push(AccountRule {
        key: AutoKey::Withholding,
        valuation_class: None,
        account: tx::s("387200"),
        credit_account: None,
        modifier: Some(tx::s("194Q")),
    });
    if let Some(p) = c.tax.partners.get_mut("V-1") {
        p.wht = vec![tx::pw("194Q")];
    }
    Kernel::new(c)
}

/// 10 plates at 1,000 with IGST 18 % (P2) on the order line, received and invoiced: Dr GR/IR
/// 10,000 / Dr input IGST 1,800 / Cr TDS 10 (0.1 % of 10,000, without GST) / Cr V-1 11,790,
/// with one withholding item. The same invoice from a vendor without types has no deduction.
#[test]
fn tax_order_invoice_withholding_194q() {
    let mut k = kernel_q();
    tx::ok(&mut k, &matc::po("PO-950", matc::nov(1), vec![matc::with_line(matc::ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(tx::s("P2")))]));
    tx::ok(&mut k, &matc::gr(matc::nov(2), vec![matc::rl("PO-950", 10, "10")]));
    let i = tx::ok(&mut k, &matc::iv(matc::nov(3), vec![matc::il("PO-950", 10, "10", "10000")]));
    assert_eq!(tx::on(&i, "270200"), dec("10000"));
    assert_eq!(tx::on(&i, "235500"), dec("1800"));
    assert_eq!(tx::on(&i, "387200"), dec("-10"));
    assert_eq!(tx::on(&i, "220900"), dec("-11790"));
    assert_eq!(i.wht_items.len(), 1);
    let w = &i.wht_items[0];
    assert_eq!((w.section.as_str(), w.base_local, w.amount_local), ("194Q", dec("10000"), dec("-10")));

    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht.clear();
    }
    tx::ok(&mut k, &matc::po("PO-951", matc::nov(1), vec![matc::with_line(matc::ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(tx::s("P2")))]));
    tx::ok(&mut k, &matc::gr(matc::nov(2), vec![matc::rl("PO-951", 10, "10")]));
    let j = tx::ok(&mut k, &matc::iv(matc::nov(3), vec![matc::il("PO-951", 10, "10", "10000")]));
    assert_eq!(tx::on(&j, "220900"), dec("-11800"));
    assert!(j.wht_items.is_empty());
}
