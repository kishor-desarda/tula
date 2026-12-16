//! Depreciation run, year close, fiscal-year change and reports (the asset spec WP3, AST-101..112).

mod assets_support;
use assets_support::*;

fn machine_aug() -> Kernel {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    k
}

fn backdated(k: &mut Kernel) {
    let mut a = ax::acquisition("A1", d(2026, 11, 10), "120000");
    a.value_date = Some(d(2026, 8, 1));
    ok(k, AssetRequest::Acquisition(a));
}

/// WP3: runs August-October post 3 x 9,500 to cost centre CC-100; a back-dated acquisition
/// of 1,20,000 valued 1 August posted in November: the November run with catch-up posts
/// 9,500 + 4 x 950 = 13,300.
/// Rows: AST-036, AST-101, AST-104.
#[test]
fn assets_run_catch_up() {
    let mut k = machine_aug();
    let runs = runs_until(&mut k, (2026, 1), (2026, 7));
    for r in &runs[4..7] {
        assert_eq!(lines(r), want(&[("641600", "9500"), ("141400", "-9500")]));
        assert_eq!(cc_of(r, "641600").as_deref(), Some("CC-100"));
        assert_eq!(r.doc_type, "DP");
    }
    backdated(&mut k);
    let nov = ok(&mut k, AssetRequest::Run(ax::run(2026, 8)));
    assert_eq!(lines(&nov), want(&[("641600", "13300"), ("141400", "-13300")]));
    // Per-asset detail is kept on the run document.
    let v = values(&nov);
    assert_eq!(v.len(), 1);
    assert_eq!((v[0].asset.as_str(), v[0].amount, v[0].expense), ("A1", dec("-13300"), true));
}

/// Smoothing spreads the rest of the year evenly: 9,500 + 7,600 / 5 = 11,020.
/// Rows: AST-101.
#[test]
fn assets_run_smoothing() {
    let mut k = machine_aug();
    k.config.assets.areas.get_mut("01").unwrap().smoothing = true;
    runs_until(&mut k, (2026, 1), (2026, 7));
    backdated(&mut k);
    let runs = runs_until(&mut k, (2026, 8), (2026, 12));
    for r in &runs {
        assert_eq!(lines(r), want(&[("641600", "11020"), ("141400", "-11020")]));
    }
    assert_eq!(k.state.balance("141400").local, dec("-83600"));
}

/// Repeat run after another posting posts only the difference; running
/// December before November is refused; restart and unplanned-only runs.
/// Rows: AST-102, AST-103.
#[test]
fn assets_run_repeat_and_sequence() {
    let mut k = machine_aug();
    runs_until(&mut k, (2026, 1), (2026, 7));
    let e = refuse(&mut k, AssetRequest::Run(ax::run(2026, 9)));
    assert_eq!(asset_err(e), AssetError::RunSequence { expected: Some((2026, 8)), requested: (2026, 9) });
    ok(&mut k, AssetRequest::Run(ax::run(2026, 8)));
    // Another acquisition of 60,000 valued 20 November: 57,000 / 120 = 475 a month.
    ok(&mut k, acq("A1", d(2026, 11, 20), "60000"));
    let mut rep = ax::run(2026, 8);
    rep.mode = RunMode::Repeat;
    let doc = ok(&mut k, AssetRequest::Run(rep.clone()));
    assert_eq!(lines(&doc), want(&[("641600", "475"), ("141400", "-475")]));
    // Nothing more to post: the repeat run is empty.
    let doc = ok(&mut k, AssetRequest::Run(rep));
    assert!(doc.lines.is_empty());
    // A repeat of a period that is not the last run is refused.
    let mut bad = ax::run(2026, 7);
    bad.mode = RunMode::Repeat;
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Run(bad))), AssetError::RunSequence { .. }));
    // Unplanned-only run posts entered impairment without ordinary depreciation.
    let ch = ValueChange {
        asset: s("A1"),
        date: d(2026, 11, 25),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Unplanned,
        amount: dec("5000"),
        areas: vec![],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    ok(&mut k, AssetRequest::Change(ch));
    let mut u = ax::run(2026, 8);
    u.mode = RunMode::Unplanned;
    let doc = ok(&mut k, AssetRequest::Run(u));
    assert_eq!(lines(&doc), want(&[("643200", "5000"), ("142110", "-5000")]));
}

/// A run document can be reversed only while it is the last run; the reversal makes
/// the period due again.
/// Rows: AST-103, AST-115.
#[test]
fn assets_run_reversal() {
    let mut k = machine_aug();
    let runs = runs_until(&mut k, (2026, 1), (2026, 6));
    let e = reverse(&mut k, &runs[4].number, d(2026, 9, 30)).unwrap_err();
    assert!(matches!(asset_err(e), AssetError::ReversalBlocked(_)));
    reverse(&mut k, &runs[5].number, d(2026, 9, 30)).unwrap();
    assert_eq!(run::expected_run(&k.config, &k.state, 2026), Some((2026, 6)));
    let again = ok(&mut k, AssetRequest::Run(ax::run(2026, 6)));
    assert_eq!(lines(&again), want(&[("641600", "9500"), ("141400", "-9500")]));
}

/// Posting rhythm quarterly: only periods 3, 6, 9, 12 post; period 4 is refused.
/// Rows: AST-101, AST-103.
#[test]
fn assets_run_quarterly_rhythm() {
    let mut k = machine_aug();
    k.config.assets.areas.get_mut("01").unwrap().rhythm = 3;
    assert_eq!(run::posting_periods(&k.config, 2026), vec![3, 6, 9, 12]);
    ok(&mut k, AssetRequest::Run(ax::run(2026, 3)));
    assert_eq!(asset_err(refuse(&mut k, AssetRequest::Run(ax::run(2026, 4)))), AssetError::NotPostingPeriod(4));
    let q2 = ok(&mut k, AssetRequest::Run(ax::run(2026, 6)));
    assert_eq!(lines(&q2), want(&[("641600", "19000"), ("141400", "-19000")]));
}

/// The cost centre of the run comes from the assignment valid at the period end;
/// lines are summarised per account and cost centre over assets.
/// Rows: AST-005, AST-063, AST-104.
#[test]
fn assets_run_summarised_by_cost_centre() {
    let mut m2 = ax::machine("M2");
    m2.assignments.push(Assignment { from: d(2026, 9, 1), cost_center: Some(s("CC-200")), ..Assignment::default() });
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", m2), ("A3", ax::machine("M3"))]);
    for a in ["A1", "A2", "A3"] {
        ok(&mut k, acq(a, d(2026, 8, 15), "1200000"));
    }
    let runs = runs_until(&mut k, (2026, 1), (2026, 6));
    let sep = &runs[5];
    let mut by_cc: Vec<(Option<String>, Decimal)> =
        sep.lines.iter().filter(|l| l.account == "641600").map(|l| (l.cost_center.clone(), l.local)).collect();
    by_cc.sort();
    assert_eq!(by_cc, vec![(Some(s("CC-100")), dec("19000")), (Some(s("CC-200")), dec("9500"))]);
    assert_eq!(sep.lines.iter().filter(|l| l.account == "141400").count(), 1);
    assert_eq!(values(sep).len(), 3);
}

/// The year closes only when depreciation is fully posted; then the year is
/// locked for asset postings. Fiscal-year change opens the next year (two open at most).
/// Rows: AST-108, AST-109.
#[test]
fn assets_year_close_and_year_change() {
    let mut k = machine_aug();
    k.config.assets.current_year = Some(2026);
    k.config.assets.closed_year = Some(2025);
    let e = refuse(&mut k, acq("A1", d(2027, 4, 10), "1000"));
    assert_eq!(asset_err(e), AssetError::YearNotOpen(2027));
    run::fiscal_year_change(&mut k.config, 2027).unwrap();
    // A third year opens only when the first is closed.
    assert!(run::fiscal_year_change(&mut k.config.clone(), 2028).is_err());
    runs_until(&mut k, (2026, 1), (2026, 11));
    let mut cfg = k.config.clone();
    assert!(run::close_year(&mut cfg, &k.state, 2026).is_err());
    ok(&mut k, AssetRequest::Run(ax::run(2026, 12)));
    run::close_year(&mut k.config, &k.state, 2026).unwrap();
    let e = refuse(&mut k, acq("A1", d(2027, 3, 10), "1000"));
    assert_eq!(asset_err(e), AssetError::YearClosed(2026));
    assert!(run::fiscal_year_change(&mut k.config, 2029).is_err());
    // 2027 is open: the first run of 2027 follows period 12 of 2026.
    assert_eq!(run::expected_run(&k.config, &k.state, 2027), Some((2027, 1)));
}

/// History sheet FY 2026-27: opening 0, acquisitions 13,20,000, depreciation 83,600
/// (76,000 + 7,600), closing NBV 12,36,400; values at a date.
/// Rows: AST-017, AST-111, AST-112.
#[test]
fn assets_history_sheet() {
    let mut k = machine_aug();
    runs_until(&mut k, (2026, 1), (2026, 7));
    backdated(&mut k);
    let hs = report::history_sheet(&k.config, &k.state, "01", 2026, 12).unwrap();
    let total = hs.last().unwrap();
    assert_eq!(total.opening_apc, Decimal::ZERO);
    assert_eq!(total.acquisitions, dec("1320000"));
    assert_eq!(total.depreciation, dec("83600"));
    assert_eq!(total.closing_nbv, dec("1236400"));
    // Values as of October (planned 3 x 9,500 + 950 x 3 for the back-dated part).
    let v = report::values(&k.config, &k.state, "A1", "01", 2026, 7).unwrap();
    assert_eq!((v.ordinary, v.posted_ordinary), (dec("31350"), dec("28500")));
}

/// Periodic posting of an area that posts its values periodically (delta area).
/// Rows: AST-008, AST-014, AST-106.
#[test]
fn assets_periodic_posting() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.assets.areas.get_mut("15").unwrap().posting = AreaPosting::AcquisitionOnlyPeriodic;
    for (key, acc) in [(AssetKey::Cost, "144200"), (AssetKey::AreaOffset, "277400"), (AssetKey::AccOrdinary, "141400")] {
        k.config.assets.accounts.push(AssetAccountRule { account_group: s(ax::PM), area: s("15"), key, account: s(acc) });
    }
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(k.state.balance("144200").local, Decimal::ZERO);
    let doc = ok(&mut k, AssetRequest::Periodic(PeriodicPosting { date: d(2026, 8, 31) }));
    assert_eq!(lines(&doc), want(&[("144200", "1200000"), ("277400", "-1200000")]));
    let doc = ok(&mut k, AssetRequest::Periodic(PeriodicPosting { date: d(2026, 8, 31) }));
    assert!(doc.lines.is_empty());
}
