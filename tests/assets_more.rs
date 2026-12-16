//! Further asset cases (the asset spec part A): group asset, adjustments of single areas, shutdown,
//! end of life, memo value, below-zero net book value, maximum base, rounding, short year,
//! special depreciation, change of life, back-dated retirement, base value.

mod assets_support;
use assets_support::*;

fn t(key: &str, years: u32) -> Terms {
    Terms { key: s(key), life_years: years, ..Terms::default() }
}

fn with_terms(class: &str, area: &str, terms: Terms) -> AssetMaster {
    let mut m = ax::asset_of(class, "Machine");
    m.terms.insert(s(area), terms);
    m
}

fn key_from(k: &Kernel, base: &str, f: impl FnOnce(&mut DepreciationKey)) -> DepreciationKey {
    let mut x = k.config.assets.keys[base].clone();
    f(&mut x);
    x
}

fn change(asset: &str, kind: ChangeKind, amount: &str, date: Date, areas: &[&str]) -> AssetRequest {
    AssetRequest::Change(ValueChange {
        asset: s(asset),
        date,
        value_date: None,
        ttype: None,
        kind,
        amount: dec(amount),
        areas: areas.iter().map(|a| s(a)).collect(),
        offset_account: None,
        reason: None,
        text: String::new(),
    })
}

/// Group asset in the tax area: depreciation on the sum of its members
/// (12,00,000 full rate + 8,00,000 half rate: 1,80,000 + 60,000).
/// Rows: AST-003, AST-056.
#[test]
fn assets_group_asset() {
    let mut a1 = ax::machine("M1");
    a1.group.insert(s("15"), s("G1"));
    let mut a2 = ax::machine("M2");
    a2.group.insert(s("15"), s("G1"));
    let mut k = kernel(&[("G1", ax::asset_of("GRP", "Block P&M")), ("A1", a1), ("A2", a2)]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    ok(&mut k, acq("A2", d(2026, 11, 15), "800000"));
    let f = report::forecast(&k.config, &k.state, "G1", "15", 2026, 1).unwrap();
    assert_eq!(f, vec![(2026, dec("240000"))]);
    // The member itself has no depreciation of its own in that area.
    let v = report::values(&k.config, &k.state, "A1", "15", 2026, 12).unwrap();
    assert_eq!((v.apc, v.ordinary), (dec("1200000"), Decimal::ZERO));
}

/// Adjustment of selected areas only: a restoration provision
/// capitalised in the book area; a tax-free reserve reducing cost in the tax area only.
/// Rows: AST-039, AST-067, AST-073, AST-074.
#[test]
fn assets_area_adjustments() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.accounts.insert(s("291500"), ledger_kernel::Account::new("Provision for restoration", ledger_kernel::AccountKind::Gl, false));
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let mut c = ValueChange {
        asset: s("A1"),
        date: d(2026, 8, 20),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Adjustment(Kind::Cost),
        amount: dec("50000"),
        areas: vec![s("01")],
        offset_account: Some(s("291500")),
        reason: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Change(c.clone()));
    assert_eq!(lines(&doc), want(&[("140710", "50000"), ("291500", "-50000")]));
    assert_eq!(reg(&k, "A1", "15").cost, dec("1200000"));
    c.areas = vec![s("15")];
    c.amount = dec("-100000");
    c.offset_account = None;
    let doc = ok(&mut k, AssetRequest::Change(c));
    assert!(doc.lines.is_empty());
    assert_eq!(reg(&k, "A1", "15").cost, dec("1100000"));
    assert_eq!(reg(&k, "A1", "01").cost, dec("1250000"));
}

/// No depreciation in a shut-down period.
/// Rows: AST-005, AST-094.
#[test]
fn assets_shutdown() {
    let mut m = with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLX", 10) });
    m.assignments.push(Assignment { from: d(2026, 9, 1), cost_center: Some(s("CC-100")), shutdown: true, ..Assignment::default() });
    m.assignments.push(Assignment { from: d(2026, 10, 1), cost_center: Some(s("CC-100")), ..Assignment::default() });
    let mut k = kernel(&[("A1", m)]);
    let x = key_from(&k, "SL", |x| x.shutdown = true);
    k.config.assets.keys.insert(s("SLX"), x);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 7));
    assert_eq!(lines(&runs[4]), want(&[("641600", "9500"), ("141400", "-9500")]));
    assert!(runs[5].lines.is_empty());
    assert_eq!(lines(&runs[6]), want(&[("641600", "9500"), ("141400", "-9500")]));
}

/// Depreciation stops at the end of the life; a fully depreciated asset is
/// scrapped without gain or loss. a memo value stays on the books.
/// Rows: AST-057, AST-088, AST-091.
#[test]
fn assets_end_of_life_and_memo_value() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", t("SL", 1))), ("A2", with_terms("PM", "01", t("SLM", 1)))]);
    let x = key_from(&k, "SL", |x| x.memo_value = Some(Decimal::ONE));
    k.config.assets.keys.insert(s("SLM"), x);
    ok(&mut k, acq("A1", d(2026, 4, 1), "12000"));
    ok(&mut k, acq("A2", d(2026, 4, 1), "12000"));
    let f = report::forecast(&k.config, &k.state, "A1", "01", 2026, 2).unwrap();
    assert_eq!(f, vec![(2026, dec("12000")), (2027, Decimal::ZERO)]);
    assert_eq!(report::values(&k.config, &k.state, "A2", "01", 2027, 12).unwrap().nbv, Decimal::ONE);
    runs_until(&mut k, (2026, 1), (2027, 1));
    let mut r = ax::sale("A1", d(2027, 4, 30), "0");
    r.proceeds = Proceeds::Scrap;
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert_eq!(lines(&doc), want(&[("141400", "12000"), ("140710", "-12000")]));
}

/// Unplanned depreciation beyond the net book value is refused unless the area
/// allows a negative net book value.
/// Rows: AST-009, AST-089.
#[test]
fn assets_below_zero() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    let e = refuse(&mut k, change("A1", ChangeKind::Unplanned, "150000", d(2026, 8, 20), &["01"]));
    assert!(matches!(asset_err(e), AssetError::Sign { value: "net book value", .. }));
    k.config.assets.areas.get_mut("01").unwrap().below_zero = true;
    ok(&mut k, change("A1", ChangeKind::Unplanned, "150000", d(2026, 8, 20), &["01"]));
}

/// Maximum base amount for depreciation (e.g. a capped value for cars): base 10,00,000
/// instead of 12,00,000: (10,00,000 - 60,000) / 120 = 7,833.33 a month.
/// Rows: AST-085, AST-095.
#[test]
fn assets_maximum_base() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLC", 10) }))]);
    let x = key_from(&k, "SL", |x| x.max_base = vec![(d(2020, 4, 1), dec("1000000"))]);
    k.config.assets.keys.insert(s("SLC"), x);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(report::values(&k.config, &k.state, "A1", "01", 2026, 5).unwrap().ordinary, dec("7833.33"));
}

/// Base value half of cost: 10 % of 5,00,000 = 50,000 a year.
/// Rows: AST-085.
#[test]
fn assets_base_value_half_cost() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", t("PCTH", 0)))]);
    let x = key_from(&k, "PCT", |x| x.base = BaseValue::HalfCost);
    k.config.assets.keys.insert(s("PCTH"), x);
    ok(&mut k, acq("A1", d(2026, 4, 1), "1000000"));
    assert_eq!(report::forecast(&k.config, &k.state, "A1", "01", 2026, 1).unwrap(), vec![(2026, dec("50000"))]);
}

/// Rounding to whole rupees (net-book-value basis): the periods carry paise (791.67, 791.66,
/// ...) and the year end takes the rounding. 1,00,000 less 5 % scrap over 120 months =
/// 791.6667 a month; August to March = 6,333.3333; net book value 93,666.6667 -> 93,667, so
/// the year is 6,333 and March posts 6,333 - 5,541.67 = 791.33.
/// Rows: AST-096. Issue 220: this test asserted whole-rupee periods (792, 791) before.
#[test]
fn assets_rounding_whole_rupees() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.assets.areas.get_mut("01").unwrap().rounding = Some(Rounding { decimals: 0, mode: RoundMode::Arithmetic, ..Rounding::default() });
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 12));
    assert_eq!(lines(&runs[4]), want(&[("641600", "791.67"), ("141400", "-791.67")]));
    assert_eq!(lines(&runs[5]), want(&[("641600", "791.66"), ("141400", "-791.66")]));
    assert_eq!(lines(&runs[11]), want(&[("641600", "791.33"), ("141400", "-791.33")]));
    assert_eq!(report::values(&k.config, &k.state, "A1", "01", 2026, 12).unwrap().ordinary, dec("6333"));
}

/// Issue 220 (AST-096): the year is rounded on the net book value by default, or on the
/// depreciation amount. Cost 1,00,000.60, scrap 5 % = 5,000.03, base 95,000.57 / 120 months
/// = 791.671417 a month.
/// Year 2026 (8 months): 6,333.371333. Net-book-value basis: 1,00,000.60 - 6,333.371333 =
/// 93,667.228667 -> 93,667, so the year is 6,333.60. Depreciation basis: 6,333.
/// Year 2027 (12 months): 9,500.057. Net-book-value basis: 93,667 - 9,500.057 = 84,166.943 ->
/// 84,167, so 9,500.00 (cumulative 15,833.60); depreciation basis: 9,500 (cumulative 15,833).
#[test]
fn issue_220_year_rounding_basis() {
    for (basis, y1, y2) in [(RoundBasis::NetBookValue, "6333.60", "15833.60"), (RoundBasis::Depreciation, "6333", "15833")] {
        let mut k = kernel(&[("A1", ax::machine("M1"))]);
        k.config.assets.areas.get_mut("01").unwrap().rounding = Some(Rounding { decimals: 0, mode: RoundMode::Arithmetic, basis });
        ok(&mut k, acq("A1", d(2026, 8, 15), "100000.60"));
        let v1 = report::values(&k.config, &k.state, "A1", "01", 2026, 12).unwrap();
        let v2 = report::values(&k.config, &k.state, "A1", "01", 2027, 12).unwrap();
        assert_eq!((v1.ordinary, v2.ordinary), (dec(y1), dec(y2)), "{basis:?}");
        // Within the year the periods carry paise: August 791.67, Aug-Sep 1,583.34.
        let v = report::values(&k.config, &k.state, "A1", "01", 2026, 6).unwrap();
        assert_eq!(v.ordinary, dec("1583.34"), "{basis:?}");
    }
}

/// Short income-tax year: depreciation in proportion (6 of 12 months: 90,000).
/// Rows: AST-097.
#[test]
fn assets_short_year_tax_block() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.assets.short_years.insert(2026, 6);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let b = report::tax_blocks(&k.config, &k.state, "15", 2026).unwrap();
    assert_eq!(b["IT15"][&2026].depreciation, dec("90000"));
}

/// Special depreciation as a separate kind with its own accounts: 20 % of cost in the
/// first year, spread per period (8 x 20,000).
/// Rows: AST-075, AST-078, AST-098.
#[test]
fn assets_special_depreciation() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), special_key: Some(s("SPEC")), ..t("SL", 10) }))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!(lines(&runs[4]), want(&[("641600", "9500"), ("141400", "-9500"), ("644800", "20000"), ("142110", "-20000")]));
    assert_eq!(report::values(&k.config, &k.state, "A1", "01", 2026, 12).unwrap().special, dec("160000"));
}

/// Life shortened to 5 years from 1 Apr 2027 with the remaining-life key:
/// (12,00,000 - 76,000 - 60,000) / 52 months = 20,461.54 a month; planned values follow the
/// changed terms at once (they are never stored).
/// Rows: AST-077, AST-099, AST-110.
#[test]
fn assets_change_of_life() {
    let terms = Terms {
        scrap_pct: Some(dec("5")),
        changes: vec![TermsChange { from: d(2027, 4, 1), life_years: Some(5), ..TermsChange::default() }],
        ..t("SLR", 10)
    };
    let mut k = kernel(&[("A1", with_terms("PM", "01", terms))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let f = report::forecast(&k.config, &k.state, "A1", "01", 2026, 2).unwrap();
    assert_eq!(f, vec![(2026, dec("76000")), (2027, dec("245538.46"))]);
}

/// Back-dated retirement (value date 31 August) after runs to October: the
/// depreciation posted for September and October is taken back.
/// Rows: AST-055.
#[test]
fn assets_backdated_retirement() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 7));
    let mut r = ax::sale("A1", d(2026, 10, 31), "0");
    r.value_date = Some(d(2026, 8, 31));
    r.proceeds = Proceeds::Scrap;
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert_eq!(lines(&doc), want(&[("641600", "-19000"), ("141400", "19000"), ("141400", "9500"), ("140710", "-1200000"), ("841200", "1190500")]));
}

/// GL-114: period row for asset lines. The asset row is open for periods 1-8 of 2026 only
/// (asset close for December done) while the G/L stays open: an acquisition of 12,00,000 on
/// 15 Nov posts; one of 1,00,000 on 15 Dec (period 9) is refused for the asset row; a G/L
/// journal of 1,000 on 15 Dec still posts. Opening the row to period 9 lets the acquisition
/// post.
#[test]
fn gl_114_asset_period_row() {
    use ledger_kernel::{PeriodKind, PeriodRule};
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.periods.push(PeriodRule::new(Some(PeriodKind::Asset), 2026, 1, 8));
    let nov = ok(&mut k, acq("A1", d(2026, 11, 15), "1200000"));
    assert!(nov.lines.iter().any(|l| l.asset.as_deref() == Some("A1") && l.local == dec("1200000")));
    let e = refuse(&mut k, acq("A1", d(2026, 12, 15), "100000"));
    assert_eq!(e, Rejection::PeriodClosed { fiscal_year: 2026, period: 9, kind: PeriodKind::Asset });
    let j = ok_req(&mut k, ledger_kernel::sample::journal("JE", d(2026, 12, 15), "INR", &[("600500", None, "1000"), ("111400", None, "-1000")]));
    assert_eq!(j.lines.len(), 2);
    if let Some(r) = k.config.periods.iter_mut().find(|r| r.kind == Some(PeriodKind::Asset)) {
        r.to_period = 9;
    }
    let dec15 = ok(&mut k, acq("A1", d(2026, 12, 15), "100000"));
    assert!(dec15.lines.iter().any(|l| l.asset.as_deref() == Some("A1") && l.local == dec("100000")));
}
