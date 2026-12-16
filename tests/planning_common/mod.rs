//! Test company for the production-planning tests (the production planning spec): the sales test
//! company (customers, FG-1 headbox, pricing) plus the planning master data of a headbox
//! built to order. Every expected number in the tests is worked out by hand in a comment.
#![allow(dead_code)]

#[path = "../sales_common/mod.rs"]
pub mod salesc;

use ledger_kernel::planning::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

pub use salesc::{d, s, PLANT};

/// A material from data (fields other areas add keep their defaults).
pub fn material(description: &str, class: &str) -> Material {
    serde_json::from_value(serde_json::json!({ "description": description, "valuation_class": class })).unwrap_or_else(|e| panic!("{e}"))
}

pub fn mp(material: &str, procurement: Procurement) -> MaterialPlanning {
    MaterialPlanning { material: s(material), plant: s(PLANT), procurement, ..MaterialPlanning::default() }
}

pub fn bi(item: u32, component: &str, qty: &str) -> BomItem {
    BomItem { item, component: s(component), quantity: dec(qty), cost_pct: Decimal::ONE_HUNDRED, ..BomItem::default() }
}

pub fn bom(material: &str, base: &str, items: Vec<BomItem>) -> Bom {
    Bom { material: s(material), plant: s(PLANT), base_quantity: dec(base), alternative: 1, items, ..Bom::default() }
}

pub fn source(material: &str, vendor: &str, price: &str, fixed: bool) -> Source {
    Source {
        material: s(material),
        plant: s(PLANT),
        vendor: s(vendor),
        vendor_account: s("220900"),
        price: dec(price),
        currency: s("INR"),
        valid_from: None,
        valid_to: None,
        fixed,
        agreement: None,
        schedule_lines: false,
    }
}

/// The headbox FG-1 (made to order) and its structure:
///
/// ```text
/// FG-1 headbox (in-house 20 d, receipt 2 d, make-to-order)
///   10 SL-1 slice lip x 1         in-house 10 d + 1 d, assembly scrap 10 %, fixed lot 5
///        10 STL steel x 2 (5 % component scrap)
///   20 FRM frame x 1              phantom
///        10 BLT bolts x 40 (10 % component scrap)
///        20 PLT plate x 4
///   30 DRV drive x 1              bought, 60 d + 2 d, long lead, fixed source V-1
///   40 PLT plate x 2              subcontracted at V-3, 7 d + 1 d
///        10 STL steel x 3
///   50 text item
/// STL steel (kg): bought 15 d + 1 d, weekly lots rounded to 10, safety stock 20, source V-2
/// BLT bolts: bought 5 d, lot for lot
/// ```
pub fn cfg() -> Config {
    let mut c = salesc::cfg();
    for (m, desc) in [
        ("SL-1", "Slice lip"),
        ("FRM", "Headbox frame (phantom)"),
        ("BLT", "Bolt M16"),
        ("PLT", "Side plate"),
        ("STL", "Steel sheet (kg)"),
        ("DRV", "Drive unit"),
        ("FG-9", "Old headbox model"),
    ] {
        c.materials.insert(s(m), material(desc, "RAW"));
    }
    let p = &mut c.planning;
    p.special_procurement.insert(s("30"), SpecialProcurement { description: s("Subcontracting"), kind: SpecialKind::Subcontracting });
    p.special_procurement.insert(s("50"), SpecialProcurement { description: s("Phantom assembly"), kind: SpecialKind::Phantom });
    p.special_procurement
        .insert(s("40"), SpecialProcurement { description: s("Transfer from P2"), kind: SpecialKind::StockTransfer { from_plant: s("P2") } });
    let collective = |mut m: MaterialPlanning| {
        m.requirements = ReqKind::Collective;
        m
    };
    p.materials = vec![
        MaterialPlanning { strategy: Strategy::MakeToOrder, in_house_days: 20, gr_days: 2, ..mp("FG-1", Procurement::InHouse) },
        collective(MaterialPlanning {
            in_house_days: 10,
            gr_days: 1,
            assembly_scrap_pct: dec("10"),
            lot: LotSize { kind: LotKind::Fixed(dec("5")), ..LotSize::default() },
            ..mp("SL-1", Procurement::InHouse)
        }),
        MaterialPlanning { special: Some(s("50")), ..mp("FRM", Procurement::InHouse) },
        collective(MaterialPlanning { delivery_days: 5, ..mp("BLT", Procurement::External) }),
        collective(MaterialPlanning {
            special: Some(s("30")),
            delivery_days: 7,
            gr_days: 1,
            vendor: Some(s("V-3")),
            ..mp("PLT", Procurement::External)
        }),
        collective(MaterialPlanning {
            delivery_days: 15,
            gr_days: 1,
            safety_stock: dec("20"),
            lot: LotSize { kind: LotKind::Period(Period::Week), rounding: dec("10"), ..LotSize::default() },
            ..mp("STL", Procurement::External)
        }),
        collective(MaterialPlanning { delivery_days: 60, gr_days: 2, long_lead: true, ..mp("DRV", Procurement::External) }),
    ];
    let scrap = |mut i: BomItem, pct: &str| {
        i.scrap_pct = dec(pct);
        i
    };
    let text = BomItem { category: ItemCategory::Text, ..bi(50, "BLT", "0") };
    p.boms = vec![
        bom("FG-1", "1", vec![bi(10, "SL-1", "1"), bi(20, "FRM", "1"), bi(30, "DRV", "1"), bi(40, "PLT", "2"), text]),
        bom("SL-1", "1", vec![scrap(bi(10, "STL", "2"), "5")]),
        bom("FRM", "1", vec![scrap(bi(10, "BLT", "40"), "10"), bi(20, "PLT", "4")]),
        bom("PLT", "1", vec![bi(10, "STL", "3")]),
    ];
    p.sources = vec![source("DRV", "V-1", "250000", true), source("STL", "V-2", "90", false)];
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    salesc::ok(k, r)
}

pub fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    salesc::refused(k, r)
}

pub fn planning(r: PlanningRequest) -> Request {
    Request::Planning(r)
}

pub fn run_req(date: Date) -> Request {
    planning(PlanningRequest::Run(Run { date, plant: None, materials: vec![], segments: vec![], long_lead_only: false, master_schedule_only: false }))
}

pub fn run(k: &mut Kernel, date: Date) -> PlanningRecord {
    let doc = ok(k, &run_req(date));
    assert!(doc.lines.is_empty(), "a planning document has no ledger lines");
    rec(&doc).clone()
}

pub fn rec(doc: &Document) -> &PlanningRecord {
    doc.planning.as_deref().unwrap_or_else(|| panic!("no planning record on {}", doc.number))
}

pub fn dep(material: &str, segment: Segment, qty: &str, date: Date) -> DependentReq {
    DependentReq { material: s(material), plant: s(PLANT), segment, quantity: dec(qty), date }
}

/// Planned order as the run creates it (not firm, nothing converted).
#[allow(clippy::too_many_arguments)]
pub fn pl(
    number: &str,
    material: &str,
    segment: Segment,
    qty: &str,
    scrap: &str,
    dates: (Date, Date, Date),
    components: Vec<DependentReq>,
) -> PlannedOrder {
    PlannedOrder {
        number: s(number),
        material: s(material),
        plant: s(PLANT),
        segment,
        kind: PlannedKind::InHouse,
        quantity: dec(qty),
        scrap: dec(scrap),
        start: dates.0,
        finish: dates.1,
        available: dates.2,
        firm: false,
        converted: Decimal::ZERO,
        components,
        parent: None,
        production_plant: None,
    }
}

/// Requisition as the run creates it.
pub fn rq(
    number: &str,
    material: &str,
    kind: RequisitionKind,
    qty: &str,
    dates: (Date, Date, Date),
    vendor: Option<&str>,
    components: Vec<DependentReq>,
) -> Requisition {
    Requisition {
        number: s(number),
        material: s(material),
        plant: s(PLANT),
        segment: Segment::Plant,
        kind,
        quantity: dec(qty),
        release: dates.0,
        delivery: dates.1,
        available: dates.2,
        vendor: vendor.map(s),
        firm: false,
        ordered: Decimal::ZERO,
        components,
        parent: None,
        purchase: None,
    }
}

/// Stock of a material in P1 by an initial entry (movement 561) on 1 Apr 2026.
pub fn stock(k: &mut Kernel, material: &str, qty: &str, value: &str) {
    salesc::stock(k, material, qty, value);
}
