//! Asset register core (the asset spec WP1): classes, transaction types, acquisitions, sale and
//! scrapping, transfers, reversal, audit. Sample company: April-March year, period 5 =
//! August; book area 01 posts in real time, 15 is the statistical income-tax area, 30 the
//! group area in USD (83 INR per USD before December 2026).

mod assets_support;
use assets_support::*;

fn one_machine() -> Kernel {
    kernel(&[("A1", ax::machine("Paper machine dryer"))])
}

/// Acquisition from a vendor posts the asset and the vendor; every
/// area managed for the asset gets the value (area 30 translated: 12,00,000 / 83 = 14,457.83).
/// Rows: AST-007, AST-008, AST-017, AST-020.
#[test]
fn assets_acquisition_from_vendor() {
    let mut k = one_machine();
    let doc = ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    assert_eq!(doc.doc_type, "AT");
    assert_eq!(lines(&doc), want(&[("140710", "1200000"), ("220900", "-1200000")]));
    let v = doc.lines.iter().find(|l| l.account == "220900").unwrap();
    assert_eq!(v.partner.as_deref(), Some("V-1"));
    assert_eq!(v.role, LineRole::Vendor);
    assert_eq!(doc.lines.iter().find(|l| l.account == "140710").unwrap().asset.as_deref(), Some("A1"));
    assert_eq!(reg(&k, "A1", "01").cost, dec("1200000"));
    assert_eq!(reg(&k, "A1", "15").cost, dec("1200000"));
    assert_eq!(reg(&k, "A1", "30").cost, dec("14457.83"));
    // Register values carry the transaction type and history-sheet column.
    let vals = values(&doc);
    assert!(vals.iter().all(|v| v.ttype == "ACQ" && v.column == Column::Acquisition && v.kind == Kind::Cost));
    assert_eq!(vals.iter().filter(|v| !v.ledger.is_zero()).count(), 1, "only the book area posts");
}

/// Acquisition against the clearing account (invoice posted separately) and in-house
/// production (own work capitalised); borrowing costs capitalised.
/// Rows: AST-021, AST-022, AST-025, AST-038.
#[test]
fn assets_acquisition_clearing_inhouse_borrowing() {
    let mut k = one_machine();
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "500000");
    a.offset = Offset::Clearing;
    let doc = ok(&mut k, AssetRequest::Acquisition(a.clone()));
    assert_eq!(lines(&doc), want(&[("140710", "500000"), ("276800", "-500000")]));
    a.offset = Offset::InHouse;
    a.amount = dec("200000");
    let doc = ok(&mut k, AssetRequest::Acquisition(a.clone()));
    assert_eq!(lines(&doc), want(&[("140710", "200000"), ("977800", "-200000")]));
    a.offset = Offset::BorrowingCost;
    a.amount = dec("30000");
    let doc = ok(&mut k, AssetRequest::Acquisition(a));
    assert_eq!(lines(&doc), want(&[("140710", "30000"), ("753300", "-30000")]));
    assert_eq!(reg(&k, "A1", "01").cost, dec("730000"));
}

/// Non-deductible input tax is capitalised; deductible tax goes to the tax account.
/// Rows: AST-033.
#[test]
fn assets_acquisition_with_tax() {
    let mut k = one_machine();
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "100000");
    a.tax = vec![TaxLine { account: s("231520"), amount: dec("18000"), deductible: false }];
    let doc = ok(&mut k, AssetRequest::Acquisition(a.clone()));
    assert_eq!(lines(&doc), want(&[("140710", "118000"), ("220900", "-118000")]));
    a.tax = vec![TaxLine { account: s("231520"), amount: dec("18000"), deductible: true }];
    let doc = ok(&mut k, AssetRequest::Acquisition(a));
    assert_eq!(lines(&doc), want(&[("140710", "100000"), ("231520", "18000"), ("220900", "-118000")]));
}

/// WP1 worked example, depreciation runs August 2026 to January 2029 post 30 x
/// 9,500 = 2,85,000; the sale on 31 Jan 2029 for 10,00,000 removes cost and accumulated
/// depreciation and posts the gain 85,000. Reversal of the sale restores the register.
/// Rows: AST-006, AST-045, AST-053, AST-059, AST-115.
#[test]
fn assets_sale_with_gain_and_reversal() {
    let mut k = one_machine();
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let runs = runs_until(&mut k, (2026, 1), (2028, 10));
    // April-July post nothing; August posts one month to cost centre CC-100.
    assert!(runs[0].lines.is_empty());
    assert_eq!(lines(&runs[4]), want(&[("641600", "9500"), ("141400", "-9500")]));
    assert_eq!(cc_of(&runs[4], "641600").as_deref(), Some("CC-100"));
    assert_eq!(k.state.balance("141400").local, dec("-285000"));
    let sale = ok(&mut k, AssetRequest::Retirement(ax::sale("A1", d(2029, 1, 31), "1000000")));
    assert_eq!(lines(&sale), want(&[("180300", "1000000"), ("141400", "285000"), ("140710", "-1200000"), ("973600", "-85000")]));
    let gl: Decimal = values(&sale).iter().filter(|v| v.kind == Kind::GainLoss && v.area == "01").map(|v| v.amount).sum();
    assert_eq!(gl, dec("85000"));
    let t = reg(&k, "A1", "01");
    assert_eq!((t.cost, t.ordinary), (Decimal::ZERO, Decimal::ZERO));
    // AST-006: a fully retired asset is deactivated; no further postings.
    assert!(post::deactivated(&k.config, &k.state, "A1"));
    let e = refuse(&mut k, AssetRequest::Retirement(ax::sale("A1", d(2029, 2, 1), "1")));
    assert_eq!(asset_err(e), AssetError::Deactivated(s("A1")));
    // AST-059, 115: the reversal restores cost and accumulated depreciation.
    reverse(&mut k, &sale.number, d(2029, 2, 1)).unwrap();
    let t = reg(&k, "A1", "01");
    assert_eq!((t.cost, t.ordinary), (dec("1200000"), dec("-285000")));
    assert_eq!(k.state.balance("140710").local, dec("1200000"));
}

/// Scrapping (no revenue) posts the net book value as loss, with the
/// depreciation of the retirement year up to the retirement posted with it.
/// Rows: AST-047, AST-048.
#[test]
fn assets_scrapping_posts_loss() {
    let mut k = one_machine();
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let mut r = ax::sale("A1", d(2026, 10, 31), "0");
    r.proceeds = Proceeds::Scrap;
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    // Aug-Oct depreciation 3 x 9,500 = 28,500 posted with the retirement, NBV 11,71,500 lost.
    assert_eq!(lines(&doc), want(&[("641600", "28500"), ("141400", "-28500"), ("141400", "28500"), ("140710", "-1200000"), ("841200", "1171500")]));
    assert_eq!(cc_of(&doc, "641600").as_deref(), Some("CC-100"));
}

/// Sale against the retirement clearing account and with output tax to a
/// customer; net-book-value method posts revenue and book value separately.
/// Rows: AST-045, AST-046.
#[test]
fn assets_sale_clearing_and_nbv_method() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", ax::machine("M2"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    ok(&mut k, acq("A2", d(2026, 8, 15), "100000"));
    let mut r = ax::sale("A1", d(2026, 8, 31), "0");
    r.proceeds = Proceeds::Clearing(dec("120000"));
    // August depreciation of 1,00,000: 95,000 / 120 = 791.67.
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert_eq!(
        lines(&doc),
        want(&[
            ("277010", "120000"),
            ("641600", "791.67"),
            ("141400", "-791.67"),
            ("141400", "791.67"),
            ("140710", "-100000"),
            ("973600", "-20791.67")
        ])
    );
    k.config.assets.areas.get_mut("01").unwrap().nbv_at_retirement = true;
    let mut r = ax::sale("A2", d(2026, 8, 31), "0");
    r.proceeds = Proceeds::Customer {
        account: s("180300"),
        partner: s("C-1"),
        amount: dec("90000"),
        tax: vec![TaxLine { account: s("237500"), amount: dec("16200"), deductible: true }],
    };
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert_eq!(
        lines(&doc),
        want(&[
            ("180300", "106200"),
            ("237500", "-16200"),
            ("641600", "791.67"),
            ("141400", "-791.67"),
            ("141400", "791.67"),
            ("140710", "-100000"),
            ("974200", "-90000"),
            ("841500", "99208.33"),
        ])
    );
}

/// Transfer within the company to an asset of another class keeps cost and
/// accumulated depreciation (gross method) and the original capitalisation date.
/// Rows: AST-001, AST-014, AST-018, AST-061, AST-062, AST-064.
#[test]
fn assets_transfer_between_classes() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("B1", ax::asset_of("BLD", "Shed"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 7));
    let t = Transfer {
        from: s("A1"),
        to: s("B1"),
        share: Share::Full,
        date: d(2026, 10, 31),
        value_date: None,
        ttype: None,
        area: None,
        reason: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Transfer(t));
    assert_eq!(lines(&doc), want(&[("140710", "-1200000"), ("141400", "28500"), ("121200", "1200000"), ("122400", "-28500")]));
    let b = reg(&k, "B1", "01");
    assert_eq!((b.cost, b.ordinary), (dec("1200000"), dec("-28500")));
    // Current-year acquisition: transferred with the current-year types (acquisition column).
    assert!(values(&doc).iter().any(|v| v.asset == "B1" && v.ttype == "TRI-CY" && v.column == Column::Acquisition));
    let orig = values(&doc).iter().find(|v| v.asset == "B1" && v.kind == Kind::Cost).and_then(|v| v.orig_date);
    assert_eq!(orig, Some(d(2026, 8, 15)));
}

/// Transfer between assets on the same accounts posts no ledger lines, only the
/// register moves.
/// Rows: AST-062.
#[test]
fn assets_transfer_same_accounts_register_only() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", ax::machine("M2"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1000000"));
    let t = Transfer {
        from: s("A1"),
        to: s("A2"),
        share: Share::Percent(dec("40")),
        date: d(2026, 8, 20),
        value_date: None,
        ttype: None,
        area: None,
        reason: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::Transfer(t));
    assert!(doc.lines.is_empty());
    assert_eq!(reg(&k, "A1", "01").cost, dec("600000"));
    assert_eq!(reg(&k, "A2", "01").cost, dec("400000"));
}

/// Blocked and deleted assets, locked classes and types, reason
/// codes.
/// Rows: AST-001, AST-006, AST-019.
#[test]
fn assets_master_and_type_controls() {
    let blocked = AssetMaster { blocked: true, ..ax::machine("Blocked") };
    let deleted = AssetMaster { marked_for_deletion: true, ..ax::machine("Deleted") };
    let mut k = kernel(&[("A1", ax::machine("M1")), ("X1", blocked), ("X2", deleted)]);
    assert_eq!(asset_err(refuse(&mut k, acq("X1", d(2026, 8, 15), "100"))), AssetError::Blocked(s("X1")));
    assert_eq!(asset_err(refuse(&mut k, acq("X2", d(2026, 8, 15), "100"))), AssetError::MarkedForDeletion(s("X2")));
    assert_eq!(asset_err(refuse(&mut k, acq("NOPE", d(2026, 8, 15), "100"))), AssetError::UnknownAsset(s("NOPE")));
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "100");
    a.ttype = Some(s("OLD"));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a.clone()))), AssetError::TypeNotAllowed { reason: "locked", .. }));
    a.ttype = Some(s("RET"));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a.clone()))), AssetError::TypeNotAllowed { .. }));
    k.config.assets.classes.get_mut("PM").unwrap().locked = true;
    a.ttype = None;
    assert_eq!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a))), AssetError::ClassLocked(s("PM")));
    k.config.assets.classes.get_mut("PM").unwrap().locked = false;
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    let mut r = ax::sale("A1", d(2026, 9, 30), "0");
    r.proceeds = Proceeds::Scrap;
    r.ttype = Some(s("RET-R"));
    assert_eq!(asset_err(refuse(&mut k, AssetRequest::Retirement(r.clone()))), AssetError::ReasonRequired);
    r.reason = Some(s("XX"));
    assert_eq!(asset_err(refuse(&mut k, AssetRequest::Retirement(r.clone()))), AssetError::UnknownReason(s("XX")));
    r.reason = Some(s("SCR1"));
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert!(values(&doc).iter().any(|v| v.reason.is_none() && v.ttype == "RET-CY"));
}

/// A type limited to the book area; current-year-only and prior-year types.
/// Rows: AST-018, AST-027, AST-030, AST-036, AST-037.
#[test]
fn assets_type_area_and_year_rules() {
    let mut k = one_machine();
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "100000");
    a.ttype = Some(s("ACQ-01"));
    let doc = ok(&mut k, AssetRequest::Acquisition(a));
    assert!(values(&doc).iter().all(|v| v.area == "01"));
    assert_eq!(reg(&k, "A1", "15").cost, Decimal::ZERO);
    // Prior-year value date with the current-year-only type is refused.
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "1000");
    a.value_date = Some(d(2026, 3, 1));
    a.ttype = Some(s("ACQ-CY"));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a.clone()))), AssetError::TypeNotAllowed { .. }));
    // Without a type the prior-year default (post-capitalisation) is taken.
    a.ttype = None;
    let doc = ok(&mut k, AssetRequest::Acquisition(a));
    assert!(values(&doc).iter().all(|v| v.ttype == "ACQ-PY" && v.column == Column::PostCapitalisation));
}

/// Credit memo larger than the acquisition value is refused (sign of the
/// acquisition value); a smaller one reduces the cost.
/// Rows: AST-009, AST-031.
#[test]
fn assets_credit_memo_and_sign_check() {
    let mut k = one_machine();
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    let e = refuse(&mut k, acq("A1", d(2026, 8, 20), "-150000"));
    assert!(matches!(asset_err(e), AssetError::Sign { value: "acquisition value", .. }));
    let doc = ok(&mut k, acq("A1", d(2026, 8, 20), "-10000"));
    assert_eq!(lines(&doc), want(&[("140710", "-10000"), ("220900", "10000")]));
    assert!(values(&doc).iter().all(|v| v.ttype == "CRM"));
    assert_eq!(reg(&k, "A1", "01").cost, dec("90000"));
}

/// Low-value asset limit per unit; within the limit it is written off in the
/// first period.
/// Rows: AST-015, AST-035.
#[test]
fn assets_low_value_assets() {
    let mut k = kernel(&[("L1", ax::asset_of("LVA", "Drill")), ("L2", ax::asset_of("LVA", "Chairs"))]);
    let mut a = ax::acquisition("L1", d(2026, 8, 15), "6000");
    a.quantity = Some(dec("1"));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Acquisition(a.clone()))), AssetError::LowValueLimit { .. }));
    a.amount = dec("4000");
    ok(&mut k, AssetRequest::Acquisition(a));
    // Ten chairs at 3,000 each: per unit within the limit.
    let mut a = ax::acquisition("L2", d(2026, 8, 15), "30000");
    a.quantity = Some(dec("10"));
    ok(&mut k, AssetRequest::Acquisition(a));
    let runs = runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!(lines(&runs[4]), want(&[("641600", "34000"), ("145600", "-34000")]));
}

/// The audit reconciles every asset account with the register; a manual journal to
/// an asset account is refused (automatic only).
/// Rows: AST-004, AST-107.
#[test]
fn assets_audit_and_automatic_accounts() {
    let mut k = one_machine();
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    let j = ledger_kernel::sample::journal("JE", d(2026, 8, 16), "INR", &[("140710", None, "100"), ("111400", None, "-100")]);
    assert!(k.execute(&j).is_err());
    // A tampered register is found by the audit.
    let mut bad = k.state.clone();
    bad.asset_entries.get_mut("A1").unwrap()[0].value.ledger = dec("1");
    assert!(check::audit(&k.config, &bad).is_err());
}

/// Numbering by class range and sub-numbers.
/// Rows: AST-001, AST-002, AST-016.
#[test]
fn assets_asset_numbering() {
    let mut c = ax::config();
    let n1 = run::create_asset(&mut c, ax::machine("M1"), None).unwrap();
    let n2 = run::create_asset(&mut c, ax::machine("M2"), None).unwrap();
    let sub = run::create_asset(&mut c, ax::machine("M2 motor"), Some(&n2)).unwrap();
    assert_eq!((n1.as_str(), n2.as_str(), sub.as_str()), ("PM0001", "PM0002", "PM0002-1"));
    assert_eq!(c.assets.assets[&sub].main, "PM0002");
}
