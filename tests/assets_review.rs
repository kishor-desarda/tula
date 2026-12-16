//! Asset accounting: fixes of review issues #163 - #167 (fiscal-year variant in the asset
//! calendar, unplanned depreciation leaving a periodic area, deferred grant on transfer in a
//! non-leading area, lease commencement after its reversal, lease present-value overflow).

mod assets_support;
use ledger_kernel::gl::model::{FiscalVariant, FiscalYearDef};
use ledger_kernel::{Account, AccountKind};
use assets_support::*;

fn with_terms(area: &str, key: &str, years: u32) -> AssetMaster {
    let mut m = ax::machine("Machine");
    m.terms.insert(s(area), Terms { key: s(key), life_years: years, ..Terms::default() });
    m
}

fn month_ends(from: Date, n: u32) -> Vec<Date> {
    (0..n)
        .map(|i| {
            let m = from.add_months(i, Some(1));
            Date::new(m.y, m.m, Date::days_in_month(m.y, m.m))
        })
        .collect()
}

fn add_account(k: &mut Kernel, no: &str, name: &str) {
    k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
}

/// Account rules of a non-leading area: those of the book area for plant and machinery, with
/// some accounts replaced.
fn area_accounts(k: &mut Kernel, area: &str, own: &[(AssetKey, &str)]) {
    let rules: Vec<AssetAccountRule> = k.config.assets.accounts.iter().filter(|r| r.area == "01" && r.account_group == ax::PM).cloned().collect();
    for mut r in rules {
        r.area = s(area);
        if let Some((_, acc)) = own.iter().find(|(key, _)| *key == r.key) {
            r.account = s(acc);
        }
        k.config.assets.accounts.push(r);
    }
}

/// #163: years labelled by their end (April 2025 - March 2026 is 2026). The run of 2026/1
/// without a date posts on 30 April 2025 (it was refused: 30 April 2026 is in 2027); an
/// acquisition of 12,00,000 on 15 May 2025 depreciates (12,00,000 - 60,000) / 120 = 9,500 from
/// May, dated 31 May 2025. Income-tax block: put to use 1 December 2025, 121 days to 31 March
/// 2026, so half the 15 % rate: 90,000 (was 1,80,000 with the year end 31 March 2027).
#[test]
fn issue_163_asset_calendar_label_end() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.gl.fiscal_variant = Some(FiscalVariant { label_end: true, years: vec![] });
    ok(&mut k, acq("A1", d(2025, 5, 15), "1200000"));
    let apr = ok(&mut k, AssetRequest::Run(ax::run(2026, 1)));
    assert_eq!((apr.date, apr.fiscal_year, apr.period), (d(2025, 4, 30), 2026, 1));
    assert!(apr.lines.is_empty());
    let may = ok(&mut k, AssetRequest::Run(ax::run(2026, 2)));
    assert_eq!((may.date, may.fiscal_year, may.period), (d(2025, 5, 31), 2026, 2));
    assert_eq!(lines(&may), want(&[("641600", "9500"), ("141400", "-9500")]));
    assert!(values(&may).iter().all(|v| v.value_date == d(2025, 5, 31)));
    assert_eq!(calc::year_start(&k.config, 2026), d(2025, 4, 1));

    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.gl.fiscal_variant = Some(FiscalVariant { label_end: true, years: vec![] });
    ok(&mut k, acq("A1", d(2025, 12, 1), "1200000"));
    let b = report::tax_blocks(&k.config, &k.state, "15", 2026).unwrap();
    assert_eq!(b["IT15"][&2026].depreciation, dec("90000"));
}

/// #163: shortened year April - December 2025 (9 periods), then January - December 2026.
/// Cost 1,20,000 straight line over 10 years from 1 April 2025: 1,000 a period. The nine runs
/// of 2025 post 9,000; the run of 2026/1 posts 1,000 on 31 January 2026 (it posted 4,000, three
/// phantom periods 10 - 12 of 2025, on 30 April 2026 in period 4).
#[test]
fn issue_163_asset_calendar_shortened_year() {
    let mut k = kernel(&[("A1", with_terms("01", "SL", 10))]);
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
    assert_eq!(run::periods_in(&k.config, 2025), 9);
    for p in 1..=9 {
        let doc = ok(&mut k, AssetRequest::Run(ax::run(2025, p)));
        assert_eq!(lines(&doc), want(&[("641600", "1000"), ("141400", "-1000")]), "2025/{p}");
    }
    assert_eq!(k.state.balance("141400").local, dec("-9000"));
    assert_eq!(run::expected_run(&k.config, &k.state, 2026), Some((2026, 1)));
    let doc = ok(&mut k, AssetRequest::Run(ax::run(2026, 1)));
    assert_eq!((doc.date, doc.fiscal_year, doc.period), (d(2026, 1, 31), 2026, 1));
    assert_eq!(lines(&doc), want(&[("641600", "1000"), ("141400", "-1000")]));
}

/// #164: area 15 posts its values periodically. Cost 10,00,000, impairment 1,00,000 in area
/// 15 (the run posts 643200 Dr / 121910 Cr 1,00,000), then the asset is scrapped. The periodic
/// posting moves the leaving impairment like the cost: 121910 Dr 1,00,000 and 144200 Cr
/// 10,00,000 against the offset 277400 (Dr 9,00,000). The next run posts nothing more to
/// 643200 (it took 1,00,000 back as income).
#[test]
fn issue_164_periodic_area_retirement_unplanned() {
    let mut k = kernel(&[("A1", with_terms("15", "NONE", 0))]);
    add_account(&mut k, "121900", "Plant and machinery: tax area accumulated depreciation");
    add_account(&mut k, "121910", "Plant and machinery: tax area accumulated impairment");
    k.config.assets.areas.get_mut("15").unwrap().posting = AreaPosting::Periodic;
    for (key, acc) in [
        (AssetKey::Cost, "144200"),
        (AssetKey::AccOrdinary, "121900"),
        (AssetKey::AccUnplanned, "121910"),
        (AssetKey::ExpOrdinary, "641600"),
        (AssetKey::ExpUnplanned, "643200"),
        (AssetKey::AreaOffset, "277400"),
    ] {
        k.config.assets.accounts.push(AssetAccountRule { account_group: s(ax::PM), area: s("15"), key, account: s(acc) });
    }
    ok(&mut k, acq("A1", d(2026, 8, 15), "1000000"));
    ok(
        &mut k,
        AssetRequest::Change(ValueChange {
            asset: s("A1"),
            date: d(2026, 8, 20),
            value_date: None,
            ttype: None,
            kind: ChangeKind::Unplanned,
            amount: dec("100000"),
            areas: vec![s("15")],
            offset_account: None,
            reason: None,
            text: String::new(),
        }),
    );
    runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!((k.state.balance("643200").local, k.state.balance("121910").local), (dec("100000"), dec("-100000")));
    let doc = ok(&mut k, AssetRequest::Periodic(PeriodicPosting { date: d(2026, 8, 31) }));
    assert_eq!(lines(&doc), want(&[("144200", "1000000"), ("277400", "-1000000")]));
    let mut r = ax::sale("A1", d(2026, 9, 30), "0");
    r.proceeds = Proceeds::Scrap;
    ok(&mut k, AssetRequest::Retirement(r));
    let doc = ok(&mut k, AssetRequest::Periodic(PeriodicPosting { date: d(2026, 9, 30) }));
    assert_eq!(lines(&doc), want(&[("144200", "-1000000"), ("121910", "100000"), ("277400", "900000")]));
    let sep = ok(&mut k, AssetRequest::Run(ax::run(2026, 6)));
    assert!(lines(&sep).iter().all(|(a, _)| a != "643200" && a != "121910"), "{:?}", lines(&sep));
    assert_eq!(k.state.balance("643200").local, dec("100000"));
    assert_eq!((k.state.balance("121910").local, k.state.balance("144200").local), (Decimal::ZERO, Decimal::ZERO));
}

/// #165: area 30 posts in real time with grants as deferred income. A1 (cost 12,00,000, grant
/// 1,00,000) moves in full to A2: cost and deferred grant leave A1 and arrive on A2, the area
/// offset nets to zero and the document balances (the offset carried an extra 1,00,000 and the
/// transfer was refused as unbalanced).
#[test]
fn issue_165_transfer_deferred_grant_non_leading_area() {
    let mut k = kernel(&[("A1", with_terms("01", "NONE", 0)), ("A2", with_terms("01", "NONE", 0))]);
    add_account(&mut k, "121030", "Plant and machinery (group area)");
    add_account(&mut k, "121930", "Plant and machinery: group area accumulated depreciation");
    add_account(&mut k, "285030", "Deferred government grants (group area)");
    {
        let a = k.config.assets.areas.get_mut("30").unwrap();
        a.posting = AreaPosting::RealTime;
        a.currency = None;
        a.grant_method = GrantMethod::DeferredIncome;
    }
    area_accounts(&mut k, "30", &[(AssetKey::Cost, "121030"), (AssetKey::AccOrdinary, "121930"), (AssetKey::GrantDeferred, "285030")]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let g = Grant {
        asset: s("A1"),
        date: d(2026, 8, 20),
        value_date: None,
        amount: dec("100000"),
        offset_account: s("111400"),
        repayment: false,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Grant(g));
    assert!(lines(&doc).contains(&(s("285030"), dec("-100000"))));
    let t = Transfer {
        from: s("A1"),
        to: s("A2"),
        share: Share::Full,
        date: d(2026, 8, 31),
        value_date: None,
        ttype: None,
        area: None,
        reason: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Transfer(t));
    assert!(doc.lines.is_empty(), "{:?}", lines(&doc));
    let (a1, a2) = (reg(&k, "A1", "30"), reg(&k, "A2", "30"));
    assert_eq!((a1.cost, a1.deferred), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!((a2.cost, a2.deferred), (dec("1200000"), dec("-100000")));
    assert_eq!(k.state.balance("285030").local, dec("-100000"));
    assert_eq!(k.state.balance("277400").local, dec("-1100000"));
}

fn lease_asset(rate: &str, payments: &[(Date, &str)]) -> AssetMaster {
    let mut m = ax::asset_of("ROU", "Warehouse lease");
    m.terms.insert(s("01"), Terms { key: s("SL"), life_years: 3, ..Terms::default() });
    m.lease = Some(Lease {
        commencement: d(2026, 4, 1),
        payments: payments.iter().map(|(d, a)| (*d, dec(a))).collect(),
        rate_pct: dec(rate),
        capitalise: true,
        initial_costs: Decimal::ZERO,
    });
    m
}

/// #166: the commencement (liability 2,37,394.03, see assets_lease_right_of_use) is reversed and
/// posted again; a second commencement while one stands is still refused.
#[test]
fn issue_166_lease_restart_after_reversal() {
    let pays = [(d(2027, 3, 31), "100000"), (d(2028, 3, 31), "100000"), (d(2029, 3, 31), "100000")];
    let mut k = kernel(&[("RU1", lease_asset("12", &pays))]);
    let start = || AssetRequest::LeaseStart(LeaseStart { asset: s("RU1"), date: d(2026, 4, 1), offset_account: None });
    let doc = ok(&mut k, start());
    assert_eq!(lines(&doc), want(&[("146300", "237394.03"), ("347000", "-237394.03")]));
    reverse(&mut k, &doc.number, d(2026, 4, 1)).unwrap();
    assert_eq!(k.state.balance("347000").local, Decimal::ZERO);
    let again = ok(&mut k, start());
    assert_eq!(lines(&again), want(&[("146300", "237394.03"), ("347000", "-237394.03")]));
    assert!(matches!(asset_err(refuse(&mut k, start())), AssetError::Other(_)));
    assert_eq!(k.state.balance("347000").local, dec("-237394.03"));
}

/// #167: 100 % a year (1/12 a month) and a payment 70 years (840 months) after commencement:
/// 1.0833^840 is about 1.6e29, beyond the largest decimal (7.9e28). The commencement and the
/// lease report are refused with an overflow instead of crashing; so is a payment more than
/// 100 years after commencement.
#[test]
fn issue_167_lease_present_value_overflow() {
    let mut k = kernel(&[("RU1", lease_asset("100", &[(d(2096, 3, 31), "100000")])), ("RU2", lease_asset("1", &[(d(2200, 3, 31), "100000")]))]);
    for a in ["RU1", "RU2"] {
        let e = refuse(&mut k, AssetRequest::LeaseStart(LeaseStart { asset: s(a), date: d(2026, 4, 1), offset_account: None }));
        assert_eq!(e, Rejection::Overflow, "{a}");
        assert_eq!(report::lease(&k.config, &k.state, a).unwrap_err(), Rejection::Overflow);
    }
}
