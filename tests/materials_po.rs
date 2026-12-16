//! materials, package 1: purchase-order lines (the materials spec MAT-016, 018, 022, 023, 024,
//! 026, 029, 113, 129, 145, 146). Every posting is checked line by line; the audit runs after
//! each step.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

#[test]
fn materials_024_order_unit_kg_stock_unit_piece() {
    // 100 kg steel at 125 INR/kg; stock is kept in pieces of 2.5 kg.
    let mut k = kernel();
    let kg = |l: OrderLine| with_line(l, |l| l.unit = Some(s("KG")));
    ok(&mut k, &po("PO-500", nov(1), vec![kg(ol(10, "M-500", "100", "125"))]));
    // 40 pieces = 100 kg = 12,500.
    let g = ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-500", 10, "40"), |l| l.unit = Some(s("PC")))]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "12500"), row(L::GrIr, "270200", "-12500")]);
    assert_eq!(g.lines[0].quantity, Some(dec("40")));
    assert_eq!(stock(&k, "M-500", "P1"), (dec("40"), dec("12500")));
    assert_eq!(open(&k, "PO-500/10"), (dec("40"), dec("12500")));
    // The invoice is in the order unit (100 kg).
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-500", 10, "100", "12500")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "12500"), row(L::Vendor, "220900", "-12500")]);
    assert!(blocks(&i).is_empty());
    assert_eq!(open(&k, "PO-500/10"), (dec("0"), dec("0")));
    // An unknown unit is refused.
    assert_eq!(
        k.execute(&gr(nov(3), vec![rl_with(rl("PO-500", 10, "1"), |l| l.unit = Some(s("TON")))])).err(),
        Some(Rejection::UnknownUnit { material: s("M-500"), unit: s("TON") })
    );
}

#[test]
fn materials_024_price_unit_and_order_price_unit() {
    // 50 kg at 1,250 INR per 10 kg = 6,250; received as 50 kg = 20 pieces.
    let mut k = kernel();
    let l = with_line(ol(10, "M-500", "50", "1250"), |l| {
        l.unit = Some(s("KG"));
        l.price_unit = Some(dec("10"));
    });
    // Ordered in pieces, priced per kg: 8 pieces = 20 kg x 125 = 2,500.
    let p = with_line(ol(20, "M-500", "8", "125"), |l| l.price_uom = Some(s("KG")));
    ok(&mut k, &po("PO-501", nov(1), vec![l, p]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-501", 10, "50"), rl("PO-501", 20, "8")]));
    same(
        &g,
        vec![row(L::Stock, "441400", "6250"), row(L::GrIr, "270200", "-6250"), row(L::Stock, "441400", "2500"), row(L::GrIr, "270200", "-2500")],
    );
    assert_eq!(stock(&k, "M-500", "P1"), (dec("28"), dec("8750")));
}

#[test]
fn materials_016_145_account_assigned_receipt_and_invoice() {
    // Order 8,000 to cost centre CC-200: the receipt posts the cost, the invoice the variance.
    let mut k = kernel();
    ok(&mut k, &po("PO-502", nov(1), vec![with_line(ol_cc(10, "1", "8000"), |l| l.account_assignment.as_mut().unwrap().account = None)]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-502", 10, "1")]));
    assert_eq!(rows(&g), vec![row(L::AccountAssignment, "510900", "8000"), row(L::GrIr, "270200", "-8000")]);
    assert_eq!(g.lines[0].cost_center.as_deref(), Some("CC-200"));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-502", 10, "1", "8200")]));
    same(&i, vec![row(L::GrIr, "270200", "8000"), row(L::AccountAssignment, "510900", "200"), row(L::Vendor, "220900", "-8200")]);
    assert_eq!(i.lines.iter().find(|l| l.role == L::AccountAssignment).and_then(|l| l.cost_center.as_deref()), Some("CC-200"));
    // 200 / 8,000 = 2.5 %: within the price tolerance.
    assert!(blocks(&i).is_empty());
    assert_eq!(bal(&k, "270200"), dec("0"));
    assert_eq!(bal(&k, "510900"), dec("8200"));
}

#[test]
fn materials_018_145_non_valuated_receipt() {
    // Account-assigned, non-valuated: the receipt records quantity only, the invoice posts the cost.
    let mut k = kernel();
    ok(&mut k, &po("PO-503", nov(1), vec![with_line(ol_cc(10, "10", "100"), |l| l.gr_non_valuated = true)]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-503", 10, "10")]));
    assert!(g.lines.is_empty());
    assert_eq!(line_status(&k, "PO-503/10").received, dec("10"));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-503", 10, "10", "1000")]));
    same(&i, vec![row(L::AccountAssignment, "600500", "1000"), row(L::Vendor, "220900", "-1000")]);
    assert!(blocks(&i).is_empty());
    // Invoicing more than received blocks for quantity.
    ok(&mut k, &po("PO-504", nov(1), vec![with_line(ol_cc(10, "10", "200"), |l| l.gr_non_valuated = true)]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-504", 10, "5")]));
    let i2 = ok(&mut k, &iv(nov(3), vec![il("PO-504", 10, "10", "2000")]));
    assert_eq!(blocks(&i2), vec![BlockReason::Quantity]);
    // The rest arrives: the block is proposed for release.
    ok(&mut k, &gr(nov(4), vec![rl("PO-504", 10, "5")]));
    let rel = release(&mut k, nov(4));
    assert_eq!(rel.len(), 1);
    assert!(k.state.blocks_of(&vitem(&i2)).is_empty());
    // A non-valuated line needs an account assignment.
    assert!(matches!(
        k.execute(&po("PO-505", nov(1), vec![with_line(ol(10, "M-100", "1", "1"), |l| l.gr_non_valuated = true)])).err(),
        Some(Rejection::OrderLineRule { .. })
    ));
}

#[test]
fn materials_023_free_of_charge_item() {
    // Stock 10 plates at 1,200; 5 more arrive free of charge, valued at the moving price.
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    ok(&mut k, &po("PO-506", nov(1), vec![with_line(ol(10, "M-100", "5", "0"), |l| l.free_of_charge = true)]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-506", 10, "5")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "6000"), row(L::Offsetting, "271410", "-6000")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("15"), dec("18000")));
    assert!(k.state.open_receipts.get("PO-506/10").is_none_or(|o| o.quantity.is_zero()));
    // Nothing to invoice.
    assert_eq!(
        k.execute(&iv(nov(3), vec![il("PO-506", 10, "5", "1")])).err(),
        Some(Rejection::OrderLineRule { key: s("PO-506/10"), reason: "a free-of-charge item is not invoiced" })
    );
    // Returned: back out at the same value.
    let r = ok(&mut k, &gr(nov(4), vec![rl_with(rl("PO-506", 10, "5"), |l| l.action = ReceiptAction::Return)]));
    same(&r, vec![row(L::Stock, "441400", "-6000"), row(L::Offsetting, "271410", "6000")]);
}

#[test]
fn materials_029_returns_item_and_its_credit() {
    // 10 bearings at 125. A returns item sends 5 back: stock out, GR/IR debit; the vendor's
    // document then credits us.
    let mut k = kernel();
    initial(&mut k, nov(1), "M-200", "10", "1250");
    ok(&mut k, &po("PO-507", nov(1), vec![with_line(ol(10, "M-200", "5", "125"), |l| l.returns_item = true)]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-507", 10, "5")]));
    same(&g, vec![row(L::GrIr, "270200", "625"), row(L::Stock, "441400", "-625")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("5"), dec("625")));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-507", 10, "5", "625")]));
    same(&i, vec![row(L::GrIr, "270200", "-625"), row(L::Vendor, "220900", "625")]);
    assert_eq!(bal(&k, "270200"), dec("0"));
    // A returns item cannot be "returned"; its delivery is cancelled instead.
    assert_eq!(
        k.execute(&gr(nov(4), vec![rl_with(rl("PO-507", 10, "1"), |l| l.action = ReceiptAction::Return)])).err(),
        Some(Rejection::OrderLineRule { key: s("PO-507/10"), reason: "cancel the returns delivery instead" })
    );
}

#[test]
fn materials_113_invoice_before_receipt() {
    // Line 10 at 1,000: invoice for 10 before any receipt.
    let mut k = kernel();
    ok(&mut k, &po("PO-508", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    let i = ok(&mut k, &iv(nov(2), vec![il("PO-508", 10, "10", "10000")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "10000"), row(L::Vendor, "220900", "-10000")]);
    assert_eq!(blocks(&i), vec![BlockReason::Quantity]);
    assert_eq!(open(&k, "PO-508/10"), (dec("-10"), dec("-10000")));
    // Nothing to release yet.
    assert!(release(&mut k, nov(2)).is_empty());
    // The goods arrive: GR/IR settles at the invoiced value, the block can go.
    let g = ok(&mut k, &gr(nov(5), vec![rl("PO-508", 10, "10")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "10000"), row(L::GrIr, "270200", "-10000")]);
    assert_eq!(open(&k, "PO-508/10"), (dec("0"), dec("0")));
    assert_eq!(release(&mut k, nov(5)).len(), 1);
    assert!(k.state.blocks_of(&vitem(&i)).is_empty());
}

#[test]
fn materials_113_receipt_after_invoice_takes_invoice_value() {
    // Invoiced 10 at 1,050 ahead of the receipt: the receipt values the goods at the invoice.
    let mut k = kernel();
    ok(&mut k, &po("PO-509", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &iv(nov(2), vec![il("PO-509", 10, "10", "10500")]));
    let g = ok(&mut k, &gr(nov(5), vec![rl("PO-509", 10, "10")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "10500"), row(L::GrIr, "270200", "-10500")]);
    assert_eq!(bal(&k, "270200"), dec("0"));
}

#[test]
fn materials_026_cancel_receipt_after_invoice() {
    let mut k = kernel();
    ok(&mut k, &po("PO-510", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-510", 10, "10")]));
    ok(&mut k, &iv(nov(3), vec![il("PO-510", 10, "10", "10000")]));
    // Cancel 4 of the receipt at its own value.
    let c = ok(
        &mut k,
        &gr(
            nov(4),
            vec![rl_with(rl("PO-510", 10, "4"), |l| {
                l.action = ReceiptAction::Cancel;
                l.receipt = Some(rcpt(&g, 1));
            })],
        ),
    );
    same(&c, vec![row(L::GrIr, "270200", "4000"), row(L::Stock, "441400", "-4000")]);
    // Now invoiced but not received: GR/IR is a debit of 4 pieces.
    assert_eq!(open(&k, "PO-510/10"), (dec("-4"), dec("-4000")));
    assert_eq!(line_status(&k, "PO-510/10").received, dec("6"));
    // The vendor's credit memo for 4 settles it.
    let cm = ok(&mut k, &iv_with(nov(5), vec![il("PO-510", 10, "4", "4000")], |i| i.kind = ledger_kernel::po_invoice::InvoiceKind::CreditMemo));
    same(&cm, vec![row(L::GrIr, "270200", "-4000"), row(L::Vendor, "220900", "4000")]);
    assert_eq!(open(&k, "PO-510/10"), (dec("0"), dec("0")));
    // Cancelling needs the receipt.
    assert_eq!(
        k.execute(&gr(nov(6), vec![rl_with(rl("PO-510", 10, "1"), |l| l.action = ReceiptAction::Cancel)])).err(),
        Some(Rejection::HeaderFieldRequired { field: "receipt" })
    );
}

#[test]
fn materials_022_over_and_under_delivery_tolerances() {
    let mut k = kernel();
    let l = with_line(ol(10, "M-100", "100", "100"), |l| {
        l.over_tolerance_pct = Some(dec("10"));
        l.under_tolerance_pct = Some(dec("5"));
    });
    ok(&mut k, &po("PO-511", nov(1), vec![l, ol(20, "M-100", "10", "100")]));
    // 111 > 110 (100 + 10 %).
    assert_eq!(
        k.execute(&gr(nov(2), vec![rl("PO-511", 10, "111")])).err(),
        Some(Rejection::OverDelivery { key: s("PO-511/10"), ordered: dec("100"), limit: dec("110"), requested: dec("111") })
    );
    // Without tolerance nothing above the order.
    assert!(matches!(k.execute(&gr(nov(2), vec![rl("PO-511", 20, "11")])).err(), Some(Rejection::OverDelivery { .. })));
    // 95 reaches the under-delivery limit: the line is completed; a later receipt warns.
    ok(&mut k, &gr(nov(2), vec![rl("PO-511", 10, "95")]));
    assert_eq!(line_status(&k, "PO-511/10").completed, 1);
    let (_, warns) = ok_warn(&mut k, &gr(nov(3), vec![rl("PO-511", 10, "5")]));
    assert!(warns.iter().any(|c| c == "MAT-022"));
    // A flagged receipt completes a short line.
    ok(&mut k, &gr(nov(3), vec![rl_with(rl("PO-511", 20, "4"), |l| l.delivery_completed = true)]));
    assert_eq!(line_status(&k, "PO-511/20").completed, 1);
}

#[test]
fn materials_129_receipt_reversal_mirrors_and_order_change_rules() {
    let mut k = kernel();
    ok(&mut k, &po("PO-512", nov(1), vec![ol(10, "M-100", "10", "1000"), ol(20, "M-200", "5", "100")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-512", 10, "10")]));
    let before = k.state.logistics.lines.clone();
    let r = ok(&mut k, &reverse(nov(3), &g));
    for (a, b) in r.lines.iter().zip(&g.lines) {
        assert_eq!((a.account.as_str(), a.local), (b.account.as_str(), -b.local));
    }
    assert_eq!(line_status(&k, "PO-512/10").received, dec("0"));
    assert_ne!(k.state.logistics.lines, before);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
    // Change after movement: the price may change, the material may not.
    ok(&mut k, &gr(nov(4), vec![rl("PO-512", 10, "2")]));
    ok(&mut k, &po("PO-512", nov(5), vec![ol(10, "M-100", "10", "1100"), ol(20, "M-200", "5", "100")]));
    assert_eq!(
        k.execute(&po("PO-512", nov(5), vec![ol(10, "M-200", "10", "1100")])).err(),
        Some(Rejection::OrderLineRule { key: s("PO-512/10"), reason: "material, plant, unit and line kind cannot change after movements" })
    );
    // Legacy requests on an order-line key are refused (one way to post an order line).
    assert!(k.execute(&ledger_kernel::sample::receipt(nov(5), "PO-512/10", "M-100", "P1", "1", "1000", "INR")).is_err());
    // Unknown order line.
    assert_eq!(k.execute(&gr(nov(5), vec![rl("PO-512", 30, "1")])).err(), Some(Rejection::UnknownOrderLine(s("PO-512/30"))));
}

#[test]
fn materials_146_final_invoice_closes_the_line() {
    // Received 10 at 1,000, the vendor bills 9 at 1,000 and marks it final: the open GR/IR
    // for the last piece goes to stock (all still on hand).
    let mut k = kernel();
    ok(&mut k, &po("PO-513", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-513", 10, "10")]));
    let i = ok(&mut k, &iv(nov(3), vec![il_with(il("PO-513", 10, "9", "9000"), |l| l.final_invoice = true)]));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::Stock, "441400", "-1000"), row(L::Vendor, "220900", "-9000")]);
    assert_eq!(open(&k, "PO-513/10"), (dec("0"), dec("0")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("9000")));
    assert_eq!(
        k.execute(&iv(nov(4), vec![il("PO-513", 10, "1", "1000")])).err(),
        Some(Rejection::OrderLineRule { key: s("PO-513/10"), reason: "final invoice already posted" })
    );
}

/// Issue 130: an order in USD with a tiny fixed rate (1e-27 INR per USD). A free-of-charge
/// receipt of 10 shafts at the standard price of 10 INR is worth 100 INR, which is
/// 100 / 1e-27 = 1e29 USD, beyond the largest decimal: the receipt is refused, not a crash.
/// The same holds for a priced receipt valued at the standard price.
#[test]
fn issue_130_tiny_fixed_rate_is_refused_not_a_panic() {
    let mut k = kernel();
    let tiny = Some(dec("0.000000000000000000000000001"));
    let foc = PurchaseOrder {
        fixed_rate: tiny,
        ..order("PO-530", "V-1", "USD", nov(1), vec![with_line(ol(10, "M-400", "10", "0"), |l| l.free_of_charge = true)])
    };
    ok(&mut k, &po_req(foc));
    assert_eq!(k.execute(&gr(nov(2), vec![rl("PO-530", 10, "10")])).err(), Some(Rejection::Overflow));
    let priced = PurchaseOrder { fixed_rate: tiny, ..order("PO-531", "V-1", "USD", nov(1), vec![ol(10, "M-400", "10", "5")]) };
    ok(&mut k, &po_req(priced));
    assert!(k.execute(&gr(nov(2), vec![rl("PO-531", 10, "10")])).is_err());
    assert_eq!(stock(&k, "M-400", "P1"), (dec("0"), dec("0")));
}
