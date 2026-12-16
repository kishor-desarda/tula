//! Production planning: the requirements run, its proposals and their conversion
//! (the production planning spec PLN-001…PLN-013, PLN-060…PLN-077, PLN-082). Each run result is asserted
//! line by line; the audit runs after every document.

mod planning_common;
use ledger_kernel::planning::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use planning_common::*;

fn so_seg(order: &Document) -> Segment {
    Segment::SalesOrder { order: order.number.clone(), item: 10 }
}

fn headbox_order(k: &mut Kernel) -> Document {
    let o = salesc::order(k, salesc::so(d(2026, 11, 2), "C-1", vec![salesc::item(10, "FG-1", "2", "STD")]));
    let sched = Requirements {
        date: d(2026, 11, 2),
        independent: vec![],
        schedules: vec![SalesSchedule { order: o.number.clone(), item: 10, date: d(2027, 2, 1) }],
    };
    ok(k, &planning(PlanningRequest::Requirements(sched)));
    o
}

fn convert(po: &str, date: Date, items: Vec<(&str, Option<&str>)>) -> Request {
    planning(PlanningRequest::OrderRequisitions(OrderRequisitions {
        po: s(po),
        date,
        vendor: None,
        items: items.into_iter().map(|(r, q)| RequisitionItem { requisition: s(r), quantity: q.map(dec) }).collect(),
    }))
}

/// The worked example of production planning-WP3: a headbox sold to order, planned through all levels.
fn expected_first_run(seg: &Segment) -> (Vec<PlannedOrder>, Vec<Requisition>) {
    let jan10 = d(2027, 1, 10);
    let plant = Segment::Plant;
    let v3 = Segment::Vendor { vendor: s("V-3") };
    // FG-1: 2 due 1 Feb in the sales-order segment, nothing in stock: lot for lot 2,
    // finish 1 Feb - 2 d receipt = 30 Jan, start 30 Jan - 20 d = 10 Jan. Components on
    // 10 Jan: slice lip 2; through the phantom frame bolts 2 x 40 x 1.10 = 88 and plates
    // 2 x 4 = 8; drive 2; plates 2 x 2 = 4 (all planned collectively); the text item nothing.
    let fg = pl(
        "PL0000001",
        "FG-1",
        seg.clone(),
        "2",
        "0",
        (jan10, d(2027, 1, 30), d(2027, 2, 1)),
        vec![
            dep("SL-1", plant.clone(), "2", jan10),
            dep("BLT", plant.clone(), "88", jan10),
            dep("PLT", plant.clone(), "8", jan10),
            dep("DRV", plant.clone(), "2", jan10),
            dep("PLT", plant.clone(), "4", jan10),
        ],
    );
    // SL-1: 2 short on 10 Jan, fixed lot 5; finish 9 Jan, start 30 Dec; assembly scrap
    // 10 % of 5 = 0.5, so steel for 5.5: 5.5 x 2 x 1.05 = 11.55 on 30 Dec.
    let sl = pl(
        "PL0000003",
        "SL-1",
        plant.clone(),
        "5",
        "0.5",
        (d(2026, 12, 30), d(2027, 1, 9), jan10),
        vec![dep("STL", plant.clone(), "11.55", d(2026, 12, 30))],
    );
    // DRV: 2 on 10 Jan, delivery 60 d + receipt 2 d: delivered 8 Jan, released 9 Nov, fixed
    // source V-1.
    let drv = rq("RQ0000002", "DRV", RequisitionKind::Standard, "2", (d(2026, 11, 9), d(2027, 1, 8), jan10), Some("V-1"), vec![]);
    // PLT: two requirements on 10 Jan (8 and 4), lot for lot, subcontracted at V-3: 7 d + 1 d,
    // released 2 Jan; steel 3 per plate to the subcontractor on 2 Jan.
    let plt8 = rq(
        "RQ0000005",
        "PLT",
        RequisitionKind::Subcontracting,
        "8",
        (d(2027, 1, 2), d(2027, 1, 9), jan10),
        Some("V-3"),
        vec![dep("STL", v3.clone(), "24", d(2027, 1, 2))],
    );
    let plt4 = rq(
        "RQ0000006",
        "PLT",
        RequisitionKind::Subcontracting,
        "4",
        (d(2027, 1, 2), d(2027, 1, 9), jan10),
        Some("V-3"),
        vec![dep("STL", v3, "12", d(2027, 1, 2))],
    );
    // BLT: 88 on 10 Jan, 5 d, no source.
    let blt = rq("RQ0000004", "BLT", RequisitionKind::Standard, "88", (d(2027, 1, 5), jan10, jan10), None, vec![]);
    // STL: nothing at the subcontractor, so 24 + 12 move to plant stock on 2 Jan. Plant: 50 in
    // stock - 20 safety = 30; 30 Dec -11.55 -> 18.45; 2 Jan -24 -> -5.55 short. Weekly lot:
    // 5.55 + the 12 of the same week = 17.55, rounded to 10 -> 20, available 2 Jan:
    // delivered 1 Jan, released 17 Dec, the only source V-2.
    let stl = rq("RQ0000007", "STL", RequisitionKind::Standard, "20", (d(2026, 12, 17), d(2027, 1, 1), d(2027, 1, 2)), Some("V-2"), vec![]);
    (vec![fg, sl], vec![drv, blt, plt8, plt4, stl])
}

#[test]
fn planning_060_062_066_068_worked_example_and_conversion() {
    let mut k = kernel();
    stock(&mut k, "STL", "50", "4500");
    let o = headbox_order(&mut k);
    let seg = so_seg(&o);
    let r = run(&mut k, d(2026, 11, 3));
    let (planned, reqs) = expected_first_run(&seg);
    assert_eq!(r.planned, planned);
    assert_eq!(r.requisitions, reqs);
    assert!(r.delete_planned.is_empty() && r.delete_requisitions.is_empty());
    assert_eq!(r.next, 7);
    assert_eq!(k.state.planning.planned.len(), 2);
    assert_eq!(k.state.planning.requisitions.len(), 5);

    // PLN-082: the steel requisition becomes a purchase order with the source's price and the
    // requisition's delivery date.
    let po = ok(&mut k, &convert("PO-STL-1", d(2026, 11, 4), vec![("RQ0000007", None)]));
    let order = po.logistics.as_deref().and_then(|l| l.order.as_ref()).unwrap_or_else(|| panic!("no order"));
    assert_eq!((order.vendor.as_str(), order.currency.as_str(), order.lines.len()), ("V-2", "INR", 1));
    let line = &order.lines[0];
    assert_eq!((line.item, line.material.as_deref(), line.quantity, line.price), (10, Some("STL"), dec("20"), dec("90")));
    assert_eq!(line.delivery_date, Some(d(2027, 1, 1)));
    assert_eq!(rec(&po).ordered, vec![(s("RQ0000007"), dec("20"))]);
    assert!(po.lines.is_empty());
    assert_eq!(k.state.planning.requisitions["RQ0000007"].open(), dec("0"));

    // PLN-072: the rerun deletes the unfirmed proposals and creates the same ones again under
    // new numbers; the ordered requisition stays and its order line (20 available 2 Jan) now
    // covers the steel, so no new steel requisition.
    let r2 = run(&mut k, d(2026, 11, 4));
    assert_eq!(r2.delete_planned, vec![s("PL0000001"), s("PL0000003")]);
    assert_eq!(r2.delete_requisitions, vec![s("RQ0000002"), s("RQ0000004"), s("RQ0000005"), s("RQ0000006")]);
    let renumber = |n: &str| match n {
        "PL0000001" => "PL0000008",
        "RQ0000002" => "RQ0000009",
        "RQ0000005" => "RQ0000012",
        "RQ0000006" => "RQ0000013",
        "PL0000003" => "PL0000010",
        "RQ0000004" => "RQ0000011",
        x => panic!("unexpected {x}"),
    };
    let planned2: Vec<PlannedOrder> = planned.iter().map(|p| PlannedOrder { number: s(renumber(&p.number)), ..p.clone() }).collect();
    let reqs2: Vec<Requisition> =
        reqs.iter().filter(|q| q.material != "STL").map(|q| Requisition { number: s(renumber(&q.number)), ..q.clone() }).collect();
    assert_eq!(r2.planned, planned2);
    assert_eq!(r2.requisitions, reqs2);
    assert_eq!(k.state.planning.requisitions.len(), 5);

    // Partial conversion of the drive requisition: one now, one stays open.
    let po2 = ok(&mut k, &convert("PO-DRV-1", d(2026, 11, 9), vec![("RQ0000009", Some("1"))]));
    let o2 = po2.logistics.as_deref().and_then(|l| l.order.as_ref()).unwrap_or_else(|| panic!("no order"));
    assert_eq!((o2.vendor.as_str(), o2.lines[0].quantity, o2.lines[0].price), ("V-1", dec("1"), dec("250000")));
    assert_eq!(k.state.planning.requisitions["RQ0000009"].open(), dec("1"));
    // More than the open quantity, a second conversion into the same order number and
    // requisitions without a source are refused.
    let e = refused(&mut k, &convert("PO-DRV-2", d(2026, 11, 9), vec![("RQ0000009", Some("2"))]));
    assert!(matches!(e, Rejection::Planning { ref key, .. } if key == "RQ0000009"));
    let e = refused(&mut k, &convert("PO-DRV-1", d(2026, 11, 9), vec![("RQ0000009", None)]));
    assert!(matches!(e, Rejection::Planning { ref key, .. } if key == "PO-DRV-1"));
    // The subcontracting requisition is converted like any other (PLN-082) once it has a price:
    // V-3 has no source of supply and the requisition no valuation price.
    let e = refused(&mut k, &convert("PO-PLT-1", d(2026, 11, 9), vec![("RQ0000012", None)]));
    assert!(matches!(e, Rejection::Planning { ref key, ref reason, .. } if key == "RQ0000012" && reason == "no valid source of supply"));
    let e = refused(&mut k, &convert("PO-BLT-1", d(2026, 11, 9), vec![("RQ0000011", None)]));
    assert!(matches!(e, Rejection::Planning { ref reason, .. } if reason == "no valid source of supply"));

    // PLN-071: firming survives the rerun; deletion of an ordered requisition is refused; a
    // planning document is not reversed.
    let firm =
        |n: &str| planning(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 10), change: PlannedChange::Firm { number: s(n) } }));
    let del = |n: &str| {
        planning(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 10), change: PlannedChange::Delete { number: s(n) } }))
    };
    ok(&mut k, &firm("RQ0000011"));
    ok(&mut k, &firm("PL0000010"));
    refused(&mut k, &del("RQ0000007"));
    let e = refused(&mut k, &Request::Reversal(Reversal { document: po2.number.clone(), date: d(2026, 11, 10), reason: s("01") }));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }));
    let r3 = run(&mut k, d(2026, 11, 10));
    // Kept: firm PL12 (slice lip), firm RQ13 (bolts), half-ordered RQ9 (drive, its open 1 plus
    // the order line 1 cover the 2). Recreated: the headbox and the two plate requisitions.
    assert_eq!(r3.delete_planned, vec![s("PL0000008")]);
    assert_eq!(r3.delete_requisitions, vec![s("RQ0000012"), s("RQ0000013")]);
    assert_eq!(r3.planned.iter().map(|p| (p.number.as_str(), p.material.as_str())).collect::<Vec<_>>(), vec![("PL0000014", "FG-1")]);
    assert_eq!(
        r3.requisitions.iter().map(|q| (q.number.as_str(), q.material.as_str(), q.quantity)).collect::<Vec<_>>(),
        vec![("RQ0000015", "PLT", dec("8")), ("RQ0000016", "PLT", dec("4"))]
    );
    ok(&mut k, &del("PL0000010"));
    assert!(!k.state.planning.planned.contains_key("PL0000010"));
}

#[test]
fn planning_068_sales_order_planning_and_delivery_reduces_demand() {
    // PLN-068 / PLN-060: a run restricted to the sales-order segment plans that segment and
    // what it reaches (the collective components) but no other plant demand; the delivery
    // reduces the open sales-order quantity.
    let mut k = kernel();
    let o = headbox_order(&mut k);
    // An independent requirement for bolts on plant stock, outside the segment.
    let pir =
        IndependentReq { id: s("PIR-1"), material: s("BLT"), plant: s(PLANT), segment: Segment::Plant, date: d(2027, 3, 1), quantity: dec("100") };
    ok(&mut k, &planning(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 2), independent: vec![pir], schedules: vec![] })));
    let r = run(&mut k, d(2026, 11, 3));
    // Total run: bolts 88 (10 Jan) and 100 (1 Mar): two requisitions.
    let blt: Vec<_> = r.requisitions.iter().filter(|q| q.material == "BLT").map(|q| (q.quantity, q.available)).collect();
    assert_eq!(blt, vec![(dec("88"), d(2027, 1, 10)), (dec("100"), d(2027, 3, 1))]);
    // Sales-order planning of the segment only: the plant group of BLT is reached by the
    // headbox's components and replanned as a whole (both requirements again).
    let seg_run =
        Run { date: d(2026, 11, 4), plant: None, materials: vec![], segments: vec![so_seg(&o)], long_lead_only: false, master_schedule_only: false };
    let doc = ok(&mut k, &planning(PlanningRequest::Run(seg_run)));
    let r2 = rec(&doc);
    assert_eq!(r2.planned.first().map(|p| p.segment.clone()), Some(so_seg(&o)));
    assert_eq!(r2.requisitions.iter().filter(|q| q.material == "BLT").count(), 2);
    // A run for another segment changes nothing.
    let other = Run {
        segments: vec![Segment::SalesOrder { order: s("X"), item: 10 }],
        ..Run { date: d(2026, 11, 4), plant: None, materials: vec![], segments: vec![], long_lead_only: false, master_schedule_only: false }
    };
    let doc = ok(&mut k, &planning(PlanningRequest::Run(other)));
    assert_eq!(rec(&doc), &PlanningRecord { next: k.state.planning.next, ..Default::default() });
    // Deliver both headboxes: no demand left, the next run deletes the headbox proposals.
    stock(&mut k, "FG-1", "2", "400000");
    salesc::deliver(&mut k, &o, d(2026, 11, 20), &[(10, "2")]);
    let r3 = run(&mut k, d(2026, 11, 21));
    assert!(r3.planned.is_empty());
    // Bolts for the independent requirement only; steel to its safety stock (none in stock).
    assert_eq!(r3.requisitions.iter().map(|q| (q.material.as_str(), q.quantity)).collect::<Vec<_>>(), vec![("BLT", dec("100")), ("STL", dec("20"))]);
}

fn small() -> Kernel {
    // One bought material X: 3 d delivery, no receipt time.
    let mut c = cfg();
    c.materials.insert(s("X"), material("Part X", "RAW"));
    c.planning.materials.push(MaterialPlanning { delivery_days: 3, ..mp("X", Procurement::External) });
    // Only X is planned here: the headbox's steel (safety stock 20, none in stock) stays out.
    c.planning.materials.retain(|m| m.material == "X");
    Kernel::new(c)
}

fn set(k: &mut Kernel, f: impl Fn(&mut MaterialPlanning)) {
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "X") {
        f(m);
    }
}

fn pirs(k: &mut Kernel, list: &[(&str, Date, &str)]) {
    let independent = list
        .iter()
        .map(|(id, date, q)| IndependentReq { id: s(id), material: s("X"), plant: s(PLANT), segment: Segment::Plant, date: *date, quantity: dec(q) })
        .collect();
    ok(k, &planning(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 1), independent, schedules: vec![] })));
}

fn x_lots(r: &PlanningRecord) -> Vec<(Decimal, Date)> {
    r.requisitions.iter().filter(|q| q.material == "X").map(|q| (q.quantity, q.available)).collect()
}

use rust_decimal::Decimal;

#[test]
fn planning_005_lot_size_procedures() {
    // Unit level: lot for lot, fixed, replenish to maximum, minimum, rounding, maximum split.
    let l = |kind, min: &str, max: &str, rnd: &str| LotSize { kind, minimum: dec(min), maximum: dec(max), rounding: dec(rnd), ..LotSize::default() };
    assert_eq!(mrp::lots(&l(LotKind::LotForLot, "0", "0", "0"), dec("7"), dec("7"), dec("-7")), vec![dec("7")]);
    assert_eq!(mrp::lots(&l(LotKind::Fixed(dec("5")), "0", "0", "0"), dec("7"), dec("7"), dec("-7")), vec![dec("10")]);
    // Replenish to 100 from -7: 107.
    assert_eq!(mrp::lots(&l(LotKind::ReplenishToMax(dec("100")), "0", "0", "0"), dec("7"), dec("7"), dec("-7")), vec![dec("107")]);
    assert_eq!(mrp::lots(&l(LotKind::LotForLot, "12", "0", "0"), dec("7"), dec("7"), dec("-7")), vec![dec("12")]);
    assert_eq!(mrp::lots(&l(LotKind::LotForLot, "0", "0", "4"), dec("7"), dec("7"), dec("-7")), vec![dec("8")]);
    // 25 with maximum 10: 10 + 10 + 5.
    assert_eq!(mrp::lots(&l(LotKind::LotForLot, "0", "10", "0"), dec("25"), dec("25"), dec("-25")), vec![dec("10"), dec("10"), dec("5")]);
    // Fractions are rounded up to three decimals.
    assert_eq!(mrp::lots(&l(LotKind::LotForLot, "0", "0", "0"), dec("1.0001"), dec("1.0001"), dec("0")), vec![dec("1.001")]);

    // Run level: requirements 4 on 2 Dec (Wed), 6 on 4 Dec (Fri), 5 on 8 Dec (next Tue),
    // 3 on 3 Jan.
    let reqs = [("A", d(2026, 12, 2), "4"), ("B", d(2026, 12, 4), "6"), ("C", d(2026, 12, 8), "5"), ("D", d(2027, 1, 3), "3")];
    let mut k = small();
    pirs(&mut k, &reqs);
    assert_eq!(
        x_lots(&run(&mut k, d(2026, 11, 2))),
        vec![(dec("4"), d(2026, 12, 2)), (dec("6"), d(2026, 12, 4)), (dec("5"), d(2026, 12, 8)), (dec("3"), d(2027, 1, 3))]
    );
    // Weekly: 2 + 4 Dec in one lot, 8 Dec, 3 Jan.
    set(&mut k, |m| m.lot.kind = LotKind::Period(Period::Week));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("10"), d(2026, 12, 2)), (dec("5"), d(2026, 12, 8)), (dec("3"), d(2027, 1, 3))]);
    // Monthly: December in one lot.
    set(&mut k, |m| m.lot.kind = LotKind::Period(Period::Month));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("15"), d(2026, 12, 2)), (dec("3"), d(2027, 1, 3))]);
    // Fixed 8: 8 covers 4 (rest 4), 6 needs another 8 (rest 6), 5 covered (rest 1), 3 needs 8.
    set(&mut k, |m| m.lot.kind = LotKind::Fixed(dec("8")));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("8"), d(2026, 12, 2)), (dec("8"), d(2026, 12, 4)), (dec("8"), d(2027, 1, 3))]);
    // Replenish to 20: 24 on 2 Dec (to 20), covers 6 and 5 (rest 9), 3 Jan covered.
    set(&mut k, |m| m.lot.kind = LotKind::ReplenishToMax(dec("20")));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("24"), d(2026, 12, 2))]);
}

#[test]
fn planning_006_007_064_scheduling_safety_stock_and_time_fence() {
    let mut k = small();
    pirs(&mut k, &[("A", d(2026, 11, 4), "10")]);
    // Needed 4 Nov, 3 d delivery: release would be 1 Nov, before the run date 2 Nov, so it is
    // scheduled forward: released 2 Nov, delivered 5 Nov.
    let r = run(&mut k, d(2026, 11, 2));
    let q = &r.requisitions[0];
    assert_eq!((q.release, q.delivery, q.available, q.firm), (d(2026, 11, 2), d(2026, 11, 5), d(2026, 11, 5), false));
    // The requirement moves to 20 Nov; safety stock 5 with 12 in stock: 7 available, 3 short,
    // released 17 Nov.
    pirs(&mut k, &[("A", d(2026, 11, 20), "10")]);
    stock(&mut k, "X", "12", "120");
    set(&mut k, |m| m.safety_stock = dec("5"));
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(
        r.requisitions.iter().map(|q| (q.quantity, q.release, q.available)).collect::<Vec<_>>(),
        vec![(dec("3"), d(2026, 11, 17), d(2026, 11, 20))]
    );
    // A time fence of 20 days (to 22 Nov) creates it firm.
    set(&mut k, |m| m.time_fence_days = 20);
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.requisitions[0].firm);
    // The firm requisition survives the next run and covers the shortage (receipt before
    // requirement on 20 Nov).
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.requisitions.is_empty() && r.delete_requisitions.is_empty());
    // Safety stock 15 with 12 in stock: 3 short on the run date (available 5 Nov); on 20 Nov
    // the firm 3 arrive and 10 are needed: 7 more.
    set(&mut k, |m| m.safety_stock = dec("15"));
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(x_lots(&r), vec![(dec("3"), d(2026, 11, 5)), (dec("7"), d(2026, 11, 20))]);
}

#[test]
fn planning_004_012_073_reorder_point_no_planning_and_status() {
    let mut k = small();
    stock(&mut k, "X", "30", "300");
    set(&mut k, |m| {
        m.procedure = Procedure::ReorderPoint;
        m.reorder_level = dec("40");
        m.lot.kind = LotKind::ReplenishToMax(dec("100"));
    });
    // 30 below 40: replenish to 100 = 70, available after 3 days.
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(x_lots(&r), vec![(dec("70"), d(2026, 11, 5))]);
    // Planning procedure "none" and a status blocking planning: nothing is planned, and the
    // existing proposal stays.
    set(&mut k, |m| m.procedure = Procedure::None);
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.requisitions.is_empty() && r.delete_requisitions.is_empty());
    set(&mut k, |m| {
        m.procedure = Procedure::Requirements;
        m.blocked.insert(Blocked::Planning);
    });
    pirs(&mut k, &[("A", d(2026, 12, 1), "50")]);
    let r = run(&mut k, d(2026, 11, 2));
    assert!(x_lots(&r).is_empty());
}

#[test]
fn planning_067_013_stock_transfer_and_follow_up() {
    let mut k = small();
    // X in P1 comes from P2 (transfer 2 d); in P2 it is bought (4 d).
    k.config.planning.materials.push(MaterialPlanning { plant: s("P2"), delivery_days: 4, ..mp("X", Procurement::External) });
    set(&mut k, |m| {
        if m.plant == PLANT {
            m.special = Some(s("40"));
            m.delivery_days = 2;
        }
    });
    pirs(&mut k, &[("A", d(2026, 12, 10), "6")]);
    let r = run(&mut k, d(2026, 11, 2));
    // P1: transfer requisition released 8 Dec; P2: requirement 6 on 8 Dec, bought, released
    // 4 Dec.
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.plant.as_str(), q.kind.clone(), q.quantity, q.release)).collect();
    assert_eq!(
        got,
        vec![
            ("P1", RequisitionKind::StockTransfer { from_plant: s("P2") }, dec("6"), d(2026, 12, 8)),
            ("P2", RequisitionKind::Standard, dec("6"), d(2026, 12, 4)),
        ]
    );
    assert_eq!(
        r.requisitions[0].components,
        vec![DependentReq { material: s("X"), plant: s("P2"), segment: Segment::Plant, quantity: dec("6"), date: d(2026, 12, 8) }]
    );

    // Follow-up: X is discontinued from 1 Dec in favour of Y; stock of X 4 covers part of
    // the 15 Nov requirement; shortages from 1 Dec move to Y.
    let mut k = small();
    k.config.materials.insert(s("Y"), material("Part Y", "RAW"));
    k.config.planning.materials.push(MaterialPlanning { delivery_days: 1, ..mp("Y", Procurement::External) });
    set(&mut k, |m| m.follow_up = Some((s("Y"), d(2026, 12, 1))));
    stock(&mut k, "X", "4", "40");
    pirs(&mut k, &[("A", d(2026, 11, 15), "6"), ("B", d(2026, 12, 5), "7")]);
    let r = run(&mut k, d(2026, 11, 2));
    // X: 4 - 6 = 2 short on 15 Nov (before the date): bought. 5 Dec: 7 short, moved to Y.
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.material.as_str(), q.quantity, q.available)).collect();
    assert_eq!(got, vec![("X", dec("2"), d(2026, 11, 15)), ("Y", dec("7"), d(2026, 12, 5))]);
}

#[test]
fn planning_069_070_075_project_long_lead_and_master_schedule() {
    let mut k = kernel();
    let wbs = Segment::Project { wbs: s("P-100.1") };
    // Project requirement: one headbox for the project element on 1 Apr 2027 (engineer to
    // order), and an early requirement for the drive of the same project.
    let req =
        |id: &str, m: &str, date: Date| IndependentReq { id: s(id), material: s(m), plant: s(PLANT), segment: wbs.clone(), date, quantity: dec("1") };
    ok(
        &mut k,
        &planning(PlanningRequest::Requirements(Requirements {
            date: d(2026, 11, 1),
            independent: vec![req("PRJ-1", "FG-1", d(2027, 4, 1)), req("PRJ-2", "DRV", d(2027, 2, 1))],
            schedules: vec![],
        })),
    );
    // Long-lead run: only the drive (flagged) gets a proposal, in the project segment.
    let ll = Run { date: d(2026, 11, 2), plant: None, materials: vec![], segments: vec![], long_lead_only: true, master_schedule_only: false };
    let doc = ok(&mut k, &planning(PlanningRequest::Run(ll)));
    let r = rec(&doc);
    assert!(r.planned.is_empty());
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.material.as_str(), q.segment.clone(), q.quantity, q.release)).collect();
    // 1 Feb - 2 d = 30 Jan delivered, released 60 d earlier = 1 Dec.
    assert_eq!(got, vec![("DRV", wbs.clone(), dec("1"), d(2026, 12, 1))]);
    // The project's requisition is in the project segment: it is ordered into the element's
    // (valuated) project stock, its valuation record P1|PRJ|P-100.1, at V-1's 2,50,000 (on a
    // copy, so the runs below see it unordered).
    let mut k2 = k.clone();
    ok(&mut k2, &convert("PO-P1", d(2026, 11, 3), vec![("RQ0000001", None)]));
    let line = &k2.state.logistics.orders["PO-P1"].lines[0];
    assert_eq!((line.plant.as_str(), line.price, line.quantity), ("P1|PRJ|P-100.1", dec("250000"), dec("1")));

    // Master schedule: FG-1 is a master-schedule item. The first pass plans only it; the
    // normal run keeps its planned order and plans the components from it.
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "FG-1") {
        m.master_schedule = true;
    }
    let ms = Run { date: d(2026, 11, 2), plant: None, materials: vec![], segments: vec![], long_lead_only: false, master_schedule_only: true };
    let doc = ok(&mut k, &planning(PlanningRequest::Run(ms)));
    let r = rec(&doc);
    assert_eq!(r.planned.iter().map(|p| (p.material.as_str(), p.segment.clone())).collect::<Vec<_>>(), vec![("FG-1", wbs.clone())]);
    assert!(r.requisitions.is_empty());
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.delete_planned.is_empty());
    // The project's drive requisition of the long-lead run was not firm: the normal run plans
    // it again. The headbox's components are collective, so its drive lands on plant stock.
    let drv: Vec<_> = r.requisitions.iter().filter(|q| q.material == "DRV").map(|q| (q.segment.clone(), q.quantity)).collect();
    assert_eq!(drv, vec![(wbs.clone(), dec("1")), (Segment::Plant, dec("1"))]);
    assert_eq!(r.delete_requisitions, vec![s("RQ0000001")]);
}

#[test]
fn planning_071_manual_planned_order() {
    let mut k = kernel();
    let create =
        PlannedChange::Create { material: s("SL-1"), plant: s(PLANT), segment: Segment::Plant, quantity: dec("10"), available: d(2026, 12, 20) };
    let doc = ok(&mut k, &planning(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 2), change: create })));
    // 10 + 1 scrap = 11; steel 11 x 2 x 1.05 = 23.1; finish 19 Dec, start 9 Dec; firm.
    let p = &rec(&doc).planned[0];
    assert_eq!(
        (p.number.as_str(), p.quantity, p.scrap, p.start, p.finish, p.firm),
        ("PL0000001", dec("10"), dec("1"), d(2026, 12, 9), d(2026, 12, 19), true)
    );
    assert_eq!(p.components, vec![dep("STL", Segment::Plant, "23.1", d(2026, 12, 9))]);
    // A bought material cannot have a manual in-house planned order.
    let bad = PlannedChange::Create { material: s("BLT"), plant: s(PLANT), segment: Segment::Plant, quantity: dec("1"), available: d(2026, 12, 20) };
    refused(&mut k, &planning(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 2), change: bad })));
    // The run keeps it (firm) and plans the steel: no stock and safety stock 20 is a shortage
    // of 20 on the run date (rounded 20, scheduled forward: available 2 Nov + 15 d + 1 d =
    // 18 Nov); the 23.1 of 9 Dec is rounded to 30.
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.planned.is_empty());
    assert_eq!(
        r.requisitions.iter().map(|q| (q.material.as_str(), q.quantity, q.available)).collect::<Vec<_>>(),
        vec![("STL", dec("20"), d(2026, 11, 18)), ("STL", dec("30"), d(2026, 12, 9))]
    );
}

#[test]
fn planning_010_individual_requirements_follow_the_parent() {
    // The slice lip planned "individual and collective" (both) follows the headbox into the
    // sales-order segment; its steel stays collective on plant stock.
    let mut k = kernel();
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "SL-1") {
        m.requirements = ReqKind::Both;
    }
    stock(&mut k, "STL", "50", "4500");
    let o = headbox_order(&mut k);
    let r = run(&mut k, d(2026, 11, 3));
    let seg = so_seg(&o);
    assert_eq!(r.planned[0].components[0], dep("SL-1", seg.clone(), "2", d(2027, 1, 10)));
    let sl: Vec<_> = r.planned.iter().filter(|p| p.material == "SL-1").map(|p| (p.segment.clone(), p.quantity, p.components.clone())).collect();
    assert_eq!(sl, vec![(seg, dec("5"), vec![dep("STL", Segment::Plant, "11.55", d(2026, 12, 30))])]);
}

/// Issue #152: planning procedure or procurement "none" leaves the material's unfirmed
/// proposals in place; once planned again, the run replaces them.
#[test]
fn issue_152_no_planning_keeps_existing_proposals() {
    let mut k = small();
    pirs(&mut k, &[("A", d(2026, 12, 1), "70")]);
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(x_lots(&r), vec![(dec("70"), d(2026, 12, 1))]);
    let rq = r.requisitions[0].number.clone();
    set(&mut k, |m| m.procedure = Procedure::None);
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.requisitions.is_empty() && r.delete_requisitions.is_empty());
    assert!(k.state.planning.requisitions.contains_key(&rq));
    set(&mut k, |m| {
        m.procedure = Procedure::Requirements;
        m.procurement = Procurement::None;
    });
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.requisitions.is_empty() && r.delete_requisitions.is_empty());
    assert!(k.state.planning.requisitions.contains_key(&rq));
    // Planned again: the unfirmed requisition is replaced by a new one for the same 70.
    set(&mut k, |m| m.procurement = Procurement::External);
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(r.delete_requisitions, vec![rq]);
    assert_eq!(x_lots(&r), vec![(dec("70"), d(2026, 12, 1))]);
}
