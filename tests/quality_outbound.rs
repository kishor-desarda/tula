//! quality, outbound inspection with a lot opened automatically for each delivery (QUA-012,
//! owner question 7). The sample company of the sales tests: FG-1 headbox (moving price) on
//! finished goods 840900, cost of sales 664900; 5 units at 350,000 = 70,000 each. The audit
//! runs after every step.

mod sales_common;
use ledger_kernel::logistics::StockType;
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use sales_common::*;

fn kq() -> Kernel {
    let mut c = cfg();
    c.quality.setup.push(InspectionSetup {
        material: s("FG-1"),
        plant: s(PLANT),
        origin: LotOrigin::Delivery,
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
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn outbound(order: &Document, no: &str, date: Date, items: &[(u32, &str)]) -> Request {
    q(QualityRequest::OutboundDelivery(OutboundDelivery {
        date,
        delivery: s(no),
        order: order.number.clone(),
        plant: Some(s(PLANT)),
        items: items.iter().map(|(i, qty)| OutboundItem { item: *i, quantity: dec(qty), storage_location: None }).collect(),
    }))
}

fn qerr(r: Rejection) -> &'static str {
    match r {
        Rejection::Quality { reason, .. } => reason,
        other => panic!("expected a quality rejection, got {other:?}"),
    }
}

fn lot(k: &Kernel, id: &ItemRef) -> Lot {
    k.state.quality.lots.get(id).cloned().expect("lot")
}

/// QUA-012: order of 3 headboxes FG-1 (inspected before delivery) and 1 refiner plate FG-2 (not
/// inspected). Outbound delivery 80001 for 2 FG-1 and 1 FG-2: one lot of 2 for the FG-1 item is
/// opened by itself, none for FG-2, no posting. The goods issue waits for the acceptance; then
/// 2 are issued (Dr cost of sales 140,000 / Cr finished goods 140,000) and use the lot up. A
/// delivery without an inspected item is refused; a delivery not shipped is reversed with its
/// lot; with a skip set-up the lot is accepted at once and the last headbox is issued (Dr cost
/// of sales 70,000 / Cr finished goods 70,000).
#[test]
fn quality_012_outbound_delivery_opens_its_lots_automatically() {
    let mut k = kq();
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "STD"), item(20, "FG-2", "1", "STD")]));
    let od = ok(&mut k, &outbound(&o, "80001", d(2026, 6, 2), &[(10, "2"), (20, "1")]));
    assert!(od.lines.is_empty());
    let id = ItemRef { document: od.number.clone(), line: 1 };
    let l = lot(&k, &id);
    assert_eq!(
        (l.origin, l.stock, l.quantity, l.sales_item.clone()),
        (LotOrigin::Delivery, StockType::Unrestricted, dec("2"), Some(format!("{}/10", o.number)))
    );
    assert!(!k.state.quality.lots.contains_key(&ItemRef { document: od.number.clone(), line: 2 }));
    let need = "the delivery needs an accepted inspection lot for its quantity";
    assert_eq!(qerr(refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(10, "2")]))), need);
    ok(
        &mut k,
        &q(QualityRequest::Decide(Decision { date: d(2026, 6, 3), lot: id.clone(), code: s("A1"), valuation: Valuation::Accepted, change: false })),
    );
    let dl = deliver(&mut k, &o, d(2026, 6, 3), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "140000"), ("840900", "-140000")]));
    assert!(lot(&k, &id).complete());
    // Only FG-2: nothing to inspect.
    assert_eq!(qerr(refused(&mut k, &outbound(&o, "80002", d(2026, 6, 4), &[(20, "1")]))), "no item of the delivery is inspected before delivery");
    // A delivery not shipped is reversed with its lot.
    let od3 = ok(&mut k, &outbound(&o, "80003", d(2026, 6, 4), &[(10, "1")]));
    ok(&mut k, &sample::reverse(d(2026, 6, 4), &od3.number));
    assert!(lot(&k, &ItemRef { document: od3.number.clone(), line: 1 }).cancelled);
    assert_eq!(qerr(refused(&mut k, &delivery_req(&o, d(2026, 6, 5), &[(10, "1")]))), need);
    // Skip set-up: the lot is accepted with the delivery.
    k.config.quality.setup[0].skip = true;
    let od4 = ok(&mut k, &outbound(&o, "80004", d(2026, 6, 5), &[(10, "1")]));
    let id4 = ItemRef { document: od4.number.clone(), line: 1 };
    assert_eq!(lot(&k, &id4).decisions.last().map(|x| (x.1.as_str(), x.2)), Some(("SKIP", Valuation::Accepted)));
    let dl4 = deliver(&mut k, &o, d(2026, 6, 5), &[(10, "1")]);
    assert_eq!(by_account(&dl4), amounts(&[("664900", "70000"), ("840900", "-70000")]));
    assert!(lot(&k, &id4).complete());
}
