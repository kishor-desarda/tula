//! materials, package 2: stock types and storage locations (the materials spec MAT-002, 019,
//! 020, 021, 030, 042, 043, 045, 053, 054, 130). The audit runs after every step and checks
//! that the buckets add up to the plant stock.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn scrap(date: Date, qty: &str, t: StockType) -> Request {
    sm_with("GI_SCRAP", date, "M-100", qty, |m| {
        m.stock_type = t;
        m.reason = Some(s("rejected"));
        m.cost_center = Some(s("CC-100"));
    })
}

fn tp(mt: &str, date: Date, qty: &str, f: impl FnOnce(&mut ledger_kernel::stock_types::StockMovement)) -> Request {
    sm_with(mt, date, "M-100", qty, f)
}

#[test]
fn materials_019_021_042_054_worked_example() {
    // Order 15 plates at 1,200.
    let mut k = kernel();
    ok(&mut k, &po("PO-600", nov(1), vec![ol(10, "M-100", "15", "1200")]));
    // 10 into quality inspection: posted like any receipt.
    let g = ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-600", 10, "10"), |l| l.stock_type = Some(StockType::Quality))]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "12000"), row(L::GrIr, "270200", "-12000")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("10"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("0"));
    // Release 8 from inspection: no lines.
    let r = ok(&mut k, &tp("TR_QI_FREE", nov(3), "8", |_| {}));
    assert!(r.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("8"));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("2"));
    // Scrap the other 2 from inspection.
    let x = ok(&mut k, &scrap(nov(3), "2", StockType::Quality));
    assert_eq!(rows(&x), vec![row(L::Offsetting, "516300", "2400"), row(L::Stock, "441400", "-2400")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9600")));
    // 5 into receipt-blocked stock: no value, no liability.
    let b = ok(&mut k, &gr(nov(4), vec![rl_with(rl("PO-600", 10, "5"), |l| l.action = ReceiptAction::ReceiptBlocked)]));
    assert!(b.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::ReceiptBlocked), dec("5"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9600")));
    assert_eq!(line_status(&k, "PO-600/10").blocked, dec("5"));
    // Release: now the receipt is posted.
    let rel = ok(&mut k, &gr(nov(5), vec![rl_with(rl("PO-600", 10, "5"), |l| l.action = ReceiptAction::ReleaseBlocked)]));
    assert_eq!(rows(&rel), vec![row(L::Stock, "441400", "6000"), row(L::GrIr, "270200", "-6000")]);
    assert_eq!(of_type(&k, "M-100", StockType::ReceiptBlocked), dec("0"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("13"));
    assert_eq!(open(&k, "PO-600/10"), (dec("15"), dec("18000")));
    // Scrapping more than the quality stock is refused.
    assert!(matches!(k.execute(&scrap(nov(5), "1", StockType::Quality)).err(), Some(Rejection::InsufficientStock { .. })));
}

#[test]
fn materials_021_return_from_receipt_blocked_posts_nothing() {
    let mut k = kernel();
    ok(&mut k, &po("PO-601", nov(1), vec![ol(10, "M-100", "5", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-601", 10, "5"), |l| l.action = ReceiptAction::ReceiptBlocked)]));
    // Blocked quantity counts against the order quantity.
    assert!(matches!(k.execute(&gr(nov(2), vec![rl("PO-601", 10, "1")])).err(), Some(Rejection::OverDelivery { .. })));
    // It cannot be moved by a stock movement.
    assert!(k.execute(&tp("TR_BLOCKED_FREE", nov(2), "1", |m| m.stock_type = StockType::ReceiptBlocked)).is_err());
    let r = ok(&mut k, &gr(nov(3), vec![rl_with(rl("PO-601", 10, "5"), |l| l.action = ReceiptAction::ReturnBlocked)]));
    assert!(r.lines.is_empty());
    assert_eq!(line_status(&k, "PO-601/10").blocked, dec("0"));
    assert_eq!(of_type(&k, "M-100", StockType::ReceiptBlocked), dec("0"));
    assert_eq!(
        k.execute(&gr(nov(3), vec![rl_with(rl("PO-601", 10, "1"), |l| l.action = ReceiptAction::ReleaseBlocked)])).err(),
        Some(Rejection::ReturnExceedsReceived { po: s("PO-601/10"), received: dec("0"), requested: dec("1") })
    );
    assert_eq!(bal(&k, "270200"), dec("0"));
}

#[test]
fn materials_020_receipt_into_blocked_stock_and_release() {
    let mut k = kernel();
    ok(&mut k, &po("PO-602", nov(1), vec![ol(10, "M-100", "4", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-602", 10, "4"), |l| l.stock_type = Some(StockType::Blocked))]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "4800"), row(L::GrIr, "270200", "-4800")]);
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("4"));
    // Blocked stock cannot be consumed from unrestricted.
    assert!(matches!(
        k.execute(&sm_with("GI_CC", nov(3), "M-100", "1", |m| m.cost_center = Some(s("CC-100")))).err(),
        Some(Rejection::InsufficientStock { .. })
    ));
    let r = ok(&mut k, &tp("TR_BLOCKED_FREE", nov(3), "4", |_| {}));
    assert!(r.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("4"));
    let i = ok(&mut k, &sm_with("GI_CC", nov(3), "M-100", "1", |m| m.cost_center = Some(s("CC-100"))));
    assert_eq!(rows(&i), vec![row(L::Offsetting, "510900", "1200"), row(L::Stock, "441400", "-1200")]);
}

#[test]
fn materials_030_return_to_vendor_from_quality_stock() {
    let mut k = kernel();
    ok(&mut k, &po("PO-603", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-603", 10, "10"), |l| l.stock_type = Some(StockType::Quality))]));
    let r = ok(
        &mut k,
        &gr(
            nov(3),
            vec![rl_with(rl("PO-603", 10, "2"), |l| {
                l.action = ReceiptAction::Return;
                l.stock_type = Some(StockType::Quality);
            })],
        ),
    );
    same(&r, vec![row(L::GrIr, "270200", "2400"), row(L::Stock, "441400", "-2400")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("8"));
    assert_eq!(open(&k, "PO-603/10"), (dec("8"), dec("9600")));
    // Not more than is in quality stock.
    assert!(k
        .execute(&gr(
            nov(3),
            vec![rl_with(rl("PO-603", 10, "2"), |l| {
                l.action = ReceiptAction::Return;
                l.stock_type = Some(StockType::Blocked);
            })]
        ))
        .is_err());
}

#[test]
fn materials_002_053_storage_locations_quantity_only() {
    let mut k = kernel();
    // Initial entry of 10 plates at 1,200 into storage location 0001.
    let e = ok(
        &mut k,
        &sm_with("GR_INITIAL", nov(1), "M-100", "10", |m| {
            m.storage_location = Some(s("MAIN"));
            m.value = Some(dec("12000"));
        }),
    );
    assert_eq!(rows(&e), vec![row(L::Stock, "441400", "12000"), row(L::Offsetting, "278010", "-12000")]);
    assert_eq!(bucket(&k, "M-100", "MAIN", StockType::Unrestricted), dec("10"));
    assert_eq!(bucket(&k, "M-100", "", StockType::Unrestricted), dec("0"));
    // 4 to storage location 0002: quantity only.
    let t = ok(
        &mut k,
        &tp("TR_LOCATION", nov(2), "4", |m| {
            m.storage_location = Some(s("MAIN"));
            m.to_storage_location = Some(s("0002"));
        }),
    );
    assert!(t.lines.is_empty());
    assert_eq!(bucket(&k, "M-100", "MAIN", StockType::Unrestricted), dec("6"));
    assert_eq!(bucket(&k, "M-100", "0002", StockType::Unrestricted), dec("4"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("12000")));
    assert!(matches!(
        k.execute(&tp("TR_LOCATION", nov(2), "7", |m| {
            m.storage_location = Some(s("MAIN"));
            m.to_storage_location = Some(s("0002"));
        }))
        .err(),
        Some(Rejection::InsufficientStock { .. })
    ));
    assert_eq!(k.execute(&tp("TR_LOCATION", nov(2), "1", |m| m.storage_location = Some(s("MAIN")))).err(), Some(Rejection::NothingToChange));
    // Issue 3 from 0002 at the plant's moving price.
    let i = ok(
        &mut k,
        &sm_with("GI_CC", nov(3), "M-100", "3", |m| {
            m.storage_location = Some(s("0002"));
            m.cost_center = Some(s("CC-100"));
        }),
    );
    assert_eq!(rows(&i), vec![row(L::Offsetting, "510900", "3600"), row(L::Stock, "441400", "-3600")]);
    assert_eq!(bucket(&k, "M-100", "0002", StockType::Unrestricted), dec("1"));
    // A plain movement without storage location finds no stock outside the locations.
    assert!(k.execute(&ledger_kernel::sample::issue(nov(3), "M-100", "P1", "1")).is_err());
    // The transfer cannot be reversed: 0002 holds only 1 of the 4 it received.
    assert!(matches!(k.execute(&reverse(nov(4), &t)).err(), Some(Rejection::InsufficientStock { .. })));
    // Move the last piece back and reverse the issue: the transfer then reverses.
    ok(&mut k, &reverse(nov(4), &i));
    ok(&mut k, &reverse(nov(4), &t));
    assert_eq!(bucket(&k, "M-100", "MAIN", StockType::Unrestricted), dec("10"));
    assert_eq!(bucket(&k, "M-100", "0002", StockType::Unrestricted), dec("0"));
}

#[test]
fn materials_045_initial_entry_into_quality_stock() {
    let mut k = kernel();
    let e = ok(
        &mut k,
        &sm_with("GR_INITIAL", nov(1), "M-100", "5", |m| {
            m.stock_type = StockType::Quality;
            m.value = Some(dec("6000"));
        }),
    );
    assert_eq!(rows(&e), vec![row(L::Stock, "441400", "6000"), row(L::Offsetting, "278010", "-6000")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("5"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("0"));
    let b = ok(&mut k, &tp("TR_QI_BLOCKED", nov(2), "2", |_| {}));
    assert!(b.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("2"));
    let x = ok(&mut k, &scrap(nov(3), "2", StockType::Blocked));
    assert_eq!(rows(&x), vec![row(L::Offsetting, "516300", "2400"), row(L::Stock, "441400", "-2400")]);
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("0"));
}

#[test]
fn materials_043_sampling_from_quality_stock() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    ok(&mut k, &tp("TR_FREE_QI", nov(2), "3", |_| {}));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("3"));
    let x = ok(&mut k, &sm_with("GI_SAMPLE", nov(3), "M-100", "1", |m| m.stock_type = StockType::Quality));
    assert_eq!(rows(&x), vec![row(L::Offsetting, "517200", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("2"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("7"));
    // Reversal puts the sample back into quality stock.
    ok(&mut k, &reverse(nov(4), &x));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("3"));
}

#[test]
fn materials_130_quality_inspection_block() {
    let mut k = kernel();
    ok(&mut k, &po("PO-604", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-604", 10, "10"), |l| l.stock_type = Some(StockType::Quality))]));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-604", 10, "10", "12000")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "12000"), row(L::Vendor, "220900", "-12000")]);
    assert_eq!(blocks(&i), vec![BlockReason::Quality]);
    assert!(release(&mut k, nov(3)).is_empty());
    ok(&mut k, &tp("TR_QI_FREE", nov(4), "10", |_| {}));
    assert_eq!(release(&mut k, nov(4)).len(), 1);
    assert!(k.state.blocks_of(&vitem(&i)).is_empty());
}
