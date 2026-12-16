//! Property tests over every request kind on main: a scenario per area
//! (payables/receivables with special ledger, bills and payment run; tax with GST, withholding
//! and payment; sales from order to payment; general ledger with accruals, parking, clearing;
//! purchasing, receipts, invoice verification and stock movements;
//! materials and clearing by the random generator) runs through `Harness`, which checks after
//! every request: determinism, rejection leaves the state untouched, three-currency balance,
//! audit, JSON round trip of configuration / documents / state, and reversal as an exact
//! mirror.
//!
//! The same scenarios feed the hostile-input tests (tests/robust_fuzz.rs).

mod robust_common;
mod robust_scenarios;

use robust_common::*;
use robust_scenarios::*;

fn assert_covered(h: &Harness, kinds: &[&str]) {
    for k in kinds {
        let key = format!("posted {k}");
        assert!(h.stats.get(&key).is_some_and(|n| *n > 0), "[{}] no accepted {k}: {:?}", h.area, h.stats);
    }
    assert!(h.stats.get("reversal mirrored").is_some_and(|n| *n > 0), "[{}] no reversal was checked", h.area);
}

#[test]
fn robust_props_payables_receivables() {
    let h = apar();
    h.print_stats();
    assert_covered(
        &h,
        &[
            "Journal",
            "Clearing",
            "Items/NotedItem",
            "Items/DownPayment",
            "Items/DownPaymentClearing",
            "Items/BillReceived",
            "Items/BillUsage",
            "Items/WriteOff",
            "FxValuation",
        ],
    );
}

#[test]
fn robust_props_bank_and_cheques() {
    let h = bank();
    h.print_stats();
    assert_covered(&h, &["Journal", "Cheque/Pay", "Clearing"]);
}

#[test]
fn robust_props_tax_gst_withholding() {
    let h = tax();
    h.print_stats();
    assert_covered(&h, &["Journal", "Tax/Payment", "Tax/Challan", "Tax/Settlement"]);
}

#[test]
fn robust_props_sales() {
    let h = sales();
    h.print_stats();
    assert_covered(&h, &["GoodsMovement", "Sales/Order", "Sales/Delivery", "Sales/Billing", "Clearing"]);
}

#[test]
fn robust_props_general_ledger() {
    let h = general_ledger();
    h.print_stats();
    assert_covered(&h, &["Gl/Entry", "Gl/Park", "Gl/PostParked", "Gl/Clear", "Reversal"]);
}

#[test]
fn robust_props_purchasing_and_stock() {
    let h = logistics();
    h.print_stats();
    assert_covered(&h, &["Logistics/PurchaseOrder", "Logistics/Receipt", "Logistics/Invoice", "Logistics/StockMovement"]);
}

#[test]
fn robust_props_materials_and_clearing_random() {
    let h = random(7, 250, true);
    h.print_stats();
    assert_covered(&h, &["Journal", "GoodsReceipt", "GoodsIssue", "VendorInvoice", "Clearing"]);
}

/// Long run of the random generator with every property checked (nightly lane).
#[test]
fn robust_props_random_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    for seed in 1..=12 {
        let h = random(seed, 1500, false);
        if seed == 1 {
            h.print_stats();
        }
    }
}
