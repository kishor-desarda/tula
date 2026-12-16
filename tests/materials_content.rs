//! Value correction of an order receipt for a changed content (the materials spec MAT-162).
//!
//! Order PO-700 in USD: 100 kg of M-100 at 10 USD. Rates: USD to INR 83 in November 2026;
//! group currency USD, so the group amount equals the document amount.

mod materials_common;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn correction(receipt: ItemRef, qty: &str, action: ReceiptAction) -> ledger_kernel::po_receipt::ReceiptLine {
    rl_with(rl("PO-700", 10, qty), |l| {
        l.action = action;
        l.receipt = Some(receipt);
    })
}

/// Receipt 100 kg on 2 November: 1,000 USD = 83,000 INR (stock 441400 / GR/IR 270200).
/// - 10 November, content 4 kg higher: 4 x 10 = 40 USD = 3,320 INR; the 100 kg are all still in
///   stock, so stock takes all of it: stock +40 / +3,320 / +40, GR/IR -40 / -3,320 / -40. No
///   stock quantity moves; the order line's open GR/IR is 100 kg at 86,320.
/// - 11 November, 50 kg scrapped (43,160 = half of 86,320).
/// - 12 November, content 2 kg lower: -20 USD = -1,660 INR; stock covers 50 of the receipt's
///   100 kg, so stock takes half: stock -10 / -830 / -10, price difference -10 / -830 / -10,
///   GR/IR +20 / +1,660 / +20.
/// - Reversing that correction mirrors its lines; stock is back to 50 kg at 43,160 and the
///   open GR/IR to 100 kg at 86,320.
#[test]
fn materials_162_receipt_revalued_for_a_changed_content() {
    let mut k = kernel();
    ok(&mut k, &po_req(order("PO-700", "V-1", "USD", nov(1), vec![ol(10, "M-100", "100", "10")])));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-700", 10, "100")]));
    assert_eq!(rows3(&g), vec![row3(L::Stock, "441400", "1000", "83000", "1000"), row3(L::GrIr, "270200", "-1000", "-83000", "-1000")]);
    let receipt = rcpt(&g, 1);

    let up = ok(&mut k, &gr(nov(10), vec![correction(receipt.clone(), "4", ReceiptAction::ValueIncrease)]));
    assert_eq!(rows3(&up), vec![row3(L::Stock, "441400", "40", "3320", "40"), row3(L::GrIr, "270200", "-40", "-3320", "-40")]);
    assert!(up.lines.iter().all(|l| l.quantity.is_none()), "no quantity moves");
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("86320")));
    assert_eq!(open(&k, "PO-700/10"), (dec("100"), dec("86320")));

    ok(
        &mut k,
        &sm_with("GI_SCRAP", nov(11), "M-100", "50", |m| {
            m.reason = Some(s("rejected"));
            m.cost_center = Some(s("CC-100"));
        }),
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("50"), dec("43160")));

    let down = ok(&mut k, &gr(nov(12), vec![correction(receipt.clone(), "2", ReceiptAction::ValueDecrease)]));
    assert_eq!(
        rows3(&down),
        vec![
            row3(L::Stock, "441400", "-10", "-830", "-10"),
            row3(L::GrIr, "270200", "20", "1660", "20"),
            row3(L::PriceDifference, "333300", "-10", "-830", "-10"),
        ]
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("50"), dec("42330")));
    assert_eq!(open(&k, "PO-700/10"), (dec("100"), dec("84660")));

    let rev = ok(&mut k, &reverse(nov(12), &down));
    assert_eq!(
        rows3(&rev),
        vec![
            row3(L::Stock, "441400", "10", "830", "10"),
            row3(L::GrIr, "270200", "-20", "-1660", "-20"),
            row3(L::PriceDifference, "333300", "10", "830", "10"),
        ]
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("50"), dec("43160")));
    assert_eq!(open(&k, "PO-700/10"), (dec("100"), dec("86320")));
}

/// A correction names the receipt it corrects, and cannot take the receipt's value below zero
/// (1,000 USD received; a decrease by 101 kg would be -1,010 USD).
#[test]
fn materials_162_correction_needs_the_receipt_and_keeps_its_value_positive() {
    let mut k = kernel();
    ok(&mut k, &po_req(order("PO-700", "V-1", "USD", nov(1), vec![ol(10, "M-100", "200", "10")])));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-700", 10, "100")]));
    let no_ref = rl_with(rl("PO-700", 10, "1"), |l| l.action = ReceiptAction::ValueIncrease);
    assert!(matches!(no(&mut k, &gr(nov(3), vec![no_ref])), Rejection::HeaderFieldRequired { .. }));
    assert!(matches!(no(&mut k, &gr(nov(3), vec![correction(rcpt(&g, 1), "101", ReceiptAction::ValueDecrease)])), Rejection::NotPositive(_)));
}
