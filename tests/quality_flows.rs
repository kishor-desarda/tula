//! quality, gaps: transfer lots (QUA-005), the bucket "another material" (QUA-025), the cost of
//! quality report (QUA-063), and the gate that keeps special-stock movements, two-step and
//! material transfers and physical-inventory differences out of the quality stock of an
//! inspection-relevant material. The sample company of the materials tests: M-100 steel plate (moving
//! price) at 1,200 per plate, stock 441400, M-300 on 840300, scrapping 516300, sampling 517200,
//! inventory differences 233000. The audit (quality stock = open lots) runs after every step.

mod materials_b_common;
mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::phys_inventory::*;
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{SpecialAction as A, SpecialKind as K};
use ledger_kernel::stock_transfer::*;
use ledger_kernel::*;
use materials_b_common::*;
use materials_common::*;
use LineRole as L;

fn kq(origins: &[(&str, LotOrigin)]) -> Kernel {
    let mut c = cfg_b();
    for (p, o) in origins {
        c.quality.setup.push(InspectionSetup {
            material: s("M-100"),
            plant: s(p),
            origin: *o,
            post_to_quality: true,
            skip: false,
            certificate: CertificateControl::None,
            cost_center: Some(s("CC-100")),
        });
    }
    for (b, mt) in
        [(Bucket::Unrestricted, "TR_QI_FREE"), (Bucket::Scrap, "GI_SCRAP"), (Bucket::Sample, "GI_SAMPLE"), (Bucket::OtherMaterial, "TR_MATERIAL")]
    {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from: StockType::Quality, movement: s(mt) });
    }
    c.quality.recovery_account = Some(s("601000"));
    let mut a = Account::new("Recoveries from suppliers", AccountKind::Gl, false);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("601000"), a);
    let mut a = Account::new("Inventory differences", AccountKind::Gl, true);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("233000"), a);
    for (mt, desc, kind) in
        [("PI_GAIN", "Physical inventory gain", MovementKind::Receipt), ("PI_LOSS", "Physical inventory loss", MovementKind::Issue)]
    {
        c.movement_types.insert(
            s(mt),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("INV")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("233000"),
        credit_account: None,
        modifier: Some(s("INV")),
    });
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn lot_of(doc: &Document) -> ItemRef {
    ItemRef { document: doc.number.clone(), line: 1 }
}

fn post_to(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str, to_material: Option<&str>) -> Request {
    q(QualityRequest::Post(LotPosting {
        date,
        lot: lot.clone(),
        bucket,
        quantity: dec(qty),
        cost_center: None,
        reason: Some(s("rejected")),
        to_storage_location: None,
        to_material: to_material.map(s),
        order: None,
    }))
}

fn post(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str) -> Request {
    post_to(date, lot, bucket, qty, None)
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

fn in_plant(k: &Kernel, mat: &str, plant: &str, t: StockType) -> rust_decimal::Decimal {
    k.state.logistics.of_type(&k.state, mat, plant, t)
}

fn two_step(step: TransferStep, date: Date, qty: &str, f: impl FnOnce(&mut TwoStepTransfer)) -> Request {
    let mut t = TwoStepTransfer {
        step,
        date,
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec(qty),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        to_plant: Some(s("P2")),
        to_storage_location: None,
        to_stock_type: StockType::Unrestricted,
    };
    f(&mut t);
    Request::Logistics(LogisticsRequest::TwoStep(Box::new(t)))
}

fn transport_line(item: u32, qty: &str) -> OrderLine {
    with_line(ol(item, "M-100", qty, "0"), |l| {
        l.category = ItemCategory::StockTransport;
        l.plant = s("P2");
        l.supplying_plant = Some(s("P1"));
    })
}

fn transport_issue(date: Date, item: u32, qty: &str, one_step: bool) -> Request {
    Request::Logistics(LogisticsRequest::TransportIssue(Box::new(TransportIssue {
        date,
        po: s("PO-900"),
        item,
        quantity: dec(qty),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        one_step,
    })))
}

/// QUA-005: M-100 is inspected on receipt in P2 after a transfer (origin transfer), not in P1.
/// 30 plates at 36,000 in P1. Two-step transfer of 10: removal moves the value (12,000); the
/// placement puts the plates into P2's quality stock with a transfer lot; 8 accepted, 2
/// scrapped (Dr scrapping 2,400 / Cr stock 2,400). Stock transport order P1 -> P2: 5 issued
/// in two steps (the receipt opens the lot), 3 in one step (the issue opens it).
#[test]
fn quality_005_transfer_receipt_into_quality_stock_with_a_lot() {
    let mut k = kq(&[("P2", LotOrigin::Transfer)]);
    initial(&mut k, nov(1), "M-100", "30", "36000");
    let r = ok(&mut k, &two_step(TransferStep::Removal, nov(2), "10", |_| {}));
    same(&r, vec![row(L::Stock, "441400", "-12000"), row(L::Stock, "441400", "12000")]);
    let p = ok(&mut k, &two_step(TransferStep::Placement, nov(3), "10", |_| {}));
    assert!(p.lines.is_empty());
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Quality), dec("10"));
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Unrestricted), dec("0"));
    let id = lot_of(&p);
    let l = lot(&k, &id);
    assert_eq!((l.origin, l.plant.as_str(), l.stock, l.quantity), (LotOrigin::Transfer, "P2", StockType::Quality, dec("10")));
    assert!(ok(&mut k, &post(nov(4), &id, Bucket::Unrestricted, "8")).lines.is_empty());
    let x = ok(&mut k, &post(nov(4), &id, Bucket::Scrap, "2"));
    same(&x, vec![row(L::Offsetting, "516300", "2400"), row(L::Stock, "441400", "-2400")]);
    assert!(lot(&k, &id).complete());
    assert_eq!(stock(&k, "M-100", "P2"), (dec("8"), dec("9600")));
    // Stock transport order: two steps, the receipt opens the lot.
    ok(&mut k, &po("PO-900", nov(5), vec![transport_line(10, "5"), transport_line(20, "3")]));
    let i = ok(&mut k, &transport_issue(nov(5), 10, "5", false));
    same(&i, vec![row(L::Stock, "441400", "-6000"), row(L::Stock, "441400", "6000")]);
    let g = ok(&mut k, &gr(nov(6), vec![rl("PO-900", 10, "5")]));
    assert!(g.lines.is_empty());
    let gl = lot(&k, &lot_of(&g));
    assert_eq!((gl.origin, gl.stock, gl.quantity, gl.order_line.clone()), (LotOrigin::Transfer, StockType::Quality, dec("5"), None));
    // One step: the issue receives at once, into quality stock with a lot.
    let one = ok(&mut k, &transport_issue(nov(6), 20, "3", true));
    same(&one, vec![row(L::Stock, "441400", "-3600"), row(L::Stock, "441400", "3600")]);
    assert_eq!(lot(&k, &lot_of(&one)).quantity, dec("3"));
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Quality), dec("8"));
    ok(&mut k, &post(nov(7), &lot_of(&g), Bucket::Unrestricted, "5"));
    ok(&mut k, &post(nov(7), &lot_of(&one), Bucket::Unrestricted, "3"));
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Unrestricted), dec("16"));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("16"), dec("19200")));
}

/// QUA-005, existing behaviour kept: M-100 inspected in P2 only for purchase receipts (no
/// transfer set-up). The receipt of 5 against the stock transport line (issued in two steps,
/// Stock P1 Cr 6,000 / Stock P2 Dr 6,000) still goes to quality stock with a lot of origin
/// purchase receipt linked to the line, as before transfer lots existed; a one-step issue of 3
/// (Stock P1 Cr 3,600 / Stock P2 Dr 3,600) still arrives unrestricted.
#[test]
fn quality_005_transport_receipt_with_a_purchase_receipt_set_up_only() {
    let mut k = kq(&[("P2", LotOrigin::PurchaseReceipt)]);
    initial(&mut k, nov(1), "M-100", "30", "36000");
    ok(&mut k, &po("PO-900", nov(5), vec![transport_line(10, "5"), transport_line(20, "3")]));
    let i = ok(&mut k, &transport_issue(nov(5), 10, "5", false));
    same(&i, vec![row(L::Stock, "441400", "-6000"), row(L::Stock, "441400", "6000")]);
    let g = ok(&mut k, &gr(nov(6), vec![rl("PO-900", 10, "5")]));
    assert!(g.lines.is_empty());
    let gl = lot(&k, &lot_of(&g));
    assert_eq!(
        (gl.origin, gl.stock, gl.quantity, gl.order_line.as_deref()),
        (LotOrigin::PurchaseReceipt, StockType::Quality, dec("5"), Some("PO-900/10"))
    );
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Quality), dec("5"));
    let one = ok(&mut k, &transport_issue(nov(6), 20, "3", true));
    same(&one, vec![row(L::Stock, "441400", "-3600"), row(L::Stock, "441400", "3600")]);
    assert!(one.quality.is_none());
    assert_eq!(in_plant(&k, "M-100", "P2", StockType::Unrestricted), dec("3"));
    ok(&mut k, &post(nov(7), &lot_of(&g), Bucket::Unrestricted, "5"));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("8"), dec("9600")));
}

/// QUA-025 and QUA-063: lot of 10 plates (12,000). 3 downgraded to M-300 (Stock M-100 Cr 3,600 /
/// Stock M-300 Dr 3,600, into M-300's unrestricted stock), 1 sample (1,200 appraisal), 2 scrapped
/// (2,400 internal failure), 4 accepted; recovery claim on V-1 of 4,500. Cost of quality for
/// November: appraisal 1,200, internal failure 2,400, recovery -4,500.
#[test]
fn quality_025_063_another_material_and_cost_of_quality() {
    let mut k = kq(&[("P1", LotOrigin::PurchaseReceipt)]);
    ok(&mut k, &po("PO-720", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-720", 10, "10")]));
    let id = lot_of(&g);
    assert_eq!(no(&mut k, &post(nov(3), &id, Bucket::OtherMaterial, "3")), Rejection::HeaderFieldRequired { field: "receiving material" });
    let saved = k.config.quality.decision_movements.clone();
    k.config.quality.decision_movements.retain(|m| m.bucket != Bucket::OtherMaterial);
    assert_eq!(qerr(no(&mut k, &post_to(nov(3), &id, Bucket::OtherMaterial, "3", Some("M-300")))), "no movement configured for this bucket");
    k.config.quality.decision_movements = saved;
    let dn = ok(&mut k, &post_to(nov(3), &id, Bucket::OtherMaterial, "3", Some("M-300")));
    same(&dn, vec![row(L::Stock, "441400", "-3600"), row(L::Stock, "840300", "3600")]);
    assert_eq!(stock(&k, "M-300", "P1"), (dec("3"), dec("3600")));
    assert_eq!(of_type(&k, "M-300", StockType::Unrestricted), dec("3"));
    assert_eq!(of_type(&k, "M-300", StockType::Quality), dec("0"));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("7"));
    assert_eq!(lot(&k, &id).posted(Bucket::OtherMaterial), dec("3"));
    let smp = ok(&mut k, &post(nov(3), &id, Bucket::Sample, "1"));
    same(&smp, vec![row(L::Offsetting, "517200", "1200"), row(L::Stock, "441400", "-1200")]);
    ok(&mut k, &post(nov(3), &id, Bucket::Scrap, "2"));
    ok(&mut k, &post(nov(4), &id, Bucket::Unrestricted, "4"));
    assert!(lot(&k, &id).complete());
    assert_eq!(stock(&k, "M-100", "P1"), (dec("4"), dec("4800")));
    ok(
        &mut k,
        &q(QualityRequest::Notification(Notification {
            id: s("QN-1"),
            date: nov(5),
            kind: NotificationKind::Vendor,
            vendor: Some(s("V-1")),
            lot: Some(id.clone()),
            defect_quantity: dec("2"),
            text: s("laminations"),
            order: None,
        })),
    );
    ok(
        &mut k,
        &q(QualityRequest::Recovery(Recovery { date: nov(6), notification: s("QN-1"), amount: dec("4500"), cost_center: s("CC-100"), text: None })),
    );
    let rep = cost_report(&k.state, nov(1), nov(30));
    let v = |c: CostCategory, a: &str| QualityCost { category: c, material: Some(s("M-100")), vendor: Some(s("V-1")), amount: dec(a) };
    assert_eq!(rep, vec![v(CostCategory::Appraisal, "1200"), v(CostCategory::InternalFailure, "2400"), v(CostCategory::Recovery, "-4500")]);
    // Period filter: the receipt day has no quality cost.
    assert!(cost_report(&k.state, nov(1), nov(2)).is_empty());
}

/// Gate on the newer stock flows: with 10 plates in quality stock under a lot, a two-step
/// removal, a material transfer, a provision to the subcontractor and a physical-inventory
/// difference of the quality stock are refused, as is a consignment receipt of the
/// inspection-relevant material; a count difference of its unrestricted stock (1 plate lost:
/// Dr inventory differences 1,200 / Cr stock 1,200) and every flow of M-200 (no inspection
/// set-up) post as before. These gates are the previous behaviour, now the options
/// `quality.lots_follow_stock = false` and `quality.special_stock_lots = false` (the defaults
/// follow the reference since the owner rule of 2026-12-14, tested in `quality_special`).
#[test]
fn qm_gate_newer_stock_flows_of_inspection_relevant_materials() {
    let mut k = kq(&[("P1", LotOrigin::PurchaseReceipt), ("P1", LotOrigin::OtherReceipt)]);
    k.config.quality.lots_follow_stock = Some(false);
    k.config.quality.special_stock_lots = Some(false);
    ok(&mut k, &po("PO-730", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-730", 10, "10")]));
    let id = lot_of(&g);
    let through_lot = "quality stock of an inspection-relevant material moves only through its inspection lot";
    let from_quality = |t: &mut TwoStepTransfer| {
        t.stock_type = StockType::Quality;
        t.to_plant = None;
        t.to_storage_location = Some(s("L2"));
    };
    assert_eq!(qerr(no(&mut k, &two_step(TransferStep::Removal, nov(3), "2", from_quality))), through_lot);
    let mt = Request::Logistics(LogisticsRequest::MaterialTransfer(Box::new(MaterialTransfer {
        date: nov(3),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec("2"),
        to_material: Some(s("M-300")),
        to_plant: None,
        storage_location: None,
        stock_type: StockType::Quality,
    })));
    assert_eq!(qerr(no(&mut k, &mt)), through_lot);
    let provide = sp_with(A::ToSpecial, K::AtVendor, "V-1", nov(3), "M-100", "2", |m| m.stock_type = StockType::Quality);
    assert!(matches!(no(&mut k, &provide), Rejection::Quality { .. }));
    assert_eq!(
        qerr(no(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(3), "M-100", "5")))),
        "an inspection-relevant material is received through its order or an other receipt, which opens the inspection lot"
    );
    // Physical inventory of the quality stock: counted, but the difference is not posted.
    let create = |items: Vec<StockKey>| {
        Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount { date: nov(4), items, freeze: true, posting_block: false })))
    };
    let enter = |doc: &Document, qty: &str| {
        Request::Logistics(LogisticsRequest::CountEnter(Box::new(EnterCount {
            document: doc.number.clone(),
            date: nov(4),
            counts: vec![(1, dec(qty))],
            recount: vec![],
            skip: vec![],
        })))
    };
    let post_count = |doc: &Document| {
        Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: doc.number.clone(), date: None, user_group: None }))
    };
    let c1 = ok(&mut k, &create(vec![StockKey::new("M-100", "P1", "", StockType::Quality)]));
    ok(&mut k, &enter(&c1, "9"));
    assert_eq!(qerr(no(&mut k, &post_count(&c1))), through_lot);
    assert_eq!((lot(&k, &id).open(), of_type(&k, "M-100", StockType::Quality)), (dec("10"), dec("10")));
    // Unrestricted stock of the same material is counted and posted as before.
    ok(&mut k, &post(nov(5), &id, Bucket::Unrestricted, "4"));
    let c2 = ok(&mut k, &create(vec![StockKey::new("M-100", "P1", "", StockType::Unrestricted)]));
    ok(&mut k, &enter(&c2, "3"));
    let d = ok(&mut k, &post_count(&c2));
    same(&d, vec![row(L::Offsetting, "233000", "1200"), row(L::Stock, "441400", "-1200")]);
    // M-200 has no inspection set-up: consignment receipt and provision work as before.
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(5), "M-200", "5")));
    assert_eq!(special(&k, "M-200", K::Consignment, "V-1"), dec("5"));
}
