//! quality, package 1: inspection lots and the inspection decision (the quality spec QUA-001..
//! QUA-032, QUA-040..QUA-043, QUA-070..QUA-072, QUA-080). The sample company of the materials tests: M-100
//! steel plate (moving price), receipts at 1,200 per plate, stock 441400, GR/IR 270200,
//! vendor V-1 on 220900, scrapping 516300, sampling 517200. The audit (including the quality
//! audit: quality stock = open lots) runs after every step.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::stock_types::StockMovement;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn kq(f: impl FnOnce(&mut InspectionSetup)) -> Kernel {
    let mut c = cfg();
    let mut su = InspectionSetup {
        material: s("M-100"),
        plant: s("P1"),
        origin: LotOrigin::PurchaseReceipt,
        post_to_quality: true,
        skip: false,
        certificate: CertificateControl::None,
        cost_center: Some(s("CC-100")),
    };
    f(&mut su);
    c.quality.setup.push(InspectionSetup { origin: LotOrigin::OtherReceipt, ..su.clone() });
    c.quality.setup.push(su);
    for (b, from, mt) in [
        (Bucket::Unrestricted, StockType::Quality, "TR_QI_FREE"),
        (Bucket::Blocked, StockType::Quality, "TR_QI_BLOCKED"),
        (Bucket::Scrap, StockType::Quality, "GI_SCRAP"),
        (Bucket::Sample, StockType::Quality, "GI_SAMPLE"),
        (Bucket::Reserves, StockType::Quality, "TR_QI_FREE"),
        (Bucket::Scrap, StockType::Unrestricted, "GI_SCRAP"),
        (Bucket::Sample, StockType::Unrestricted, "GI_SAMPLE"),
    ] {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from, movement: s(mt) });
    }
    c.quality.recurring_movement = Some(s("TR_FREE_QI"));
    c.quality.recovery_account = Some(s("601000"));
    let mut a = Account::new("Recoveries from suppliers", AccountKind::Gl, false);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("601000"), a);
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn lot_of(doc: &Document) -> ItemRef {
    ItemRef { document: doc.number.clone(), line: 1 }
}

fn post(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str) -> Request {
    q(QualityRequest::Post(LotPosting {
        date,
        lot: lot.clone(),
        bucket,
        quantity: dec(qty),
        cost_center: None,
        reason: Some(s("rejected")),
        to_storage_location: None,
        to_material: None,
        order: None,
    }))
}

fn decide(date: Date, lot: &ItemRef, code: &str, v: Valuation, change: bool) -> Request {
    q(QualityRequest::Decide(Decision { date, lot: lot.clone(), code: s(code), valuation: v, change }))
}

fn lot(k: &Kernel, id: &ItemRef) -> Lot {
    k.state.quality.lots.get(id).cloned().expect("lot")
}

fn qerr(r: Rejection) -> &'static str {
    match r {
        Rejection::Quality { reason, .. } => reason,
        other => panic!("expected a quality rejection, got {other:?}"),
    }
}

fn release_q(k: &mut Kernel, date: Date) -> Vec<Document> {
    let reqs = ledger_kernel::quality::release_proposals(&k.config, &k.state, date, "clerk");
    reqs.iter().map(|r| ok(k, r)).collect()
}

#[test]
fn quality_002_020_022_023_024_028_041_worked_example() {
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-700", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    // QUA-002: the receipt goes to quality stock by itself and opens lot (receipt, 1).
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-700", 10, "10")]));
    same(&g, vec![row(L::Stock, "441400", "12000"), row(L::GrIr, "270200", "-12000")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("10"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("0"));
    let id = lot_of(&g);
    let l = lot(&k, &id);
    assert_eq!(
        (l.origin, l.stock, l.quantity, l.order_line.as_deref()),
        (LotOrigin::PurchaseReceipt, StockType::Quality, dec("10"), Some("PO-700/10"))
    );
    assert_eq!(l.receipt, Some(ItemRef { document: g.number.clone(), line: 1 }));
    // QUA-041: the invoice is blocked for quality while the lot is open.
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-700", 10, "10", "12000")]));
    assert_eq!(blocks(&i), vec![BlockReason::Quality]);
    // QUA-020: 7 accepted, quantity only.
    let a = ok(&mut k, &post(nov(4), &id, Bucket::Unrestricted, "7"));
    assert!(a.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("7"));
    assert_eq!(lot(&k, &id).open(), dec("3"));
    // QUA-023: 1 sample destroyed in testing.
    let smp = ok(&mut k, &post(nov(4), &id, Bucket::Sample, "1"));
    same(&smp, vec![row(L::Offsetting, "517200", "1200"), row(L::Stock, "441400", "-1200")]);
    // QUA-024: 2 returned to the vendor; already invoiced, so GR/IR at the invoiced value.
    let r = ok(&mut k, &post(nov(5), &id, Bucket::Return, "2"));
    same(&r, vec![row(L::GrIr, "270200", "2400"), row(L::Stock, "441400", "-2400")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    // QUA-028: the lot is complete; nothing more can be posted.
    assert!(lot(&k, &id).complete());
    assert_eq!(qerr(no(&mut k, &post(nov(5), &id, Bucket::Scrap, "1"))), "more than the lot's quantity still to be posted");
    assert_eq!(stock(&k, "M-100", "P1"), (dec("7"), dec("8400")));
    // QUA-041: no open lot any more: the quality block is released.
    assert_eq!(release_q(&mut k, nov(6)).len(), 1);
    assert!(k.state.blocks_of(&vitem(&i)).is_empty());
    // QUA-030: decision recorded, changed with history.
    let d = ok(&mut k, &decide(nov(6), &id, "A2", Valuation::Accepted, false));
    assert!(d.lines.is_empty());
    assert_eq!(qerr(no(&mut k, &decide(nov(6), &id, "R1", Valuation::Rejected, false))), "the lot has a decision: change it");
    ok(&mut k, &decide(nov(7), &id, "R1", Valuation::Rejected, true));
    assert_eq!(lot(&k, &id).decisions.len(), 2);
    // A decision record is changed, not reversed.
    assert!(k.execute(&rev(&d.number, nov(7))).is_err());
}

fn rev(doc: &str, date: Date) -> Request {
    Request::Reversal(Reversal { document: s(doc), date, reason: s("02") })
}

#[test]
fn quality_021_022_026_027_buckets_and_movements() {
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-701", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-701", 10, "10")]));
    let id = lot_of(&g);
    // QUA-021: to blocked stock, quantity only.
    assert!(ok(&mut k, &post(nov(3), &id, Bucket::Blocked, "3")).lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("3"));
    // QUA-022: scrap at the current price, cost centre from the set-up.
    let x = ok(&mut k, &post(nov(3), &id, Bucket::Scrap, "2"));
    same(&x, vec![row(L::Offsetting, "516300", "2400"), row(L::Stock, "441400", "-2400")]);
    assert!(x.lines.iter().any(|l| l.role == L::Offsetting && l.cost_center.as_deref() == Some("CC-100")));
    // QUA-026: reserves to another storage location, quantity only.
    let rs = ok(
        &mut k,
        &q(QualityRequest::Post(LotPosting {
            date: nov(3),
            lot: id.clone(),
            bucket: Bucket::Reserves,
            quantity: dec("1"),
            cost_center: None,
            reason: None,
            to_storage_location: Some(s("RET")),
            to_material: None,
            order: None,
        })),
    );
    assert!(rs.lines.is_empty());
    assert_eq!(bucket(&k, "M-100", "RET", StockType::Unrestricted), dec("1"));
    // QUA-027: no movement configured for "another material" / "other" buckets -> not allowed.
    assert_eq!(qerr(no(&mut k, &post(nov(3), &id, Bucket::Other1, "1"))), "no movement configured for this bucket");
    // QUA-028: partial postings until the rest is accepted; posting a bucket reversed re-opens it.
    let a = ok(&mut k, &post(nov(4), &id, Bucket::Unrestricted, "4"));
    assert!(lot(&k, &id).complete());
    ok(&mut k, &rev(&a.number, nov(4)));
    assert_eq!(lot(&k, &id).open(), dec("4"));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("4"));
    let rx = ok(&mut k, &rev(&x.number, nov(4)));
    same(&rx, vec![row(L::Offsetting, "516300", "-2400"), row(L::Stock, "441400", "2400")]);
    assert_eq!(lot(&k, &id).open(), dec("6"));
}

/// The gates of QUA-D20 are the previous behaviour, now the option
/// `quality.lots_follow_stock = false` (the default follows the reference since the owner rule
/// of 2026-12-14: lots follow the stock, `quality_special::qm_029_*`). No amount changes.
#[test]
fn quality_013_029_032_gates_and_receipt_reversal() {
    let mut k = kq(|_| {});
    k.config.quality.lots_follow_stock = Some(false);
    ok(&mut k, &po("PO-702", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-702", 10, "10")]));
    let id = lot_of(&g);
    // QUA-032 / QUA-029: quality stock of an inspection-relevant material moves only through the lot.
    let tp = sm_with("TR_QI_FREE", nov(3), "M-100", "1", |_| {});
    assert_eq!(qerr(no(&mut k, &tp)), "quality stock of an inspection-relevant material moves only through its inspection lot");
    let scrap = sm_with("GI_SCRAP", nov(3), "M-100", "1", |m| {
        m.stock_type = StockType::Quality;
        m.reason = Some(s("x"));
        m.cost_center = Some(s("CC-100"));
    });
    assert!(matches!(no(&mut k, &scrap), Rejection::Quality { .. }));
    let ret = gr(
        nov(3),
        vec![rl_with(rl("PO-702", 10, "1"), |l| {
            l.action = ReceiptAction::Return;
            l.stock_type = Some(StockType::Quality);
        })],
    );
    assert!(matches!(no(&mut k, &ret), Rejection::Quality { .. }));
    // Nothing usable: consumption from unrestricted finds no stock.
    assert!(matches!(
        no(&mut k, &sm_with("GI_CC", nov(3), "M-100", "1", |m| m.cost_center = Some(s("CC-100")))),
        Rejection::InsufficientStock { .. }
    ));
    // QUA-013: the receipt is reversed while the lot is untouched: the lot is cancelled.
    let r = ok(&mut k, &rev(&g.number, nov(3)));
    same(&r, vec![row(L::Stock, "441400", "-12000"), row(L::GrIr, "270200", "12000")]);
    assert!(lot(&k, &id).cancelled);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    // A posted lot keeps its receipt.
    let g2 = ok(&mut k, &gr(nov(4), vec![rl("PO-702", 10, "10")]));
    ok(&mut k, &post(nov(4), &lot_of(&g2), Bucket::Unrestricted, "1"));
    assert_eq!(qerr(no(&mut k, &rev(&g2.number, nov(4)))), "the inspection lot has postings or a decision: reverse those first");
}

#[test]
fn quality_009_receipt_blocked_lot() {
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-703", nov(1), vec![ol(10, "M-100", "5", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-703", 10, "5"), |l| l.action = ReceiptAction::ReceiptBlocked)]));
    assert!(g.lines.is_empty());
    let id = lot_of(&g);
    assert_eq!(lot(&k, &id).stock, StockType::ReceiptBlocked);
    // Acceptance posts the receipt itself.
    let a = ok(&mut k, &post(nov(3), &id, Bucket::Unrestricted, "3"));
    same(&a, vec![row(L::Stock, "441400", "3600"), row(L::GrIr, "270200", "-3600")]);
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("3"));
    // Rejected goods go back without any posting; scrap is not possible from this stock.
    assert_eq!(qerr(no(&mut k, &post(nov(3), &id, Bucket::Scrap, "1"))), "receipt-blocked stock is released, moved to blocked stock or returned");
    let r = ok(&mut k, &post(nov(3), &id, Bucket::Return, "2"));
    assert!(r.lines.is_empty());
    assert!(lot(&k, &id).complete());
    assert_eq!(of_type(&k, "M-100", StockType::ReceiptBlocked), dec("0"));
    assert_eq!(bal(&k, "270200"), dec("-3600"));
    // Release outside the lot is refused.
    ok(&mut k, &po("PO-704", nov(4), vec![ol(10, "M-100", "2", "1200")]));
    ok(&mut k, &gr(nov(4), vec![rl_with(rl("PO-704", 10, "2"), |l| l.action = ReceiptAction::ReceiptBlocked)]));
    let rel = gr(nov(5), vec![rl_with(rl("PO-704", 10, "2"), |l| l.action = ReceiptAction::ReleaseBlocked)]);
    assert!(matches!(no(&mut k, &rel), Rejection::Quality { .. }));
}

#[test]
fn quality_008_011_lots_without_quality_stock() {
    // QUA-011 skip lot: unrestricted at once, accepted automatically, invoice not blocked.
    let mut k = kq(|s| s.skip = true);
    ok(&mut k, &po("PO-705", nov(1), vec![ol(10, "M-100", "4", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-705", 10, "4")]));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("4"));
    let l = lot(&k, &lot_of(&g));
    assert!(l.complete());
    assert_eq!(l.decisions.first().map(|d| d.2), Some(Valuation::Accepted));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-705", 10, "4", "4800")]));
    assert!(blocks(&i).is_empty());

    // QUA-008: lot without quality stock: stock unrestricted, the rejected part posted from it.
    let mut k = kq(|s| s.post_to_quality = false);
    ok(&mut k, &po("PO-706", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-706", 10, "10")]));
    let id = lot_of(&g);
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("10"));
    assert_eq!(lot(&k, &id).stock, StockType::Unrestricted);
    assert!(ok(&mut k, &post(nov(3), &id, Bucket::Unrestricted, "9")).lines.is_empty());
    let x = ok(&mut k, &post(nov(3), &id, Bucket::Scrap, "1"));
    same(&x, vec![row(L::Offsetting, "516300", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("9"), dec("10800")));
}

#[test]
fn quality_070_071_072_certificates_and_vendor_gates() {
    // QUA-070 certificate blocks the decision.
    let mut k = kq(|s| s.certificate = CertificateControl::BlocksDecision);
    ok(&mut k, &po("PO-707", nov(1), vec![ol(10, "M-100", "5", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-707", 10, "5")]));
    let id = lot_of(&g);
    assert_eq!(qerr(no(&mut k, &post(nov(3), &id, Bucket::Unrestricted, "5"))), "certificate missing: the lot cannot be accepted");
    assert_eq!(qerr(no(&mut k, &decide(nov(3), &id, "A1", Valuation::Accepted, false))), "certificate missing: the lot cannot be accepted");
    // Rejection needs no certificate.
    ok(&mut k, &post(nov(3), &id, Bucket::Blocked, "1"));
    ok(&mut k, &q(QualityRequest::Certificate(Certificate { date: nov(4), lot: Some(id.clone()), order_line: None, number: s("MTC-881") })));
    ok(&mut k, &decide(nov(4), &id, "A1", Valuation::Accepted, false));
    ok(&mut k, &post(nov(4), &id, Bucket::Unrestricted, "4"));

    // QUA-070 certificate blocks the receipt until recorded for the order line.
    let mut k = kq(|s| s.certificate = CertificateControl::BlocksReceipt);
    ok(&mut k, &po("PO-708", nov(1), vec![ol(10, "M-100", "5", "1200")]));
    assert_eq!(qerr(no(&mut k, &gr(nov(2), vec![rl("PO-708", 10, "5")]))), "certificate missing: receipt refused");
    ok(&mut k, &q(QualityRequest::Certificate(Certificate { date: nov(2), lot: None, order_line: Some(s("PO-708/10")), number: s("MTC-900") })));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-708", 10, "5")]));
    assert_eq!(lot(&k, &lot_of(&g)).quantity, dec("5"));

    // QUA-071 vendor not released for the material; QUA-072 vendor blocked for receipts.
    let mut k = kq(|_| {});
    k.config.quality.released_vendors.insert(s("M-100"), [s("V-9")].into_iter().collect());
    assert_eq!(qerr(no(&mut k, &po("PO-709", nov(1), vec![ol(10, "M-100", "5", "1200")]))), "vendor not released for this material");
    k.config.quality.released_vendors.clear();
    ok(&mut k, &po("PO-709", nov(1), vec![ol(10, "M-100", "5", "1200")]));
    k.config.quality.vendor_blocks.insert(s("V-1"), VendorBlock { orders: true, receipts: true });
    assert_eq!(qerr(no(&mut k, &gr(nov(2), vec![rl("PO-709", 10, "5")]))), "vendor blocked for quality reasons: no receipts");
    assert_eq!(qerr(no(&mut k, &po("PO-710", nov(2), vec![ol(10, "M-100", "5", "1200")]))), "vendor blocked for quality reasons: no new orders");
}

#[test]
fn quality_004_007_010_031_other_origins_and_automatic_decision() {
    let mut k = kq(|_| {});
    // QUA-010: 6 accepted at the vendor go straight to unrestricted stock, without a lot.
    ok(&mut k, &po("PO-711", nov(1), vec![ol(10, "M-100", "8", "1200")]));
    ok(&mut k, &q(QualityRequest::Source(SourceInspection { date: nov(1), order_line: s("PO-711/10"), quantity: dec("6") })));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-711", 10, "6")]));
    assert!(g.quality.as_ref().is_some_and(|r| r.events.iter().all(|e| matches!(e, QualityEvent::Source { .. }))));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("6"));
    assert!(k.state.quality.source.is_empty());
    // The rest is inspected normally.
    let g2 = ok(&mut k, &gr(nov(2), vec![rl("PO-711", 10, "2")]));
    assert_eq!(lot(&k, &lot_of(&g2)).stock, StockType::Quality);
    // QUA-004: an initial entry of an inspection-relevant material goes to quality stock with a lot.
    let ie = ok(&mut k, &sm_req(StockMovement { value: Some(dec("6000")), ..sm("GR_INITIAL", nov(3), "M-100", "5") }));
    same(&ie, vec![row(L::Stock, "441400", "6000"), row(L::Offsetting, "278010", "-6000")]);
    let ie_lot = lot(&k, &lot_of(&ie));
    assert_eq!((ie_lot.origin, ie_lot.stock, ie_lot.quantity), (LotOrigin::OtherReceipt, StockType::Quality, dec("5")));
    // QUA-007: recurring inspection of 4 unrestricted plates (the material has a recurring set-up).
    let rs = k.config.quality.setup_for("M-100", "P1", LotOrigin::PurchaseReceipt).cloned().expect("set-up");
    k.config.quality.setup.push(InspectionSetup { origin: LotOrigin::Recurring, ..rs });
    let rc = ok(
        &mut k,
        &q(QualityRequest::Recurring(RecurringLot {
            date: nov(4),
            material: s("M-100"),
            plant: s("P1"),
            storage_location: None,
            quantity: dec("4"),
        })),
    );
    assert!(rc.lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("11"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("2"));
    // QUA-031: automatic decision for lots open 10 days or more.
    assert_eq!(
        no(&mut k, &q(QualityRequest::AutoDecision(AutoDecision { date: nov(5), min_days: 10, code: s("AUTO") }))),
        Rejection::NothingToChange
    );
    let au = ok(&mut k, &q(QualityRequest::AutoDecision(AutoDecision { date: nov(14), min_days: 10, code: s("AUTO") })));
    assert!(au.lines.is_empty());
    // Lots of 2, 3 and 4 Nov are at least 10 days old on 14 Nov: all accepted.
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("13"));
    assert!(k.state.quality.lots.values().filter(|l| !l.cancelled).all(|l| l.complete() && l.decisions.len() == 1));
}

#[test]
fn quality_042_quality_block_follows_the_lots_of_the_invoiced_line() {
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-712", nov(1), vec![ol(10, "M-100", "5", "1200"), ol(20, "M-100", "5", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-712", 10, "5")]));
    let g2 = ok(&mut k, &gr(nov(2), vec![rl("PO-712", 20, "5")]));
    ok(&mut k, &post(nov(3), &lot_of(&g2), Bucket::Unrestricted, "5"));
    // Line 20 is accepted; the open lot of line 10 must not block its invoice.
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("5"));
    let i20 = ok(&mut k, &iv(nov(4), vec![il("PO-712", 20, "5", "6000")]));
    assert!(blocks(&i20).is_empty());
    let i10 = ok(&mut k, &iv(nov(4), vec![il("PO-712", 10, "5", "6000")]));
    assert_eq!(blocks(&i10), vec![BlockReason::Quality]);
    assert!(release_q(&mut k, nov(4)).is_empty());
}

fn recurring(date: Date, qty: &str) -> Request {
    q(QualityRequest::Recurring(RecurringLot { date, material: s("M-100"), plant: s("P1"), storage_location: None, quantity: dec(qty) }))
}

/// Issue 128: order line PO-720/10 for 10 plates at 1,200 with blocked stock as its stock type.
/// A receipt without a stock type takes the line's: Dr stock 12,000 / Cr GR/IR 12,000 into
/// blocked stock with a lot of that stock type, not into quality stock. Line 20 (unrestricted by
/// default) still goes to quality stock.
#[test]
fn issue_128_receipt_keeps_the_order_lines_stock_type() {
    let mut k = kq(|_| {});
    let blocked = with_line(ol(10, "M-100", "10", "1200"), |l| l.stock_type = StockType::Blocked);
    ok(&mut k, &po("PO-720", nov(1), vec![blocked, ol(20, "M-100", "5", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-720", 10, "10")]));
    same(&g, vec![row(L::Stock, "441400", "12000"), row(L::GrIr, "270200", "-12000")]);
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("10"));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    let l = lot(&k, &lot_of(&g));
    assert_eq!((l.stock, l.quantity), (StockType::Blocked, dec("10")));
    // 5 at 1,200 = 6,000 into quality stock, as before.
    let g2 = ok(&mut k, &gr(nov(2), vec![rl("PO-720", 20, "5")]));
    same(&g2, vec![row(L::Stock, "441400", "6000"), row(L::GrIr, "270200", "-6000")]);
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("5"));
    assert_eq!(lot(&k, &lot_of(&g2)).stock, StockType::Quality);
}

/// Issue 129: a skip lot (4 plates at 1,200 = 4,800, unrestricted at once) and a receipt covered
/// by source inspection have no inspection left: the receipt is reversed (the skip lot is
/// cancelled) or cancelled like any other: Dr GR/IR 4,800 / Cr stock 4,800.
#[test]
fn issue_129_skip_lot_and_source_inspection_receipts_are_corrected() {
    let mut k = kq(|s| s.skip = true);
    ok(&mut k, &po("PO-721", nov(1), vec![ol(10, "M-100", "12", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-721", 10, "4")]));
    let id = lot_of(&g);
    assert!(lot(&k, &id).complete());
    let r = ok(&mut k, &rev(&g.number, nov(3)));
    same(&r, vec![row(L::Stock, "441400", "-4800"), row(L::GrIr, "270200", "4800")]);
    assert!(lot(&k, &id).cancelled);
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("0"));
    // Cancellation of a skip-lot receipt.
    let g2 = ok(&mut k, &gr(nov(3), vec![rl("PO-721", 10, "4")]));
    let cancel = |doc: &Document, qty: &str| {
        gr(
            nov(4),
            vec![rl_with(rl("PO-721", 10, qty), |l| {
                l.action = ReceiptAction::Cancel;
                l.receipt = Some(ItemRef { document: doc.number.clone(), line: 1 });
            })],
        )
    };
    let c = ok(&mut k, &cancel(&g2, "4"));
    same(&c, vec![row(L::Stock, "441400", "-4800"), row(L::GrIr, "270200", "4800")]);
    assert_eq!(of_type(&k, "M-100", StockType::Unrestricted), dec("0"));
    // A skip lot whose decision was changed afterwards is no longer the receipt's alone.
    let g3 = ok(&mut k, &gr(nov(4), vec![rl("PO-721", 10, "4")]));
    ok(&mut k, &decide(nov(5), &lot_of(&g3), "R1", Valuation::Rejected, true));
    assert_eq!(qerr(no(&mut k, &rev(&g3.number, nov(5)))), "the inspection lot has postings or a decision: reverse those first");

    // Source inspection: 4 accepted at the vendor, received without a lot, then cancelled.
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-722", nov(1), vec![ol(10, "M-100", "8", "1200")]));
    ok(&mut k, &q(QualityRequest::Source(SourceInspection { date: nov(1), order_line: s("PO-722/10"), quantity: dec("4") })));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-722", 10, "4")]));
    let cancel = |doc: &Document| {
        gr(
            nov(3),
            vec![rl_with(rl("PO-722", 10, "4"), |l| {
                l.action = ReceiptAction::Cancel;
                l.receipt = Some(ItemRef { document: doc.number.clone(), line: 1 });
            })],
        )
    };
    let c = ok(&mut k, &cancel(&g));
    same(&c, vec![row(L::Stock, "441400", "-4800"), row(L::GrIr, "270200", "4800")]);
    // A receipt in quality stock is still corrected through its lot (or by reversal).
    let g2 = ok(&mut k, &gr(nov(3), vec![rl("PO-722", 10, "4")]));
    assert_eq!(lot(&k, &lot_of(&g2)).stock, StockType::Quality);
    assert!(matches!(no(&mut k, &cancel(&g2)), Rejection::Quality { .. }));
}

/// Issue 214: a recurring inspection needs a recurring set-up of the material. Without the
/// separate setting, the movement is the reverse of the acceptance movement of the bucket
/// "unrestricted" (321 quality -> unrestricted, so 322 unrestricted -> quality); quantity only.
#[test]
fn issue_214_recurring_inspection_set_up_and_derived_movement() {
    let mut k = kq(|_| {});
    ok(&mut k, &po("PO-723", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-723", 10, "10")]));
    ok(&mut k, &post(nov(3), &lot_of(&g), Bucket::Unrestricted, "10"));
    // Inspected on purchase receipts only: no recurring lot.
    assert_eq!(qerr(no(&mut k, &recurring(nov(4), "4"))), "material has no recurring-inspection set-up in this plant");
    let rs = k.config.quality.setup_for("M-100", "P1", LotOrigin::PurchaseReceipt).cloned().expect("set-up");
    k.config.quality.setup.push(InspectionSetup { origin: LotOrigin::Recurring, ..rs });
    k.config.quality.recurring_movement = None;
    // Two transfer postings from unrestricted to quality: the reverse is not unique.
    k.config.logistics.transfer_postings.insert(
        s("399"),
        TransferPosting { description: s("Unrestricted to quality (other)"), from: Some(StockType::Unrestricted), to: Some(StockType::Quality) },
    );
    assert_eq!(qerr(no(&mut k, &recurring(nov(4), "4"))), "no recurring-inspection movement configured");
    k.config.logistics.transfer_postings.remove("399");
    let rc = ok(&mut k, &recurring(nov(4), "4"));
    assert!(rc.lines.is_empty());
    assert_eq!((of_type(&k, "M-100", StockType::Quality), of_type(&k, "M-100", StockType::Unrestricted)), (dec("4"), dec("6")));
    let l = lot(&k, &lot_of(&rc));
    assert_eq!((l.origin, l.stock, l.quantity), (LotOrigin::Recurring, StockType::Quality, dec("4")));
    // The explicit setting still decides when it is set.
    k.config.quality.recurring_movement = Some(s("TR_FREE_QI"));
    ok(&mut k, &recurring(nov(5), "2"));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("6"));
}
