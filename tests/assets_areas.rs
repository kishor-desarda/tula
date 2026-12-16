//! Several depreciation books (the asset spec WP5): statistical income-tax block area, group area in
//! USD, derived area (book minus tax), entered area amounts, replacement values.

mod assets_support;
use assets_support::*;

fn legacy(asset: &str, book_cost: &str, book_acc: &str, tax_wdv: &str) -> AssetRequest {
    let mut areas = std::collections::BTreeMap::new();
    areas.insert(s("01"), LegacyValues { cost: dec(book_cost), ordinary: dec(book_acc), ..LegacyValues::default() });
    areas.insert(s("15"), LegacyValues { cost: dec(tax_wdv), ..LegacyValues::default() });
    AssetRequest::Legacy(Legacy { asset: s(asset), date: d(2026, 4, 1), areas })
}

/// WP5 worked example: block "P&M 15 %": opening WDV 50,00,000, additions
/// 12,00,000 used 180 days or more, sale proceeds 3,00,000 -> 15 % x 59,00,000 = 8,85,000.
/// Rows: AST-056.
#[test]
fn assets_tax_block_year() {
    let mut k = kernel(&[("OLD1", ax::machine("Old 1")), ("OLD2", ax::machine("Old 2")), ("A1", ax::machine("New"))]);
    k.config.assets.legacy_open = true;
    ok(&mut k, legacy("OLD1", "4000000", "1000000", "4000000"));
    ok(&mut k, legacy("OLD2", "1000000", "510900", "1000000"));
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    ok(&mut k, AssetRequest::Retirement(ax::sale("OLD2", d(2026, 12, 31), "300000")));
    let b = report::tax_blocks(&k.config, &k.state, "15", 2026).unwrap();
    let y = &b["IT15"][&2026];
    assert_eq!((y.opening, y.additions_full, y.proceeds), (dec("5000000"), dec("1200000"), dec("300000")));
    assert_eq!(y.depreciation, dec("885000"));
    assert_eq!(y.closing, dec("5015000"));
    // Statistical area: no ledger lines from area 15.
    assert_eq!(k.state.balance("144200").local, Decimal::ZERO);
}

/// (s.50): proceeds above the block value are a short-term capital gain and the block
/// is nil.
/// Rows: AST-053, AST-056.
#[test]
fn assets_tax_block_capital_gain() {
    let mut k = kernel(&[("OLD2", ax::machine("Old 2"))]);
    k.config.assets.legacy_open = true;
    ok(&mut k, legacy("OLD2", "1000000", "510900", "200000"));
    ok(&mut k, AssetRequest::Retirement(ax::sale("OLD2", d(2026, 12, 31), "300000")));
    let y = &report::tax_blocks(&k.config, &k.state, "15", 2026).unwrap()["IT15"][&2026];
    assert_eq!((y.gain, y.closing, y.depreciation), (dec("100000"), Decimal::ZERO, Decimal::ZERO));
}

/// Derived area book minus tax and temporary differences for deferred tax:
/// book NBV 11,24,000 - tax WDV 10,20,000 = 1,04,000.
/// Rows: AST-011, AST-012, AST-113.
#[test]
fn assets_derived_area_and_temporary_difference() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let tax = report::values(&k.config, &k.state, "A1", "15", 2026, 12).unwrap();
    assert_eq!(tax.nbv, dec("1020000"));
    let dv = report::values(&k.config, &k.state, "A1", "D1", 2026, 12).unwrap();
    assert_eq!(dv.nbv, dec("104000"));
    let td = report::temporary_differences(&k.config, &k.state, "01", "15", 2026, 12).unwrap();
    assert_eq!(td["A1"], dec("104000"));
}

/// An amount entered for one area (tax cost differs); an area that takes its
/// values over identically cannot take an entered amount.
/// Rows: AST-010, AST-037.
#[test]
fn assets_entered_area_amounts() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "1200000");
    a.area_amounts.insert(s("15"), dec("1100000"));
    ok(&mut k, AssetRequest::Acquisition(a.clone()));
    assert_eq!(reg(&k, "A1", "15").cost, dec("1100000"));
    assert_eq!(reg(&k, "A1", "01").cost, dec("1200000"));
    k.config.assets.areas.get_mut("15").unwrap().values_identical = true;
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a))), AssetError::TypeNotAllowed { .. }));
}

/// Group area in USD takes terms from the book area and values translated at
/// the value-date rate.
/// Rows: AST-012, AST-013.
#[test]
fn assets_group_currency_area() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "830000"));
    assert_eq!(reg(&k, "A1", "30").cost, dec("10000"));
    let g = report::values(&k.config, &k.state, "A1", "30", 2026, 12).unwrap();
    // 10,000 x 95 % / 120 x 8 = 633.33.
    assert_eq!(g.ordinary, dec("633.33"));
}

/// Replacement value by index series (index 100 in 2024, 120 in 2026).
/// Rows: AST-071.
#[test]
fn assets_replacement_value_index() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.assets.areas.get_mut("01").unwrap().index_series = Some(s("WPI"));
    k.config.assets.indexes.insert(s("WPI"), [(2024, dec("100")), (2026, dec("120"))].into_iter().collect());
    ok(&mut k, acq("A1", d(2024, 6, 1), "1200000"));
    assert_eq!(report::replacement_value(&k.config, &k.state, "A1", "01", 2026).unwrap(), dec("1440000"));
}
