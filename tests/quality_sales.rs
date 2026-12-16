//! quality, sales side: customer returns received into quality stock with a lot (QUA-006) and
//! outbound inspection that gates the delivery (QUA-012, QUA-073). The sample company of the sales
//! tests: FG-1 headbox (moving price) on finished goods 840900, cost of sales 664900,
//! scrapping 516300; 5 units at 350,000 = 70,000 each. The audit runs after every step.

mod sales_common;
use ledger_kernel::logistics::{StockType, TransferPosting};
use ledger_kernel::quality::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use sales_common::*;

fn kq(origins: &[LotOrigin]) -> Kernel {
    let mut c = cfg();
    for o in origins {
        c.quality.setup.push(InspectionSetup {
            material: s("FG-1"),
            plant: s(PLANT),
            origin: *o,
            post_to_quality: true,
            skip: false,
            certificate: CertificateControl::None,
            cost_center: Some(s("CC-100")),
        });
    }
    for (b, mt) in [(Bucket::Unrestricted, "TR_QI_FREE"), (Bucket::Scrap, "GI_SCRAP")] {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from: StockType::Quality, movement: s(mt) });
    }
    c.logistics.transfer_postings.insert(
        s("TR_QI_FREE"),
        TransferPosting { description: s("Quality inspection to unrestricted"), from: Some(StockType::Quality), to: Some(StockType::Unrestricted) },
    );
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
        reason: Some(s("damaged")),
        to_storage_location: None,
        to_material: None,
        order: None,
    }))
}

fn decide(date: Date, lot: &ItemRef, v: Valuation, change: bool) -> Request {
    q(QualityRequest::Decide(Decision { date, lot: lot.clone(), code: s(if v == Valuation::Accepted { "A1" } else { "R1" }), valuation: v, change }))
}

fn qerr(r: Rejection) -> &'static str {
    match r {
        Rejection::Quality { reason, .. } => reason,
        other => panic!("expected a quality rejection, got {other:?}"),
    }
}

fn of_type(k: &Kernel, t: StockType) -> rust_decimal::Decimal {
    k.state.logistics.of_type(&k.state, "FG-1", PLANT, t)
}

/// QUA-006: 2 headboxes delivered (cost of sales 140,000) and invoiced come back: the returns
/// delivery posts Dr stock 140,000 / Cr cost of sales 140,000 into quality stock with a lot;
/// one is restocked (quantity only), one scrapped (Dr scrapping 70,000 / Cr stock 70,000), which
/// the cost of quality report shows as external failure.
#[test]
fn quality_006_customer_return_into_quality_stock() {
    let mut k = kq(&[LotOrigin::CustomerReturn]);
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "2", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "140000"), ("840900", "-140000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let ret = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "2", "RETURN")])
        },
    );
    let rdl = deliver(&mut k, &ret, d(2026, 6, 11), &[(10, "2")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "140000"), ("664900", "-140000")]));
    assert_eq!((of_type(&k, StockType::Quality), of_type(&k, StockType::Unrestricted)), (dec("2"), dec("3")));
    let id = ItemRef { document: rdl.number.clone(), line: 1 };
    let l = k.state.quality.lots.get(&id).cloned().expect("lot");
    assert_eq!((l.origin, l.stock, l.quantity), (LotOrigin::CustomerReturn, StockType::Quality, dec("2")));
    assert_eq!(l.sales_item, Some(format!("{}/10", ret.number)));
    // Returned goods in inspection cannot be delivered again.
    let o2 = order(&mut k, so(d(2026, 6, 12), "C-1", vec![item(10, "FG-1", "4", "STD")]));
    assert!(matches!(refused(&mut k, &delivery_req(&o2, d(2026, 6, 12), &[(10, "4")])), Rejection::InsufficientStock { .. }));
    assert!(ok(&mut k, &post(d(2026, 6, 13), &id, Bucket::Unrestricted, "1")).lines.is_empty());
    let x = ok(&mut k, &post(d(2026, 6, 13), &id, Bucket::Scrap, "1"));
    assert_eq!(by_account(&x), amounts(&[("516300", "70000"), ("840900", "-70000")]));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, dec("4"));
    assert_eq!(
        cost_report(&k.state, d(2026, 6, 1), d(2026, 6, 30)),
        vec![QualityCost { category: CostCategory::ExternalFailure, material: Some(s("FG-1")), vendor: None, amount: dec("70000") }]
    );
}

/// QUA-012 / QUA-073: FG-1 is inspected before delivery. Order of 3: the delivery is refused
/// without a lot, with an open lot and with a rejected lot; after the decision is changed to
/// accepted, 2 are delivered (cost of sales 140,000) and use up 2 of the lot; the third uses the
/// rest; nothing is left for more.
#[test]
fn quality_012_073_delivery_needs_an_accepted_lot() {
    let mut k = kq(&[LotOrigin::Delivery]);
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "STD")]));
    let need = "the delivery needs an accepted inspection lot for its quantity";
    assert_eq!(qerr(refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(10, "2")]))), need);
    let lot_req = |qty: &str| {
        q(QualityRequest::DeliveryLot(DeliveryLot {
            date: d(2026, 6, 2),
            order: o.number.clone(),
            item: 10,
            plant: s(PLANT),
            quantity: dec(qty),
            storage_location: None,
        }))
    };
    let ld = ok(&mut k, &lot_req("3"));
    assert!(ld.lines.is_empty());
    let id = ItemRef { document: ld.number.clone(), line: 1 };
    assert_eq!(qerr(refused(&mut k, &delivery_req(&o, d(2026, 6, 2), &[(10, "2")]))), need);
    ok(&mut k, &decide(d(2026, 6, 3), &id, Valuation::Rejected, false));
    assert_eq!(qerr(refused(&mut k, &delivery_req(&o, d(2026, 6, 3), &[(10, "2")]))), need);
    ok(&mut k, &decide(d(2026, 6, 4), &id, Valuation::Accepted, true));
    let dl = deliver(&mut k, &o, d(2026, 6, 4), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "140000"), ("840900", "-140000")]));
    assert_eq!(k.state.quality.lots.get(&id).map(|l| l.open()), Some(dec("1")));
    deliver(&mut k, &o, d(2026, 6, 5), &[(10, "1")]);
    assert!(k.state.quality.lots.get(&id).is_some_and(|l| l.complete()));
    // A lot is for an inspected material of a delivered order item.
    let o2 = order(&mut k, so(d(2026, 6, 6), "C-1", vec![item(10, "FG-2", "1", "STD")]));
    let bad = q(QualityRequest::DeliveryLot(DeliveryLot {
        date: d(2026, 6, 6),
        order: o2.number.clone(),
        item: 10,
        plant: s(PLANT),
        quantity: dec("1"),
        storage_location: None,
    }));
    assert_eq!(qerr(refused(&mut k, &bad)), "material is not inspected before delivery in this plant");
    // The delivery reversed gives the quantity back to the lot.
    ok(&mut k, &sample::reverse(d(2026, 6, 6), &dl.number));
    assert_eq!(k.state.quality.lots.get(&id).map(|l| l.open()), Some(dec("2")));
}

/// Issue 131: a returns order brings FG-1 back to two plants: item 10 (2 to P1) and item 20
/// (3 to P2), both inspected on customer returns. Each plant has 5 at 350,000 (70,000 each), so
/// the return is Dr stock 140,000 + 210,000 = 350,000 / Cr cost of sales 350,000, and each item
/// gets its own lot in the quality stock of its own plant: P1 2, P2 3.
#[test]
fn issue_131_customer_return_of_one_material_in_two_plants() {
    let mut k = kq(&[LotOrigin::CustomerReturn]);
    let p1 = k.config.quality.setup[0].clone();
    k.config.quality.setup.push(InspectionSetup { plant: s("P2"), ..p1 });
    stock(&mut k, "FG-1", "5", "350000");
    ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date: d(2026, 4, 1),
            material: s("FG-1"),
            plant: s("P2"),
            quantity: dec("5"),
            value: Some(dec("350000")),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    let in_p2 = OrderItem { plant: Some(s("P2")), ..item(20, "FG-1", "3", "RETURN") };
    let ret = order(&mut k, SalesOrder { kind: OrderKind::Returns, ..so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "2", "RETURN"), in_p2]) });
    let rdl = deliver(&mut k, &ret, d(2026, 6, 11), &[(10, "2"), (20, "3")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "350000"), ("664900", "-350000")]));
    let qual = |p: &str| k.state.logistics.of_type(&k.state, "FG-1", p, StockType::Quality);
    assert_eq!((qual(PLANT), qual("P2")), (dec("2"), dec("3")));
    let lot = |n: u32| k.state.quality.lots.get(&ItemRef { document: rdl.number.clone(), line: n }).cloned().expect("lot");
    assert_eq!((lot(1).plant, lot(1).quantity), (s(PLANT), dec("2")));
    assert_eq!((lot(2).plant, lot(2).quantity), (s("P2"), dec("3")));
    assert_eq!(lot(2).sales_item, Some(format!("{}/20", ret.number)));
}

/// Issue 224: returns inspection is active but does not post to quality stock. The returns
/// delivery of 2 headboxes (Dr stock 140,000 / Cr cost of sales 140,000) leaves them in
/// unrestricted stock (5 + 2 = 7) and still opens a lot of 2 in that stock type. Its decision
/// scraps 1 out of unrestricted stock (Dr scrapping 70,000 / Cr stock 70,000) and accepts 1
/// (quantity only), which completes the lot.
#[test]
fn issue_224_customer_return_lot_without_quality_stock() {
    let mut k = kq(&[LotOrigin::CustomerReturn]);
    k.config.quality.setup[0].post_to_quality = false;
    k.config.quality.decision_movements.push(DecisionMovement {
        bucket: Bucket::Scrap,
        origin: None,
        from: StockType::Unrestricted,
        movement: s("GI_SCRAP"),
    });
    stock(&mut k, "FG-1", "5", "350000");
    let ret = order(&mut k, SalesOrder { kind: OrderKind::Returns, ..so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "2", "RETURN")]) });
    let rdl = deliver(&mut k, &ret, d(2026, 6, 11), &[(10, "2")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "140000"), ("664900", "-140000")]));
    assert_eq!((of_type(&k, StockType::Quality), of_type(&k, StockType::Unrestricted)), (dec("0"), dec("7")));
    let id = ItemRef { document: rdl.number.clone(), line: 1 };
    let l = k.state.quality.lots.get(&id).cloned().expect("lot");
    assert_eq!((l.origin, l.stock, l.quantity), (LotOrigin::CustomerReturn, StockType::Unrestricted, dec("2")));
    assert_eq!(l.sales_item, Some(format!("{}/10", ret.number)));
    let x = ok(&mut k, &post(d(2026, 6, 12), &id, Bucket::Scrap, "1"));
    assert_eq!(by_account(&x), amounts(&[("516300", "70000"), ("840900", "-70000")]));
    assert!(ok(&mut k, &post(d(2026, 6, 12), &id, Bucket::Unrestricted, "1")).lines.is_empty());
    assert!(k.state.quality.lots.get(&id).is_some_and(|l| l.complete()));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, dec("6"));
}

/// QUA-006, owner question 8 (standard practice): a returns item type with a stock type of
/// its own (blocked returns stock) keeps it even for a material inspected on return: the 2
/// headboxes come back into blocked stock at the original 1,40,000 (Dr stock 140,000 / Cr cost
/// of sales 140,000) and no inspection lot is opened.
#[test]
fn quality_006_returns_category_with_blocked_stock_opens_no_lot() {
    let mut k = kq(&[LotOrigin::CustomerReturn]);
    if let Some(c) = k.config.sales.item_categories.get_mut("RETURN") {
        c.stock_type = Some(StockType::Blocked);
    }
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "2", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let ret = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "2", "RETURN")])
        },
    );
    let rdl = deliver(&mut k, &ret, d(2026, 6, 11), &[(10, "2")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "140000"), ("664900", "-140000")]));
    assert_eq!(
        (of_type(&k, StockType::Blocked), of_type(&k, StockType::Quality), of_type(&k, StockType::Unrestricted)),
        (dec("2"), dec("0"), dec("3"))
    );
    assert!(k.state.quality.lots.is_empty());
}
