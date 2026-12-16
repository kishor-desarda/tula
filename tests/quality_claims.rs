//! quality, package 2: vendor complaints and recovery (the quality spec QUA-043, QUA-050,
//! QUA-051, QUA-052). Sample company of the materials tests; recovery account 601000.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_invoice::InvoiceKind;
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn kq() -> Kernel {
    let mut c = cfg();
    c.quality.setup.push(InspectionSetup {
        material: s("M-100"),
        plant: s("P1"),
        origin: LotOrigin::PurchaseReceipt,
        post_to_quality: true,
        skip: false,
        certificate: CertificateControl::None,
        cost_center: Some(s("CC-100")),
    });
    c.quality.decision_movements.push(DecisionMovement {
        bucket: Bucket::Unrestricted,
        origin: None,
        from: StockType::Quality,
        movement: s("TR_QI_FREE"),
    });
    c.quality.recovery_account = Some(s("601000"));
    let mut a = Account::new("Recoveries from suppliers", AccountKind::Gl, false);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("601000"), a);
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn post(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str) -> Request {
    q(QualityRequest::Post(LotPosting {
        date,
        lot: lot.clone(),
        bucket,
        quantity: dec(qty),
        cost_center: None,
        reason: Some(s("defect")),
        to_storage_location: None,
        to_material: None,
        order: None,
    }))
}

fn notif(id: &str, lot: Option<ItemRef>, kind: NotificationKind, vendor: Option<&str>) -> Request {
    q(QualityRequest::Notification(Notification {
        id: s(id),
        date: nov(5),
        kind,
        vendor: vendor.map(s),
        lot,
        defect_quantity: dec("2"),
        text: s("laminations in 2 plates"),
        order: None,
    }))
}

#[test]
fn quality_043_050_051_052_rejection_after_invoice_debit_note_and_recovery() {
    let mut k = kq();
    ok(&mut k, &po("PO-720", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-720", 10, "10")]));
    let id = ItemRef { document: g.number.clone(), line: 1 };
    // The vendor bills all 10 at once; blocked for quality.
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-720", 10, "10", "12000")]));
    same(&i, vec![row(L::GrIr, "270200", "12000"), row(L::Vendor, "220900", "-12000")]);
    assert_eq!(blocks(&i), vec![BlockReason::Quality]);
    // QUA-050: complaint against the vendor for 2 plates of the lot.
    let n = ok(&mut k, &notif("QN-1", Some(id.clone()), NotificationKind::Vendor, Some("V-1")));
    assert!(n.lines.is_empty());
    assert_eq!(k.state.quality.notifications.get("QN-1").map(|x| x.defect_quantity), Some(dec("2")));
    // QUA-043: 8 accepted, 2 returned at the invoiced value.
    ok(&mut k, &post(nov(5), &id, Bucket::Unrestricted, "8"));
    let r = ok(&mut k, &post(nov(5), &id, Bucket::Return, "2"));
    same(&r, vec![row(L::GrIr, "270200", "2400"), row(L::Stock, "441400", "-2400")]);
    // Returned after invoicing: GR/IR is a debit of 2 plates until the vendor credits them.
    assert_eq!(open(&k, "PO-720/10"), (dec("-2"), dec("-2400")));
    // QUA-052: the vendor's credit memo for the 2 rejected plates clears it.
    let cm = ok(&mut k, &iv_with(nov(6), vec![il("PO-720", 10, "2", "2400")], |x| x.kind = InvoiceKind::CreditMemo));
    same(&cm, vec![row(L::GrIr, "270200", "-2400"), row(L::Vendor, "220900", "2400")]);
    assert_eq!(open(&k, "PO-720/10"), (dec("0"), dec("0")));
    assert_eq!(bal(&k, "270200"), dec("0"));
    // QUA-051: handling 3,000 and freight 1,500 claimed from the vendor, credited to CC-100.
    let rc = ok(
        &mut k,
        &q(QualityRequest::Recovery(Recovery { date: nov(7), notification: s("QN-1"), amount: dec("4500"), cost_center: s("CC-100"), text: None })),
    );
    assert_eq!(rows(&rc), vec![row(L::Vendor, "220900", "4500"), row(L::Entered, "601000", "-4500")]);
    assert!(rc.lines.iter().any(|l| l.account == "601000" && l.cost_center.as_deref() == Some("CC-100")));
    assert_eq!(rc.lines.first().and_then(|l| l.partner.clone()), Some(s("V-1")));
    assert_eq!(k.state.quality.notifications.get("QN-1").map(|x| x.recovered), Some(dec("4500")));
    // The claim is an open debit on the vendor: 12,000 - 2,400 - 4,500 = 5,100 owed.
    assert_eq!(bal(&k, "220900"), dec("-5100"));
    // Reversal of the claim restores the notification.
    let rv = ok(&mut k, &Request::Reversal(Reversal { document: rc.number.clone(), date: nov(7), reason: s("01") }));
    same(&rv, vec![row(L::Vendor, "220900", "-4500"), row(L::Entered, "601000", "4500")]);
    assert_eq!(k.state.quality.notifications.get("QN-1").map(|x| x.recovered), Some(dec("0")));
}

#[test]
fn quality_051_054_recovery_needs_a_vendor_notification() {
    let mut k = kq();
    // Internal problem notification: no vendor, no recovery.
    ok(&mut k, &notif("QN-2", None, NotificationKind::Internal, None));
    let r = q(QualityRequest::Recovery(Recovery { date: nov(7), notification: s("QN-2"), amount: dec("100"), cost_center: s("CC-100"), text: None }));
    assert!(matches!(no(&mut k, &r), Rejection::Quality { reason: "recovery needs a vendor notification", .. }));
    // A vendor notification needs a vendor; ids are unique.
    assert!(matches!(no(&mut k, &notif("QN-3", None, NotificationKind::Vendor, None)), Rejection::HeaderFieldRequired { .. }));
    assert!(matches!(no(&mut k, &notif("QN-2", None, NotificationKind::Internal, None)), Rejection::Quality { .. }));
    // Unknown notification.
    let u = q(QualityRequest::Recovery(Recovery { date: nov(7), notification: s("QN-9"), amount: dec("100"), cost_center: s("CC-100"), text: None }));
    assert!(matches!(no(&mut k, &u), Rejection::Quality { .. }));
}
