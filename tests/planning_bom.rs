//! Production planning: bills of material, work centres and routings
//! (the production planning spec PLN-008, PLN-009, PLN-011, PLN-020…PLN-036, PLN-040…PLN-048). The explosion
//! results are asserted item by item.

mod planning_common;
use ledger_kernel::planning::bom::{self, ComponentKind, ComponentReq, OutputReq, Purpose};
use ledger_kernel::planning::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use planning_common::*;
use rust_decimal::Decimal;

fn comp(item: u32, material: &str, qty: &str, kind: ComponentKind) -> ComponentReq {
    ComponentReq {
        item,
        material: s(material),
        plant: s(PLANT),
        quantity: dec(qty),
        kind,
        operation: None,
        lead_offset_days: 0,
        storage_location: None,
        backflush: false,
        cost_pct: Decimal::ONE_HUNDRED,
        special: None,
        via: vec![],
    }
}

/// Roll RL: in-house, assembly scrap 20 %; production list alternative 1 (base 2, up to a
/// lot of 9.999, valid to 31 May 2027) with every item kind; alternative 2 from a lot of
/// 10; alternative 3 from 1 Jun 2027; a costing list; an order list for sales order SO-9/10.
fn rl_cfg() -> Config {
    let mut c = cfg();
    for (m, desc) in [("RL", "Press roll"), ("COP", "Co-product"), ("BYP", "By-product")] {
        c.materials.insert(s(m), material(desc, "RAW"));
    }
    let p = &mut c.planning;
    p.materials.push(MaterialPlanning { assembly_scrap_pct: dec("20"), ..mp("RL", Procurement::InHouse) });
    let with = |mut i: BomItem, f: &dyn Fn(&mut BomItem)| {
        f(&mut i);
        i
    };
    let items = vec![
        with(bi(10, "STL", "0"), &|i| i.category = ItemCategory::VariableSize { pieces: dec("2"), sizes: vec![dec("2.0"), dec("1.5")] }),
        with(bi(20, "BLT", "5"), &|i| i.fixed_quantity = true),
        with(bi(30, "PLT", "1"), &|i| {
            i.net_scrap = true;
            i.operation_scrap_pct = dec("10");
            i.scrap_pct = dec("5");
        }),
        bi(40, "DRV", "1"),
        with(bi(50, "SL-1", "1"), &|i| {
            i.alt_group = Some(s("A"));
            i.probability_pct = Some(dec("60"));
        }),
        with(bi(60, "FG-9", "1"), &|i| {
            i.alt_group = Some(s("A"));
            i.probability_pct = Some(dec("40"));
        }),
        with(bi(70, "COP", "-1"), &|i| i.co_product = true),
        bi(80, "BYP", "-0.5"),
        with(bi(90, "DRV", "1"), &|i| i.provision = Provision::Customer),
        with(bi(100, "BLT", "10"), &|i| i.bulk = true),
        with(bi(110, "STL", "2"), &|i| i.category = ItemCategory::NonStock),
        with(bi(120, "BLT", "1"), &|i| i.valid_to = Some(d(2026, 12, 31))),
        with(bi(130, "PLT", "1"), &|i| {
            i.operation = Some(20);
            i.lead_offset_days = 3;
            i.storage_location = Some(s("0002"));
            i.backflush = true;
        }),
        with(bi(140, "BLT", "0"), &|i| i.category = ItemCategory::Text),
    ];
    let mut alt1 = bom("RL", "2", items);
    alt1.lot_to = Some(dec("9.999"));
    alt1.valid_to = Some(d(2027, 5, 31));
    let mut alt2 = bom("RL", "1", vec![bi(10, "DRV", "1")]);
    alt2.alternative = 2;
    alt2.lot_from = Some(dec("10"));
    let mut alt3 = bom("RL", "1", vec![bi(10, "STL", "4")]);
    alt3.alternative = 3;
    alt3.valid_from = Some(d(2027, 6, 1));
    let mut costing = bom("RL", "1", vec![bi(10, "STL", "1")]);
    costing.usage = BomUsage::Costing;
    let mut order = bom("RL", "1", vec![bi(10, "BLT", "7")]);
    order.segment = Some(Segment::SalesOrder { order: s("SO-9"), item: 10 });
    p.boms.extend([alt1, alt2, alt3, costing, order]);
    c
}

#[test]
fn planning_021_036_explosion_of_every_item_kind() {
    let c = rl_cfg();
    check_config(&c).unwrap_or_else(|e| panic!("{e}"));
    // Yield 3, assembly scrap 20 % = 0.6, total 3.6, base 2.
    let e = bom::explode(&c, "RL", PLANT, dec("3"), d(2026, 12, 15), &Segment::Plant, Purpose::Production).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((e.alternative, e.order_bom, e.yield_quantity, e.scrap, e.total()), (Some(1), false, dec("3"), dec("0.6"), dec("3.6")));
    let mut provided = comp(90, "DRV", "1.8", ComponentKind::Provided);
    provided.cost_pct = Decimal::ZERO;
    let mut at_op = comp(130, "PLT", "1.8", ComponentKind::Stock);
    at_op.operation = Some(20);
    at_op.lead_offset_days = 3;
    at_op.storage_location = Some(s("0002"));
    at_op.backflush = true;
    assert_eq!(
        e.components,
        vec![
            // 2 pieces x 2.0 x 1.5 = 6 per 2 rolls: 6 x 3.6 / 2 = 10.8.
            comp(10, "STL", "10.8", ComponentKind::Stock),
            // Fixed quantity.
            comp(20, "BLT", "5", ComponentKind::Stock),
            // Net scrap: 1 x 3 / 2 = 1.5, operation scrap 10 % = 1.65, component scrap 5 %
            // = 1.7325, rounded up 1.733.
            comp(30, "PLT", "1.733", ComponentKind::Stock),
            comp(40, "DRV", "1.8", ComponentKind::Stock),
            // Alternative group A: 1.8 x 60 % and x 40 %.
            comp(50, "SL-1", "1.08", ComponentKind::Stock),
            comp(60, "FG-9", "0.72", ComponentKind::Stock),
            provided,
            comp(100, "BLT", "18", ComponentKind::Bulk),
            comp(110, "STL", "3.6", ComponentKind::NonStock),
            // Valid until 31 Dec: still in on 15 Dec.
            comp(120, "BLT", "1.8", ComponentKind::Stock),
            at_op,
        ]
    );
    assert_eq!(
        e.outputs,
        vec![
            OutputReq { item: 70, material: s("COP"), quantity: dec("1.8"), co_product: true },
            OutputReq { item: 80, material: s("BYP"), quantity: dec("0.9"), co_product: false },
        ]
    );
    // On 5 Jan the item valid to 31 Dec is gone.
    let e = bom::explode(&c, "RL", PLANT, dec("3"), d(2027, 1, 5), &Segment::Plant, Purpose::Production).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!e.components.iter().any(|x| x.item == 120));
}

#[test]
fn planning_011_020_022_023_032_selection_of_the_list() {
    let c = rl_cfg();
    let ex = |q: &str, date: Date, seg: Segment, purpose: Purpose| {
        let e = bom::explode(&c, "RL", PLANT, dec(q), date, &seg, purpose).unwrap_or_else(|e| panic!("{e:?}"));
        (e.alternative, e.order_bom, e.components.iter().map(|x| (x.material.clone(), x.quantity)).collect::<Vec<_>>())
    };
    // Lot size: yield 10 + 2 scrap = 12 is above 9.999: alternative 2 (12 drives).
    assert_eq!(ex("10", d(2026, 12, 15), Segment::Plant, Purpose::Production), (Some(2), false, vec![(s("DRV"), dec("12"))]));
    // Date: from 1 Jun 2027 alternative 1 has expired, alternative 3 applies (4 x 3.6).
    assert_eq!(ex("3", d(2027, 7, 1), Segment::Plant, Purpose::Production), (Some(3), false, vec![(s("STL"), dec("14.4"))]));
    // Costing takes the costing list first.
    assert_eq!(ex("3", d(2026, 12, 15), Segment::Plant, Purpose::Costing), (Some(1), false, vec![(s("STL"), dec("3.6"))]));
    // The order list of the sales-order item (7 x 3.6 = 25.2).
    let so = Segment::SalesOrder { order: s("SO-9"), item: 10 };
    assert_eq!(ex("3", d(2026, 12, 15), so, Purpose::Production), (Some(1), true, vec![(s("BLT"), dec("25.2"))]));
    // A list not released for production is skipped for production, used for planning.
    let mut c2 = rl_cfg();
    for b in
        c2.planning.boms.iter_mut().filter(|b| b.material == "RL" && b.alternative == 1 && b.usage == BomUsage::Production && b.segment.is_none())
    {
        b.status.production = false;
    }
    let e = bom::explode(&c2, "RL", PLANT, dec("3"), d(2026, 12, 15), &Segment::Plant, Purpose::Production).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(e.alternative, None);
    let e = bom::explode(&c2, "RL", PLANT, dec("3"), d(2026, 12, 15), &Segment::Plant, Purpose::Planning).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(e.alternative, Some(1));
    // Production version: version 0001 = list 2 and routing 2 for any lot.
    let mut c3 = rl_cfg();
    if let Some(m) = c3.planning.materials.iter_mut().find(|m| m.material == "RL") {
        m.selection = Selection::ProductionVersion;
    }
    c3.planning.versions.push(ProductionVersion {
        material: s("RL"),
        plant: s(PLANT),
        version: s("0001"),
        bom_alternative: 2,
        routing_alternative: 2,
        lot_from: None,
        lot_to: None,
        valid_from: None,
        valid_to: None,
    });
    let e = bom::explode(&c3, "RL", PLANT, dec("3"), d(2026, 12, 15), &Segment::Plant, Purpose::Production).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((e.alternative, e.components.len()), (Some(2), 1));
}

#[test]
fn planning_025_031_multi_level_low_level_codes_and_cycles() {
    let c = cfg();
    let codes = bom::low_level_codes(&c).unwrap_or_else(|e| panic!("{e:?}"));
    let want: Vec<(&str, u32)> = vec![("BLT", 2), ("DRV", 1), ("FG-1", 0), ("FRM", 1), ("PLT", 2), ("SL-1", 1), ("STL", 3)];
    assert_eq!(codes.iter().map(|(m, l)| (m.as_str(), *l)).collect::<Vec<_>>(), want);
    // Multi-level for one headbox: the slice lip (in-house) is exploded for its 1 + 0.1 scrap:
    // steel 1.1 x 2 x 1.05 = 2.31; bought parts stop; the phantom frame is passed through.
    let lines = bom::explode_all(&c, "FG-1", PLANT, dec("1"), d(2026, 12, 1), &Segment::Plant).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<(u32, &str, &str, Decimal, Vec<String>)> =
        lines.iter().map(|l| (l.level, l.parent.as_str(), l.component.material.as_str(), l.component.quantity, l.component.via.clone())).collect();
    assert_eq!(
        got,
        vec![
            (1, "FG-1", "SL-1", dec("1"), vec![]),
            (2, "SL-1", "STL", dec("2.31"), vec![]),
            (1, "FG-1", "BLT", dec("44"), vec![s("FRM")]),
            (1, "FG-1", "PLT", dec("4"), vec![s("FRM")]),
            (1, "FG-1", "DRV", dec("1"), vec![]),
            (1, "FG-1", "PLT", dec("2"), vec![]),
        ]
    );
    // A list containing itself below is refused (configuration check and the run).
    let mut bad = cfg();
    if let Some(b) = bad.planning.boms.iter_mut().find(|b| b.material == "FRM") {
        b.items.push(bi(30, "FG-1", "1"));
    }
    assert!(check_config(&bad).is_err_and(|e| e.contains("contains itself")));
    let mut k = Kernel::new(bad);
    let e = refused(&mut k, &run_req(d(2026, 11, 2)));
    assert!(matches!(e, Rejection::Planning { ref reason, .. } if reason.contains("contains itself")));
    // Other configuration errors.
    let mut c = cfg();
    if let Some(b) = c.planning.boms.iter_mut().find(|b| b.material == "SL-1") {
        b.items[0].operation_scrap_pct = dec("5");
    }
    assert!(check_config(&c).is_err_and(|e| e.contains("operation scrap needs net scrap")));
    let mut c = cfg();
    c.planning.boms[0].items[1].alt_group = Some(s("B"));
    c.planning.boms[0].items[1].probability_pct = Some(dec("90"));
    assert!(check_config(&c).is_err_and(|e| e.contains("adds up to 90")));
}

fn routing_cfg() -> Config {
    let mut c = rl_cfg();
    let p = &mut c.planning;
    let v = |name: &str, act: &str, per_lot: bool| StandardValue { name: s(name), activity: s(act), per_lot };
    p.work_centers.insert(
        s("WC-ROLL"),
        WorkCenter {
            plant: s(PLANT),
            cost_center: s("CC-ROLL"),
            cost_center_changes: vec![(d(2027, 1, 1), s("CC-ROLL2"))],
            values: vec![v("setup", "SET", true), v("machine", "MCH", false), v("labour", "LAB", false)],
            backflush: true,
        },
    );
    let key = |costing: bool, external: bool| ControlKey { costing, confirmation: Confirmation::Optional, external, auto_receipt: false };
    p.control_keys.insert(s("K-OPT"), key(true, false));
    p.control_keys.insert(s("K-EXT"), key(true, true));
    p.control_keys.insert(s("INSP"), key(false, false));
    let op = |n: u32, ck: &str, base: &str, values: &[&str]| Operation {
        number: n,
        work_center: Some(s("WC-ROLL")),
        control_key: s(ck),
        base_quantity: dec(base),
        values: values.iter().map(|x| dec(x)).collect(),
        external: None,
        sequence: SequenceKind::Standard,
        rework: false,
        scrap_pct: Decimal::ZERO,
    };
    let mut alt_seq = op(30, "K-OPT", "1", &["5", "5", "5"]);
    alt_seq.sequence = SequenceKind::Alternative;
    let mut ext = op(40, "K-EXT", "1", &[]);
    ext.work_center = None;
    ext.external = Some(ExternalProcessing { vendor: s("V-3"), price: dec("1200"), currency: s("INR"), delivery_days: 4 });
    p.routings.push(Routing {
        material: s("RL"),
        plant: s(PLANT),
        alternative: 1,
        lot_from: None,
        lot_to: None,
        valid_from: None,
        valid_to: None,
        operations: vec![
            op(10, "K-OPT", "1", &["2", "1.5", "3"]),
            op(20, "K-OPT", "10", &["0", "25", "0"]),
            alt_seq,
            ext,
            op(50, "INSP", "1", &["1", "1", "1"]),
        ],
    });
    c
}

#[test]
fn planning_040_048_routing_activities_and_backflush() {
    let c = routing_cfg();
    check_config(&c).unwrap_or_else(|e| panic!("{e}"));
    // Order total 3.6 on 15 Dec: op 10 setup 2 once, machine 1.5 x 3.6 = 5.4, labour 3 x 3.6
    // = 10.8; op 20 machine 25 x 3.6 / 10 = 9; op 30 is an alternative sequence (not costed);
    // op 40 external at V-3; op 50 is not costing relevant.
    let r = bom::activities(&c, "RL", PLANT, dec("3.6"), d(2026, 12, 15), true).unwrap_or_else(|e| panic!("{e:?}"));
    let acts: Vec<(u32, &str, &str, Decimal)> =
        r.activities.iter().map(|a| (a.operation, a.cost_center.as_str(), a.activity.as_str(), a.quantity)).collect();
    assert_eq!(
        acts,
        vec![
            (10, "CC-ROLL", "SET", dec("2")),
            (10, "CC-ROLL", "MCH", dec("5.4")),
            (10, "CC-ROLL", "LAB", dec("10.8")),
            (20, "CC-ROLL", "MCH", dec("9")),
        ]
    );
    let totals: Vec<_> = r.totals().into_iter().collect();
    assert_eq!(totals, vec![((s("CC-ROLL"), s("LAB")), dec("10.8")), ((s("CC-ROLL"), s("MCH")), dec("14.4")), ((s("CC-ROLL"), s("SET")), dec("2"))]);
    assert_eq!(r.external.len(), 1);
    let x = &r.external[0];
    assert_eq!(
        (x.operation, x.vendor.as_str(), x.quantity, x.price, x.base_quantity, x.delivery_days),
        (40, "V-3", dec("3.6"), dec("1200"), dec("1"), 4)
    );
    // Without the costing filter the inspection operation is included; from 1 Jan the work
    // centre belongs to CC-ROLL2.
    let r = bom::activities(&c, "RL", PLANT, dec("3.6"), d(2027, 1, 5), false).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(r.activities.len(), 7);
    assert!(r.activities.iter().all(|a| a.cost_center == "CC-ROLL2"));
    // Backflush: the item flag; the material "work centre decides" with the operation's work
    // centre backflushing; no operation, no backflush.
    let mut c = routing_cfg();
    if let Some(m) = c.planning.materials.iter_mut().find(|m| m.material == "PLT") {
        m.backflush = Backflush::WorkCenter;
    }
    let routing = bom::select_routing(&c, "RL", PLANT, dec("3.6"), d(2026, 12, 15));
    let e = bom::explode(&c, "RL", PLANT, dec("3"), d(2026, 12, 15), &Segment::Plant, Purpose::Production).unwrap_or_else(|e| panic!("{e:?}"));
    let flags: Vec<(u32, bool)> = e.components.iter().filter(|x| x.material == "PLT").map(|x| (x.item, bom::backflushed(&c, x, routing))).collect();
    assert_eq!(flags, vec![(30, false), (130, true)]);
    let mut op_plt = e.components.iter().find(|x| x.item == 30).cloned().unwrap_or_else(|| panic!("item 30"));
    op_plt.operation = Some(10);
    assert!(bom::backflushed(&c, &op_plt, routing));
}

/// PLN-044: operation scrap. Operation 10 loses 10 %: the operations after it work 90 % of
/// the order quantity.
#[test]
fn planning_044_operation_scrap_reduces_the_following_operations() {
    let mut c = routing_cfg();
    if let Some(o) = c.planning.routings.first_mut().and_then(|r| r.operations.first_mut()) {
        o.scrap_pct = dec("10");
    }
    // Order total 3.6: op 10 works 3.6 (setup 2, machine 1.5 x 3.6 = 5.4, labour 3 x 3.6 =
    // 10.8); op 20 works 3.6 - 0.36 = 3.24 (machine 25 x 3.24 / 10 = 8.1); the external
    // op 40 is bought for 3.24.
    let r = bom::activities(&c, "RL", PLANT, dec("3.6"), d(2026, 12, 15), true).unwrap_or_else(|e| panic!("{e:?}"));
    let acts: Vec<(u32, &str, Decimal)> = r.activities.iter().map(|a| (a.operation, a.activity.as_str(), a.quantity)).collect();
    assert_eq!(acts, vec![(10, "SET", dec("2")), (10, "MCH", dec("5.4")), (10, "LAB", dec("10.8")), (20, "MCH", dec("8.1"))]);
    assert_eq!(r.external.iter().map(|x| (x.operation, x.quantity)).collect::<Vec<_>>(), vec![(40, dec("3.24"))]);
    // Planned cost of the external operation follows: 1,200 x 3.24 = 3,888 instead of 4,320.
    let x = &r.external[0];
    assert_eq!(x.price * x.quantity / x.base_quantity, dec("3888"));
    // A scrap of 100 % or more is refused.
    if let Some(o) = c.planning.routings.first_mut().and_then(|r| r.operations.first_mut()) {
        o.scrap_pct = dec("100");
    }
    let e = bom::activities(&c, "RL", PLANT, dec("3.6"), d(2026, 12, 15), true).err();
    assert!(matches!(e, Some(Rejection::Planning { reason, .. }) if reason == "operation 10: scrap must lie from 0 to below 100 %"));
}
