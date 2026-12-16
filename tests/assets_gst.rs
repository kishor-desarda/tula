//! GST on the sale of used capital goods (the asset spec AST-058, India): the higher of the tax on
//! the transaction value and the input tax credit taken reduced by five percentage points
//! per quarter or part since the invoice (CGST Act s.18(6), CGST Rules 40(2) and 44(6)).

mod assets_support;
use assets_support::*;

/// Machine bought 10 Apr 2026 for 10,00,000 with 1,80,000 input tax (18 %).
fn bought(k: &mut Kernel, asset: &str) {
    let mut a = ax::acquisition(asset, d(2026, 4, 10), "1000000");
    a.tax = vec![TaxLine { account: s("231520"), amount: dec("180000"), deductible: true }];
    let doc = ok(k, AssetRequest::Acquisition(a));
    // The input-tax line carries the asset, so the credit taken can be traced.
    assert!(doc.lines.iter().any(|l| l.account == "231520" && l.asset.as_deref() == Some(asset)));
}

fn sale_with_gst(asset: &str, share: Share, amount: &str) -> AssetRequest {
    let mut r = ax::sale(asset, d(2027, 3, 20), amount);
    r.items = vec![RetireItem { asset: s(asset), share }];
    r.used_goods_gst = Some(gst::UsedGoodsGst { account: s("237500"), rate: dec("18") });
    AssetRequest::Retirement(r)
}

fn amount_on(doc: &Document, account: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum()
}

/// Quarters or part thereof: 10 Apr 2026 to 20 Mar 2027 is 4 (credit reduced by 20 %);
/// 15 Aug 2026 to 30 Sep 2027 is 5; the same day is 0.
/// Rows: AST-058.
/// The rule is configuration (here the sample company's, the India pack's values).
#[test]
fn assets_used_goods_quarters() {
    let q = gst::UsedGoodsRule { reduction_pct: dec("5"), period_months: 3, part_counts: true };
    assert_eq!(ax::config().assets.used_goods_rule, Some(q.clone()));
    assert_eq!(gst::periods(d(2026, 4, 10), d(2027, 3, 20), &q), 4);
    assert_eq!(gst::periods(d(2026, 8, 15), d(2027, 9, 30), &q), 5);
    assert_eq!(gst::periods(d(2026, 8, 15), d(2026, 8, 15), &q), 0);
    assert_eq!(gst::periods(d(2026, 8, 15), d(2026, 11, 15), &q), 1);
}

/// Sold 20 Mar 2027: credit 1,80,000 reduced by 4 x 5 % = 1,44,000.
/// For 5,00,000 the tax on value is 90,000, so 1,44,000 is payable (customer 6,44,000);
/// for 9,00,000 the tax on value 1,62,000 is higher and payable;
/// 25 % of a machine sold for 1,00,000: 18,000 on value against 36,000 of reduced credit.
/// Rows: AST-058.
#[test]
fn assets_used_capital_goods_gst() {
    let mut k = kernel(&[("A1", ax::machine("M1")), ("A2", ax::machine("M2")), ("A3", ax::machine("M3"))]);
    for a in ["A1", "A2", "A3"] {
        bought(&mut k, a);
    }
    let c = gst::used_goods_tax(&k.config, &k.state, &[(s("A1"), dec("1000000"))], d(2027, 3, 20), dec("500000"), dec("18")).unwrap();
    assert_eq!((c.on_value, c.credit_taken, c.credit_reduced, c.payable), (dec("90000"), dec("180000"), dec("144000"), dec("144000")));

    let doc = ok(&mut k, sale_with_gst("A1", Share::Full, "500000"));
    assert_eq!(amount_on(&doc, "237500"), dec("-144000"));
    assert_eq!(amount_on(&doc, "180300"), dec("644000"));

    let doc = ok(&mut k, sale_with_gst("A2", Share::Full, "900000"));
    assert_eq!(amount_on(&doc, "237500"), dec("-162000"));
    assert_eq!(amount_on(&doc, "180300"), dec("1062000"));

    let doc = ok(&mut k, sale_with_gst("A3", Share::Percent(dec("25")), "100000"));
    assert_eq!(amount_on(&doc, "237500"), dec("-36000"));
    assert_eq!(amount_on(&doc, "180300"), dec("136000"));

    // Only a sale to a customer can carry it.
    let mut r = ax::sale("A3", d(2027, 3, 20), "0");
    r.proceeds = Proceeds::Clearing(dec("100000"));
    r.used_goods_gst = Some(gst::UsedGoodsGst { account: s("237500"), rate: dec("18") });
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Retirement(r))), AssetError::Other(_)));
}
