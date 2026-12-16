//! Consolidation review fixes: one test per issue, amounts in INR computed by hand in the
//! comments (the consolidation spec).

mod cons_common;

use cons_common::*;
use ledger_kernel::consol::*;
use ledger_kernel::{Date, Kernel};
use rust_decimal::Decimal;

const KEY2: Date = Date::new(2028, 3, 31);

/// GS02 (80 %, net assets 7,00,000 at acquisition) earns 1,00,000 in FY 2026-27; at the start
/// of FY 2027-28 the parent buys 10 % more for 85,000; GS02 earns 1,00,000 more in FY 2027-28.
fn stake_change_after_a_year(nci: NciMeasure) -> ConsResult {
    let mut w = World::new();
    w.gs02("600000");
    post(w.k("GP01"), Date::new(2027, 4, 1), "INR", None, &[("202800", "85000", None), ("111400", "-85000", None)]);
    post(w.k("GS02"), Date::new(2027, 11, 10), "INR", None, &[("111400", "100000", None), ("860500", "-100000", None)]);
    let mut u = u_gs02("600000");
    if let Some(a) = u.acquisition.as_mut() {
        a.nci = nci;
        a.changes.push(StakeChange { share: n("90"), consideration: n("85000"), net_assets: n("800000"), date: None, gain: None, holder: None });
    }
    run_at(&config(vec![parent(), u]), &w, KEY2)
}

#[test]
fn issue_110_stake_change_after_a_post_acquisition_year() {
    let r = stake_change_after_a_year(NciMeasure::Proportionate);
    // NCI at the change: 20 % of 8,00,000 = 1,60,000, of which half (80,000) moves to the
    // owners for 85,000: retained earnings -5,000. Closing NCI 10 % of 9,00,000 = 90,000.
    // The entry moves the NCI of the first consolidation (10 % of 7,00,000 = 70,000); the NCI
    // step measures the post-acquisition 2,00,000 at 10 %.
    assert_eq!(
        lines(r.entries_at(Level::Investment)[1]),
        vec![l("GS02", "EQ-NCI", "70000"), l("GP01", "BS-INV", "-85000"), l("GP01", "EQ-RE", "15000")]
    );
    assert_eq!(r.total("EQ-NCI"), n("-90000"));
    assert_eq!(r.profit_nci, n("10000"));
    // Owners' retained earnings: 80 % of the first year's 1,00,000 less 5,000 = 75,000
    // (1,00,000 - 10,000 to NCI - 15,000).
    assert_eq!(r.total("EQ-RE"), n("-75000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);

    // NCI at fair value 1,50,000: at the change 1,50,000 + 20,000 = 1,70,000; half moves
    // (85,000), leaving 85,000 + 10 % of this year's 1,00,000 = 95,000. The entry moves half
    // of the 1,50,000 (75,000); the NCI step adds 10 % of 2,00,000.
    let r = stake_change_after_a_year(NciMeasure::FairValue(n("150000")));
    assert_eq!(lines(r.entries_at(Level::Investment)[1])[0], l("GS02", "EQ-NCI", "75000"));
    assert_eq!(r.total("EQ-NCI"), n("-95000"));
}

#[test]
fn issue_112_foreign_joint_operation_carry_forward_scaled_once() {
    // GJ02 (USD), a 50 % joint operation: capital USD 1,000 at 80; revenue USD 300 in
    // November (average 82). The parent paid 40,000.
    let mut w = World::new();
    let mut k = Kernel::new(company("GJ02", "USD"));
    post(&mut k, ACQ, "USD", None, &[("111400", "1000", None), ("452400", "-1000", None)]);
    post(&mut k, NOV, "USD", None, &[("111400", "300", None), ("860500", "-300", None)]);
    w.kernels.insert(s("GJ02"), k);
    post(w.k("GP01"), ACQ, "INR", None, &[("202800", "40000", None), ("111400", "-40000", None)]);
    let u = Unit { acquisition: Some(acquisition("40000", "BS-INV", "80", &[("EQ-CAP", "-1000")])), ..unit("GJ02", Method::Proportional, "50") };
    let cfg = config(vec![parent(), u]);
    let y1 = run(&cfg, &w);
    // Year 1: capital 50 % of 80,000; revenue 50 % of 24,600.
    assert_eq!(y1.value(Level::Reported, "GJ02", "EQ-CAP"), n("-40000"));
    assert_eq!(y1.value(Level::Reported, "GJ02", "PL-REV"), n("-12300"));
    // The carry forward keeps the whole translated equity: capital 80,000, earnings 24,600.
    let o = y1.carry_forward();
    let units = o.units.get("GJ02").cloned().unwrap_or_default();
    assert_eq!(units.get("EQ-CAP"), Some(&n("-80000")));
    assert_eq!(units.get("EQ-RE"), Some(&n("-24600")));
    // Year 2 (closing 86): cash USD 1,300 x 86 = 1,11,800; reserve 1,11,800 - 80,000 - 24,600
    // = 7,200; all at 50 %.
    let mut cfg2 = cfg.with_opening(o);
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    let y2 = run_at(&cfg2, &w, KEY2);
    assert_eq!(y2.value(Level::Reported, "GJ02", "EQ-CAP"), n("-40000"));
    assert_eq!(y2.value(Level::Reported, "GJ02", "EQ-RE"), n("-12300"));
    assert_eq!(y2.value(Level::Reported, "GJ02", "BS-CASH"), n("55900"));
    assert_eq!(y2.value(Level::Translation, "GJ02", "EQ-FCTR"), n("-3600"));
    // The capital elimination nets: only the parent's capital remains.
    assert_eq!(y2.total("EQ-CAP"), n("-1000000"));
}

/// GS05 (INR, 100 %, bought for 5,00,000) keeps a calendar-year ledger; the group's year runs
/// April to March. Revenue 1,00,000 on 15 June 2026 and 20,000 on 15 February 2027.
fn calendar_year_unit() -> (World, ConsConfig) {
    let mut w = World::new();
    let mut c = company("GS05", "INR");
    c.fiscal_year_start_month = 1;
    let mut k = Kernel::new(c);
    post(&mut k, ACQ, "INR", None, &[("111400", "500000", None), ("452400", "-500000", None)]);
    post(&mut k, Date::new(2026, 6, 15), "INR", None, &[("111400", "100000", None), ("860500", "-100000", None)]);
    post(&mut k, Date::new(2027, 2, 15), "INR", None, &[("111400", "20000", None), ("860500", "-20000", None)]);
    w.kernels.insert(s("GS05"), k);
    post(w.k("GP01"), ACQ, "INR", None, &[("202800", "500000", None), ("111400", "-500000", None)]);
    let u = Unit { acquisition: Some(acquisition("664900", "BS-INV", "1", &[("EQ-CAP", "-500000")])), ..unit("GS05", Method::Full, "100") };
    (w, config(vec![parent(), u]))
}

#[test]
fn issue_114_unit_profit_follows_the_group_fiscal_year() {
    let (w, mut cfg) = calendar_year_unit();
    // FY 2026-27 of the group: both sales, 1,20,000; nothing in retained earnings.
    let r = run(&cfg, &w);
    assert_eq!(r.total("PL-REV"), n("-120000"));
    assert_eq!(r.profit, n("120000"));
    assert_eq!(r.total("EQ-RE"), Decimal::ZERO);
    // Reporting at the end of its own year (31 December 2026, Ind AS 110 B93): its calendar
    // year 2026, the June sale only.
    cfg.units[1].key_date = Some(Date::new(2026, 12, 31));
    let r = run(&cfg, &w);
    assert_eq!(r.total("PL-REV"), n("-100000"));
    // Any other reporting date would give a part year: refused.
    cfg.units[1].key_date = Some(Date::new(2027, 1, 31));
    assert!(refused(&cfg, &w).iter().any(|p| p.contains("end of its own fiscal year")), "{:?}", refused(&cfg, &w));
}

#[test]
fn issue_115_associate_held_by_partly_owned_subsidiary() {
    // GS02 (80 %) holds 30 % of GA01, bought for 1,00,000. GA01 earns 50,000 and pays a
    // dividend of 20,000, of which GS02 receives 6,000.
    let mut w = World::new();
    w.gs02("600000");
    let mut k = Kernel::new(company("GA01", "INR"));
    post(&mut k, ACQ, "INR", None, &[("111400", "300000", None), ("452400", "-300000", None)]);
    post(&mut k, NOV, "INR", None, &[("111400", "80000", None), ("860500", "-80000", None)]);
    post(&mut k, NOV, "INR", None, &[("600500", "30000", None), ("111400", "-30000", None)]);
    post(&mut k, NOV, "INR", None, &[("476600", "20000", None), ("111400", "-20000", None)]);
    w.kernels.insert(s("GA01"), k);
    post(w.k("GS02"), ACQ, "INR", None, &[("203200", "100000", None), ("111400", "-100000", None)]);
    post(w.k("GS02"), NOV, "INR", None, &[("111400", "6000", None), ("914900", "-6000", Some("GA01"))]);
    let ga01 = Unit { held_by: Some(s("GS02")), ..u_ga01() };
    let r = run(&config(vec![parent(), u_gs02("600000"), ga01]), &w);
    // Share of profit 30 % of 50,000 = 15,000; investment 1,00,000 + 15,000 - 6,000.
    assert_eq!(r.total("PL-ASSOC"), n("-15000"));
    assert_eq!(r.total("BS-INVA"), n("109000"));
    assert_eq!(r.total("PL-DIVINC"), Decimal::ZERO);
    assert_eq!(r.total("EQ-RE"), Decimal::ZERO);
    // Group profit: GS02 1,00,000 + 15,000. NCI 20 % of it = 23,000 (21,200 on GS02's
    // reported 1,06,000 and 1,800 on the net 9,000 of the equity method).
    assert_eq!(r.profit, n("115000"));
    assert_eq!(r.profit_nci, n("23000"));
    assert_eq!(r.value(Level::Nci, "GS02", "EQ-NCIP"), n("23000"));
    assert_eq!(r.total("EQ-NCI"), n("-163000"));
}

#[test]
fn issue_116_fair_value_on_equity_method_or_proportional_unit_refused() {
    let fv = || FairValue { item: s("BS-PPE"), amount: n("100000"), life_months: None, depreciation_item: None };
    let mut w = World::new();
    w.ga01();
    w.gj01();
    let mut ga01 = u_ga01();
    let mut gj01 = u_gj01("50");
    for u in [&mut ga01, &mut gj01] {
        if let Some(a) = u.acquisition.as_mut() {
            a.fair_value.push(fv());
        }
    }
    let p = refused(&config(vec![parent(), ga01, gj01]), &w);
    assert_eq!(
        p,
        vec![
            s("unit GA01: fair-value adjustments at acquisition are modelled for subsidiaries only, not for equity-method units"),
            s("unit GJ01: fair-value adjustments at acquisition are modelled for subsidiaries only, not for proportional units"),
        ]
    );
}

#[test]
fn con_057_stake_change_inside_the_year_splits_profit_and_oci() {
    // GS02 (80 %) earns 40,000 and an OCI gain of 10,000 in July 2026, then 1,00,000 in
    // November. On 1 October 2026 the parent buys 10 % more for 85,000.
    let (mut w, mut cfg) = s2_only_world();
    post(w.k("GS02"), Date::new(2026, 7, 15), "INR", None, &[("111400", "40000", None), ("860500", "-40000", None)]);
    post(w.k("GS02"), Date::new(2026, 7, 15), "INR", None, &[("111400", "10000", None), ("473310", "-10000", None)]);
    post(w.k("GP01"), Date::new(2026, 10, 1), "INR", None, &[("202800", "85000", None), ("111400", "-85000", None)]);
    cfg.mapping.insert(0, MapRule { company: Some(s("GS02")), from: s("473310"), to: s("473310"), item: s("EQ-FCTR") });
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.changes.push(StakeChange {
            share: n("90"),
            consideration: n("85000"),
            net_assets: Decimal::ZERO,
            date: Some(Date::new(2026, 10, 1)),
            gain: None,
            holder: None,
        });
    }
    let r = run(&cfg, &w);
    // NCI share of profit: 20 % of 40,000 + 10 % of 1,00,000 = 18,000; of OCI 20 % of 10,000.
    assert_eq!(r.profit, n("140000"));
    assert_eq!(r.profit_nci, n("18000"));
    assert_eq!((r.oci, r.oci_nci, r.oci_owners), (n("10000"), n("2000"), n("8000")));
    // NCI at the change 1,40,000 + 8,000 + 2,000 = 1,50,000; half (75,000) moves to the owners
    // for 85,000. Closing NCI 10 % of 8,50,000; owners' reserve 9,000 (8,000 + 1,000 moved);
    // retained earnings debited 85,000 - 75,000 + 1,000 = 11,000.
    assert_eq!(r.total("EQ-NCI"), n("-85000"));
    assert_eq!(r.total("EQ-FCTR"), n("-9000"));
    assert_eq!(r.total("EQ-RE"), n("11000"));
    let nci = r.equity_change("EQ-NCI").cloned().unwrap_or_else(|| panic!("no NCI row"));
    // No opening year: other movements are the 1,40,000 at acquisition less the 75,000 moved.
    assert_eq!((nci.profit, nci.oci, nci.other, nci.closing), (n("18000"), n("2000"), n("65000"), n("85000")));

    // A change inside the year of a foreign unit is refused (no part-year translation).
    let (w, mut cfg) = {
        let mut w = World::new();
        w.gs01("30000");
        (w, config(vec![parent(), u_gs01("75", "30000")]))
    };
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.changes.push(StakeChange {
            share: n("90"),
            consideration: n("6000"),
            net_assets: Decimal::ZERO,
            date: Some(Date::new(2026, 10, 1)),
            gain: None,
            holder: None,
        });
    }
    assert!(refused(&cfg, &w).iter().any(|p| p.contains("inside the year is modelled for subsidiaries in the presentation currency only")));
}

fn s2_only_world() -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs02("600000");
    (w, config(vec![parent(), u_gs02("600000")]))
}
