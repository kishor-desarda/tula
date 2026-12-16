//! Statutory: fixed-asset register with physical verification and title deeds of
//! immovable property (the statutory spec STA-069, STA-092; CARO 2020 3(i)).
#![allow(clippy::type_complexity)]

mod assets_support;
use ledger_kernel::statutory::fixed_assets::*;
use assets_support::*;
use std::collections::BTreeSet;

fn at(class: &str, description: &str, location: Option<&str>) -> AssetMaster {
    let mut m = ax::asset_of(class, description);
    if let Some(a) = m.assignments.first_mut() {
        a.location = location.map(s);
    }
    m
}

fn acq_q(asset: &str, amount: &str, quantity: &str) -> AssetRequest {
    let mut a = ax::acquisition(asset, d(2026, 8, 15), amount);
    a.quantity = Some(dec(quantity));
    AssetRequest::Acquisition(a)
}

fn count(asset: &str, date: Date, found: bool, quantity: Option<&str>, location: Option<&str>) -> AssetCount {
    AssetCount { asset: s(asset), date, found, quantity: quantity.map(dec), location: location.map(s), note: None }
}

/// Buildings BL-1 (Pune, 50,00,000, deed in the company's name), BL-2 (Mumbai, 30,00,000,
/// deed held by a director since 15 January 2020, transfer pending) and BL-3 (warehouse,
/// 10,00,000, no deed recorded); machines MNT-1 (4 units, 8,00,000, shop 1) and MNT-2 (1 unit,
/// 2,00,000, no location), all bought on 15 August 2026, no depreciation run.
/// Counted in March 2027: MNT-1 3 of 4, MNT-2 not found, BL-1 in place, BL-2 found in Thane.
fn company() -> Kernel {
    let mut k = kernel(&[
        ("BL-1", at("BLD", "Factory building", Some("Pune"))),
        ("BL-2", at("BLD", "Office", Some("Mumbai"))),
        ("BL-3", at("BLD", "Warehouse", Some("Nagpur"))),
        ("MNT-1", at("PM", "Paper machine rolls", Some("Shop 1"))),
        ("MNT-2", at("PM", "Winder", None)),
    ]);
    for (a, amt, q) in
        [("BL-1", "5000000", "1"), ("BL-2", "3000000", "1"), ("BL-3", "1000000", "1"), ("MNT-1", "800000", "4"), ("MNT-2", "200000", "1")]
    {
        ok(&mut k, acq_q(a, amt, q));
    }
    let fa = &mut k.config.statutory.fixed_assets;
    fa.immovable_classes = BTreeSet::from([s("BLD")]);
    fa.counts = vec![
        count("MNT-1", d(2027, 3, 10), true, Some("3"), None),
        count("MNT-2", d(2027, 3, 10), false, None, None),
        count("BL-1", d(2027, 3, 12), true, None, None),
        count("BL-2", d(2027, 3, 12), true, None, Some("Thane")),
    ];
    fa.title_deeds = vec![
        TitleDeed { asset: s("BL-1"), held_in_name_of: s("The company"), company_name: true, ..TitleDeed::default() },
        TitleDeed {
            asset: s("BL-2"),
            held_in_name_of: s("A. Director"),
            company_name: false,
            holder: TitleHolder::Director,
            held_since: Some(d(2020, 1, 15)),
            reason: s("transfer pending"),
            disputed: false,
        },
    ];
    k
}

/// STA-092: register at 31 March 2027 and the physical verification of the year.
/// MNT-1: 1 of 4 missing = 8,00,000 x 1 / 4 = 2,00,000; MNT-2 not found = 2,00,000; plant and
/// machinery 4,00,000 of 10,00,000 verified = 40 %: material (from 10 %). Buildings: no
/// shortage; BL-2 found elsewhere (moved).
#[test]
fn sta_092_fixed_asset_register_and_physical_verification() {
    let mut k = company();
    let key = d(2027, 3, 31);
    let reg = register(&k.config, &k.state, key);
    let got: Vec<(String, Decimal, Option<String>, Decimal, Decimal, Option<Date>, Option<Date>, bool, Vec<&str>)> = reg
        .iter()
        .map(|r| (r.asset.clone(), r.quantity, r.situation.clone(), r.gross, r.net, r.last_verified, r.verification_due, r.overdue, r.gaps.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (s("BL-1"), dec("1"), Some(s("Pune")), dec("5000000"), dec("5000000"), Some(d(2027, 3, 12)), Some(d(2030, 3, 12)), false, vec![]),
            (s("BL-2"), dec("1"), Some(s("Mumbai")), dec("3000000"), dec("3000000"), Some(d(2027, 3, 12)), Some(d(2030, 3, 12)), false, vec![]),
            (s("BL-3"), dec("1"), Some(s("Nagpur")), dec("1000000"), dec("1000000"), None, Some(d(2029, 8, 15)), false, vec!["never verified"]),
            (s("MNT-1"), dec("4"), Some(s("Shop 1")), dec("800000"), dec("800000"), Some(d(2027, 3, 10)), Some(d(2030, 3, 10)), false, vec![]),
            (s("MNT-2"), dec("1"), None, dec("200000"), dec("200000"), Some(d(2027, 3, 10)), Some(d(2030, 3, 10)), false, vec!["situation missing"]),
        ]
    );
    // Nothing bought yet before 15 August 2026.
    assert!(register(&k.config, &k.state, d(2026, 8, 14)).is_empty());

    let v = verification(&k.config, &k.state, d(2026, 4, 1), key);
    let rows: Vec<(String, Decimal, Decimal, Decimal, bool)> =
        v.rows.iter().map(|r| (r.asset.clone(), r.book_quantity, r.counted, r.discrepancy, r.moved)).collect();
    assert_eq!(
        rows,
        vec![
            (s("BL-1"), dec("1"), dec("1"), Decimal::ZERO, false),
            (s("BL-2"), dec("1"), dec("1"), Decimal::ZERO, true),
            (s("MNT-1"), dec("4"), dec("3"), dec("200000"), false),
            (s("MNT-2"), dec("1"), Decimal::ZERO, dec("200000"), false),
        ]
    );
    let classes: Vec<(String, Decimal, Decimal, Decimal, bool)> =
        v.classes.iter().map(|c| (c.class.clone(), c.verified_net, c.discrepancy, c.pct, c.material)).collect();
    assert_eq!(
        classes,
        vec![(s("BLD"), dec("8000000"), Decimal::ZERO, Decimal::ZERO, false), (s("PM"), dec("1000000"), dec("400000"), dec("40"), true)]
    );
    // A six-month cycle: BL-3, bought 15 August 2026, was due by 15 February 2027.
    k.config.statutory.fixed_assets.verification_months = Some(6);
    let reg = register(&k.config, &k.state, key);
    let overdue: Vec<&str> = reg.iter().filter(|r| r.overdue).map(|r| r.asset.as_str()).collect();
    assert_eq!(overdue, vec!["BL-3"]);
    // A 50 % threshold: the plant shortage (40 %) is not material.
    k.config.statutory.fixed_assets.discrepancy_pct = Some(dec("50"));
    let v = verification(&k.config, &k.state, d(2026, 4, 1), key);
    assert!(v.classes.iter().all(|c| !c.material));
}

/// STA-069: title deeds of immovable property not in the company's name at 31 March 2027:
/// BL-2 30,00,000 held by a director since 15 January 2020; BL-3 10,00,000 without a deed.
#[test]
fn sta_069_title_deeds_not_in_the_company_name() {
    let k = company();
    let rows = title_deeds(&k.config, &k.state, d(2027, 3, 31));
    let got: Vec<(String, Decimal, Option<String>, Option<TitleHolder>, Option<Date>, String, bool)> = rows
        .iter()
        .map(|r| (r.asset.clone(), r.gross, r.held_in_name_of.clone(), r.holder, r.held_since, r.reason.clone(), r.deed_missing))
        .collect();
    assert_eq!(
        got,
        vec![
            (s("BL-2"), dec("3000000"), Some(s("A. Director")), Some(TitleHolder::Director), Some(d(2020, 1, 15)), s("transfer pending"), false),
            (s("BL-3"), dec("1000000"), None, None, None, String::new(), true),
        ]
    );
    let total: Decimal = rows.iter().map(|r| r.gross).sum();
    assert_eq!(total, dec("4000000"));
}
