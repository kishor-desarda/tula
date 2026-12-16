//! Production planning, remaining planning rows (the production planning spec PLN-002, PLN-005,
//! PLN-036, PLN-065, PLN-076, PLN-078): special procurement of components, posting-period and
//! optimum lot sizes, schedule lines, forecasts and kanban. Every proposal and every posting
//! is asserted; the audit runs after every document.

mod planning_common;
use ledger_kernel::logistics::{LogisticsRequest, StockKey, StockType, TransferPosting};
use ledger_kernel::planning::kanban::{ControlCycle, Replenishment, Signal, Status};
use ledger_kernel::planning::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use planning_common::*;
use rust_decimal::Decimal;

/// One bought material X (3 d delivery) as the only planned material.
fn small() -> Kernel {
    let mut c = cfg();
    c.materials.insert(s("X"), material("Part X", "RAW"));
    c.planning.materials = vec![MaterialPlanning { delivery_days: 3, ..mp("X", Procurement::External) }];
    c.planning.boms.clear();
    c.planning.sources = vec![source("X", "V-2", "100", true)];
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

/// (account, document amount, company currency INR, group currency USD) per line.
fn postings(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn want(rows: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = rows.iter().map(|(a, x, l, g)| (s(a), dec(x), dec(l), dec(g))).collect();
    v.sort();
    v
}

fn convert(po: &str, date: Date, requisition: &str) -> Request {
    planning(PlanningRequest::OrderRequisitions(OrderRequisitions {
        po: s(po),
        date,
        vendor: None,
        items: vec![RequisitionItem { requisition: s(requisition), quantity: None }],
    }))
}

fn receive(k: &mut Kernel, po: &str, qty: &str, date: Date) -> Document {
    let line: ledger_kernel::po_receipt::ReceiptLine =
        serde_json::from_value(serde_json::json!({"po": po, "item": 10, "quantity": qty})).unwrap_or_else(|e| panic!("{e}"));
    ok(
        k,
        &Request::Logistics(LogisticsRequest::Receipt(Box::new(ledger_kernel::po_receipt::OrderReceipt {
            date,
            delivery_note: None,
            bill_of_lading: None,
            text: None,
            lines: vec![line],
        }))),
    )
}

fn rule_reason(r: Rejection) -> String {
    match r {
        Rejection::Planning { reason, .. } => reason,
        other => panic!("expected a planning rule, got {other:?}"),
    }
}

// ---------------------------------------------------------------- PLN-005

/// Posting-period lots and the optimum procedures on the requirements of X: 4 on 2 Dec,
/// 6 on 4 Dec, 5 on 8 Dec, 3 on 3 Jan; run on 2 Nov 2026.
#[test]
fn planning_005_posting_period_and_optimum_lot_sizes() {
    let reqs = [("A", d(2026, 12, 2), "4"), ("B", d(2026, 12, 4), "6"), ("C", d(2026, 12, 8), "5"), ("D", d(2027, 1, 3), "3")];
    let mut k = small();
    // Fiscal year 2026 with 12 posting periods ending on the 7th: 1 Apr - 7 May, 8 May -
    // 7 Jun, ..., 8 Nov - 7 Dec (period 8), 8 Dec - 7 Jan (period 9), ..., to 7 Apr 2027.
    let ends: Vec<Date> = (0..12).map(|i| d(2026, 5, 7).add_months(i, Some(7))).collect();
    k.config.gl.fiscal_variant = Some(ledger_kernel::gl::model::FiscalVariant {
        label_end: false,
        years: vec![ledger_kernel::gl::model::FiscalYearDef { label: 2026, start: d(2026, 4, 1), period_ends: ends }],
    });
    pirs(&mut k, &reqs);
    // Posting period: 2 and 4 Dec in period 8 (lot 10 on 2 Dec); 8 Dec and 3 Jan in period 9
    // (lot 8 on 8 Dec). Monthly lots would be 15 and 3.
    set(&mut k, |m| m.lot.kind = LotKind::Period(Period::PostingPeriod));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("10"), d(2026, 12, 2)), (dec("8"), d(2026, 12, 8))]);

    // Optimum procedures: price 100 (fixed source V-2), storage 36.5 % a year: 0.1 per unit
    // and day; ordering cost 5 per lot. From the shortage on 2 Dec: 6 carried 2 days cost
    // 1.2, 5 carried 6 days 3.0, 3 carried 32 days 9.6.
    set(&mut k, |m| {
        m.lot.ordering_cost = dec("5");
        m.lot.storage_pct = dec("36.5");
    });
    // Part period: cumulated 1.2 <= 5, 4.2 <= 5, 13.8 > 5: lot 15 on 2 Dec, then 3 on 3 Jan.
    set(&mut k, |m| m.lot.kind = LotKind::Optimum(Optimum::PartPeriod));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("15"), d(2026, 12, 2)), (dec("3"), d(2027, 1, 3))]);
    // Least unit cost: 5 / 4 = 1.25, (5 + 1.2) / 10 = 0.62, (5 + 4.2) / 15 = 0.6133,
    // (5 + 13.8) / 18 = 1.0444 rises: lot 15, then 3.
    set(&mut k, |m| m.lot.kind = LotKind::Optimum(Optimum::LeastUnitCost));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("15"), d(2026, 12, 2)), (dec("3"), d(2027, 1, 3))]);
    // Groff (2 x 5 = 10): 6 x 2 x 3 x 0.1 = 3.6 taken; 5 x 6 x 7 x 0.1 = 21 not: lot 10.
    // From 8 Dec: 3 x 26 x 27 x 0.1 = 210.6 not: lot 5; then 3.
    set(&mut k, |m| m.lot.kind = LotKind::Optimum(Optimum::Groff));
    assert_eq!(x_lots(&run(&mut k, d(2026, 11, 2))), vec![(dec("10"), d(2026, 12, 2)), (dec("5"), d(2026, 12, 8)), (dec("3"), d(2027, 1, 3))]);
    // Without an ordering cost the configuration is refused.
    set(&mut k, |m| m.lot.ordering_cost = Decimal::ZERO);
    assert_eq!(check_config(&k.config), Err(s("X: an optimum lot-size procedure needs an ordering cost and a storage cost rate")));
}

// ---------------------------------------------------------------- PLN-002, PLN-036

fn add(c: &mut Config, materials: &[&str]) {
    for m in materials {
        c.materials.insert(s(m), material(m, "RAW"));
    }
}

/// A (in-house 2 d) made of
///   10 B x 2  direct production (B in-house 1 d, made of C x 3, C bought 2 d)
///   20 D x 1  direct procurement (bought 4 d)
///   30 E x 1  item: withdrawal from plant P2 (E bought in P2, 1 d)
///   40 F x 2  item: stock transfer from P2 (F transferred 2 d; bought in P2, 3 d)
fn special_kernel() -> Kernel {
    let mut c = cfg();
    add(&mut c, &["A", "B", "C", "D", "E", "F"]);
    let p = &mut c.planning;
    p.sources.clear();
    for (k, desc, kind) in [
        ("52", "Direct production", SpecialKind::DirectProduction),
        ("53", "Direct procurement", SpecialKind::DirectProcurement),
        ("WD", "Withdrawal from P2", SpecialKind::Withdrawal { plant: s("P2") }),
    ] {
        p.special_procurement.insert(s(k), SpecialProcurement { description: s(desc), kind });
    }
    let at = |m: MaterialPlanning, plant: &str| MaterialPlanning { plant: s(plant), ..m };
    p.materials = vec![
        MaterialPlanning { in_house_days: 2, ..mp("A", Procurement::InHouse) },
        MaterialPlanning { in_house_days: 1, special: Some(s("52")), ..mp("B", Procurement::InHouse) },
        MaterialPlanning { delivery_days: 2, ..mp("C", Procurement::External) },
        MaterialPlanning { delivery_days: 4, special: Some(s("53")), ..mp("D", Procurement::External) },
        at(MaterialPlanning { delivery_days: 1, ..mp("E", Procurement::External) }, "P2"),
        MaterialPlanning { delivery_days: 2, ..mp("F", Procurement::External) },
        at(MaterialPlanning { delivery_days: 3, ..mp("F", Procurement::External) }, "P2"),
    ];
    let item = |mut i: BomItem, key: &str| {
        i.special = Some(s(key));
        i
    };
    p.boms = vec![
        bom("A", "1", vec![bi(10, "B", "2"), bi(20, "D", "1"), item(bi(30, "E", "1"), "WD"), item(bi(40, "F", "2"), "40")]),
        bom("B", "1", vec![bi(10, "C", "3")]),
    ];
    Kernel::new(c)
}

type Pl = (String, String, String, Decimal, Date, Date, Option<String>, Vec<(String, String, Decimal, Date)>);
type Rq = (String, String, String, RequisitionKind, Decimal, Date, Date, Option<String>, Vec<(String, String, Decimal, Date)>);

fn pls(r: &PlanningRecord) -> Vec<Pl> {
    r.planned
        .iter()
        .map(|p| {
            let comps = p.components.iter().map(|c| (c.material.clone(), c.plant.clone(), c.quantity, c.date)).collect();
            (p.number.clone(), p.material.clone(), p.plant.clone(), p.quantity, p.start, p.available, p.parent.clone(), comps)
        })
        .collect()
}

fn rqs(r: &PlanningRecord) -> Vec<Rq> {
    r.requisitions
        .iter()
        .map(|q| {
            let comps = q.components.iter().map(|c| (c.material.clone(), c.plant.clone(), c.quantity, c.date)).collect();
            (q.number.clone(), q.material.clone(), q.plant.clone(), q.kind.clone(), q.quantity, q.release, q.available, q.parent.clone(), comps)
        })
        .collect()
}

fn c4(m: &str, plant: &str, q: &str, date: Date) -> (String, String, Decimal, Date) {
    (s(m), s(plant), dec(q), date)
}

#[test]
fn planning_002_036_direct_production_procurement_withdrawal_and_item_transfer() {
    let mut k = special_kernel();
    // B is in stock (100): direct production ignores the stock.
    stock(&mut k, "B", "100", "1000");
    let independent =
        vec![IndependentReq { id: s("A1"), material: s("A"), plant: s(PLANT), segment: Segment::Plant, date: d(2026, 12, 10), quantity: dec("5") }];
    ok(&mut k, &planning(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 1), independent, schedules: vec![] })));
    let r = run(&mut k, d(2026, 11, 2));
    let (dec7, dec8) = (d(2026, 12, 7), d(2026, 12, 8));
    // A: 5 due 10 Dec, start 8 Dec (PL1). Its components on 8 Dec: B 10 by direct production
    // (PL2: start 7 Dec, available 8 Dec; C 30 on 7 Dec); D 5 by direct procurement (RQ3:
    // released 4 Dec); E 5 required in P2 (the only listed component of PL1); F 10 by a
    // transfer requisition (RQ4: released 6 Dec) whose requirement goes to P2 on 6 Dec.
    assert_eq!(
        pls(&r),
        vec![
            (s("PL0000002"), s("B"), s(PLANT), dec("10"), dec7, dec8, Some(s("PL0000001")), vec![c4("C", PLANT, "30", dec7)]),
            (s("PL0000001"), s("A"), s(PLANT), dec("5"), dec8, d(2026, 12, 10), None, vec![c4("E", "P2", "5", dec8)]),
        ]
    );
    // Then by planning order: E in P2 (5 on 8 Dec, 1 d: RQ5), F in P2 (10 on 6 Dec, 3 d:
    // RQ6), C (30 on 7 Dec, 2 d: RQ7). B's stock of 100 stays untouched; no other proposal.
    let tr = RequisitionKind::StockTransfer { from_plant: s("P2") };
    let st = RequisitionKind::Standard;
    let expected_rq = vec![
        (s("RQ0000003"), s("D"), s(PLANT), st.clone(), dec("5"), d(2026, 12, 4), dec8, Some(s("PL0000001")), vec![]),
        (s("RQ0000004"), s("F"), s(PLANT), tr, dec("10"), d(2026, 12, 6), dec8, Some(s("PL0000001")), vec![c4("F", "P2", "10", d(2026, 12, 6))]),
        (s("RQ0000005"), s("E"), s("P2"), st.clone(), dec("5"), dec7, dec8, None, vec![]),
        (s("RQ0000006"), s("F"), s("P2"), st.clone(), dec("10"), d(2026, 12, 3), d(2026, 12, 6), None, vec![]),
        (s("RQ0000007"), s("C"), s(PLANT), st, dec("30"), d(2026, 12, 5), dec7, None, vec![]),
    ];
    assert_eq!(rqs(&r), expected_rq);

    // Firm A's planned order: the rerun keeps it and its direct proposals (PL2, RQ3, RQ4) and
    // replaces only the ordinary ones, with the same quantities (RQ8 - RQ10).
    ok(
        &mut k,
        &planning(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 2), change: PlannedChange::Firm { number: s("PL0000001") } })),
    );
    let r = run(&mut k, d(2026, 11, 2));
    assert!(r.delete_planned.is_empty() && r.planned.is_empty());
    assert_eq!(r.delete_requisitions, vec![s("RQ0000005"), s("RQ0000006"), s("RQ0000007")]);
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.number.as_str(), q.material.as_str(), q.plant.as_str(), q.quantity)).collect();
    assert_eq!(got, vec![("RQ0000008", "E", "P2", dec("5")), ("RQ0000009", "F", "P2", dec("10")), ("RQ0000010", "C", PLANT, dec("30"))]);

    // Deleting the parent: the next run deletes its direct proposals with it and plans A
    // again from scratch.
    ok(
        &mut k,
        &planning(PlanningRequest::PlannedOrder(PlannedOrderChange {
            date: d(2026, 11, 2),
            change: PlannedChange::Delete { number: s("PL0000001") },
        })),
    );
    let r = run(&mut k, d(2026, 11, 2));
    assert_eq!(r.delete_planned, vec![s("PL0000002")]);
    assert_eq!(r.delete_requisitions, vec![s("RQ0000003"), s("RQ0000004"), s("RQ0000008"), s("RQ0000009"), s("RQ0000010")]);
    assert_eq!(r.planned.len(), 2);
    assert_eq!(r.requisitions.len(), 5);
}

/// Production in another plant: G is planned in P1 and produced in P2 with P2's list
/// (H x 2, H bought in P2, 1 d).
#[test]
fn planning_002_production_in_another_plant() {
    let mut c = cfg();
    add(&mut c, &["G", "H"]);
    let p = &mut c.planning;
    p.sources.clear();
    p.special_procurement
        .insert(s("80"), SpecialProcurement { description: s("Produced in P2"), kind: SpecialKind::ProductionInPlant { plant: s("P2") } });
    p.materials = vec![
        MaterialPlanning { in_house_days: 2, special: Some(s("80")), ..mp("G", Procurement::InHouse) },
        MaterialPlanning { plant: s("P2"), delivery_days: 1, ..mp("H", Procurement::External) },
    ];
    p.boms = vec![Bom { plant: s("P2"), ..bom("G", "1", vec![bi(10, "H", "2")]) }];
    let mut k = Kernel::new(c);
    let independent =
        vec![IndependentReq { id: s("G1"), material: s("G"), plant: s(PLANT), segment: Segment::Plant, date: d(2026, 12, 10), quantity: dec("3") }];
    ok(&mut k, &planning(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 1), independent, schedules: vec![] })));
    let r = run(&mut k, d(2026, 11, 2));
    // G: 3 received in P1 on 10 Dec, started 8 Dec, produced in P2: H 6 required in P2 on
    // 8 Dec, bought there (released 7 Dec).
    let g = &r.planned[0];
    assert_eq!(
        (g.material.as_str(), g.plant.as_str(), g.production_plant.as_deref(), g.quantity, g.start, g.available),
        ("G", PLANT, Some("P2"), dec("3"), d(2026, 12, 8), d(2026, 12, 10))
    );
    assert_eq!(
        g.components,
        vec![DependentReq { material: s("H"), plant: s("P2"), segment: Segment::Plant, quantity: dec("6"), date: d(2026, 12, 8) }]
    );
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.material.as_str(), q.plant.as_str(), q.quantity, q.release, q.available)).collect();
    assert_eq!(got, vec![("H", "P2", dec("6"), d(2026, 12, 7), d(2026, 12, 8))]);
}

// ---------------------------------------------------------------- PLN-065

/// X is bought under scheduling agreement SA-1 with V-2 (100 INR), schedule lines by the
/// run. The schedule line is released as purchase order SA-1-R1 at the agreement's price and
/// received on 10 Dec: stock 600 INR (7.06 USD at 85) against GR/IR.
#[test]
fn planning_065_schedule_lines_of_a_scheduling_agreement() {
    let mut k = small();
    k.config.planning.sources = vec![Source { agreement: Some(s("SA-1")), schedule_lines: true, ..source("X", "V-2", "100", true) }];
    pirs(&mut k, &[("A", d(2026, 12, 10), "6")]);
    let r = run(&mut k, d(2026, 11, 2));
    let got: Vec<_> = r.requisitions.iter().map(|q| (q.number.as_str(), q.kind.clone(), q.quantity, q.release, q.vendor.as_deref())).collect();
    assert_eq!(got, vec![("RQ0000001", RequisitionKind::ScheduleLine { agreement: s("SA-1") }, dec("6"), d(2026, 12, 7), Some("V-2"))]);
    let po = ok(&mut k, &convert("SA-1-R1", d(2026, 12, 7), "RQ0000001"));
    assert!(po.lines.is_empty());
    let o = k.state.logistics.orders.get("SA-1-R1").unwrap_or_else(|| panic!("release order"));
    assert_eq!((o.vendor.as_str(), o.currency.as_str(), o.lines[0].quantity, o.lines[0].price), ("V-2", "INR", dec("6"), dec("100")));
    assert_eq!(k.state.planning.requisitions.get("RQ0000001").map(|q| q.open()), Some(Decimal::ZERO));
    let gr = receive(&mut k, "SA-1-R1", "6", d(2026, 12, 10));
    assert_eq!(postings(&gr), want(&[("441400", "600", "600", "7.06"), ("270200", "-600", "-600", "-7.06")]));
    // Without the schedule-line setting the run proposes a standard requisition.
    let mut k = small();
    k.config.planning.sources = vec![Source { agreement: Some(s("SA-1")), ..source("X", "V-2", "100", true) }];
    pirs(&mut k, &[("A", d(2026, 12, 10), "6")]);
    assert_eq!(run(&mut k, d(2026, 11, 2)).requisitions[0].kind, RequisitionKind::Standard);
}

// ---------------------------------------------------------------- PLN-076

fn forecast(id: &str, period: Period, history: &[&str], model: forecast::Model, periods: u32) -> Request {
    planning(PlanningRequest::Forecast(forecast::Forecast {
        id: s(id),
        date: d(2026, 11, 15),
        material: s("X"),
        plant: s(PLANT),
        period,
        history: history.iter().map(|x| dec(x)).collect(),
        model,
        periods,
    }))
}

fn reqs(doc: &Document) -> Vec<(String, Date, Decimal)> {
    rec(doc).independent.iter().map(|i| (i.id.clone(), i.date, i.quantity)).collect()
}

#[test]
fn planning_076_forecast_into_planned_independent_requirements() {
    let mut k = small();
    let h = ["10", "12", "14", "16"];
    // Trend: n 4, sum t 10, sum x 52, sum t x 140, sum t2 30: b = (560 - 520) / 20 = 2,
    // a = (52 - 20) / 4 = 8; periods 5 - 7: 18, 20, 22 on 1 Dec, 1 Jan, 1 Feb.
    let doc = ok(&mut k, &forecast("F1", Period::Month, &h, forecast::Model::Trend, 3));
    assert!(doc.lines.is_empty());
    assert_eq!(
        reqs(&doc),
        vec![(s("F1/1"), d(2026, 12, 1), dec("18")), (s("F1/2"), d(2027, 1, 1), dec("20")), (s("F1/3"), d(2027, 2, 1), dec("22"))]
    );
    // The same forecast again with a moving average of 3 for 2 months: (12 + 14 + 16) / 3 =
    // 14; F1/3 of the earlier forecast is deleted.
    let doc = ok(&mut k, &forecast("F1", Period::Month, &h, forecast::Model::Constant { periods: 3 }, 2));
    assert_eq!(
        reqs(&doc),
        vec![(s("F1/1"), d(2026, 12, 1), dec("14")), (s("F1/2"), d(2027, 1, 1), dec("14")), (s("F1/3"), d(2027, 2, 1), Decimal::ZERO)]
    );
    // Exponential smoothing 0.5 by weeks: 10, 11, 12.5, 14.25; weeks from Monday 16 Nov
    // (15 Nov is a Sunday).
    let doc = ok(&mut k, &forecast("F2", Period::Week, &h, forecast::Model::Smoothing { alpha: dec("0.5") }, 2));
    assert_eq!(reqs(&doc), vec![(s("F2/1"), d(2026, 11, 16), dec("14.25")), (s("F2/2"), d(2026, 11, 23), dec("14.25"))]);
    // The run plans the forecast requirements like any planned independent requirement.
    assert_eq!(
        x_lots(&run(&mut k, d(2026, 11, 2))),
        vec![(dec("14.25"), d(2026, 11, 16)), (dec("14.25"), d(2026, 11, 23)), (dec("14"), d(2026, 12, 1)), (dec("14"), d(2027, 1, 1))]
    );
    let e = refused(&mut k, &forecast("F3", Period::Week, &h, forecast::Model::Smoothing { alpha: dec("1.5") }, 2));
    assert_eq!(rule_reason(e), "the smoothing factor lies above 0 and up to 1");
}

// ---------------------------------------------------------------- PLN-078

fn signal(cycle: &str, container: u32, date: Date, status: Status) -> Request {
    planning(PlanningRequest::Kanban(Signal { cycle: s(cycle), container, date, status }))
}

/// Control cycles for X at supply area SA01: KB-1 external (2 containers of 10, 2 d),
/// KB-2 from storage location 0001 (transfer 311, 1 container of 4); KB-3 in-house for Y
/// (made of X x 2, 1 d; 1 container of 5, 3 d).
#[test]
fn planning_078_kanban_replenishment_and_just_in_time_calls() {
    let mut k = small();
    k.config.materials.insert(s("Y"), material("Part Y", "RAW"));
    k.config.planning.materials.push(MaterialPlanning { in_house_days: 1, ..mp("Y", Procurement::InHouse) });
    k.config.planning.boms = vec![bom("Y", "1", vec![bi(10, "X", "2")])];
    k.config
        .logistics
        .transfer_postings
        .insert(s("TR_LOCATION"), TransferPosting { description: s("Storage location to storage location"), from: None, to: None });
    let cycle = |id: &str, material: &str, containers: u32, q: &str, replenishment: Replenishment, days: u32| ControlCycle {
        id: s(id),
        material: s(material),
        plant: s(PLANT),
        storage_location: s("SA01"),
        containers,
        quantity: dec(q),
        replenishment,
        days,
    };
    k.config.planning.kanban = vec![
        cycle("KB-1", "X", 2, "10", Replenishment::External { vendor: None }, 2),
        cycle("KB-2", "X", 1, "4", Replenishment::Transfer { from_storage_location: s("0001"), movement_type: s("TR_LOCATION") }, 0),
        cycle("KB-3", "Y", 1, "5", Replenishment::InHouse, 3),
    ];

    // KB-1 container 1 empty on 10 Nov: just-in-time call RQ1, firm, 10 from V-2 (fixed
    // source) for 12 Nov.
    let doc = ok(&mut k, &signal("KB-1", 1, d(2026, 11, 10), Status::Empty));
    assert!(doc.lines.is_empty());
    let q = &rec(&doc).requisitions[0];
    assert_eq!(
        (q.number.as_str(), q.quantity, q.release, q.available, q.vendor.as_deref(), q.firm),
        ("RQ0000001", dec("10"), d(2026, 11, 10), d(2026, 11, 12), Some("V-2"), true)
    );
    assert_eq!(kanban::status(&k.state, "KB-1", 1), Status::Empty);
    assert_eq!(kanban::status(&k.state, "KB-1", 2), Status::Full);
    assert_eq!(rule_reason(refused(&mut k, &signal("KB-1", 1, d(2026, 11, 10), Status::Empty))), "container 1 is already empty");
    assert_eq!(rule_reason(refused(&mut k, &signal("KB-1", 3, d(2026, 11, 10), Status::Empty))), "the control cycle has containers 1 to 2");
    // Ordered and received: stock 1,000 INR (12.05 USD at 83) against GR/IR; then full.
    ok(&mut k, &convert("JIT-1", d(2026, 11, 10), "RQ0000001"));
    let gr = receive(&mut k, "JIT-1", "10", d(2026, 11, 12));
    assert_eq!(postings(&gr), want(&[("441400", "1000", "1000", "12.05"), ("270200", "-1000", "-1000", "-12.05")]));
    let doc = ok(&mut k, &signal("KB-1", 1, d(2026, 11, 12), Status::Full));
    assert!(doc.lines.is_empty());
    assert_eq!(kanban::status(&k.state, "KB-1", 1), Status::Full);

    // KB-2: 10 X in storage location 0001 (initial entry 561, 1,000 INR); container empty,
    // then full: 4 moved from 0001 to SA01, quantity only (no ledger line).
    let entry = ledger_kernel::stock_types::StockMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 11, 1),
        material: s("X"),
        plant: s(PLANT),
        quantity: dec("10"),
        storage_location: Some(s("0001")),
        stock_type: StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: Some(dec("1000")),
        cost_center: None,
        account: None,
        reason: None,
    };
    ok(&mut k, &Request::Logistics(LogisticsRequest::StockMovement(Box::new(entry))));
    let doc = ok(&mut k, &signal("KB-2", 1, d(2026, 11, 13), Status::Empty));
    assert!(doc.lines.is_empty() && rec(&doc).requisitions.is_empty() && rec(&doc).planned.is_empty());
    let doc = ok(&mut k, &signal("KB-2", 1, d(2026, 11, 13), Status::Full));
    assert!(doc.lines.is_empty());
    let bucket = |sloc: &str| k.state.logistics.stock.get(&StockKey::new("X", PLANT, sloc, StockType::Unrestricted)).copied().unwrap_or_default();
    assert_eq!((bucket("0001"), bucket("SA01")), (dec("6"), dec("4")));

    // KB-3 empty on 14 Nov: firm planned order PL2 for 5 Y available 17 Nov (start 16 Nov),
    // requiring X 10 on 16 Nov.
    let doc = ok(&mut k, &signal("KB-3", 1, d(2026, 11, 14), Status::Empty));
    let p = &rec(&doc).planned[0];
    assert_eq!(
        (p.number.as_str(), p.material.as_str(), p.quantity, p.start, p.available, p.firm),
        ("PL0000002", "Y", dec("5"), d(2026, 11, 16), d(2026, 11, 17), true)
    );
    assert_eq!(
        p.components,
        vec![DependentReq { material: s("X"), plant: s(PLANT), segment: Segment::Plant, quantity: dec("10"), date: d(2026, 11, 16) }]
    );
    assert_eq!(k.state.planning.kanban.get(&(s("KB-3"), 1)).and_then(|c| c.proposal.clone()), Some(s("PL0000002")));
}

/// PLN-082, planned order → requisition → purchase order priced by the vendor's conditions.
/// Material X is planned with planned orders for external procurement: a requirement of 100 on
/// 20 November gives planned order of 100. 60 of it become a requisition (the planned order
/// keeps 40), then the rest (the planned order goes). Price record of V-2 for X: 100, from
/// 50 pieces 95, discount 2 %:
/// - requisition of 60 into PO-X1: 60 x 95 = 5,700 less 114 = 5,586 (93.10 each); its receipt
///   on 10 November: Dr stock 441400 5,586 (USD 67.30 at 83) / Cr GR/IR 270200.
/// - with `source_price_only`, the requisition of 40 into PO-X2 at the source's 100.
/// - a source naming quantity contract K-1 (X at 80): requisition RQ-K of 10 becomes a release
///   order line of K-1 at 80.
#[test]
fn planning_082_planned_order_to_requisition_to_priced_order() {
    use ledger_kernel::planning::convert::{ManualRequisition, PlannedToRequisition};
    use ledger_kernel::purchasing::*;
    let mut k = small();
    set(&mut k, |m| m.external_planned_orders = true);
    pirs(&mut k, &[("D1", d(2026, 11, 20), "100")]);
    let r = run(&mut k, d(2026, 11, 1));
    let p = r.planned.iter().find(|p| p.material == "X").cloned().expect("planned order");
    assert_eq!((p.kind, p.quantity), (PlannedKind::External, dec("100")));
    let to_req = |q: Option<&str>| {
        planning(PlanningRequest::PlannedToRequisition(PlannedToRequisition {
            planned: p.number.clone(),
            date: d(2026, 11, 2),
            quantity: q.map(dec),
        }))
    };
    let r1 = rec(&ok(&mut k, &to_req(Some("60")))).clone();
    assert_eq!(k.state.planning.planned[&p.number].open(), dec("40"));
    let q1 = r1.requisitions[0].clone();
    assert_eq!((q1.material.as_str(), q1.quantity, q1.vendor.as_deref(), q1.firm), ("X", dec("60"), Some("V-2"), true));
    let r2 = rec(&ok(&mut k, &to_req(None))).clone();
    assert!(!k.state.planning.planned.contains_key(&p.number));
    let q2 = r2.requisitions[0].clone();
    assert_eq!(q2.quantity, dec("40"));
    assert!(matches!(k.execute(&to_req(None)), Err(Rejection::Planning { .. })));

    k.config.inventory.purchasing.prices.push(PriceRecord {
        vendor: s("V-2"),
        material: s("X"),
        plant: None,
        currency: s("INR"),
        valid_from: d(2026, 11, 1),
        valid_to: None,
        price: dec("100"),
        scales: vec![Scale { from: dec("50"), rate: dec("95") }],
        conditions: vec![PriceCondition { kind: s("DISC"), basis: ConditionBasis::Percent, rate: dec("-2"), scales: vec![] }],
        delivery_costs: vec![],
    });
    ok(&mut k, &convert("PO-X1", d(2026, 11, 3), &q1.number));
    assert_eq!(k.state.logistics.orders["PO-X1"].lines[0].price, dec("93.1"));
    let gr = receive(&mut k, "PO-X1", "60", d(2026, 11, 10));
    assert_eq!(postings(&gr), want(&[("441400", "5586", "5586", "67.30"), ("270200", "-5586", "-5586", "-67.30")]));
    k.config.planning.source_price_only = true;
    ok(&mut k, &convert("PO-X2", d(2026, 11, 3), &q2.number));
    assert_eq!(k.state.logistics.orders["PO-X2"].lines[0].price, dec("100"));
    k.config.planning.source_price_only = false;

    let contract = Agreement {
        number: s("K-1"),
        kind: AgreementKind::QuantityContract,
        date: d(2026, 11, 1),
        vendor: s("V-2"),
        vendor_account: s("220900"),
        currency: s("INR"),
        valid_from: d(2026, 11, 1),
        valid_to: d(2026, 12, 31),
        target_value: None,
        terms: None,
        items: vec![AgreementItem {
            item: 10,
            material: s("X"),
            plant: None,
            quantity: dec("1000"),
            price: dec("80"),
            conditions: vec![],
            delivery_costs: vec![],
            tax_code: None,
            schedule: vec![],
        }],
    };
    ok(&mut k, &Request::Logistics(LogisticsRequest::Purchasing(Box::new(PurchasingRequest::Agreement(Box::new(contract))))));
    if let Some(src) = k.config.planning.sources.iter_mut().find(|x| x.material == "X") {
        src.agreement = Some(s("K-1"));
    }
    let manual = ManualRequisition {
        number: s("RQ-K"),
        date: d(2026, 11, 4),
        material: Some(s("X")),
        plant: s(PLANT),
        quantity: dec("10"),
        delivery: d(2026, 11, 15),
        vendor: None,
        purchase: RequisitionPurchase::default(),
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    };
    ok(&mut k, &planning(PlanningRequest::Requisition(Box::new(manual))));
    ok(&mut k, &convert("PO-X3", d(2026, 11, 5), "RQ-K"));
    assert_eq!(k.state.logistics.orders["PO-X3"].lines[0].price, dec("80"));
    assert_eq!(release_of(&k.state, "PO-X3/10"), Some(&ReleaseLink { agreement: s("K-1"), item: 10 }));
}
