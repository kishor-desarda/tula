//! Group consolidation (the consolidation spec): one test per row, amounts in INR
//! computed by hand in the comments.

mod cons_common;

use cons_common::*;
use ledger_kernel::consol::*;
use ledger_kernel::group::{report::ReconStatus, *};
use ledger_kernel::Date;
use rust_decimal::Decimal;

/// Parent with GS01 (USD, 100 %, bought for 40,000 at 80) and GS02 (INR, 80 %, 6,00,000).
fn base() -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs01("40000");
    w.gs02("600000");
    (w, config(vec![parent(), u_gs01("100", "40000"), u_gs02("600000")]))
}

fn s2_only() -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs02("600000");
    (w, config(vec![parent(), u_gs02("600000")]))
}

fn s1_only(share: &str, consideration: &str) -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs01(consideration);
    (w, config(vec![parent(), u_gs01(share, consideration)]))
}

// ---------------------------------------------------------------- A. structure and data

#[test]
fn con_001_units_methods_and_shares() {
    let (mut w, mut cfg) = base();
    w.ga01();
    w.gj01();
    cfg.units.push(u_ga01());
    cfg.units.push(u_gj01("50"));
    let mut out = unit("GX01", Method::NotConsolidated, "10");
    out.acquisition = None;
    cfg.units.push(out);
    let r = run(&cfg, &w);
    // Line by line: parent, subsidiaries and the joint operation; not the associate.
    assert_eq!(r.units(), ["GJ01", "GP01", "GS01", "GS02"]);
    let kinds: Vec<(String, EntityKind)> = r.entities.iter().map(|e| (e.unit.clone(), e.kind)).collect();
    assert_eq!(
        kinds,
        vec![
            (s("GA01"), EntityKind::Associate),
            (s("GJ01"), EntityKind::JointOperation),
            (s("GP01"), EntityKind::Parent),
            (s("GS01"), EntityKind::ForeignSubsidiary),
            (s("GS02"), EntityKind::IndianSubsidiary),
            (s("EQ-NCI"), EntityKind::NonControllingInterest),
        ]
    );
    // GS02 at 80 %: NCI 20 % of 8,00,000 = 1,60,000.
    assert_eq!(r.total("EQ-NCI"), n("-160000"));
    // A full subsidiary without acquisition data is refused.
    cfg.units.retain(|u| u.company != "GS02");
    cfg.units.push(unit("GS02", Method::Full, "80"));
    assert!(refused(&cfg, &w).contains(&s("unit GS02: acquisition data missing")));
}

#[test]
fn con_002_group_chart_mapping_and_unmapped_accounts() {
    let (w, mut cfg) = s2_only();
    // A company-specific rule wins: GS02's revenue goes to other income for this test.
    cfg.mapping.insert(0, MapRule { company: Some(s("GS02")), from: s("860500"), to: s("860500"), item: s("PL-INTINC") });
    let r = run(&cfg, &w);
    assert_eq!(r.value(Level::Reported, "GS02", "PL-INTINC"), n("-300000"));
    assert_eq!(r.value(Level::Reported, "GS02", "PL-REV"), Decimal::ZERO);
    // An account without a group item stops the run.
    cfg.mapping.retain(|m| m.from != "600500");
    assert_eq!(refused(&cfg, &w), vec![s("unit GS02: account 600500 is not mapped to a group item")]);
}

#[test]
fn con_003_reported_data_by_item_and_partner() {
    let (mut w, cfg) = s2_only();
    post(w.k("GP01"), NOV, "INR", None, &[("187500", "10000", Some("GS02")), ("860500", "-10000", Some("GS02"))]);
    post(w.k("GP01"), NOV, "INR", None, &[("187500", "2500", None), ("111400", "-2500", None)]);
    let mut cfg = cfg;
    if let Some(i) = cfg.items.get_mut("BS-ICREC") {
        i.partner_required = false;
    }
    let r = run(&cfg, &w);
    let get = |p: Option<&str>| r.values.get(&(Level::Reported, s("GP01"), s("BS-ICREC"), p.map(s))).copied();
    assert_eq!(get(Some("GS02")), Some(n("10000")));
    assert_eq!(get(None), Some(n("2500")));
    // Company currency, year to date: GS02 revenue of the year 3,00,000.
    assert_eq!(r.value(Level::Reported, "GS02", "PL-REV"), n("-300000"));
}

#[test]
fn con_004_validation_stops_the_run() {
    let (mut w, mut cfg) = s2_only();
    // An inter-company item without trading partner.
    let d = post(w.k("GP01"), NOV, "INR", None, &[("187500", "10000", None), ("860500", "-10000", None)]);
    let p = refused(&cfg, &w);
    assert_eq!(p, vec![format!("unit GP01: document {} line 1 on inter-company item BS-ICREC has no trading partner", d.number)]);
    // A foreign unit without rates; two parents.
    w.gs01("40000");
    cfg.units.push(u_gs01("100", "40000"));
    cfg.units.push(unit("GS03", Method::Parent, "100"));
    cfg.rates.clear();
    let p = refused(&cfg, &w);
    assert!(p.contains(&s("unit GS01: no closing and average rate for USD")));
    assert!(p.contains(&s("unit GS03: no ledger for this company")));
}

#[test]
fn con_005_standardising_and_adjustment_entries() {
    let (w, mut cfg) = s2_only();
    // Uniform policy: GS02 expenses 5,000 of development cost it capitalised under local rules.
    cfg.entries.push(ManualEntry {
        level: Level::Standardising,
        text: s("uniform policy: development cost"),
        lines: vec![
            EntryLine { unit: s("GS02"), item: s("PL-OPEX"), partner: None, amount: n("5000") },
            EntryLine { unit: s("GS02"), item: s("BS-PPE"), partner: None, amount: n("-5000") },
        ],
    });
    let r = run(&cfg, &w);
    assert_eq!(r.level("PL-OPEX", Level::Standardising), n("5000"));
    assert_eq!(r.level("BS-PPE", Level::Standardising), n("-5000"));
    // The standardised profit (95,000) is the base of NCI: 20 % = 19,000.
    assert_eq!(r.profit, n("95000"));
    assert_eq!(r.profit_nci, n("19000"));
    // An unbalanced entry is refused.
    cfg.entries[0].lines.pop();
    assert_eq!(refused(&cfg, &w), vec![s("consolidation entry 'uniform policy: development cost' does not balance (5000)")]);
}

#[test]
fn con_006_unit_with_another_reporting_date() {
    let (mut w, mut cfg) = s2_only();
    // GS02 reports at 31 January 2027; its February sale is not in its data.
    post(w.k("GS02"), Date::new(2027, 2, 15), "INR", None, &[("111400", "7000", None), ("860500", "-7000", None)]);
    cfg.units[1].key_date = Some(Date::new(2027, 1, 31));
    // Significant transaction in between adjusted by an entry.
    cfg.entries.push(ManualEntry {
        level: Level::Adjustment,
        text: s("GS02 February sale"),
        lines: vec![
            EntryLine { unit: s("GS02"), item: s("BS-CASH"), partner: None, amount: n("7000") },
            EntryLine { unit: s("GS02"), item: s("PL-REV"), partner: None, amount: n("-7000") },
        ],
    });
    let r = run(&cfg, &w);
    assert_eq!(r.level("PL-REV", Level::Reported), n("-300000"));
    assert_eq!(r.level("PL-REV", Level::Adjustment), n("-7000"));
    assert_eq!(r.profit, n("107000"));
    // More than three months apart: refused.
    cfg.units[1].key_date = Some(Date::new(2026, 11, 30));
    assert!(refused(&cfg, &w)[0].contains("at most three months"));
}

#[test]
fn con_006_three_calendar_month_boundary() {
    let (w, mut cfg) = s2_only();
    // Count back from the group date, clamping to February's last day when needed.
    for (group, earliest) in
        [(KEY, Date::new(2026, 12, 31)), (Date::new(2027, 5, 31), Date::new(2027, 2, 28)), (Date::new(2028, 5, 31), Date::new(2028, 2, 29))]
    {
        cfg.units[1].key_date = Some(earliest);
        let r = run_at(&cfg, &w, group);
        assert_eq!(r.value(Level::Reported, "GS02", "BS-CASH"), n("800000"));

        cfg.units[1].key_date = Some(Date::new(earliest.y, earliest.m, earliest.d - 1));
        assert_eq!(
            consolidate(&cfg, &w.kernels, group).err(),
            Some(ConsError::Problems(vec![s("unit GS02: reporting date must be at most three months before the group's (Ind AS 110 B93)")])),
            "group date {group:?}"
        );
    }
}

#[test]
fn con_007_year_to_date_and_earlier_years() {
    let (w, cfg) = s2_only();
    let r = run(&cfg, &w);
    // GS02's revenue of FY 2025-26 (2,00,000) is reported as retained earnings; the year's
    // revenue 3,00,000 and expense 2,00,000 as profit and loss.
    assert_eq!(r.value(Level::Reported, "GS02", "EQ-RE"), n("-200000"));
    assert_eq!(r.value(Level::Reported, "GS02", "PL-REV"), n("-300000"));
    assert_eq!(r.value(Level::Reported, "GS02", "PL-OPEX"), n("200000"));
    // A key date in the year: only the postings so far.
    let r = run_at(&cfg, &w, Date::new(2026, 9, 30));
    assert_eq!(r.value(Level::Reported, "GS02", "PL-REV"), Decimal::ZERO);
    assert_eq!(r.profit, Decimal::ZERO);
}

#[test]
fn con_008_entries_kept_apart_from_company_ledgers() {
    let (w, cfg) = s2_only();
    let before: Vec<ledger_kernel::State> = w.kernels.values().map(|k| k.state.clone()).collect();
    let r = run(&cfg, &w);
    let after: Vec<ledger_kernel::State> = w.kernels.values().map(|k| k.state.clone()).collect();
    assert_eq!(before, after);
    let numbers: Vec<(&str, Level)> = r.entries.iter().map(|e| (e.number.as_str(), e.level)).collect();
    assert_eq!(numbers, vec![("CE000001", Level::Investment), ("CE000002", Level::Nci)]);
    // Every run repeats the entries from cumulative data: the same input, the same entries.
    assert_eq!(run(&cfg, &w).entries, r.entries);
}

// ---------------------------------------------------------------- B. translation

/// GS01: bank 1,000, loan 400, capital 500 (80), revenue 300 / expense 200 (82); closing 84.
#[test]
fn con_010_foreign_unit_translated() {
    let (w, cfg) = s1_only("100", "40000");
    let r = run(&cfg, &w);
    let v = |i: &str| r.value(Level::Reported, "GS01", i);
    assert_eq!([v("BS-CASH"), v("BS-LOAN"), v("EQ-CAP"), v("PL-REV"), v("PL-OPEX")], [n("84000"), n("-33600"), n("-40000"), n("-24600"), n("16400")]);
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-2200"));
    // Consolidated: cash 9,60,000 + 84,000; profit 8,200.
    assert_eq!(r.total("BS-CASH"), n("1044000"));
    assert_eq!(r.profit, n("8200"));
}

#[test]
fn con_011_assets_and_liabilities_at_closing_rate() {
    let (w, mut cfg) = s1_only("100", "40000");
    cfg.rates.insert(s("USD"), CurrencyRates { closing: n("85.5"), average: n("82") });
    let r = run(&cfg, &w);
    // 1,000 x 85.50 and 400 x 85.50.
    assert_eq!(r.value(Level::Reported, "GS01", "BS-CASH"), n("85500"));
    assert_eq!(r.value(Level::Reported, "GS01", "BS-LOAN"), n("-34200"));
}

#[test]
fn con_012_income_and_expenses_at_average_rate() {
    let (w, mut cfg) = s1_only("100", "40000");
    cfg.rates.insert(s("USD"), CurrencyRates { closing: n("84"), average: n("82.75") });
    let r = run(&cfg, &w);
    // 300 x 82.75 = 24,825; 200 x 82.75 = 16,550; profit 8,275.
    assert_eq!(r.value(Level::Reported, "GS01", "PL-REV"), n("-24825"));
    assert_eq!(r.value(Level::Reported, "GS01", "PL-OPEX"), n("16550"));
    assert_eq!(r.profit, n("8275"));
}

/// Decision C-D2 (standard practice: periodic translation). GS01 also sells USD 100 in June
/// 2026. Month rates: June 81, November 83.50 (yearly average 82, closing 84).
#[test]
fn con_012_c_d2_income_and_expenses_at_period_rates() {
    let (mut w, mut cfg) = s1_only("100", "40000");
    post(w.k("GS01"), Date::new(2026, 6, 15), "USD", None, &[("111400", "100", None), ("860500", "-100", None)]);
    let pr = |y: i32, m: u32, r: &str| PeriodRate { currency: s("USD"), year: y, month: m, average: n(r) };
    cfg.period_rates = vec![pr(2026, 6, "81"), pr(2026, 11, "83.5")];
    let r = run(&cfg, &w);
    // Revenue 100 x 81 + 300 x 83.50 = 8,100 + 25,050 = 33,150; expenses 200 x 83.50 = 16,700.
    assert_eq!(r.value(Level::Reported, "GS01", "PL-REV"), n("-33150"));
    assert_eq!(r.value(Level::Reported, "GS01", "PL-OPEX"), n("16700"));
    assert_eq!(r.profit, n("16450"));
    // Cash 1,100 x 84 = 92,400, loan 33,600, capital 40,000: reserve
    // 92,400 - 33,600 - 40,000 - 33,150 + 16,700 = 2,350 (credit).
    assert_eq!(r.value(Level::Reported, "GS01", "BS-CASH"), n("92400"));
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-2350"));
    // A month without its rate takes the yearly average: 8,100 + 300 x 82 = 32,700; 200 x 82.
    cfg.period_rates = vec![pr(2026, 6, "81")];
    let r = run(&cfg, &w);
    assert_eq!(r.value(Level::Reported, "GS01", "PL-REV"), n("-32700"));
    assert_eq!(r.value(Level::Reported, "GS01", "PL-OPEX"), n("16400"));
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-2500"));
    // Without period rates the yearly average applies as before: 400 x 82 = 32,800.
    cfg.period_rates.clear();
    assert_eq!(run(&cfg, &w).value(Level::Reported, "GS01", "PL-REV"), n("-32800"));
    // A month given twice or a month outside 1-12 is refused.
    cfg.period_rates = vec![pr(2026, 6, "81"), pr(2026, 6, "82"), pr(2026, 13, "80")];
    let p = refused(&cfg, &w);
    assert!(p.contains(&s("period rate USD 2026-06 is given twice")));
    assert!(p.contains(&s("period rate USD 2026: month must be 1 to 12")));
}

#[test]
fn con_013_equity_at_historical_rate() {
    let (w, mut cfg) = s1_only("100", "40000");
    // Without its own rate the capital takes the acquisition rate (80): 40,000.
    let r = run(&cfg, &w);
    assert_eq!(r.value(Level::Reported, "GS01", "EQ-CAP"), n("-40000"));
    // With a historical rate of 79 (and the acquisition at that rate): 39,500; reserve
    // 84,000 - 33,600 - 39,500 - 8,200 = 2,700.
    cfg.units[1].historical.insert(s("EQ-CAP"), n("79"));
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.rate = n("79");
        a.consideration = n("39500");
    }
    let r = run(&cfg, &w);
    assert_eq!(r.value(Level::Reported, "GS01", "EQ-CAP"), n("-39500"));
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-2700"));
    // Equity at an earlier date with no rate at all is refused.
    cfg.units[1].historical.clear();
    cfg.units[1].acquisition = None;
    cfg.units[1].method = Method::Proportional;
    cfg.units[1].share = n("100");
    assert_eq!(refused(&cfg, &w), vec![s("unit GS01: no historical rate for equity item EQ-CAP")]);
}

/// Year 1 (to 31 March 2027) as above; year 2 (to 31 March 2028) no postings, closing 86.
fn two_years() -> (World, ConsConfig, ConsResult, ConsResult) {
    let (w, cfg) = s1_only("100", "40000");
    let y1 = run(&cfg, &w);
    let mut cfg2 = cfg.clone().with_opening(y1.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    let y2 = run_at(&cfg2, &w, Date::new(2028, 3, 31));
    (w, cfg2, y1, y2)
}

#[test]
fn con_014_retained_earnings_at_translated_amounts_of_earlier_years() {
    let (_, cfg2, _, y2) = two_years();
    // GS01's profit of year 1 (USD 100) stays at 8,200, not 100 x 86.
    assert_eq!(cfg2.units[1].opening.get("EQ-RE"), Some(&n("-8200")));
    assert_eq!(y2.value(Level::Reported, "GS01", "EQ-RE"), n("-8200"));
    // Reserve: 600 x 86 = 51,600 - 40,000 - 8,200 = 3,400.
    assert_eq!(y2.value(Level::Translation, "GS01", "EQ-FCTR"), n("-3400"));
}

#[test]
fn con_015_translation_reserve_split_with_nci() {
    // GS01 at 75 % for 30,000: NCI at acquisition 10,000; NCI share of profit 25 % of 8,200 =
    // 2,050 and of the reserve 25 % of 2,200 = 550.
    let (w, cfg) = s1_only("75", "30000");
    let r = run(&cfg, &w);
    assert_eq!(r.total("EQ-FCTR"), n("-1650"));
    assert_eq!(r.level("EQ-FCTR", Level::Nci), n("550"));
    assert_eq!(r.total("EQ-NCI"), n("-12600"));
    assert_eq!(r.oci, n("2200"));
    assert_eq!(r.oci_nci, n("550"));
    assert_eq!(r.oci_owners, n("1650"));
}

#[test]
fn con_016_goodwill_of_foreign_operation_at_closing_rate() {
    // 44,000 for net assets of 40,000: goodwill 4,000 = USD 50 at 80; at 84: 4,200.
    let (w, cfg) = s1_only("100", "44000");
    let r = run(&cfg, &w);
    assert_eq!(r.total("BS-GW"), n("4200"));
    assert_eq!(lines(r.entries_at(Level::Investment)[1]), vec![l("GS01", "BS-GW", "200"), l("GS01", "EQ-FCTR", "-200")]);
    assert_eq!(r.total("EQ-FCTR"), n("-2400"));
}

#[test]
fn con_019_hyperinflationary_unit_restated_then_translated_at_closing_rate() {
    // GS01's currency treated as hyperinflationary. Capital 500 paid in before the year at index
    // 100; index 140 at the start of the year, 150 at its end; revenue 300 and expense 200 at
    // an average index of 144; rate 84.
    let (w, mut cfg) = s1_only("100", "40000");
    cfg.units[1].hyperinflation = Some(Hyperinflation {
        closing_index: n("150"),
        opening_index: n("140"),
        indices: [(s("EQ-CAP"), n("100"))].into_iter().collect(),
        movement_indices: [(s("PL-REV"), n("144")), (s("PL-OPEX"), n("144"))].into_iter().collect(),
        monetary_result: s("PL-MONET"),
    });
    let r = run(&cfg, &w);
    // Every item at the closing rate 84, equity and profit and loss included.
    let v = |i: &str| r.value(Level::Reported, "GS01", i);
    assert_eq!([v("BS-CASH"), v("BS-LOAN"), v("EQ-CAP"), v("PL-REV"), v("PL-OPEX")], [n("84000"), n("-33600"), n("-42000"), n("-25200"), n("16800")]);
    // Capital 500 x 150/100 = 750 (+250): of that 500 x 150/100 - 500 x 150/140 = 750 - 535.71
    // = 214.29 belongs to earlier periods (retained earnings), 35.71 to the year. Revenue
    // 300 x 150/144 = 312.50 (+12.50), expense 200 x 150/144 = 208.33 (+8.33). Loss on the net
    // monetary position 35.71 - 8.33 + 12.50 = 39.88. At 84: 21,000, 699.72, 1,050, 18,000.36
    // and 3,349.92.
    assert_eq!(
        lines(r.entries_at(Level::Adjustment)[0]),
        vec![
            l("GS01", "EQ-CAP", "-21000"),
            l("GS01", "PL-OPEX", "699.72"),
            l("GS01", "PL-REV", "-1050"),
            l("GS01", "EQ-RE", "18000.36"),
            l("GS01", "PL-MONET", "3349.92"),
        ]
    );
    // Profit USD 312.50 - 208.33 - 39.88 = 64.29 at 84.
    assert_eq!(r.profit, n("5400.36"));
    // Capital at acquisition restated and at the closing rate (750 x 84 = 63,000) against the
    // 40,000 eliminated: 23,000 to the translation reserve; the subsidiary's capital is gone.
    assert_eq!(lines(r.entries_at(Level::Translation)[0]), vec![l("GS01", "EQ-CAP", "23000"), l("GS01", "EQ-FCTR", "-23000")]);
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("EQ-FCTR"), n("-23000"));
    // Year 2 (to 31 March 2028), no postings: index 150 -> 165, rate 86. Capital 500 x 165/100 =
    // 825 (+325): 825 - 550 = 275 earlier periods, 50 the year; last year's profit USD 100 in
    // retained earnings at index 144: 114.58 (+14.58): 4.58 earlier, 10 the year. Loss on the
    // net monetary position 60 = net monetary assets 600 x 10 %. At 86: 27,950, 1,253.88,
    // 24,043.88 and 5,160.
    let mut cfg2 = cfg.clone().with_opening(r.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg2.units[1].hyperinflation = Some(Hyperinflation {
        closing_index: n("165"),
        opening_index: n("150"),
        indices: [(s("EQ-CAP"), n("100")), (s("EQ-RE"), n("144"))].into_iter().collect(),
        movement_indices: Default::default(),
        monetary_result: s("PL-MONET"),
    });
    let y2 = run_at(&cfg2, &w, Date::new(2028, 3, 31));
    assert_eq!(
        lines(y2.entries_at(Level::Adjustment)[0]),
        vec![l("GS01", "EQ-CAP", "-27950"), l("GS01", "EQ-RE", "-1253.88"), l("GS01", "EQ-RE", "24043.88"), l("GS01", "PL-MONET", "5160"),]
    );
    assert_eq!(y2.profit, n("-5160"));
    // 825 x 86 = 70,950 - 40,000 = 30,950 to the reserve.
    assert_eq!(y2.total("EQ-CAP"), n("-1000000"));
    assert_eq!(y2.total("EQ-FCTR"), n("-30950"));
    // Restated, the unit is translated from its own ledger only.
    cfg.units[1].translation = Translation::GroupLedger;
    assert!(refused(&cfg, &w).contains(&s("unit GS01: a hyperinflationary unit is translated from its own ledger at the closing rate")));
}

#[test]
fn con_020_unit_reported_in_group_currency_from_its_ledger() {
    // GS01 keeps INR as its group currency: lines at their transaction rates (80 in March,
    // 83 in November); no translation reserve.
    let (w, mut cfg) = s1_only("100", "40000");
    cfg.units[1].translation = Translation::GroupLedger;
    let r = run(&cfg, &w);
    let v = |i: &str| r.value(Level::Reported, "GS01", i);
    assert_eq!([v("BS-CASH"), v("BS-LOAN"), v("EQ-CAP"), v("PL-REV"), v("PL-OPEX")], [n("81500"), n("-33200"), n("-40000"), n("-24900"), n("16600")]);
    assert_eq!(r.total("EQ-FCTR"), Decimal::ZERO);
    // A group in USD from the parent's own USD ledger values: 10,00,000 INR at 80 = 12,500.
    let mut usd = config(vec![Unit { translation: Translation::GroupLedger, ..parent() }]);
    usd.currency = s("USD");
    let p = World::new();
    let r = run(&usd, &p);
    assert_eq!(r.total("BS-CASH"), n("12500"));
    assert_eq!(r.total("EQ-CAP"), n("-12500"));
}

// ---------------------------------------------------------------- C. eliminations

/// Parent invoices USD 1,000 to GS01 at 84.50 (84,500); GS01 books it at USD 1,000.
fn invoice_to_gs01() -> (World, ConsConfig) {
    let (mut w, mut cfg) = s1_only("100", "40000");
    post(w.k("GP01"), NOV, "USD", Some("84.5"), &[("187500", "1000", Some("GS01")), ("860500", "-1000", Some("GS01"))]);
    post(w.k("GS01"), NOV, "USD", None, &[("600500", "1000", Some("GP01")), ("275800", "-1000", Some("GP01"))]);
    cfg.eliminations.push(set("IC-BAL", &["BS-ICREC"], &["BS-ICPAY"]));
    cfg.eliminations.push(set("IC-PL", &["PL-REV"], &["PL-OPEX"]));
    (w, cfg)
}

#[test]
fn con_030_pair_reconciliation_in_the_result() {
    let (mut w, cfg) = s2_only();
    post_ref(w.k("GP01"), NOV, "INR", None, Some("INV-1"), &[("187500", "10000", Some("GS02")), ("860500", "-10000", Some("GS02"))]);
    post_ref(w.k("GS02"), NOV, "INR", None, Some("INV-1"), &[("600500", "9000", Some("GP01")), ("275800", "-9000", Some("GP01"))]);
    let companies = [s("GP01"), s("GS02")].into_iter().map(|c| (c, CompanySettings::default())).collect();
    let gcfg = GroupConfig {
        companies,
        clearing: Vec::new(),
        doc_type: s("JE"),
        billing: Vec::new(),
        stock: StockSettings { transfer_issue: s("Z41"), transfer_receipt: s("Z42"), delivery_issue: s("Z43"), return_receipt: s("Z44") },
    };
    let g = Group::new(gcfg, w.kernels.values().cloned().collect());
    let r = consolidate_group(&cfg, &g, KEY).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r.reconciliation.len(), 1);
    let pair = &r.reconciliation[0];
    assert_eq!((pair.company.as_str(), pair.partner.as_str()), ("GP01", "GS02"));
    assert_eq!(pair.items.len(), 1);
    assert_eq!(pair.items[0].status, ReconStatus::AmountDiffers);
    assert_eq!((pair.items[0].amount, pair.items[0].partner_amount), (n("10000"), n("-9000")));
}

#[test]
fn con_031_receivables_and_payables_eliminated_by_pair() {
    let (w, cfg) = invoice_to_gs01();
    let r = run(&cfg, &w);
    let e = r.entries.iter().find(|e| e.text == "elimination IC-BAL GP01/GS01").unwrap_or_else(|| panic!("no entry"));
    assert_eq!(
        lines(e),
        vec![l("GP01", "BS-ICREC", "-84500"), l("GS01", "BS-ICPAY", "84000"), l("GP01", "PL-ELIM", "0"), l("GP01", "EQ-FCTR", "500")]
            .into_iter()
            .filter(|x| !x.2.is_zero())
            .collect::<Vec<_>>()
    );
    assert_eq!(r.total("BS-ICREC"), Decimal::ZERO);
    assert_eq!(r.total("BS-ICPAY"), Decimal::ZERO);
}

#[test]
fn con_032_elimination_difference_split() {
    // Same transaction amount (USD 1,000 both sides): the 500 is a currency difference.
    let (mut w, mut cfg) = invoice_to_gs01();
    let r = run(&cfg, &w);
    let e = r.entries.iter().find(|e| e.text == "elimination IC-BAL GP01/GS01").unwrap_or_else(|| panic!("no entry"));
    assert!(lines(e).contains(&l("GP01", "EQ-FCTR", "500")));
    // GS01 booked only USD 990: USD 10 at 84 = 840 is a real difference, the rest (-340)
    // currency; the lower side (GS01, 83,160) carries it.
    post(w.k("GS01"), NOV, "USD", None, &[("275800", "10", Some("GP01")), ("600500", "-10", Some("GP01"))]);
    cfg.eliminations[0].side = DifferenceSide::Lower;
    let r = run(&cfg, &w);
    let e = r.entries.iter().find(|e| e.text == "elimination IC-BAL GP01/GS01").unwrap_or_else(|| panic!("no entry"));
    assert_eq!(
        lines(e),
        vec![l("GP01", "BS-ICREC", "-84500"), l("GS01", "BS-ICPAY", "83160"), l("GS01", "PL-ELIM", "840"), l("GS01", "EQ-FCTR", "500")]
    );
    cfg.eliminations[0].side = DifferenceSide::Higher;
    let r = run(&cfg, &w);
    let e = r.entries.iter().find(|e| e.text == "elimination IC-BAL GP01/GS01").unwrap_or_else(|| panic!("no entry"));
    assert!(lines(e).contains(&l("GP01", "PL-ELIM", "840")));
}

#[test]
fn con_033_revenue_against_expense() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GP01"), NOV, "INR", None, &[("187500", "50000", Some("GS02")), ("860500", "-50000", Some("GS02"))]);
    post(w.k("GS02"), NOV, "INR", None, &[("600500", "50000", Some("GP01")), ("275800", "-50000", Some("GP01"))]);
    cfg.eliminations.push(set("IC-PL", &["PL-REV"], &["PL-OPEX"]));
    let r = run(&cfg, &w);
    let e = &r.entries_at(Level::Elimination)[0];
    assert_eq!(lines(e), vec![l("GP01", "PL-REV", "50000"), l("GS02", "PL-OPEX", "-50000")]);
    // Group revenue is external only: GS02 3,00,000.
    assert_eq!(r.total("PL-REV"), n("-300000"));
    assert_eq!(r.total("PL-OPEX"), n("200000"));
    // Foreign: parent revenue 84,500 against GS01 expense USD 1,000 at 82 = 82,000; the
    // 2,500 is a currency difference to the reserve.
    let (w, cfg) = invoice_to_gs01();
    let r = run(&cfg, &w);
    let e = r.entries.iter().find(|e| e.text == "elimination IC-PL GP01/GS01").unwrap_or_else(|| panic!("no entry"));
    assert_eq!(lines(e), vec![l("GP01", "PL-REV", "84500"), l("GS01", "PL-OPEX", "-82000"), l("GP01", "EQ-FCTR", "-2500")]);
}

#[test]
fn con_034_loans_and_interest() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GP01"), NOV, "INR", None, &[("342100", "100000", Some("GS02")), ("111400", "-100000", None)]);
    post(w.k("GS02"), NOV, "INR", None, &[("111400", "100000", None), ("340700", "-100000", Some("GP01"))]);
    post(w.k("GP01"), KEY, "INR", None, &[("342100", "8000", Some("GS02")), ("934900", "-8000", Some("GS02"))]);
    post(w.k("GS02"), KEY, "INR", None, &[("821600", "8000", Some("GP01")), ("340700", "-8000", Some("GP01"))]);
    cfg.eliminations.push(set("LOANS", &["BS-LOANREC"], &["BS-LOAN"]));
    cfg.eliminations.push(set("INTEREST", &["PL-INTINC"], &["PL-INTEXP"]));
    let r = run(&cfg, &w);
    for i in ["BS-LOANREC", "BS-LOAN", "PL-INTINC", "PL-INTEXP"] {
        assert_eq!(r.total(i), Decimal::ZERO, "{i}");
    }
    assert_eq!(r.level("BS-LOAN", Level::Elimination), n("108000"));
    // GS02 bore the interest: NCI 20 % of 92,000 = 18,400.
    assert_eq!(r.profit_nci, n("18400"));
}

#[test]
fn con_035_dividends_eliminated_against_distribution() {
    let (mut w, mut cfg) = s2_only();
    // GS02 pays 50,000: 40,000 to the parent, 10,000 to the other shareholders.
    post(w.k("GS02"), NOV, "INR", None, &[("476600", "40000", Some("GP01")), ("476600", "10000", None), ("111400", "-50000", None)]);
    post(w.k("GP01"), NOV, "INR", None, &[("111400", "40000", None), ("914900", "-40000", Some("GS02"))]);
    cfg.eliminations.push(set("DIV", &["PL-DIVINC"], &["EQ-DIV"]));
    let r = run(&cfg, &w);
    assert_eq!(lines(r.entries_at(Level::Elimination)[0]), vec![l("GP01", "PL-DIVINC", "40000"), l("GS02", "EQ-DIV", "-40000")]);
    assert_eq!(r.total("PL-DIVINC"), Decimal::ZERO);
    // The NCI's dividend reduces NCI: 20 % x (7,00,000 + 1,00,000 - 50,000) = 1,50,000.
    assert_eq!(r.total("EQ-DIV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-NCI"), n("-150000"));
    assert_eq!(r.profit, n("100000"));
}

#[test]
fn con_036_unrealised_profit_in_stock() {
    let (w, mut cfg) = s2_only();
    // GS02 holds parent goods of 1,20,000 at 20 % on cost: margin 20,000.
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        closing: n("120000"),
        opening: Decimal::ZERO,
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    assert_eq!(lines(r.entries_at(Level::Unrealised)[0]), vec![l("GP01", "PL-COGS", "20000"), l("GP01", "BS-STOCK", "-20000")]);
    // On the price: 25 % of 1,20,000 = 30,000.
    cfg.inventory[0].margin = Margin::OnPrice(n("25"));
    let r = run(&cfg, &w);
    assert_eq!(r.level("BS-STOCK", Level::Unrealised), n("-30000"));
}

#[test]
fn con_037_change_of_unrealised_profit() {
    let (w, mut cfg) = s2_only();
    // Opening stock 60,000 (margin 10,000, sold this year) and closing 1,20,000 (20,000).
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        closing: n("120000"),
        opening: n("60000"),
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Unrealised)[0]),
        vec![l("GP01", "PL-COGS", "10000"), l("GP01", "BS-STOCK", "-20000"), l("GP01", "EQ-RE", "10000")]
    );
}

#[test]
fn con_038_unrealised_profit_on_asset_transfer() {
    let (w, mut cfg) = s2_only();
    // Machine sold to GS02 on 15 October 2026 at a gain of 36,000; life 36 months: five
    // months (November to March) of extra depreciation 5,000 reversed.
    let asset = AssetProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        date: Date::new(2026, 10, 15),
        gain: n("36000"),
        life_months: 36,
        asset_item: s("BS-PPE"),
        gain_item: s("PL-GAIN"),
        depreciation_item: s("PL-DEP"),
    };
    cfg.assets.push(asset.clone());
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Unrealised)[0]),
        vec![l("GP01", "PL-GAIN", "36000"), l("GP01", "BS-PPE", "-36000"), l("GP01", "BS-PPE", "5000"), l("GP01", "PL-DEP", "-5000")]
    );
    // Sold a year earlier: 5 months before this year (5,000) through retained earnings,
    // 12 months this year (12,000).
    cfg.assets[0].date = Date::new(2025, 10, 15);
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Unrealised)[0]),
        vec![l("GP01", "EQ-RE", "31000"), l("GP01", "BS-PPE", "-31000"), l("GP01", "BS-PPE", "12000"), l("GP01", "PL-DEP", "-12000")]
    );
    assert_eq!(r.total("BS-PPE"), n("-19000"));
}

#[test]
fn con_039_deferred_tax_on_unrealised_profit() {
    let (w, mut cfg) = s2_only();
    cfg.units[1].tax_rate = Some(n("25.17"));
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        closing: n("120000"),
        opening: Decimal::ZERO,
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    // 25.17 % of 20,000 = 5,034.
    assert_eq!(r.total("BS-DTA"), n("5034"));
    assert_eq!(r.total("PL-TAX"), n("-5034"));
    // Opening 60,000 (10,000): tax 2,517 released through profit, from retained earnings.
    cfg.inventory[0].opening = n("60000");
    let r = run(&cfg, &w);
    assert_eq!(r.total("BS-DTA"), n("5034"));
    assert_eq!(r.total("PL-TAX"), n("-2517"));
    assert_eq!(r.level("EQ-RE", Level::Unrealised), n("7483"));
}

#[test]
fn con_040_upstream_unrealised_profit_shared_with_nci() {
    let (w, mut cfg) = s2_only();
    // GS02 (80 %) sold to the parent; parent holds 1,20,000 at 20 % on cost.
    cfg.inventory.push(InventoryProfit {
        seller: s("GS02"),
        buyer: s("GP01"),
        closing: n("120000"),
        opening: Decimal::ZERO,
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    // Profit 1,00,000 - 20,000 = 80,000; NCI 20 % = 16,000; owners 64,000.
    assert_eq!(r.profit, n("80000"));
    assert_eq!(r.profit_nci, n("16000"));
    assert_eq!(r.profit_owners, n("64000"));
}

#[test]
fn con_041_other_item_pairs_with_difference_item() {
    let (mut w, mut cfg) = s2_only();
    // Service charge: parent 10,000 receivable, GS02 recorded 9,000.
    post(w.k("GP01"), NOV, "INR", None, &[("187500", "10000", Some("GS02")), ("860500", "-10000", None)]);
    post(w.k("GS02"), NOV, "INR", None, &[("600500", "9000", None), ("275800", "-9000", Some("GP01"))]);
    cfg.eliminations.push(EliminationSet {
        difference: Some(s("PL-OPEX")),
        side: DifferenceSide::Lower,
        ..set("SERVICE", &["BS-ICREC"], &["BS-ICPAY"])
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Elimination)[0]),
        vec![l("GP01", "BS-ICREC", "-10000"), l("GS02", "BS-ICPAY", "9000"), l("GS02", "PL-OPEX", "1000")]
    );
}

#[test]
fn con_042_proportional_consolidation_of_joint_operation() {
    let mut w = World::new();
    w.gj01();
    let cfg = config(vec![parent(), u_gj01("50")]);
    let r = run(&cfg, &w);
    // 50 % of cash 2,40,000, revenue 60,000, cost 20,000; capital share 1,00,000 against the
    // parent's investment 1,00,000; no NCI.
    assert_eq!(r.value(Level::Reported, "GJ01", "BS-CASH"), n("120000"));
    assert_eq!(r.value(Level::Reported, "GJ01", "PL-REV"), n("-30000"));
    assert_eq!(r.value(Level::Reported, "GJ01", "PL-OPEX"), n("10000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("EQ-NCI"), Decimal::ZERO);
    assert_eq!(r.profit, n("20000"));
}

// ---------------------------------------------------------------- D. investments

#[test]
fn con_050_first_consolidation_goodwill() {
    let (w, cfg) = s2_only();
    let r = run(&cfg, &w);
    // 6,00,000 for 80 % of 7,00,000: NCI 1,40,000, goodwill 40,000.
    assert_eq!(
        lines(r.entries_at(Level::Investment)[0]),
        vec![
            l("GS02", "EQ-CAP", "500000"),
            l("GS02", "EQ-RE", "200000"),
            l("GP01", "BS-INV", "-600000"),
            l("GS02", "EQ-NCI", "-140000"),
            l("GS02", "BS-GW", "40000")
        ]
    );
    assert_eq!(r.total("BS-GW"), n("40000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
}

#[test]
fn con_051_bargain_purchase_to_capital_reserve() {
    let mut w = World::new();
    w.gs02("500000");
    let r = run(&config(vec![parent(), u_gs02("500000")]), &w);
    // 5,00,000 + 1,40,000 - 7,00,000 = -60,000.
    assert_eq!(r.total("EQ-CAPRES"), n("-60000"));
    assert_eq!(r.total("BS-GW"), Decimal::ZERO);
}

#[test]
fn con_052_fair_value_adjustment_and_its_depreciation() {
    let mut w = World::new();
    w.gs02("700000");
    let mut u = u_gs02("700000");
    if let Some(a) = u.acquisition.as_mut() {
        a.fair_value.push(FairValue { item: s("BS-PPE"), amount: n("120000"), life_months: Some(60), depreciation_item: Some(s("PL-DEP")) });
    }
    let r = run(&config(vec![parent(), u]), &w);
    // Fair value 1,20,000 over 60 months: 12 months = 24,000.
    assert_eq!(
        lines(r.entries_at(Level::FairValue)[0]),
        vec![l("GS02", "BS-PPE", "96000"), l("GS02", "EQ-REVAL", "-120000"), l("GS02", "PL-DEP", "24000")]
    );
    // Net assets 8,20,000: NCI 1,64,000, goodwill 7,00,000 + 1,64,000 - 8,20,000 = 44,000.
    assert_eq!(r.total("BS-GW"), n("44000"));
    assert_eq!(r.total("EQ-REVAL"), Decimal::ZERO);
    // NCI share of profit 20 % of (1,00,000 - 24,000) = 15,200.
    assert_eq!(r.profit_nci, n("15200"));
}

#[test]
fn con_053_nci_at_fair_value() {
    let (w, mut cfg) = s2_only();
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.nci = NciMeasure::FairValue(n("150000"));
    }
    let r = run(&cfg, &w);
    // 6,00,000 + 1,50,000 - 7,00,000 = 50,000.
    assert_eq!(r.total("BS-GW"), n("50000"));
    assert_eq!(r.total("EQ-NCI"), n("-170000"));
}

#[test]
fn con_054_subsequent_consolidation_nci_share() {
    let (w, cfg) = s2_only();
    let r = run(&cfg, &w);
    assert_eq!(lines(r.entries_at(Level::Nci)[0]), vec![l("GS02", "EQ-NCIP", "20000"), l("GS02", "EQ-NCI", "-20000")]);
    assert_eq!(r.total("EQ-NCI"), n("-160000"));
    assert_eq!((r.profit, r.profit_owners, r.profit_nci), (n("100000"), n("80000"), n("20000")));
}

#[test]
fn con_055_losses_to_nci_without_floor() {
    let (mut w, cfg) = s2_only();
    // A loss of 9,00,000 more: GS02 loses 8,00,000 in the year; NCI share -1,60,000.
    post(w.k("GS02"), NOV, "INR", None, &[("600500", "900000", None), ("340700", "-900000", None)]);
    let r = run(&cfg, &w);
    assert_eq!(r.profit_nci, n("-160000"));
    // NCI 1,40,000 - 1,60,000 = -20,000: a debit balance.
    assert_eq!(r.total("EQ-NCI"), n("20000"));
}

#[test]
fn con_056_goodwill_impairment() {
    let (w, mut cfg) = s2_only();
    cfg.impairments.push(Impairment { unit: s("GS02"), current: n("10000"), prior: n("5000") });
    let r = run(&cfg, &w);
    assert_eq!(r.total("BS-GW"), n("25000"));
    assert_eq!(r.total("PL-IMP"), n("10000"));
    assert_eq!(r.level("EQ-RE", Level::Investment), n("205000"));
    // Owners bear it: NCI share of profit unchanged.
    assert_eq!(r.profit_nci, n("20000"));
}

#[test]
fn con_057_increase_in_stake_is_an_equity_transaction() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GP01"), Date::new(2026, 4, 1), "INR", None, &[("202800", "75000", None), ("111400", "-75000", None)]);
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.changes.push(StakeChange { share: n("90"), consideration: n("75000"), net_assets: n("700000"), date: None, gain: None, holder: None });
    }
    let r = run(&cfg, &w);
    // 10 % of 7,00,000 = 70,000 from NCI; 5,000 paid above it from retained earnings.
    assert_eq!(
        lines(r.entries_at(Level::Investment)[1]),
        vec![l("GS02", "EQ-NCI", "70000"), l("GP01", "BS-INV", "-75000"), l("GP01", "EQ-RE", "5000")]
    );
    // NCI 10 % of 8,00,000.
    assert_eq!(r.total("EQ-NCI"), n("-80000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.profit_nci, n("10000"));
}

#[test]
fn con_058_decrease_in_stake_is_an_equity_transaction() {
    let (mut w, mut cfg) = s2_only();
    // Parent sells 10 % (cost 75,000) for 90,000 and books a gain of 15,000.
    post(w.k("GP01"), Date::new(2026, 4, 1), "INR", None, &[("111400", "90000", None), ("202800", "-75000", None), ("894900", "-15000", None)]);
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.changes.push(StakeChange { share: n("70"), consideration: n("-75000"), net_assets: n("700000"), date: None, gain: None, holder: None });
    }
    cfg.entries.push(ManualEntry {
        level: Level::Consolidation,
        text: s("gain on partial sale to equity"),
        lines: vec![
            EntryLine { unit: s("GP01"), item: s("PL-GAIN"), partner: None, amount: n("15000") },
            EntryLine { unit: s("GP01"), item: s("EQ-RE"), partner: None, amount: n("-15000") },
        ],
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Investment)[1]),
        vec![l("GS02", "EQ-NCI", "-70000"), l("GP01", "BS-INV", "75000"), l("GP01", "EQ-RE", "-5000")]
    );
    // NCI 30 % of 8,00,000; retained earnings 90,000 - 70,000 = 20,000 (+ profit to owners).
    assert_eq!(r.total("EQ-NCI"), n("-240000"));
    assert_eq!(r.level("EQ-RE", Level::Investment) + r.level("EQ-RE", Level::Consolidation), n("180000"));
    assert_eq!(r.profit, n("100000"));
}

#[test]
fn con_061_equity_method() {
    let mut w = World::new();
    w.ga01();
    // GA01 pays 20,000 dividend; the parent receives 30 % = 6,000.
    post(w.k("GA01"), NOV, "INR", None, &[("476600", "20000", None), ("111400", "-20000", None)]);
    post(w.k("GP01"), NOV, "INR", None, &[("111400", "6000", None), ("914900", "-6000", Some("GA01"))]);
    let r = run(&config(vec![parent(), u_ga01()]), &w);
    // Share of profit 30 % of 50,000 = 15,000; dividend 6,000 reduces the investment.
    assert_eq!(r.total("PL-ASSOC"), n("-15000"));
    assert_eq!(r.total("BS-INVA"), n("109000"));
    assert_eq!(r.total("PL-DIVINC"), Decimal::ZERO);
    assert_eq!(r.total("EQ-RE"), Decimal::ZERO);
    assert_eq!(r.profit, n("15000"));
    // The associate's own lines are not in the statements.
    assert_eq!(r.total("EQ-DIV"), Decimal::ZERO);
}

#[test]
fn con_062_unrealised_profit_with_associate() {
    let mut w = World::new();
    w.ga01();
    let mut cfg = config(vec![parent(), u_ga01()]);
    // Downstream: GA01 holds parent goods 60,000 at 25 % on price (15,000), 30 % = 4,500.
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GA01"),
        closing: n("60000"),
        opening: Decimal::ZERO,
        margin: Margin::OnPrice(n("25")),
        opening_margin: None,
    });
    // Upstream: parent holds GA01 goods 40,000 at 25 % (10,000), 30 % = 3,000.
    cfg.inventory.push(InventoryProfit {
        seller: s("GA01"),
        buyer: s("GP01"),
        closing: n("40000"),
        opening: Decimal::ZERO,
        margin: Margin::OnPrice(n("25")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Unrealised);
    assert_eq!(lines(e[0]), vec![l("GP01", "PL-COGS", "4500"), l("GP01", "BS-INVA", "-4500")]);
    assert_eq!(lines(e[1]), vec![l("GP01", "PL-ASSOC", "3000"), l("GP01", "BS-STOCK", "-3000")]);
    assert_eq!(r.total("BS-INVA"), n("110500"));
}

#[test]
fn con_063_indirect_holding_effective_share() {
    let mut w = World::new();
    w.gs02("600000");
    w.gs03();
    let r = run(&config(vec![parent(), u_gs02("600000"), u_gs03()]), &w);
    // GS03 held 75 % by GS02 (80 %): group share 60 %, NCI 40 % of 40,000 = 16,000; NCI at
    // acquisition 25 % of 2,00,000 = 50,000.
    assert_eq!(r.value(Level::Nci, "GS03", "EQ-NCIP"), n("16000"));
    assert_eq!(r.value(Level::Investment, "GS03", "EQ-NCI"), n("-50000"));
    assert_eq!(lines(r.entries_at(Level::Investment)[1])[1], l("GS02", "BS-INV", "-150000"));
    assert_eq!(r.total("EQ-NCI"), n("-226000"));
    assert_eq!(r.profit_nci, n("36000"));
}

#[test]
fn con_063_self_holding_refused() {
    let (w, mut cfg) = s2_only();
    cfg.units[1].held_by = Some(s("GS02"));
    assert_eq!(refused(&cfg, &w), vec![s("unit GS02: circular holding chain")]);
}

#[test]
fn con_063_circular_holdings_refused() {
    let (mut w, mut cfg) = s2_only();
    cfg.units[1].held_by = Some(s("GS03"));
    assert_eq!(refused(&cfg, &w), vec![s("unit GS02: holding unit GS03 is not a subsidiary of the consolidation")]);

    w.gs03();
    cfg.units.push(u_gs03()); // GS03 is held by GS02.
    assert_eq!(refused(&cfg, &w), vec![s("unit GS02: circular holding chain"), s("unit GS03: circular holding chain")]);
}

#[test]
fn con_064_pre_acquisition_dividend_does_not_change_goodwill_or_group_profit() {
    let (mut w, mut cfg) = s2_only();
    // GS02 distributes 50,000 out of its pre-acquisition reserves; the parent books its
    // 40,000 as income.
    post(
        w.k("GS02"),
        Date::new(2026, 4, 30),
        "INR",
        None,
        &[("476600", "40000", Some("GP01")), ("476600", "10000", None), ("111400", "-50000", None)],
    );
    post(w.k("GP01"), Date::new(2026, 4, 30), "INR", None, &[("111400", "40000", None), ("914900", "-40000", Some("GS02"))]);
    cfg.eliminations.push(set("DIV", &["PL-DIVINC"], &["EQ-DIV"]));
    let r = run(&cfg, &w);
    assert_eq!(r.total("BS-GW"), n("40000"));
    assert_eq!(r.total("PL-DIVINC"), Decimal::ZERO);
    assert_eq!(r.profit_owners, n("80000"));
    // Group equity falls only by the NCI's 10,000: owners' equity 10,00,000 + 80,000.
    let owners: Decimal = r.equity_changes.iter().filter(|e| e.item != "EQ-NCI").map(|e| e.closing).sum();
    assert_eq!(owners, n("1080000"));
}

// ---------------------------------------------------------------- E. statements and controls

#[test]
fn con_070_statements_by_level() {
    let (w, cfg) = base();
    let r = run(&cfg, &w);
    let cap = r.statement.iter().find(|x| x.item == "EQ-CAP").unwrap_or_else(|| panic!("no row"));
    // Reported: 10,00,000 + 40,000 + 5,00,000; investment level: 40,000 + 5,00,000 back.
    assert_eq!(cap.levels.get(&Level::Reported), Some(&n("-1540000")));
    assert_eq!(cap.levels.get(&Level::Investment), Some(&n("540000")));
    assert_eq!(cap.total, n("-1000000"));
    let fctr = r.statement.iter().find(|x| x.item == "EQ-FCTR").unwrap_or_else(|| panic!("no row"));
    assert_eq!(fctr.levels.get(&Level::Translation), Some(&n("-2200")));
    // Balance sheet balances (checked in `run`) and profit 1,00,000 + 8,200.
    assert_eq!(r.profit, n("108200"));
}

#[test]
fn con_071_attribution_to_owners_and_nci() {
    let (w, cfg) = base();
    let r = run(&cfg, &w);
    assert_eq!((r.profit, r.profit_owners, r.profit_nci), (n("108200"), n("88200"), n("20000")));
    assert_eq!((r.oci, r.oci_owners, r.oci_nci), (n("2200"), n("2200"), Decimal::ZERO));
}

#[test]
fn con_072_statement_of_changes_in_equity() {
    let (w, cfg) = s2_only();
    let r = run(&cfg, &w);
    let row = |i: &str| r.equity_change(i).cloned().unwrap_or_else(|| panic!("no row {i}"));
    let re = row("EQ-RE");
    assert_eq!((re.opening, re.profit, re.oci, re.other, re.closing), (Decimal::ZERO, n("80000"), Decimal::ZERO, Decimal::ZERO, n("80000")));
    let nci = row("EQ-NCI");
    assert_eq!((nci.opening, nci.profit, nci.other, nci.closing), (Decimal::ZERO, n("20000"), n("140000"), n("160000")));
    assert_eq!(row("EQ-CAP").closing, n("1000000"));
    // Year 2 of the USD unit: reserve 2,200 -> 3,400, OCI 1,200.
    let (_, _, _, y2) = two_years();
    let fctr = y2.equity_change("EQ-FCTR").cloned().unwrap_or_else(|| panic!("no row"));
    assert_eq!((fctr.opening, fctr.oci, fctr.closing), (n("2200"), n("1200"), n("3400")));
    assert_eq!(y2.oci, n("1200"));
}

#[test]
fn con_074_imbalance_within_tolerance_or_refused() {
    let mut w = World::new();
    w.gj01();
    let mut cfg = config(vec![parent(), u_gj01("33.33")]);
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.consideration = n("66660");
    }
    // Without rounding: cash 79,992.00, capital -66,660.00, revenue -19,998.00, cost 6,666.00.
    assert_eq!(run(&cfg, &w).imbalance, Decimal::ZERO);
    // Cash 2,40,000.02 -> 79,992.01; revenue -60,000.01 -> -19,998.00; cost 19,999.99 ->
    // 6,666.00: the shares are 0.01 out.
    post(w.k("GJ01"), NOV, "INR", None, &[("111400", "0.02", None), ("860500", "-0.01", None), ("600500", "-0.01", None)]);
    assert_eq!(refused(&cfg, &w), vec![s("consolidated balance sheet does not balance by 0.01")]);
    cfg.tolerance = n("0.05");
    let r = run(&cfg, &w);
    assert_eq!(r.imbalance, n("0.01"));
    assert_eq!(r.total("BS-IMB"), n("-0.01"));
    assert_eq!(r.entries_at(Level::Consolidation).len(), 1);
}

#[test]
fn con_075_eliminated_balances_are_zero() {
    let (w, cfg) = invoice_to_gs01();
    let r = run(&cfg, &w);
    assert_eq!(r.residuals.len(), 2);
    assert!(r.residuals.iter().all(|x| x.amount.is_zero()));
}

#[test]
fn con_076_roll_forward_to_next_year() {
    let (_, _, y1, y2) = two_years();
    let o = y1.carry_forward();
    assert_eq!(o.equity.get("EQ-RE"), Some(&n("8200")));
    assert_eq!(o.equity.get("EQ-FCTR"), Some(&n("2200")));
    // Year 2: no profit; retained earnings carried at 8,200; capital eliminated again.
    assert_eq!(y2.profit, Decimal::ZERO);
    let re = y2.equity_change("EQ-RE").cloned().unwrap_or_else(|| panic!("no row"));
    assert_eq!((re.opening, re.closing), (n("8200"), n("8200")));
    assert_eq!(y2.total("BS-CASH"), n("1046000"));
    assert_eq!(y2.total("EQ-CAP"), n("-1000000"));
}

#[test]
fn con_077_one_run_in_fixed_order() {
    let (w, cfg) = base();
    let r = run(&cfg, &w);
    assert_eq!(
        r.steps,
        vec![
            Step::Collect,
            Step::Validate,
            Step::Translate,
            Step::ManualEntries,
            Step::FairValues,
            Step::Eliminations,
            Step::UnrealisedProfit,
            Step::Investments,
            Step::NonControllingInterest,
            Step::EquityMethod,
            Step::Checks,
        ]
    );
    assert_eq!(run(&cfg, &w), r);
}

#[test]
fn con_078_share_of_entities_in_net_assets_and_profit() {
    let (w, cfg) = base();
    let r = run(&cfg, &w);
    let e = |u: &str| r.entity(u).cloned().unwrap_or_else(|| panic!("no entity {u}"));
    // Net assets 12,50,400: parent 10,00,000, GS02 80,000, GS01 10,400, NCI 1,60,000.
    let rows: Vec<(Decimal, Decimal, Decimal, Decimal)> =
        ["GP01", "GS02", "GS01", "EQ-NCI"].iter().map(|u| e(u)).map(|x| (x.net_assets, x.net_assets_pct, x.profit, x.profit_pct)).collect();
    assert_eq!(
        rows,
        vec![
            (n("1000000"), n("79.97"), Decimal::ZERO, Decimal::ZERO),
            (n("80000"), n("6.40"), n("80000"), n("73.94")),
            (n("10400"), n("0.83"), n("8200"), n("7.58")),
            (n("160000"), n("12.80"), n("20000"), n("18.48")),
        ]
    );
}

// ---------------------------------------------------------------- robustness

#[test]
fn con_hostile_inputs_are_refused_not_panics() {
    let (w, mut cfg) = s1_only("100", "40000");
    cfg.rates.insert(s("USD"), CurrencyRates { closing: Decimal::MAX, average: n("-1") });
    if let Some(a) = cfg.units[1].acquisition.as_mut() {
        a.consideration = Decimal::MAX;
        a.changes.push(StakeChange { share: n("500"), consideration: Decimal::MIN, net_assets: Decimal::MAX, date: None, gain: None, holder: None });
    }
    cfg.impairments.push(Impairment { unit: s("GS01"), current: Decimal::MAX, prior: Decimal::MAX });
    cfg.units[1].share = Decimal::MAX;
    let p = refused(&cfg, &w);
    assert!(p.contains(&s("closing rate USD: rate must be above 0 and at most 10^6")));
    assert!(p.contains(&s("unit GS01: consideration: amount beyond 10^18")));
    assert!(p.contains(&s("unit GS01: share must be above 0 and at most 100")));
}
