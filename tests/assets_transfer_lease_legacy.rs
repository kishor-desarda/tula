//! Inter-company transfer, leasing (Ind AS 116) and legacy data transfer (the asset spec WP7,
//! AST-065, 066, 100, 114 and the lease rows).

mod assets_support;
use assets_support::*;

/// WP7 worked example: asset with cost 20,00,000 and accumulated depreciation
/// 8,00,000 at 1 Apr 2026 plus 50,000 posted April-May by the old system; capitalised 1 Apr
/// 2022, remaining-life key, life 8 years: 12,00,000 over the remaining 48 months = 25,000. The
/// register net value 11,50,000 equals the migrated ledger balances; the June run posts 25,000.
/// Rows: AST-077, AST-114.
#[test]
fn assets_legacy_transfer_mid_year() {
    let mut m = ax::machine("Old dryer");
    m.capitalised = Some(d(2022, 4, 1));
    m.terms.insert(s("01"), Terms { key: s("SLR"), life_years: 8, ..Terms::default() });
    let mut k = kernel(&[("L1", m)]);
    let mut areas = std::collections::BTreeMap::new();
    areas.insert(s("01"), LegacyValues { cost: dec("2000000"), ordinary: dec("800000"), current_ordinary: dec("50000"), ..LegacyValues::default() });
    let req = AssetRequest::Legacy(Legacy { asset: s("L1"), date: d(2026, 5, 31), areas });
    assert_eq!(asset_err(refuse(&mut k, req.clone())), AssetError::LegacyClosed);
    k.config.assets.legacy_open = true;
    k.config.assets.legacy_posted_until = Some((2026, 2));
    let doc = ok(&mut k, req);
    assert_eq!(lines(&doc), want(&[("140710", "2000000"), ("141400", "-800000"), ("141400", "-50000"), ("277200", "-1150000")]));
    assert_eq!(reg(&k, "L1", "01").nbv(), dec("1150000"));
    assert_eq!(run::expected_run(&k.config, &k.state, 2026), Some((2026, 3)));
    let june = ok(&mut k, AssetRequest::Run(ax::run(2026, 3)));
    assert_eq!(lines(&june), want(&[("641600", "25000"), ("141400", "-25000")]));
    // Opening values show in the history sheet as acquisitions of the take-over year.
    let v = values(&doc);
    assert!(v.iter().any(|x| x.column == Column::Opening && x.value_date == d(2026, 4, 1) && x.orig_date == Some(d(2022, 4, 1))));
}

fn receiver_config() -> Config {
    let mut c = ax::config();
    c.company = s("PM02");
    c.assets.assets.insert(s("R1"), ax::machine("Received dryer"));
    c
}

/// Inter-company transfer, gross method: the sender retires to the affiliated
/// company at net book value (no gain), the receiver takes over cost and accumulated
/// depreciation with the original capitalisation date. One call returns both documents.
/// Rows: AST-026, AST-065, AST-066.
#[test]
fn assets_intercompany_transfer_gross_and_net() {
    let mut k = kernel(&[("A1", ax::machine("Dryer"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 7));
    let mut r = Kernel::new(receiver_config());
    let t = IcTransfer {
        asset: s("A1"),
        receiver_asset: s("R1"),
        date: d(2026, 10, 31),
        value_date: None,
        share: Share::Full,
        variant: IcVariant::Gross,
        sender_type: Some(s("RET-AFF")),
        receiver_type: Some(s("ACQ-AFF")),
    };
    let (sp, rp) = post::intercompany(&k.config, &k.state, &r.config, &r.state, &t).unwrap();
    assert_eq!(lines(&sp.document), want(&[("277600", "1171500"), ("141400", "28500"), ("140710", "-1200000")]));
    assert_eq!(sp.document.lines.iter().find(|l| l.account == "277600").and_then(|l| l.partner.clone()).as_deref(), Some("PM02"));
    assert_eq!(lines(&rp.document), want(&[("140710", "1200000"), ("141400", "-28500"), ("277600", "-1171500")]));
    k.state.apply(sp).unwrap_or_else(|e| panic!("apply: {e:?}"));
    r.state.apply(rp).unwrap_or_else(|e| panic!("apply: {e:?}"));
    audit(&k);
    audit(&r);
    let rv = reg(&r, "R1", "01");
    assert_eq!((rv.cost, rv.ordinary), (dec("1200000"), dec("-28500")));
    // Net method: the receiver capitalises the net book value only.
    let mut k = kernel(&[("A1", ax::machine("Dryer"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 7));
    let r = Kernel::new(receiver_config());
    let t = IcTransfer { variant: IcVariant::Net, ..t };
    let (_, rp) = post::intercompany(&k.config, &k.state, &r.config, &r.state, &t).unwrap();
    assert_eq!(lines(&rp.document), want(&[("140710", "1171500"), ("277600", "-1171500")]));
    // AST-066: sale at market price 12,00,000: gain 28,500 in the sender, the receiver
    // capitalises the price.
    let t = IcTransfer { variant: IcVariant::WithRevenue(dec("1200000")), ..t };
    let (sp, rp) = post::intercompany(&k.config, &k.state, &r.config, &r.state, &t).unwrap();
    assert_eq!(lines(&sp.document), want(&[("277600", "1200000"), ("141400", "28500"), ("140710", "-1200000"), ("973600", "-28500")]));
    assert_eq!(lines(&rp.document), want(&[("140710", "1200000"), ("277600", "-1200000")]));
}

fn lease_asset(capitalise: bool) -> AssetMaster {
    let mut m = ax::asset_of("ROU", "Warehouse lease");
    m.terms.insert(s("01"), Terms { key: s("SL"), life_years: 3, ..Terms::default() });
    m.lease = Some(Lease {
        commencement: d(2026, 4, 1),
        payments: vec![(d(2027, 3, 31), dec("100000")), (d(2028, 3, 31), dec("100000")), (d(2029, 3, 31), dec("100000"))],
        rate_pct: dec("12"),
        capitalise,
        initial_costs: Decimal::ZERO,
    });
    m
}

/// Ind AS 116: right-of-use asset and lease liability at the present value of the payments
/// (12 % a year, monthly compounding): 2,37,394.03; each payment splits into interest and
/// principal (first: 30,107.51 interest, 69,892.49 principal). Short-term leases are expensed.
/// Rows: AST-100.
#[test]
fn assets_lease_right_of_use() {
    let mut k = kernel(&[("RU1", lease_asset(true)), ("RU2", lease_asset(false))]);
    let doc = ok(&mut k, AssetRequest::LeaseStart(LeaseStart { asset: s("RU1"), date: d(2026, 4, 1), offset_account: None }));
    assert_eq!(lines(&doc), want(&[("146300", "237394.03"), ("347000", "-237394.03")]));
    let pay = |asset: &str, due: Date| AssetRequest::LeasePayment(LeasePayment { asset: s(asset), date: due, due, offset_account: s("111400") });
    let doc = ok(&mut k, pay("RU1", d(2027, 3, 31)));
    assert_eq!(lines(&doc), want(&[("347000", "69892.49"), ("754400", "30107.51"), ("111400", "-100000")]));
    assert!(matches!(asset_err(refuse(&mut k, pay("RU1", d(2027, 3, 31)))), AssetError::LeasePayment { reason: "already paid", .. }));
    assert_eq!(k.state.balance("347000").local, dec("-167501.54"));
    let (_, rows) = report::lease(&k.config, &k.state, "RU1").unwrap();
    assert_eq!(rows.iter().map(|(_, paid)| *paid).collect::<Vec<_>>(), vec![true, false, false]);
    // The right-of-use asset is depreciated over the lease term (3 years).
    assert_eq!(report::values(&k.config, &k.state, "RU1", "01", 2026, 12).unwrap().ordinary, dec("79131.34"));
    // Short-term lease: not capitalised, payments are expensed.
    assert_eq!(
        asset_err(refuse(&mut k, AssetRequest::LeaseStart(LeaseStart { asset: s("RU2"), date: d(2026, 4, 1), offset_account: None }))),
        AssetError::LeaseNotCapitalised(s("RU2"))
    );
    let doc = ok(&mut k, pay("RU2", d(2027, 3, 31)));
    assert_eq!(lines(&doc), want(&[("755500", "100000"), ("111400", "-100000")]));
}

/// Issue 171: a sender company under the audit trail (hash chain on). The inter-company
/// transfer without a caller is refused; with the asset accountant as caller the sender's
/// document (net book value 11,71,500 to the affiliate) carries user, entry time and the trail
/// mark, and the sender's audit passes.
#[test]
fn issue_171_intercompany_transfer_under_controls() {
    use ledger_kernel::controls::{Activity, Controls, Grant, Role, RoleAssignment, User};
    let mut k = kernel(&[("A1", ax::machine("Dryer"))]);
    k.config.gl.hash_chain = true;
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 7));
    let role = Role { text: String::new(), grants: vec![Grant::new(Activity::Post)], groups: vec![] };
    let user = User { roles: vec![RoleAssignment::always("ASSETS")], ..Default::default() };
    k.config.controls = Some(Box::new(Controls {
        roles: [(s("ASSETS"), role)].into_iter().collect(),
        users: [(s("FA1"), user)].into_iter().collect(),
        audit_trail: true,
        ..Default::default()
    }));
    let r = Kernel::new(receiver_config());
    let t = IcTransfer {
        asset: s("A1"),
        receiver_asset: s("R1"),
        date: d(2026, 10, 31),
        value_date: None,
        share: Share::Full,
        variant: IcVariant::Gross,
        sender_type: Some(s("RET-AFF")),
        receiver_type: Some(s("ACQ-AFF")),
    };
    assert_eq!(post::intercompany(&k.config, &k.state, &r.config, &r.state, &t).map(|_| ()), Err(Rejection::HeaderFieldRequired { field: "user" }));
    let ctx = ledger_kernel::Context {
        user: Some(s("FA1")),
        today: Some(d(2026, 10, 31)),
        entered_at: Some(s("2026-10-31T10:00:00+05:30")),
        ..Default::default()
    };
    let (sp, rp) = post::intercompany_with(&k.config, &k.state, &r.config, &r.state, &t, &ctx, &ledger_kernel::Context::default()).unwrap();
    assert_eq!(lines(&sp.document), want(&[("277600", "1171500"), ("141400", "28500"), ("140710", "-1200000")]));
    assert!(sp.document.controls.as_ref().is_some_and(|c| c.trail));
    let x = sp.document.gl().cloned().unwrap_or_default();
    assert_eq!((x.entered_by.as_deref(), x.entered_at.as_deref()), (Some("FA1"), Some("2026-10-31T10:00:00+05:30")));
    k.state.apply(sp).unwrap_or_else(|e| panic!("apply: {e:?}"));
    audit(&k);
    let mut r = r;
    r.state.apply(rp).unwrap_or_else(|e| panic!("apply: {e:?}"));
    audit(&r);
}
