//! Depreciation calculation (the asset spec WP2, AST-075..099): keys, methods, period control,
//! scrap value, shift, unit of production, income-tax block rules. Fiscal year April-March,
//! period 5 = August.

mod assets_support;
use assets_support::*;

fn with_terms(class: &str, area: &str, t: Terms) -> AssetMaster {
    let mut m = ax::asset_of(class, "Machine");
    m.terms.insert(s(area), t);
    m
}

fn t(key: &str, years: u32) -> Terms {
    Terms { key: s(key), life_years: years, ..Terms::default() }
}

fn values(k: &Kernel, asset: &str, area: &str, fy: i32, p: u32) -> report::Values {
    report::values(&k.config, &k.state, asset, area, fy, p).unwrap()
}

fn forecast(k: &Kernel, asset: &str, from: i32, years: i32) -> Vec<Decimal> {
    report::forecast(&k.config, &k.state, asset, "01", from, years).unwrap().into_iter().map(|(_, x)| x).collect()
}

/// WP2: Schedule II straight line, residual 5 %, life 10 years, put to use 15 Aug 2026, pro
/// rata from the period start: 1,14,000 a year, 9,500 a month; FY 2026-27 = 8 x 9,500 = 76,000;
/// NBV 31 Mar 2027 = 11,24,000.
/// Rows: AST-010, AST-075, AST-076, AST-090.
#[test]
fn assets_schedule_ii_straight_line() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let v = values(&k, "A1", "01", 2026, 12);
    assert_eq!(v.ordinary, dec("76000"));
    assert_eq!(v.nbv, dec("1124000"));
    assert_eq!(values(&k, "A1", "01", 2026, 5).ordinary, dec("9500"));
    assert_eq!(forecast(&k, "A1", 2026, 2), vec![dec("76000"), dec("114000")]);
    // The group area takes the terms of the book area: 14,457.83 USD x 95 % / 120 x 8.
    assert_eq!(values(&k, "A1", "30", 2026, 12).ordinary, dec("915.66"));
    // The same with an absolute scrap value of 60,000.
    let mut k = kernel(&[("A1", with_terms("PM", "01", Terms { scrap: Some(dec("60000")), ..t("SL", 10) }))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(values(&k, "A1", "01", 2026, 12).ordinary, dec("76000"));
}

/// Income-tax WDV 15 % on the block. Put to use 15 Aug 2026 (229 days):
/// full rate 1,80,000; put to use 15 Nov 2026 (137 days): half rate 90,000. Additional
/// depreciation 20 %: 2,40,000, or half (1,20,000) with the other half the next year.
/// Rows: AST-092.
#[test]
fn assets_income_tax_block_rates() {
    let blocks = |k: &Kernel, fy: i32| report::tax_blocks(&k.config, &k.state, "15", fy).unwrap();
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let y = &blocks(&k, 2026)["IT15"][&2026];
    assert_eq!((y.additions_full, y.depreciation, y.closing), (dec("1200000"), dec("180000"), dec("1020000")));
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 11, 15), "1200000"));
    let y = &blocks(&k, 2026)["IT15"][&2026];
    assert_eq!((y.additions_half, y.depreciation), (dec("1200000"), dec("90000")));
    // Additional depreciation on new plant and machinery.
    let add = with_terms("PM", "15", Terms { special_key: Some(s("ITADD")), ..t("IT15", 0) });
    let mut k = kernel(&[("A1", add.clone())]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(blocks(&k, 2026)["IT15"][&2026].additional, dec("240000"));
    let mut k = kernel(&[("A1", add)]);
    ok(&mut k, acq("A1", d(2026, 11, 15), "1200000"));
    let b = blocks(&k, 2027);
    assert_eq!((b["IT15"][&2026].additional, b["IT15"][&2026].carry), (dec("120000"), dec("120000")));
    // Next year: WDV 15 % of (12,00,000 - 90,000 - 1,20,000) = 1,48,500 plus the carried half.
    assert_eq!((b["IT15"][&2027].depreciation, b["IT15"][&2027].additional), (dec("148500"), dec("120000")));
}

/// Declining balance 3 x straight line (life 10 -> 30 %) with changeover to
/// straight line over the remaining life when higher: year 8 NBV 82,354.30, 3 years left ->
/// 27,451.43 > 24,706.29.
/// Rows: AST-079, AST-081, AST-112.
#[test]
fn assets_declining_balance_changeover() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", t("DB3", 10)))]);
    ok(&mut k, acq("A1", d(2026, 4, 1), "1000000"));
    let f = forecast(&k, "A1", 2026, 10);
    assert_eq!(f[0], dec("300000"));
    assert_eq!(f[1], dec("210000"));
    assert_eq!(f[6], dec("35294.70"));
    assert_eq!(f[7], dec("27451.43"));
    let total: Decimal = f.iter().copied().sum();
    assert_eq!(total, dec("1000000"));
}

/// Written-down value (Schedule II WDV option), sum of the years'
/// digits, percentage of cost, multi-level rates.
/// Rows: AST-078, AST-080, AST-082, AST-084.
#[test]
fn assets_other_methods() {
    let mut k = kernel(&[
        ("W", with_terms("PM", "01", t("WDV", 10))),
        ("Y", with_terms("PM", "01", t("SYD", 4))),
        ("P", with_terms("PM", "01", t("PCT", 0))),
        ("M", with_terms("PM", "01", t("ML", 0))),
    ]);
    k.config.assets.keys.insert(
        s("ML"),
        DepreciationKey {
            method: Method::MultiLevel(vec![
                Level { from_year: 1, pct: dec("20"), on_nbv: false },
                Level { from_year: 3, pct: dec("10"), on_nbv: false },
            ]),
            ..k.config.assets.keys["PCT"].clone()
        },
    );
    for a in ["W", "Y", "P", "M"] {
        ok(&mut k, acq(a, d(2026, 4, 1), "1000000"));
    }
    assert_eq!(forecast(&k, "W", 2026, 2), vec![dec("181000"), dec("148239")]);
    assert_eq!(forecast(&k, "Y", 2026, 2), vec![dec("400000"), dec("300000")]);
    assert_eq!(forecast(&k, "P", 2026, 2), vec![dec("100000"), dec("100000")]);
    assert_eq!(forecast(&k, "M", 2026, 3), vec![dec("200000"), dec("200000"), dec("100000")]);
}

/// Period control of the acquisition: half-year rule, mid-year, daily.
/// Rows: AST-086, AST-087.
#[test]
fn assets_period_control() {
    let key = |timing: Timing, k: &Kernel| DepreciationKey {
        periods: PeriodControl { acquisition: timing, ..PeriodControl::default() },
        ..k.config.assets.keys["SL"].clone()
    };
    let mut k = kernel(&[
        ("H", with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLH", 10) })),
        ("Y", with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLY", 10) })),
        ("D", with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLD", 10) })),
    ]);
    let (h, y, dd) = (key(Timing::HalfYear, &k), key(Timing::MidYear, &k), key(Timing::Daily, &k));
    k.config.assets.keys.insert(s("SLH"), h);
    k.config.assets.keys.insert(s("SLY"), y);
    k.config.assets.keys.insert(s("SLD"), dd);
    for a in ["H", "Y", "D"] {
        ok(&mut k, acq(a, d(2026, 8, 15), "1200000"));
    }
    // First half-year acquisition: from the start of the year, a full year.
    assert_eq!(values(&k, "H", "01", 2026, 12).ordinary, dec("114000"));
    // Mid-year: from period 7, six months.
    assert_eq!(values(&k, "Y", "01", 2026, 12).ordinary, dec("57000"));
    // Daily: 17 of 31 days of August.
    assert_eq!(values(&k, "D", "01", 2026, 5).ordinary, dec("5209.68"));
}

/// Double shift raises the month's depreciation by 50 %: 9,500 -> 14,250.
/// Rows: AST-005, AST-093.
#[test]
fn assets_shift_factor() {
    let mut m = with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLS", 10) });
    m.assignments.push(Assignment { from: d(2026, 9, 1), cost_center: Some(s("CC-100")), shift: dec("0.5"), ..Assignment::default() });
    m.assignments.push(Assignment { from: d(2026, 10, 1), cost_center: Some(s("CC-100")), ..Assignment::default() });
    let mut k = kernel(&[("A1", m)]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 7));
    assert_eq!(lines(&runs[4]), want(&[("641600", "9500"), ("141400", "-9500")]));
    assert_eq!(lines(&runs[5]), want(&[("641600", "14250"), ("141400", "-14250")]));
    assert_eq!(lines(&runs[6]), want(&[("641600", "9500"), ("141400", "-9500")]));
}

/// Unit of production: 1,00,000 units in total, 2,500 in August, depreciable
/// 11,40,000 -> 28,500.
/// Rows: AST-083.
#[test]
fn assets_unit_of_production() {
    let mut m = with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), total_units: Some(dec("100000")), ..t("UOP", 0) });
    m.units = vec![(2026, 5, dec("2500")), (2026, 6, dec("1000"))];
    let mut k = kernel(&[("A1", m)]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 6));
    assert_eq!(lines(&runs[4]), want(&[("641600", "28500"), ("141400", "-28500")]));
    assert_eq!(lines(&runs[5]), want(&[("641600", "11400"), ("141400", "-11400")]));
}

/// An asset classified as held for sale (Ind AS 105) is no longer depreciated from
/// the day after.
/// Rows: AST-060.
#[test]
fn assets_held_for_sale_stops_depreciation() {
    let mut m = ax::machine("M1");
    m.held_for_sale = Some(d(2026, 10, 31));
    let mut k = kernel(&[("A1", m)]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(values(&k, "A1", "01", 2026, 12).ordinary, dec("28500"));
}

/// A key without life is an error for the run; nothing is posted.
/// Rows: AST-105.
#[test]
fn assets_missing_life_blocks_run() {
    let mut k = kernel(&[("A1", with_terms("PM", "01", t("SL", 0)))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let e = refuse(&mut k, AssetRequest::Run(ax::run(2026, 1)));
    assert!(matches!(asset_err(e), AssetError::RunErrors(_)));
}

/// Manual depreciation replaces the planned amount of its period.
/// Rows: AST-072.
#[test]
fn assets_manual_depreciation() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 5));
    let ch = ValueChange {
        asset: s("A1"),
        date: d(2026, 9, 10),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Manual,
        amount: dec("20000"),
        areas: vec![s("01")],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Change(ch));
    assert!(doc.lines.is_empty(), "manual depreciation is posted by the run");
    let runs = runs_until(&mut k, (2026, 6), (2026, 7));
    assert_eq!(lines(&runs[0]), want(&[("641600", "20000"), ("141400", "-20000")]));
    assert_eq!(lines(&runs[1]), want(&[("641600", "9500"), ("141400", "-9500")]));
}

/// Impairment (unplanned depreciation) is posted by the next run;
/// with the remaining-life key the depreciation after it is recalculated on the lower
/// carrying amount (Ind AS 36 ¶63).
/// Rows: AST-019, AST-069, AST-077.
#[test]
fn assets_impairment_and_remaining_life() {
    let m = with_terms("PM", "01", Terms { scrap_pct: Some(dec("5")), ..t("SLR", 10) });
    let mut k = kernel(&[("A1", m)]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 6));
    let mut ch = ValueChange {
        asset: s("A1"),
        date: d(2026, 9, 30),
        value_date: None,
        ttype: Some(s("IMP")),
        kind: ChangeKind::Unplanned,
        amount: dec("100000"),
        areas: vec![s("01")],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    assert_eq!(asset_err(refuse(&mut k, AssetRequest::Change(ch.clone()))), AssetError::ReasonRequired);
    ch.reason = Some(s("IMP1"));
    let doc = ok(&mut k, AssetRequest::Change(ch));
    assert!(doc.lines.is_empty());
    let run = runs_until(&mut k, (2026, 7), (2026, 7)).remove(0);
    // October: (12,00,000 - 19,000 - 1,00,000 - 60,000) / 118 = 8,652.54.
    assert_eq!(lines(&run), want(&[("643200", "100000"), ("142110", "-100000"), ("641600", "8652.54"), ("141400", "-8652.54")]));
}
