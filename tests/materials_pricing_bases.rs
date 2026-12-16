//! materials (the materials spec MAT-154a to MAT-154c): purchasing conditions and planned delivery
//! costs calculated by per mille, gross and net weight, volume, number of shipping units,
//! distance and a two-dimensional scale (gross weight x distance). Price conditions go into the
//! net price (stock and GR/IR); each delivery cost goes to its own clearing account at the
//! receipt (freight 273200, other costs 273400). Every amount is worked out by hand; the audit
//! runs after each step. USD 83 INR in November.
//!
//! M-100 measures: gross 2.5 kg, net 2 kg, 0.01 m3, 24 pieces per pallet.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::pricing_bases::{Dimension, Grid, GridStep, MaterialMeasures};
use ledger_kernel::purchasing::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn with_measures() -> Config {
    let mut c = cfg();
    c.logistics.measures.insert(
        s("M-100"),
        MaterialMeasures {
            gross_weight: Some(dec("2.5")),
            net_weight: Some(dec("2")),
            volume: Some(dec("0.01")),
            per_shipping_unit: Some(dec("24")),
        },
    );
    for (k, acc) in [("DST", "273200"), ("VOL", "273200"), ("PAL", "273400"), ("INS", "273400")] {
        c.logistics.conditions.insert(s(k), CostCondition { description: s(k), clearing_account: s(acc) });
    }
    c
}

fn cond(kind: &str, basis: ConditionBasis, rate: &str) -> PriceCondition {
    PriceCondition { kind: s(kind), basis, rate: dec(rate), scales: vec![] }
}

fn priced(o: PurchaseOrder, items: &[u32]) -> Request {
    Request::Logistics(LogisticsRequest::Purchasing(Box::new(PurchasingRequest::Order(Box::new(PricedOrder {
        order: o,
        priced: items.to_vec(),
        releases: vec![],
    })))))
}

/// MAT-154a: 60 pieces M-100 at 100 = 6,000 from a price record with insurance 2 per mille
/// (+12), a discount of 0.50 per kg net weight (120 kg: -60), a surcharge of 0.20 per kg gross
/// weight (150 kg: +30), 30 per m3 (0.6 m3: +18) and 15 per pallet (60 / 24 = 2.5, rounded up
/// to 3 pallets: +45). Net 6,045 = 100.75 per piece: stock Dr 6,045 / GR/IR Cr 6,045, invoice
/// GR/IR Dr 6,045 / vendor Cr 6,045.
#[test]
fn materials_154a_price_conditions_by_weight_volume_per_mille_and_shipping_units() {
    let mut c = with_measures();
    c.inventory.purchasing.prices = vec![PriceRecord {
        vendor: s("V-1"),
        material: s("M-100"),
        plant: None,
        currency: s("INR"),
        valid_from: nov(1),
        valid_to: Some(de(31)),
        price: dec("100"),
        scales: vec![],
        conditions: vec![
            cond("INS", ConditionBasis::PerMille, "2"),
            cond("NWD", ConditionBasis::NetWeight, "-0.5"),
            cond("GWS", ConditionBasis::GrossWeight, "0.2"),
            cond("VOL", ConditionBasis::Volume, "30"),
            cond("PAL", ConditionBasis::ShippingUnits, "15"),
        ],
        delivery_costs: vec![],
    }];
    let mut k = Kernel::new(c);
    let p = determine(&k.config, &order("PO-X", "V-1", "INR", nov(10), vec![]), &ol(10, "M-100", "60", "0")).expect("price");
    assert_eq!(
        p.conditions,
        vec![(s("INS"), dec("12")), (s("NWD"), dec("-60")), (s("GWS"), dec("30")), (s("VOL"), dec("18")), (s("PAL"), dec("45"))]
    );
    assert_eq!((p.gross_value, p.net_value), (dec("6000"), dec("6045")));
    ok(&mut k, &priced(order("PO-1600", "V-1", "INR", nov(10), vec![ol(10, "M-100", "60", "0")]), &[10]));
    let (_, l) = k.state.logistics.order_line("PO-1600/10").expect("line");
    assert_eq!((l.price, l.price_unit), (dec("100.75"), None));
    let g = ok(&mut k, &gr(nov(11), vec![rl("PO-1600", 10, "60")]));
    assert_eq!(rows(&g), vec![row(L::Stock, "441400", "6045"), row(L::GrIr, "270200", "-6045")]);
    let i = ok(&mut k, &iv(nov(12), vec![il("PO-1600", 10, "60", "6045")]));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "6045"), row(L::Vendor, "220900", "-6045")]);
}

fn cost(condition: &str, basis: CostBasis, rate: &str) -> DeliveryCost {
    DeliveryCost { condition: s(condition), basis, rate: dec(rate), ..DeliveryCost::default() }
}

/// MAT-154b, MAT-154c: a USD order of 100 pieces M-100 at 10 = 1,000 USD over 800 km with planned
/// delivery costs:
/// - FRT per kg gross weight from a two-dimensional scale (weight x distance): under 200 kg
///   0.40 (under 500 km) or 0.30; from 200 kg 0.35 or 0.25. The order (250 kg, 800 km) reaches
///   0.25;
/// - DST 0.05 per km: 40 for the order;
/// - PAL 6 per pallet: 100 / 24 = 4.17, rounded up to 5 pallets = 30 for the order;
/// - INS 3 per mille of the goods value;
/// - VOL 20 per m3.
///
/// Receipt of 40: goods 400; FRT 100 kg x 0.25 = 25; DST 40 x 40/100 = 16; PAL 30 x 40/100 =
/// 12; INS 400 x 3/1000 = 1.20; VOL 0.4 m3 x 20 = 8. Stock 462.20 USD. At 83: goods 33,200,
/// FRT 2,075, DST 1,328, PAL 996, INS 99.60, VOL 664; stock 38,362.60.
/// Receipt of 60: goods 600; FRT 150 kg x 0.25 = 37.50; DST 24; PAL 18; INS 1.80; VOL 12.
/// Stock 693.30 USD = 57,543.90. The clearing accounts then hold the whole order's costs:
/// 273200 FRT 62.50 + DST 40 + VOL 20 = 122.50 USD = 10,167.50; 273400 PAL 30 + INS 3 = 33 USD
/// = 2,739.
#[test]
fn materials_154b_c_delivery_costs_by_weight_distance_grid_shipping_units_in_usd() {
    let mut k = Kernel::new(with_measures());
    let mut frt = cost("FRT", CostBasis::GrossWeight, "0.40");
    let cell = |w: &str, km: &str, r: &str| GridStep { from: dec(w), from2: dec(km), rate: dec(r) };
    frt.grid = Some(Grid {
        first: Dimension::GrossWeight,
        second: Dimension::Distance,
        steps: vec![cell("0", "0", "0.40"), cell("0", "500", "0.30"), cell("200", "0", "0.35"), cell("200", "500", "0.25")],
    });
    frt.distance = Some(dec("800"));
    let mut dst = cost("DST", CostBasis::Distance, "0.05");
    dst.distance = Some(dec("800"));
    let l = with_line(ol(10, "M-100", "100", "10"), |l| {
        l.conditions =
            vec![frt, dst, cost("PAL", CostBasis::ShippingUnits, "6"), cost("INS", CostBasis::PerMille, "3"), cost("VOL", CostBasis::Volume, "20")];
    });
    ok(&mut k, &po_req(order("PO-1610", "V-1", "USD", nov(1), vec![l])));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-1610", 10, "40")]));
    assert_eq!(
        rows3(&g),
        vec![
            row3(L::Stock, "441400", "462.20", "38362.60", "462.20"),
            row3(L::GrIr, "270200", "-400", "-33200", "-400"),
            row3(L::DeliveryCost, "273200", "-25", "-2075", "-25"),
            row3(L::DeliveryCost, "273200", "-16", "-1328", "-16"),
            row3(L::DeliveryCost, "273400", "-12", "-996", "-12"),
            row3(L::DeliveryCost, "273400", "-1.20", "-99.60", "-1.20"),
            row3(L::DeliveryCost, "273200", "-8", "-664", "-8"),
        ]
    );
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-1610", 10, "60")]));
    assert_eq!(
        rows(&g),
        vec![
            row(L::Stock, "441400", "57543.90"),
            row(L::GrIr, "270200", "-49800"),
            row(L::DeliveryCost, "273200", "-3112.50"),
            row(L::DeliveryCost, "273200", "-1992"),
            row(L::DeliveryCost, "273400", "-1494"),
            row(L::DeliveryCost, "273400", "-149.40"),
            row(L::DeliveryCost, "273200", "-996"),
        ]
    );
    assert_eq!((bal(&k, "273200"), bal(&k, "273400")), (dec("-10167.50"), dec("-2739")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("95906.50")));
}
