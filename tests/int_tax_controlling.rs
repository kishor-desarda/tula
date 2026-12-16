//! Taxed journals keep their cost objects (found by the end-to-end company year,
//! docs/HANDOVER.md "Integration gaps"): a supplier invoice entered as a journal with a GST
//! code on an expense line assigned to an internal order or project element reaches the order, as
//! the same journal without tax does.

#[path = "controlling_common/mod.rs"]
mod controlling_c;
#[path = "tax_common/mod.rs"]
mod tax_c;

use controlling_c::{d, l, obj_bal, release, s};
use ledger_kernel::controlling::Obj;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::LineTax;
use ledger_kernel::*;

/// The controlling test company with the tax test company's GST codes and tax accounts.
fn kernel_tc() -> Kernel {
    let mut c = controlling_c::cfg();
    let t = tax_c::cfg();
    for (no, a) in &t.accounts {
        c.accounts.entry(no.clone()).or_insert_with(|| a.clone());
    }
    c.account_determination.extend(t.account_determination.iter().filter(|r| matches!(r.key, AutoKey::Tax | AutoKey::Withholding)).cloned());
    c.tax = t.tax;
    Kernel::new(c)
}

/// V-1 bills 10,000 + CGST 900 + SGST 900 for work on order IO-1: Dr 600500 10,000 (order
/// IO-1) / Dr input CGST 900 / Dr input SGST 900 / Cr V-1 11,800; the order carries 10,000.
#[test]
fn tax_journal_keeps_the_cost_object() {
    let mut k = kernel_tc();
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    let mut lines = controlling_c::journal(d(2026, 5, 5), vec![l("220900", "-11800").partner("V-1"), l("600500", "10000").order("IO-1")]);
    if let Request::Journal(j) = &mut lines {
        j.doc_type = s("PI");
        if let Some(x) = j.lines.get_mut(1) {
            x.tax = Some(LineTax::code("P1"));
        }
    }
    let doc = controlling_c::ok(&mut k, &lines);
    let exp = doc.lines.iter().find(|x| x.account == "600500").unwrap_or_else(|| panic!("no expense line"));
    assert_eq!((exp.local, exp.controlling.as_ref().and_then(|c| c.order.clone())), (dec("10000"), Some(s("IO-1"))));
    assert_eq!(tax_c::on(&doc, "232010") + tax_c::on(&doc, "235000"), dec("1800"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("10000"));
}
