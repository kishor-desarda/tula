//! Sales (the sales spec SAL-021a to SAL-021h, SAL-020a): pricing elements calculated
//! by per mille, net weight, volume, distance, number of shipping units, an alternative unit of
//! measure, a time period (rental per month, day, week) and a two-dimensional scale (gross
//! weight x distance), a group element with rounding-difference handling, and an accruing
//! element by distance. Each element posts through its account key: revenue (860500 machines
//! and spares, 865000 services), deduction 862000, freight 863500, freight accrual 888400 /
//! 272400. Amounts in INR unless stated; USD 83 INR in June.
//!
//! Material measures: FG-1 gross 1,200 kg (sales weight), net 1,000 kg, 2.5 m3, one machine per
//! crate; SP-1 gross 2 kg, net 1.8 kg, 0.004 m3, 10 pieces per carton, a box of 10 pieces.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::logistics::UnitConversion;
use ledger_kernel::pricing_bases::{Dimension, Grid, GridStep, MaterialMeasures, PeriodUnit};
use ledger_kernel::sales::pricing::price_order;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn cond(description: &str, class: ConditionClass, calc: Calc) -> ConditionType {
    ConditionType { description: s(description), class, calc, ..ConditionType::default() }
}

fn step(step: u32, condition: &str, key: &str) -> Step {
    Step { step, condition: s(condition), account_key: Some(s(key)), ..Step::default() }
}

fn measures(gross: &str, net: &str, volume: &str, per_su: &str) -> MaterialMeasures {
    MaterialMeasures { gross_weight: Some(dec(gross)), net_weight: Some(dec(net)), volume: Some(dec(volume)), per_shipping_unit: Some(dec(per_su)) }
}

/// The sales test company with measures, the new elements in the standard procedure (after
/// the existing steps, percentages and per mille on the price, step 10) and `extra` records.
fn kernel_with(extra: Vec<PriceRecord>) -> Kernel {
    let mut c = cfg();
    c.logistics.measures.insert(s("FG-1"), measures("1200", "1000", "2.5", "1"));
    c.logistics.measures.insert(s("SP-1"), measures("2", "1.8", "0.004", "10"));
    c.logistics.units.insert(s("SP-1"), vec![UnitConversion { unit: s("BOX"), alt: dec("1"), base: dec("10") }]);
    let sc = &mut c.sales;
    let mut ct = |k: &str, t: ConditionType| {
        sc.conditions.insert(s(k), t);
    };
    ct("BXD", ConditionType { unit: Some(s("BOX")), ..cond("Discount per box", ConditionClass::Discount, Calc::PerQuantity) });
    ct("PM00", cond("Insurance per mille", ConditionClass::Freight, Calc::PerMille));
    ct("NW00", cond("Freight per net weight", ConditionClass::Freight, Calc::PerNetWeight));
    ct("VL00", cond("Freight per volume", ConditionClass::Freight, Calc::PerVolume));
    ct("DS00", cond("Freight per distance", ConditionClass::Freight, Calc::PerDistance));
    ct("SU00", cond("Packing per shipping unit", ConditionClass::Freight, Calc::PerShippingUnit));
    ct("WD00", cond("Freight by weight and distance", ConditionClass::Freight, Calc::PerWeight));
    ct(
        "GQ00",
        ConditionType {
            group: true,
            scale_base: ScaleBase::GrossWeight,
            rounding_difference: true,
            ..cond("Group discount by weight", ConditionClass::Discount, Calc::Percent)
        },
    );
    ct(
        "GQ01",
        ConditionType {
            group: true,
            scale_base: ScaleBase::GrossWeight,
            ..cond("Group discount, no rounding difference", ConditionClass::Discount, Calc::Percent)
        },
    );
    ct("DSA", cond("Freight cost accrual per distance", ConditionClass::Surcharge, Calc::PerDistance));
    ct("RTM", cond("Rent per month", ConditionClass::Price, Calc::PerPeriod(PeriodUnit::Month)));
    ct("RTD", cond("Rent per day", ConditionClass::Price, Calc::PerPeriod(PeriodUnit::Day)));
    ct("RTW", cond("Rent per week", ConditionClass::Price, Calc::PerPeriod(PeriodUnit::Week)));
    if let Some(p) = sc.procedures.get_mut("STD") {
        let on_price = |mut x: Step| {
            x.from = Some(10);
            x
        };
        p.steps.extend([
            step(11, "RTM", "revenue"),
            step(12, "RTD", "revenue"),
            step(13, "RTW", "revenue"),
            step(21, "BXD", "deduction"),
            on_price(step(26, "GQ00", "deduction")),
            on_price(step(27, "GQ01", "deduction")),
            on_price(step(42, "PM00", "freight")),
            step(43, "NW00", "freight"),
            step(44, "VL00", "freight"),
            step(47, "DS00", "freight"),
            step(48, "SU00", "freight"),
            step(49, "WD00", "freight"),
            Step { statistical: true, accrual_key: Some(s("freight_acc")), ..step(85, "DSA", "freight") },
        ]);
    }
    sc.account_rules.push(SalesAccountRule {
        key: s("revenue"),
        material_group: Some(s("spares")),
        account: s("860500"),
        ..SalesAccountRule::default()
    });
    sc.prices.push(price("PRICE", Some("SP-1"), "10"));
    sc.prices.extend(extra);
    Kernel::new(c)
}

fn values(k: &Kernel, o: &SalesOrder, i: u32, conds: &[&str]) -> Vec<Decimal> {
    let p = price_order(&k.config, &k.state, o, o.date, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    conds.iter().map(|c| p.item(i).map(|x| x.value_of(c)).unwrap_or_default()).collect()
}

fn with_distance(mut i: OrderItem, km: &str) -> OrderItem {
    i.distance = Some(dec(km));
    i
}

/// SAL-021a, SAL-021b, SAL-021c, SAL-021d, SAL-003: two machines FG-1 at 1,00,000 = 2,00,000 over
/// 350 km.
/// Insurance 1.5 per mille of 2,00,000 = 300; net weight 2 x 1,000 = 2,000 kg at 2 = 4,000;
/// volume 2 x 2.5 = 5 m3 at 500 = 2,500; distance 350 km at 12 = 4,200; 2 crates at 750 =
/// 1,500; freight together 12,500. Freight cost accrued at 8 per km: 2,800.
/// Dr 180300 2,12,500 = Cr 860500 2,00,000 + Cr 863500 12,500; Dr 888400 2,800 / Cr 272400.
#[test]
fn sales_021a_d_per_mille_net_weight_volume_distance_shipping_units() {
    let fg = |c: &str, r: &str| price(c, Some("FG-1"), r);
    let mut k = kernel_with(vec![fg("PM00", "1.5"), fg("NW00", "2"), fg("VL00", "500"), fg("DS00", "12"), fg("SU00", "750"), fg("DSA", "8")]);
    let o = so(d(2026, 6, 1), "C-1", vec![with_distance(item(10, "FG-1", "2", "SRV"), "350")]);
    assert_eq!(
        values(&k, &o, 10, &["PRICE", "PM00", "NW00", "VL00", "DS00", "SU00", "DSA"]),
        ["200000", "300", "4000", "2500", "4200", "1500", "2800"].map(dec).to_vec()
    );
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "212500"), ("860500", "-200000"), ("863500", "-12500"), ("888400", "2800"), ("272400", "-2800")])
    );
    // Without a distance on the item the distance elements are zero and left out.
    let o = so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "2", "SRV")]);
    assert_eq!(values(&k, &o, 10, &["DS00", "DSA"]), vec![Decimal::ZERO, Decimal::ZERO]);
}

/// SAL-021e, SAL-021c, SAL-027: 25 pieces SP-1 to the export customer in USD at 10 = 250.
/// Discount 3 per box of 10: 2.5 boxes = 7.50; packing 40 per carton of 10: 25 / 10 = 2.5,
/// rounded up to 3 cartons = 120. Net 362.50 USD. At 83: revenue 20,750, deduction 622.50,
/// freight 9,960, customer 30,087.50.
#[test]
fn sales_021e_alternative_unit_and_shipping_units_in_usd() {
    let mut k = kernel_with(vec![price("BXD", Some("SP-1"), "3"), price("SU00", Some("SP-1"), "40")]);
    let mut o = so(d(2026, 6, 1), "C-2", vec![item(10, "SP-1", "25", "SRV")]);
    o.currency = s("USD");
    assert_eq!(values(&k, &o, 10, &["PRICE", "BXD", "SU00"]), ["250", "-7.50", "120"].map(dec).to_vec());
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(record(&inv).net, dec("362.50"));
    assert_eq!(by_account(&inv), amounts(&[("180300", "30087.50"), ("860500", "-20750"), ("862000", "622.50"), ("863500", "-9960")]));
}

/// SAL-021f: rental prices by period, entered on the items (SV-1, services revenue 865000).
/// Item 10: 2 units at 1,000 per month from 1 June to 14 July 2026: June whole, then 14 of
/// July's 31 days: 2 x 1,000 x (1 + 14/31) = 2,903.2258 -> 2,903.23.
/// Item 20: 1 unit at 150 per day, 1 to 10 June: 10 days = 1,500.
/// Item 30: 3 units at 700 per week, 1 to 14 June: 2 weeks = 4,200.
/// Item 40: 1 unit at 1,000 per month over its service period (1 July, 3 months) = 3,000.
/// Invoice: Dr 180300 11,603.23 / Cr 865000 11,603.23 (the price 10,000 per unit is entered as 0).
#[test]
fn sales_021f_rental_prices_per_month_day_and_week() {
    let mut k = kernel_with(vec![]);
    let rent = |no: u32, qty: &str, cond: &str, rate: &str, period: Option<(Date, Date)>| {
        let mut i = manual(manual(item(no, "SV-1", qty, "SRV"), "PRICE", "0"), cond, rate);
        i.period = period;
        i
    };
    let mut i40 = rent(40, "1", "RTM", "1000", None);
    i40.service = Some((d(2026, 7, 1), 3));
    let o = so(
        d(2026, 6, 1),
        "C-1",
        vec![
            rent(10, "2", "RTM", "1000", Some((d(2026, 6, 1), d(2026, 7, 14)))),
            rent(20, "1", "RTD", "150", Some((d(2026, 6, 1), d(2026, 6, 10)))),
            rent(30, "3", "RTW", "700", Some((d(2026, 6, 1), d(2026, 6, 14)))),
            i40,
        ],
    );
    assert_eq!(values(&k, &o, 10, &["RTM"]), vec![dec("2903.23")]);
    assert_eq!(values(&k, &o, 20, &["RTD"]), vec![dec("1500")]);
    assert_eq!(values(&k, &o, 30, &["RTW"]), vec![dec("4200")]);
    assert_eq!(values(&k, &o, 40, &["RTM"]), vec![dec("3000")]);
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "11603.23"), ("865000", "-11603.23")]));
}

/// SAL-021g: freight per kg from a two-dimensional scale (gross weight x distance): under
/// 2,000 kg 3.00 (under 500 km) or 2.50 (from 500 km); from 2,000 kg 2.00 or 1.50.
/// 1 machine (1,200 kg) over 300 km: 3.00 x 1,200 = 3,600. 2 machines (2,400 kg) over 300 km:
/// 2.00 x 2,400 = 4,800. 3 machines (3,600 kg) over 650 km: 1.50 x 3,600 = 5,400, invoiced:
/// Dr 180300 3,05,400 = Cr 860500 3,00,000 + Cr 863500 5,400.
#[test]
fn sales_021g_two_dimensional_scale_weight_by_distance() {
    let mut wd = price("WD00", Some("FG-1"), "0");
    let cell = |w: &str, km: &str, r: &str| GridStep { from: dec(w), from2: dec(km), rate: dec(r) };
    wd.grid = Some(Grid {
        first: Dimension::GrossWeight,
        second: Dimension::Distance,
        steps: vec![cell("0", "0", "3"), cell("0", "500", "2.5"), cell("2000", "0", "2"), cell("2000", "500", "1.5")],
    });
    let mut k = kernel_with(vec![wd]);
    let one = |qty: &str, km: &str| so(d(2026, 6, 1), "C-1", vec![with_distance(item(10, "FG-1", qty, "SRV"), km)]);
    assert_eq!(values(&k, &one("1", "300"), 10, &["WD00"]), vec![dec("3600")]);
    assert_eq!(values(&k, &one("2", "300"), 10, &["WD00"]), vec![dec("4800")]);
    assert_eq!(values(&k, &one("3", "650"), 10, &["WD00"]), vec![dec("5400")]);
    let o = order(&mut k, one("3", "650"));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "305400"), ("860500", "-300000"), ("863500", "-5400")]));
}

fn group_order(cur: &str) -> SalesOrder {
    let it = |no: u32, qty: &str| manual(item(no, "SP-1", qty, "SRV"), "PRICE", "3.33");
    let mut o = so(d(2026, 6, 1), "C-1", vec![it(10, "700"), it(20, "300"), it(30, "1000")]);
    o.currency = s(cur);
    o
}

/// SAL-020a, SAL-021h: a group discount of 2.5 % whose scale is read with the gross weight of
/// the whole order (from 3,000 kg). Items 700, 300 and 1,000 pieces SP-1 at 3.33: 2,331,
/// 999 and 3,330 (6,660); 2,000 pieces x 2 kg = 4,000 kg reaches the scale.
/// Item values 58.275 -> 58.28, 24.975 -> 24.98, 83.25: together 166.51, but 2.5 % of 6,660 is
/// 166.50. With rounding-difference handling (GQ00) the 0.01 goes to the largest item:
/// 83.24. Without it (GQ01) the items keep 58.28, 24.98, 83.25. Item 10 alone (1,400 kg)
/// does not reach the scale: no discount.
/// INR invoice (GQ00 only): Dr 180300 6,493.50 + Dr 862000 166.50 = Cr 860500 6,660.
/// USD invoice of the same order at 83: revenue 2,331 x 83 = 1,93,473 + 999 x 83 = 82,917 +
/// 3,330 x 83 = 2,76,390 = 5,52,780; deduction 58.28 x 83 = 4,837.24 + 24.98 x 83 = 2,073.34
/// + 83.24 x 83 = 6,908.92 = 13,819.50; customer 6,493.50 x 83 = 5,38,960.50.
#[test]
fn sales_020a_group_condition_with_rounding_difference() {
    let mut gq = price("GQ00", None, "0");
    gq.scales = vec![(dec("3000"), dec("2.5"))];
    let mut gq1 = gq.clone();
    gq1.condition = s("GQ01");
    let k = kernel_with(vec![gq.clone(), gq1]);
    let o = group_order("INR");
    let v = |c: &str| [10, 20, 30].iter().map(|i| values(&k, &o, *i, &[c])[0]).collect::<Vec<_>>();
    assert_eq!(v("GQ00"), ["-58.28", "-24.98", "-83.24"].map(dec).to_vec());
    assert_eq!(v("GQ01"), ["-58.28", "-24.98", "-83.25"].map(dec).to_vec());
    let single = so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SP-1", "700", "SRV"), "PRICE", "3.33")]);
    assert_eq!(values(&k, &single, 10, &["GQ00"]), vec![Decimal::ZERO]);

    let mut k = kernel_with(vec![gq]);
    let o = order(&mut k, group_order("INR"));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "6493.50"), ("862000", "166.50"), ("860500", "-6660")]));
    let o = order(&mut k, group_order("USD"));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_order(&o)]);
    assert_eq!(record(&inv).net, dec("6493.50"));
    assert_eq!(by_account(&inv), amounts(&[("180300", "538960.50"), ("862000", "13819.50"), ("860500", "-552780")]));
}
