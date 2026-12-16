//! Partial and special asset transactions (the asset spec WP4): partial retirement, retirement-year
//! depreciation, revenue split, write-up, revaluation, grants, down payments, costs and
//! revenue after retirement, purchase-order acquisitions.

mod assets_support;
use assets_support::*;

/// 12,00,000 acquired 1 Apr 2024, straight line 10 years without residual value, depreciation
/// posted for FY 2024-25 and 2025-26 (2,40,000).
fn old_machine(quantity: Option<&str>) -> Kernel {
    let mut m = ax::machine("M1");
    m.terms.insert(s("01"), Terms { key: s("SL"), life_years: 10, ..Terms::default() });
    let mut k = kernel(&[("A1", m)]);
    let mut a = ax::acquisition("A1", d(2024, 4, 1), "1200000");
    a.quantity = quantity.map(dec);
    ok(&mut k, AssetRequest::Acquisition(a));
    runs_until(&mut k, (2024, 1), (2025, 12));
    assert_eq!(k.state.balance("141400").local, dec("-240000"));
    k
}

fn partial(share: Share) -> Retirement {
    Retirement { items: vec![RetireItem { asset: s("A1"), share }], ..ax::sale("A1", d(2026, 9, 30), "240000") }
}

/// WP4 worked example: 25 % sold 30 Sep 2026 for 2,40,000: depreciation
/// April-September on the retired part 15,000 posted with the retirement; retired cost
/// 3,00,000, accumulated 60,000 + 15,000 = 75,000, NBV 2,25,000, gain 15,000. The remaining
/// 9,00,000 depreciates 90,000 a year.
/// Rows: AST-048, AST-050, AST-052, AST-086.
#[test]
fn assets_partial_retirement_percent() {
    let mut k = old_machine(None);
    let doc = ok(&mut k, AssetRequest::Retirement(partial(Share::Percent(dec("25")))));
    assert_eq!(
        lines(&doc),
        want(&[("180300", "240000"), ("641600", "15000"), ("141400", "-15000"), ("141400", "75000"), ("140710", "-300000"), ("973600", "-15000")])
    );
    let t = reg(&k, "A1", "01");
    assert_eq!((t.cost, t.ordinary), (dec("900000"), dec("-180000")));
    let f = report::forecast(&k.config, &k.state, "A1", "01", 2027, 1).unwrap();
    assert_eq!(f, vec![(2027, dec("90000"))]);
    // Prior-year acquisition: the retirement uses the prior-year type and column.
    assert!(values(&doc).iter().any(|v| v.kind == Kind::Cost && v.ttype == "RET" && v.column == Column::Retirement));
}

/// The same by amount (3,00,000 of cost) and by quantity (1 of 4 units).
/// Rows: AST-049, AST-051.
#[test]
fn assets_partial_retirement_amount_and_quantity() {
    let mut k = old_machine(None);
    let doc = ok(&mut k, AssetRequest::Retirement(partial(Share::Amount(dec("300000")))));
    assert_eq!(lines(&doc).iter().find(|(a, _)| a == "973600").map(|x| x.1), Some(dec("-15000")));
    let mut k = old_machine(Some("4"));
    let doc = ok(&mut k, AssetRequest::Retirement(partial(Share::Quantity(dec("1")))));
    assert_eq!(lines(&doc).iter().find(|(a, _)| a == "140710").map(|x| x.1), Some(dec("-300000")));
    assert_eq!(reg(&k, "A1", "01").quantity, dec("3"));
    let e = refuse(&mut k, AssetRequest::Retirement(partial(Share::Quantity(dec("5")))));
    assert_eq!(asset_err(e), AssetError::ShareTooLarge);
}

/// One sale of two assets: revenue split by acquisition value (60:40).
/// Rows: AST-030, AST-052, AST-054.
#[test]
fn assets_mass_retirement_revenue_split() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", ax::machine("M2"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "600000"));
    ok(&mut k, acq("A2", d(2026, 8, 15), "400000"));
    let r = Retirement {
        items: vec![RetireItem { asset: s("A1"), share: Share::Full }, RetireItem { asset: s("A2"), share: Share::Full }],
        ..ax::sale("A1", d(2026, 8, 20), "1100000")
    };
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    // Retired before any depreciation (point 1 August): gains 60,000 and 40,000.
    assert_eq!(lines(&doc), want(&[("180300", "1100000"), ("140710", "-600000"), ("140710", "-400000"), ("973600", "-60000"), ("973600", "-40000")]));
    // Current-year acquisitions retire with the current-year type (acquisition column).
    assert!(values(&doc).iter().filter(|v| v.kind == Kind::Cost).all(|v| v.ttype == "RET-CY"));
}

/// Impairment posted by the run, write-up (reversal of impairment) posted
/// at once, capped at the impairment not yet reversed (Ind AS 36 ¶117).
/// Rows: AST-068, AST-069.
#[test]
fn assets_impairment_write_up_cap() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    runs_until(&mut k, (2026, 1), (2026, 5));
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
    ok(&mut k, AssetRequest::Change(ch(ChangeKind::Unplanned, "100000", d(2026, 8, 31))));
    runs_until(&mut k, (2026, 6), (2026, 6));
    assert_eq!(k.state.balance("142110").local, dec("-100000"));
    let e = refuse(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "200410", d(2026, 10, 15))));
    assert_eq!(asset_err(e), AssetError::WriteUpCap { asset: s("A1"), area: s("01"), max: dec("100000") });
    let doc = ok(&mut k, AssetRequest::Change(ch(ChangeKind::WriteUp, "60000", d(2026, 10, 15))));
    assert_eq!(lines(&doc), want(&[("142110", "60000"), ("975400", "-60000")]));
    assert_eq!(reg(&k, "A1", "01").unplanned, dec("-40000"));
}

/// Revaluation model (Ind AS 16 ¶39-41): increase to the reserve; a decrease
/// first uses the reserve, the rest is a loss; a later increase first reverses that loss. On
/// sale the reserve goes to retained earnings.
/// Rows: AST-070.
#[test]
fn assets_revaluation_model() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let ch = |amount: &str, date: Date| ValueChange {
        asset: s("A1"),
        date,
        value_date: None,
        ttype: None,
        kind: ChangeKind::Revaluation,
        amount: dec(amount),
        areas: vec![s("01")],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    let up = ok(&mut k, AssetRequest::Change(ch("200000", d(2026, 8, 20))));
    assert_eq!(lines(&up), want(&[("142800", "200000"), ("457200", "-200000")]));
    let down = ok(&mut k, AssetRequest::Change(ch("-250000", d(2026, 8, 21))));
    assert_eq!(lines(&down), want(&[("142800", "-250000"), ("457200", "200000"), ("841800", "50000")]));
    let up2 = ok(&mut k, AssetRequest::Change(ch("80000", d(2026, 8, 22))));
    assert_eq!(lines(&up2), want(&[("142800", "80000"), ("841800", "-50000"), ("457200", "-30000")]));
    let sale = ok(&mut k, AssetRequest::Retirement(ax::sale("A1", d(2026, 8, 25), "1250000")));
    let l = lines(&sale);
    assert!(l.contains(&(s("457200"), dec("30000"))));
    assert!(l.contains(&(s("473310"), dec("-30000"))));
    assert!(l.contains(&(s("142800"), dec("-30000"))));
}

/// Government grant deducted from cost (base 11,00,000: 8,708.33 a month) or
/// as deferred income released with the depreciation (1,00,000 x 9,500 / 12,00,000 = 791.67).
/// Rows: AST-029.
#[test]
fn assets_government_grants() {
    let g = |asset: &str| Grant {
        asset: s(asset),
        date: d(2026, 8, 20),
        value_date: None,
        amount: dec("100000"),
        offset_account: s("111400"),
        repayment: false,
        text: String::new(),
    };
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let doc = ok(&mut k, AssetRequest::Grant(g("A1")));
    assert_eq!(lines(&doc), want(&[("111400", "100000"), ("143500", "-100000")]));
    let runs = runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!(lines(&runs[4]), want(&[("641600", "8708.33"), ("141400", "-8708.33")]));

    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    k.config.assets.areas.get_mut("01").unwrap().grant_method = GrantMethod::DeferredIncome;
    ok(&mut k, acq("A1", d(2026, 8, 15), "1200000"));
    let doc = ok(&mut k, AssetRequest::Grant(g("A1")));
    assert_eq!(lines(&doc), want(&[("111400", "100000"), ("403200", "-100000")]));
    let runs = runs_until(&mut k, (2026, 1), (2026, 5));
    assert_eq!(lines(&runs[4]), want(&[("641600", "9500"), ("141400", "-9500"), ("403200", "791.67"), ("957200", "-791.67")]));
    // Repayment of 30,000 first reduces the deferred income left.
    let mut rp = g("A1");
    rp.repayment = true;
    rp.amount = dec("30000");
    let doc = ok(&mut k, AssetRequest::Grant(rp));
    assert_eq!(lines(&doc), want(&[("403200", "30000"), ("111400", "-30000")]));
}

/// Down payment on an asset (capital advance) through the special-ledger framework:
/// indicator M posts the vendor's advance to the special reconciliation account 147700 as an
/// open item carrying the asset; the final invoice (acquisition 10,00,000) is cleared with
/// 1,50,000 of the advance first (5,000 of input tax on the advance reversed in proportion),
/// then the remaining 50,000 picked automatically; the register's down payment goes to zero
/// and the down payment never depreciates.
/// Rows: AST-028.
#[test]
fn assets_down_payment() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    let dp = |amount: &str, clear: bool| DownPayment {
        asset: s("A1"),
        date: d(2026, 7, 10),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        amount: dec(amount),
        bank_account: s("111400"),
        clear,
        text: String::new(),
        indicator: None,
        request: None,
        tax: Vec::new(),
        invoice: None,
        advances: Vec::new(),
    };
    let mut pay = dp("200000", false);
    pay.tax = vec![ledger_kernel::special::DownPaymentTax {
        code: s("G18"),
        amount: Some(dec("20000")),
        tax_account: s("231520"),
        clearing_account: s("238000"),
    }];
    let doc = ok(&mut k, AssetRequest::DownPayment(pay));
    assert_eq!(lines(&doc), want(&[("111400", "-200000"), ("147700", "200000"), ("231520", "20000"), ("238000", "-20000")]));
    let adv = doc.lines.iter().find(|l| l.account == "147700").unwrap();
    assert_eq!((adv.partner.as_deref(), adv.special.as_deref(), adv.asset.as_deref()), (Some("V-1"), Some("M"), Some("A1")));
    let advance = ItemRef { document: doc.number.clone(), line: adv.no };
    assert!(k.state.open.contains(&advance));
    assert_eq!(reg(&k, "A1", "01").down_payment, dec("200000"));

    let inv = ok(&mut k, acq("A1", d(2026, 8, 15), "1000000"));
    let vl = inv.lines.iter().find(|l| l.account == "220900").unwrap();
    let invoice = ItemRef { document: inv.number.clone(), line: vl.no };
    // More than the advance, or no invoice: refused.
    let mut too_much = dp("250000", true);
    too_much.invoice = Some(invoice.clone());
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::DownPayment(too_much))), AssetError::DownPaymentExceeded { .. }));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::DownPayment(dp("200000", true)))), AssetError::Other(_)));
    // 1,50,000 of the named advance: Dr vendor 1,50,000, Cr capital advance; 15,000 of the
    // tax on the advance reversed (Cr input tax, Dr tax clearing).
    let mut part = dp("150000", true);
    part.invoice = Some(invoice.clone());
    part.advances = vec![advance.clone()];
    let doc = ok(&mut k, AssetRequest::DownPayment(part));
    assert_eq!(lines(&doc), want(&[("147700", "-200000"), ("147700", "50000"), ("220900", "150000"), ("231520", "-15000"), ("238000", "15000")]));
    assert!(!k.state.open.contains(&advance));
    assert_eq!(reg(&k, "A1", "01").down_payment, dec("50000"));
    // The rest: the open advance of this asset is found automatically.
    let mut rest = dp("50000", true);
    rest.invoice = Some(invoice);
    let doc = ok(&mut k, AssetRequest::DownPayment(rest));
    assert_eq!(lines(&doc), want(&[("147700", "-50000"), ("220900", "50000"), ("231520", "-5000"), ("238000", "5000")]));
    assert_eq!(reg(&k, "A1", "01").down_payment, Decimal::ZERO);
    assert_eq!(k.state.balance("147700").local, Decimal::ZERO);
    // A down payment does not depreciate.
    assert_eq!(report::values(&k.config, &k.state, "A1", "01", 2026, 5).unwrap().ordinary, dec("7916.67"));
}

/// Costs and revenue after retirement go to the asset's loss and gain.
/// Rows: AST-032.
#[test]
fn assets_after_retirement() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    ok(&mut k, acq("A1", d(2026, 8, 15), "100000"));
    ok(&mut k, AssetRequest::Retirement(ax::sale("A1", d(2026, 8, 20), "100000")));
    let a = |revenue: bool| AfterRetirement {
        asset: s("A1"),
        date: d(2026, 9, 5),
        revenue,
        amount: dec("5000"),
        offset_account: s("111400"),
        partner: None,
        text: String::new(),
    };
    let doc = ok(&mut k, AssetRequest::AfterRetirement(a(false)));
    assert_eq!(lines(&doc), want(&[("841200", "5000"), ("111400", "-5000")]));
    let doc = ok(&mut k, AssetRequest::AfterRetirement(a(true)));
    assert_eq!(lines(&doc), want(&[("973600", "-5000"), ("111400", "5000")]));
    assert_eq!(report::gains_losses(&k.config, &k.state, "01", 2026).get("A1"), None);
}

/// Purchase order with asset assignment: valuated goods receipt posts the asset
/// against asset GR/IR; the invoice clears GR/IR and posts the price difference to the asset.
/// Without a valuated receipt the invoice posts the asset.
/// Rows: AST-023, AST-024.
#[test]
fn assets_purchase_order_acquisition() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", ax::machine("M2"))]);
    let gr = AssetGoodsReceipt {
        po: s("4500000001"),
        asset: s("A1"),
        date: d(2026, 8, 15),
        quantity: dec("1"),
        amount: dec("500000"),
        currency: s("INR"),
    };
    let doc = ok(&mut k, AssetRequest::GoodsReceipt(gr));
    assert_eq!(lines(&doc), want(&[("140710", "500000"), ("270400", "-500000")]));
    let inv = AssetInvoice {
        po: s("4500000001"),
        asset: s("A1"),
        date: d(2026, 8, 20),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        quantity: dec("1"),
        amount: dec("510000"),
        currency: s("INR"),
        valuated_receipt: true,
        tax: vec![],
        reference: Some(s("INV-77")),
    };
    let doc = ok(&mut k, AssetRequest::Invoice(inv.clone()));
    assert_eq!(lines(&doc), want(&[("270400", "500000"), ("140710", "10000"), ("220900", "-510000")]));
    assert_eq!(reg(&k, "A1", "01").cost, dec("510000"));
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Invoice(inv))), AssetError::ReceiptExceeded { .. }));
    let inv2 = AssetInvoice {
        po: s("4500000002"),
        asset: s("A2"),
        valuated_receipt: false,
        ..AssetInvoice {
            po: s("x"),
            asset: s("x"),
            date: d(2026, 8, 20),
            vendor_account: s("220900"),
            vendor: s("V-1"),
            quantity: dec("1"),
            amount: dec("300000"),
            currency: s("INR"),
            valuated_receipt: false,
            tax: vec![],
            reference: None,
        }
    };
    let doc = ok(&mut k, AssetRequest::Invoice(inv2));
    assert_eq!(lines(&doc), want(&[("140710", "300000"), ("220900", "-300000")]));
}

/// Acquisition in foreign currency: the asset is valued at the posting-date rate
/// (USD 10,000 x 83 = 8,30,000).
/// Rows: AST-013, AST-034.
#[test]
fn assets_foreign_currency_acquisition() {
    let mut k = kernel(&[("A1", ax::machine("M1"))]);
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "10000");
    a.currency = s("USD");
    let doc = ok(&mut k, AssetRequest::Acquisition(a));
    assert_eq!(lines(&doc), want(&[("140710", "830000"), ("220900", "-830000")]));
    assert_eq!(reg(&k, "A1", "30").cost, dec("10000"));
}
