//! Depreciation keys and area posting, completed (the asset spec AST-008, 081, 085, 090, 097): every
//! posting indicator of a depreciation book, every changeover rule, the base values, the scrap
//! value rules and the short fiscal year without reduction. Fiscal year April-March, period 5 =
//! August. Amounts in INR (company currency) unless stated.

mod assets_support;
use assets_support::*;
use ledger_kernel::gl::model::{FiscalVariant, FiscalYearDef};
use ledger_kernel::{Account, AccountKind};

fn with_terms(area: &str, t: Terms) -> AssetMaster {
    let mut m = ax::machine("Machine");
    m.terms.insert(s(area), t);
    m
}

fn t(key: &str, years: u32) -> Terms {
    Terms { key: s(key), life_years: years, ..Terms::default() }
}

/// A copy of a sample key, changed by `f`, saved under `name`.
fn derive_key(k: &mut Kernel, from: &str, name: &str, f: impl FnOnce(&mut DepreciationKey)) {
    let mut key = k.config.assets.keys[from].clone();
    f(&mut key);
    k.config.assets.keys.insert(s(name), key);
}

fn forecast(k: &Kernel, asset: &str, from: i32, years: i32) -> Vec<Decimal> {
    report::forecast(&k.config, &k.state, asset, "01", from, years).unwrap().into_iter().map(|(_, x)| x).collect()
}

fn add_account(k: &mut Kernel, no: &str, name: &str) {
    k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
}

// ---------------------------------------------------------------- AST-008

/// Kernel whose income-tax area 15 posts by `posting`, depreciating straight line over 10
/// years with 5 % residual value like the book area, on its own accounts (cost 144200,
/// accumulated depreciation 121900, offset 277400, expense 641600).
fn area15(posting: AreaPosting) -> Kernel {
    let mut m = ax::machine("M1");
    m.terms.insert(s("15"), Terms { scrap_pct: Some(dec("5")), ..t("SL", 10) });
    let mut k = kernel(&[("A1", m)]);
    add_account(&mut k, "121900", "Plant and machinery: tax area accumulated depreciation");
    k.config.assets.areas.get_mut("15").unwrap().posting = posting;
    for (key, acc) in
        [(AssetKey::Cost, "144200"), (AssetKey::AccOrdinary, "121900"), (AssetKey::ExpOrdinary, "641600"), (AssetKey::AreaOffset, "277400")]
    {
        k.config.assets.accounts.push(AssetAccountRule { account_group: s(ax::PM), area: s("15"), key, account: s(acc) });
    }
    k
}

/// The seven posting indicators of a depreciation book (area 15 next to the book area 01, both
/// 12,00,000 acquired 15 Aug 2026, (12,00,000 - 60,000) / 120 = 9,500 a month from August):
///
/// | indicator | acquisition document | run of August | periodic posting |
/// |---|---|---|---|
/// | none (statistical) | book only | book 9,500 | nothing |
/// | real time | book + 144200 / 277400 1,200,000 | book + area 15 9,500 | nothing |
/// | values directly and depreciation | as real time | as real time | nothing |
/// | depreciation only | book only | book + area 15 9,500 | nothing |
/// | values directly only | as real time | book only | nothing |
/// | values periodically and depreciation | book only | book + area 15 9,500 | 144200 / 277400 |
/// | values periodically only | book only | book only | 144200 / 277400 |
///
/// "Book only" acquisition: 140710 Dr / 220900 (vendor V-1) Cr 12,00,000.
/// Rows: AST-008.
#[test]
fn assets_008_all_posting_indicators() {
    let book_acq = [("140710", "1200000"), ("220900", "-1200000")];
    let area_acq = [("144200", "1200000"), ("277400", "-1200000")];
    let book_run = [("641600", "9500"), ("141400", "-9500")];
    let both_run = [("641600", "19000"), ("141400", "-9500"), ("121900", "-9500")];
    let cases: [(AreaPosting, bool, bool, bool); 7] = [
        (AreaPosting::None, false, false, false),
        (AreaPosting::RealTime, true, true, false),
        (AreaPosting::DirectAndDepreciation, true, true, false),
        (AreaPosting::DepreciationOnly, false, true, false),
        (AreaPosting::AcquisitionOnlyDirect, true, false, false),
        (AreaPosting::Periodic, false, true, true),
        (AreaPosting::AcquisitionOnlyPeriodic, false, false, true),
    ];
    for (posting, values_now, depreciation, periodic) in cases {
        let mut k = area15(posting);
        let doc = ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
        let mut expect: Vec<(&str, &str)> = book_acq.to_vec();
        if values_now {
            expect.extend(area_acq);
        }
        assert_eq!(lines(&doc), want(&expect), "{posting:?}: acquisition");
        let runs = runs_until(&mut k, (2026, 1), (2026, 5));
        assert!(runs[..4].iter().all(|r| r.lines.is_empty()), "{posting:?}: runs before August");
        let expect: &[(&str, &str)] = if depreciation { &both_run } else { &book_run };
        assert_eq!(lines(&runs[4]), want(expect), "{posting:?}: run of August");
        let doc = ok(&mut k, AssetRequest::Periodic(PeriodicPosting { date: d(2026, 8, 31) }));
        if periodic {
            assert_eq!(lines(&doc), want(&area_acq), "{posting:?}: periodic posting");
        } else {
            assert!(doc.lines.is_empty(), "{posting:?}: periodic posting {:?}", lines(&doc));
        }
        assert_eq!(k.state.balance("144200").local, if values_now || periodic { dec("1200000") } else { Decimal::ZERO });
        assert_eq!(k.state.balance("121900").local, if depreciation { dec("-9500") } else { Decimal::ZERO });
    }
}

// ---------------------------------------------------------------- AST-081

/// Declining-balance asset: 10,00,000 acquired 1 Apr 2026, life 10 years, key `name`.
fn declining(name: &str, factor: &str, changeover: Changeover, base: BaseValue) -> Kernel {
    let mut k = kernel(&[("A1", with_terms("01", t(name, 10)))]);
    derive_key(&mut k, "DB3", name, |key| {
        key.method = Method::Declining { factor: dec(factor), max_pct: dec("100"), min_pct: Decimal::ZERO };
        key.changeover = changeover;
        key.base = base;
    });
    ok(&mut k, acq("A1", d(2026, 4, 1), "1000000"));
    k
}

fn decs(x: &[&str]) -> Vec<Decimal> {
    x.iter().map(|v| dec(v)).collect()
}

/// Changeover when straight line is higher, in the start year or not, or the year after.
/// Declining 0.5 x 10 % = 5 %: straight line 1,00,000 beats 50,000 already in the start year:
/// - straight-line-higher changes over at once: 10,00,000 / 10 = 1,00,000 in each year;
/// - not in the start year: 50,000 first, then 9,50,000 / 9 years = 1,05,555.56;
/// - the year after: also 50,000 then 1,05,555.56.
///
/// Declining 3 x 10 % = 30 %: net book value after 7 years 82,354.30; straight line over the 3
/// years left (27,451.43) beats 24,706.29 in year 8:
/// - straight-line-higher: year 8 = 27,451.43;
/// - the year after: year 8 still 24,706.29 (net book value 57,648.01), years 9 and 10 share
///   57,648.01 (28,824.01 + 28,824.00); total 10,00,000.
///
/// The variants "without recording the changeover year / period" of the reference are these
/// same rules: the kernel never stores the changeover year, it recalculates it.
/// Rows: AST-081.
#[test]
fn assets_081_changeover_straight_line_higher_variants() {
    let k = declining("DBA", "0.5", Changeover::StraightLineHigher, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 2), decs(&["100000", "100000"]));
    let k = declining("DBB", "0.5", Changeover::StraightLineHigherNotStartYear, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 2), decs(&["50000", "105555.56"]));
    let k = declining("DBC", "0.5", Changeover::NextYearStraightLineHigher, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 2), decs(&["50000", "105555.56"]));

    let k = declining("DBD", "3", Changeover::StraightLineHigher, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 10)[7], dec("27451.43"));
    let k = declining("DBE", "3", Changeover::NextYearStraightLineHigher, BaseValue::Cost);
    let f = forecast(&k, "A1", 2026, 10);
    assert_eq!(f[..8], decs(&["300000", "210000", "147000", "102900", "72030", "50421", "35294.70", "24706.29"])[..]);
    assert_eq!(f[8] + f[9], dec("57648.01"));
    assert_eq!(f.iter().copied().sum::<Decimal>(), dec("1000000"));
}

/// Changeover by net book value, 30 % declining on 10,00,000 (net book values at year ends:
/// 7,00,000; 4,90,000; 3,43,000; 2,40,100; 1,68,070; 1,17,649):
/// - at 20 % of cost (2,00,000): reached at the start of year 6 (1,68,070): year 6 =
///   1,68,070 / 5 = 33,614 instead of 50,421;
/// - at 40 % of the base value, with the base half cost (5,00,000 x 40 % = 2,00,000): the same
///   year and amount;
/// - below 1,50,000: reached at the start of year 7 (1,17,649): year 6 = 50,421, year 7 =
///   1,17,649 / 4 = 29,412.25;
/// - when 30 % of the net book value falls below the straight-line amount on the original
///   base (10,00,000 / 10 = 1,00,000): year 5 (72,030 < 1,00,000): 1,00,000 in years 5 and 6,
///   the rest 40,100 in year 7, nothing after.
///
/// Rows: AST-081.
#[test]
fn assets_081_changeover_by_value() {
    let k = declining("DBF", "3", Changeover::NbvPercentOfCost(dec("20")), BaseValue::Cost);
    let f = forecast(&k, "A1", 2026, 6);
    assert_eq!((f[4], f[5]), (dec("72030"), dec("33614")));
    let k = declining("DBG", "3", Changeover::NbvPercentOfBase(dec("40")), BaseValue::HalfCost);
    let f = forecast(&k, "A1", 2026, 6);
    assert_eq!((f[4], f[5]), (dec("72030"), dec("33614")));
    let k = declining("DBH", "3", Changeover::NbvBelow(dec("150000")), BaseValue::Cost);
    let f = forecast(&k, "A1", 2026, 7);
    assert_eq!((f[5], f[6]), (dec("50421"), dec("29412.25")));
    let k = declining("DBI", "3", Changeover::BelowStraightLineAmount, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 8), decs(&["300000", "210000", "147000", "102900", "100000", "100000", "40100", "0"]));
}

/// After the end of life: 30 % declining without changeover leaves 0.7^10 x 10,00,000 =
/// 28,247.5249 after 10 years and takes 30 % of it in year 11 (cumulative 9,80,226.73 less
/// 9,71,752.48 = 8,474.25); with the after-life changeover the whole rest, 28,247.52, is
/// written off in year 11.
///
/// Inflation (index revaluation after the life): straight line over the remaining life,
/// 1,20,000 over one year (10,000 a month, nothing left on 31 Mar 2027); a revaluation of
/// 12,000 on 1 Apr 2027 (142800 Dr / 457200 Cr) is written off over the next year, 1,000 a
/// month, with the after-life changeover; without it nothing (the life is over).
/// Rows: AST-081.
#[test]
fn assets_081_changeover_after_life_and_inflation() {
    let k = declining("DBJ", "3", Changeover::None, BaseValue::Cost);
    assert_eq!(forecast(&k, "A1", 2026, 11)[10], dec("8474.25"));
    let k = declining("DBK", "3", Changeover::AfterLife, BaseValue::Cost);
    let f = forecast(&k, "A1", 2026, 12);
    assert_eq!((f[10], f[11]), (dec("28247.52"), Decimal::ZERO));
    assert_eq!(f.iter().copied().sum::<Decimal>(), dec("1000000"));

    for (name, changeover, year2) in [("SLA", Changeover::AfterLife, "12000"), ("SLB", Changeover::None, "0")] {
        let mut k = kernel(&[("A1", with_terms("01", t(name, 1)))]);
        derive_key(&mut k, "SLR", name, |key| key.changeover = changeover);
        ok(&mut k, acq("A1", d(2026, 4, 1), "120000"));
        let reval = ValueChange {
            asset: s("A1"),
            date: d(2027, 4, 1),
            value_date: None,
            ttype: None,
            kind: ChangeKind::Revaluation,
            amount: dec("12000"),
            areas: vec![s("01")],
            offset_account: None,
            reason: None,
            text: String::new(),
        };
        let doc = ok(&mut k, AssetRequest::Change(reval));
        assert_eq!(lines(&doc), want(&[("142800", "12000"), ("457200", "-12000")]));
        assert_eq!(forecast(&k, "A1", 2026, 3), decs(&["120000", year2, "0"]), "{name}");
    }
}

// ---------------------------------------------------------------- AST-085

/// 10 % a year of a base value; 10,00,000 acquired 1 Apr 2026.
fn pct_on(base: BaseValue) -> Kernel {
    let mut k = kernel(&[("A1", with_terms("01", t("PB", 0)))]);
    derive_key(&mut k, "PCT", "PB", |key| key.base = base);
    k.config.assets.indexes.insert(s("IDX"), [(2026, dec("100")), (2027, dec("110")), (2028, dec("121"))].into_iter().collect());
    k.config.assets.areas.get_mut("01").unwrap().index_series = Some(s("IDX"));
    ok(&mut k, acq("A1", d(2026, 4, 1), "1000000"));
    k
}

/// Base values without impairment (10 % a year):
/// - cost: 1,00,000 every year;
/// - net book value without the current year's depreciation (opening value of the year):
///   10,00,000; 9,00,000; 8,10,000 -> 1,00,000; 90,000; 81,000;
/// - mean net book value (opening value and value before the year's depreciation, the
///   acquisition counts half in its year): (0 + 10,00,000) / 2 -> 50,000; then 9,50,000 ->
///   95,000; then 8,55,000 -> 85,500;
/// - the year's acquisitions: 1,00,000 in 2026, nothing after;
/// - replacement value (index 100, 110, 121): 10,00,000; 11,00,000; 12,10,000 -> 1,00,000;
///   1,10,000; 1,21,000; half of it: 50,000; 55,000; 60,500.
///
/// Rows: AST-085.
#[test]
fn assets_085_base_values_by_year() {
    for (base, years) in [
        (BaseValue::Cost, ["100000", "100000", "100000"]),
        (BaseValue::NbvBeforeYearDepreciation, ["100000", "90000", "81000"]),
        (BaseValue::MeanNbv, ["50000", "95000", "85500"]),
        (BaseValue::YearAcquisitions, ["100000", "0", "0"]),
        (BaseValue::ReplacementValue, ["100000", "110000", "121000"]),
        (BaseValue::HalfReplacementValue, ["50000", "55000", "60500"]),
    ] {
        let k = pct_on(base);
        assert_eq!(forecast(&k, "A1", 2026, 3), decs(&years), "{base:?}");
    }
    // A replacement-value base needs the area's index series.
    let mut k = pct_on(BaseValue::ReplacementValue);
    k.config.assets.areas.get_mut("01").unwrap().index_series = None;
    assert!(report::forecast(&k.config, &k.state, "A1", "01", 2026, 1).is_err());
}

/// Impairment 2,00,000 on 31 Mar 2027 (from 2027 on), write-up 50,000 on 31 Mar 2028 (from
/// 2028 on). 10 % a year; 2026 1,00,000 and 2027 80,000 (on 8,00,000) for both bases; 2028:
/// - cost less unplanned depreciation (net of the write-up): 10,00,000 - 1,50,000 = 8,50,000 ->
///   85,000;
/// - cost less unplanned depreciation before write-ups: 10,00,000 - 2,00,000 = 8,00,000 ->
///   80,000.
///
/// Write-up: 142110 Dr / 975400 Cr 50,000.
/// Rows: AST-085.
#[test]
fn assets_085_base_values_after_impairment() {
    for (base, y3) in [(BaseValue::CostLessUnplanned, "85000"), (BaseValue::CostLessUnplannedBeforeWriteUps, "80000")] {
        let mut k = pct_on(base);
        let ch = |kind: ChangeKind, amount: &str, date: Date| ValueChange {
            asset: s("A1"),
            date,
            value_date: None,
            ttype: None,
            kind,
            amount: dec(amount),
            areas: vec![s("01")],
            offset_account: None,
            reason: None,
            text: String::new(),
        };
        ok(&mut k, AssetRequest::Change(ch(ChangeKind::Unplanned, "200000", d(2027, 3, 31))));
        let doc = ok(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "50000", d(2028, 3, 31))));
        assert_eq!(lines(&doc), want(&[("142110", "50000"), ("975400", "-50000")]));
        assert_eq!(forecast(&k, "A1", 2026, 3), decs(&["100000", "80000", y3]), "{base:?}");
    }
}

/// Net book value without special depreciation. Ordinary 10 % a year on the base, monthly
/// (base x 10 / 1,200 a month); special 20 % of cost in the first year (16,666.67 a month,
/// 2,00,000 in the year). 10,00,000 acquired 1 Apr 2026; ordinary depreciation of FY 2026:
/// - base cost less ordinary depreciation: the base shrinks by its own 1/120 a month:
///   10,00,000 x (1 - (119/120)^12) = 95,541.63;
/// - base the full net book value (less special too): month by month base(n+1) = base(n) x
///   119/120 - 16,666.67, ordinary summed = 86,624.88.
///
/// Rows: AST-085.
#[test]
fn assets_085_base_value_without_special() {
    for (base, ordinary) in [(BaseValue::NbvWithoutSpecial, "95541.63"), (BaseValue::NetBookValue, "86624.88")] {
        let mut k = kernel(&[("A1", with_terms("01", Terms { special_key: Some(s("SPEC")), ..t("PB", 0) }))]);
        derive_key(&mut k, "PCT", "PB", |key| key.base = base);
        ok(&mut k, acq("A1", d(2026, 4, 1), "1000000"));
        let v = report::values(&k.config, &k.state, "A1", "01", 2026, 12).unwrap();
        assert_eq!((v.ordinary, v.special), (dec(ordinary), dec("200000")), "{base:?}");
    }
}

// ---------------------------------------------------------------- AST-090

/// Scrap value rules, straight line 10 years, 12,00,000 put to use 15 Aug 2026 (8 months in
/// FY 2026), residual 5 % (60,000):
/// - reduces the base: 11,40,000 / 120 = 9,500 a month, 76,000 in FY 2026, 11,40,000 in all;
/// - stop at scrap (base not reduced): 12,00,000 / 120 = 10,000 a month, 80,000 in FY 2026,
///   stops when 60,000 is left: 11,40,000 in all;
/// - ignore: 10,000 a month down to zero: 12,00,000 in all;
/// - by the key's cut-off percentage (10 % = 1,20,000, the asset's 5 % not used): 10,80,000 /
///   120 = 9,000 a month, 72,000 in FY 2026, 10,80,000 in all.
///
/// The run of August posts the month's amount (641600 Dr / 141400 Cr).
/// Rows: AST-090.
#[test]
fn assets_090_scrap_value_rules() {
    for (name, rule, cutoff, month, year1, total) in [
        ("SC1", ScrapRule::ReducesBase, None, "9500", "76000", "1140000"),
        ("SC2", ScrapRule::StopAtScrap, None, "10000", "80000", "1140000"),
        ("SC3", ScrapRule::Ignore, None, "10000", "80000", "1200000"),
        ("SC4", ScrapRule::ByCutOff, Some(dec("10")), "9000", "72000", "1080000"),
    ] {
        let mut k = kernel(&[("A1", with_terms("01", Terms { scrap_pct: Some(dec("5")), ..t(name, 10) }))]);
        derive_key(&mut k, "SL", name, |key| {
            key.scrap = rule;
            key.cutoff_pct = cutoff;
        });
        ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
        let f = forecast(&k, "A1", 2026, 12);
        assert_eq!(f[0], dec(year1), "{name}");
        assert_eq!(f.iter().copied().sum::<Decimal>(), dec(total), "{name}");
        let runs = runs_until(&mut k, (2026, 1), (2026, 5));
        assert_eq!(lines(&runs[4]), want(&[("641600", month), ("141400", format!("-{month}").as_str())]), "{name}");
    }
}

// ---------------------------------------------------------------- AST-097

fn month_ends(from: Date, n: u32) -> Vec<Date> {
    (0..n)
        .map(|i| {
            let m = from.add_months(i, Some(1));
            Date::new(m.y, m.m, Date::days_in_month(m.y, m.m))
        })
        .collect()
}

/// Short fiscal year April - December 2025 (9 periods) in the ledger calendar, then January -
/// December 2026. 1,20,000 straight line over 10 years from 1 April 2025 (1,000 a month):
/// - default (reduced in proportion): 9 x 1,000 = 9,000 in the short year (tested with the
///   calendar in `assets_review::issue_163_asset_calendar_shortened_year`);
/// - without reduction: the full year's 12,000 over the 9 periods, 1,333.33 / 1,333.34 /
///   1,333.33 (cumulative 1,333.33, 2,666.67, 4,000.00 rounded), and the short year uses a
///   full year of life; 2026 then 1,08,000 / 108 months = 1,000 a month.
///
/// Rows: AST-097.
#[test]
fn assets_097_short_year_without_reduction() {
    let mut k = kernel(&[("A1", with_terms("01", t("SLF", 10)))]);
    derive_key(&mut k, "SL", "SLF", |key| key.short_year_full = true);
    let apr = d(2025, 4, 1);
    let jan = d(2026, 1, 1);
    k.config.gl.fiscal_variant = Some(FiscalVariant {
        label_end: false,
        years: vec![
            FiscalYearDef { label: 2025, start: apr, period_ends: month_ends(apr, 9) },
            FiscalYearDef { label: 2026, start: jan, period_ends: month_ends(jan, 12) },
        ],
    });
    ok(&mut k, acq("A1", apr, "120000"));
    let mut posted = Vec::new();
    for p in 1..=9 {
        let doc = ok(&mut k, AssetRequest::Run(ax::run(2025, p)));
        posted.push(lines(&doc).into_iter().find(|(a, _)| a == "641600").map(|(_, x)| x).unwrap_or_default());
    }
    assert_eq!(posted[..3], decs(&["1333.33", "1333.34", "1333.33"])[..]);
    assert_eq!(k.state.balance("141400").local, dec("-12000"));
    let doc = ok(&mut k, AssetRequest::Run(ax::run(2026, 1)));
    assert_eq!(lines(&doc), want(&[("641600", "1000"), ("141400", "-1000")]));
}

// ---------------------------------------------------------------- AST-118

/// (company, group) amounts on an account of a document.
fn on2(doc: &Document, account: &str) -> (Decimal, Decimal) {
    doc.lines.iter().filter(|l| l.account == account).fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.local, a.1 + l.group))
}

/// Book area 01 (straight line 10 years, 5 % residual: 9,500 a month on 12,00,000) and tax
/// area 15 (statistical, straight line 5 years, no residual: 20,000 a month), plus a derived
/// area M = weighted sum of 01 and 15 divided by `divisor`, posting its depreciation on its
/// own accumulated-depreciation account 121950 (expense 641600).
fn mean_area(weights: [i32; 2], divisor: &str) -> Kernel {
    let mut m = ax::machine("M1");
    m.terms.insert(s("15"), t("SL", 5));
    let mut k = kernel(&[("A1", m)]);
    add_account(&mut k, "121950", "Plant and machinery: mean area accumulated depreciation");
    k.config.assets.areas.insert(
        s("M"),
        Area {
            description: s("Mean of book and tax"),
            purpose: AreaPurpose::Derived,
            posting: AreaPosting::RealTime,
            derived: vec![(s("01"), weights[0]), (s("15"), weights[1])],
            derived_divisor: Some(dec(divisor)),
            ..Area::default()
        },
    );
    for (key, acc) in [(AssetKey::AccOrdinary, "121950"), (AssetKey::ExpOrdinary, "641600")] {
        k.config.assets.accounts.push(AssetAccountRule { account_group: s(ax::PM), area: s("M"), key, account: s(acc) });
    }
    k
}

/// Derived area as a mean of other areas, posted by the run. 12,00,000 acquired 15 Aug 2026
/// (August is period 5, the month's full amount from August):
/// - (01 + 15) / 2: (9,500 + 20,000) / 2 = 14,750 a month. Run of August: 641600 Dr 24,250
///   (book 9,500 + mean 14,750), 141400 Cr 9,500, 121950 Cr 14,750; USD at 83: 292.17
///   (114.46 + 177.71), 114.46, 177.71. Run of September: the mean up to September (19,000 +
///   40,000) / 2 = 29,500 less 14,750 posted = 14,750 again. Values of M at September:
///   ordinary 29,500, net book value (12,00,000 + 12,00,000) / 2 - 29,500 = 11,70,500.
/// - weighted (3 x 01 + 15) / 4: (28,500 + 20,000) / 4 = 12,125 in August (USD 146.08).
///
/// Rows: AST-118.
#[test]
fn assets_118_derived_area_as_mean_posts_its_depreciation() {
    let mut k = mean_area([1, 1], "2");
    let acq_doc = ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(lines(&acq_doc), want(&[("140710", "1200000"), ("220900", "-1200000")]));
    let runs = runs_until(&mut k, (2026, 1), (2026, 6));
    assert!(runs[..4].iter().all(|r| r.lines.is_empty()), "runs before August");
    assert_eq!(lines(&runs[4]), want(&[("641600", "24250"), ("141400", "-9500"), ("121950", "-14750")]));
    assert_eq!(on2(&runs[4], "641600"), (dec("24250"), dec("292.17")));
    assert_eq!(on2(&runs[4], "141400"), (dec("-9500"), dec("-114.46")));
    assert_eq!(on2(&runs[4], "121950"), (dec("-14750"), dec("-177.71")));
    assert_eq!(lines(&runs[5]), want(&[("641600", "24250"), ("141400", "-9500"), ("121950", "-14750")]));
    let v = report::values(&k.config, &k.state, "A1", "M", 2026, 6).unwrap();
    assert_eq!((v.ordinary, v.nbv), (dec("29500"), dec("1170500")));
    assert_eq!(k.state.balance("121950").local, dec("-29500"));

    let mut k = mean_area([3, 1], "4");
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!(lines(&runs[4]), want(&[("641600", "21625"), ("141400", "-9500"), ("121950", "-12125")]));
    assert_eq!(on2(&runs[4], "121950"), (dec("-12125"), dec("-146.08")));
}

// ---------------------------------------------------------------- AST-068

/// Write-up cap with an impairment of the same day. Impairment 2,00,000 and write-up 50,000
/// both on 31 Mar 2027 (10 % a year on the base, 1,00,000 in FY 2026):
/// - `write_up_cap_same_day = Some(false)` (the previous behaviour): only impairment dated
///   before the write-up counts, so the cap is 0 and the write-up is refused;
/// - default (the reference behaviour, owner rule 2026-12-14): the same-day impairment counts,
///   the cap is 2,00,000; the write-up posts 142110 Dr / 975400 Cr
///   50,000 (USD at 85: 588.24); FY 2027 on cost less unplanned depreciation net of the
///   write-up 8,50,000 -> 85,000, before write-ups 8,00,000 -> 80,000.
///
/// Rows: AST-068.
#[test]
fn assets_068_same_day_impairment_in_write_up_cap() {
    let ch = |kind: ChangeKind, amount: &str| ValueChange {
        asset: s("A1"),
        date: d(2027, 3, 31),
        value_date: None,
        ttype: None,
        kind,
        amount: dec(amount),
        areas: vec![s("01")],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    let mut k = pct_on(BaseValue::CostLessUnplanned);
    k.config.assets.write_up_cap_same_day = Some(false);
    ok(&mut k, AssetRequest::Change(ch(ChangeKind::Unplanned, "200000")));
    match asset_err(refuse(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "50000")))) {
        AssetError::WriteUpCap { max, .. } => assert_eq!(max, Decimal::ZERO),
        other => panic!("{other:?}"),
    }
    for (base, y2) in [(BaseValue::CostLessUnplanned, "85000"), (BaseValue::CostLessUnplannedBeforeWriteUps, "80000")] {
        let mut k = pct_on(base);
        ok(&mut k, AssetRequest::Change(ch(ChangeKind::Unplanned, "200000")));
        let doc = ok(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "50000")));
        assert_eq!(lines(&doc), want(&[("142110", "50000"), ("975400", "-50000")]));
        assert_eq!((on2(&doc, "142110"), on2(&doc, "975400")), ((dec("50000"), dec("588.24")), (dec("-50000"), dec("-588.24"))));
        assert_eq!(forecast(&k, "A1", 2026, 2), decs(&["100000", y2]), "{base:?}");
        // More than the impairment is still refused.
        match asset_err(refuse(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "150001")))) {
            AssetError::WriteUpCap { max, .. } => assert_eq!(max, dec("150000")),
            other => panic!("{other:?}"),
        }
    }
}
