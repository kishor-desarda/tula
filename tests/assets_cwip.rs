//! Construction in progress and settlement (the asset spec WP6, AST-040..043): line items of the
//! CWIP asset are settled by distribution rules to assets and cost centres; the settlement can
//! be reversed and restores the open lines.

mod assets_support;
use assets_support::*;

fn site() -> (Kernel, Vec<Document>) {
    let mut k = kernel(&[
        ("CW1", ax::asset_of("CWIP", "New paper machine line")),
        ("A", ax::machine("Paper machine")),
        ("B", ax::asset_of("BLD", "Machine hall")),
    ]);
    let mut docs = Vec::new();
    for amount in ["600000", "300000", "100000"] {
        docs.push(ok(&mut k, acq("CW1", d(2026, 8, 10), amount)));
    }
    (k, docs)
}

fn rules_70_20_10() -> Vec<SettleRule> {
    let r = |receiver: Receiver, pct: &str| SettleRule { receiver, pct: Some(dec(pct)), equivalence: None, amount: None };
    vec![
        r(Receiver::Asset(s("A")), "70"),
        r(Receiver::Asset(s("B")), "20"),
        r(Receiver::CostCenter { account: s("646400"), cost_center: s("CC-200") }, "10"),
    ]
}

fn settle(lines: Vec<ItemRef>, rules: Vec<SettleRule>) -> AssetRequest {
    AssetRequest::Settlement(Settlement { cwip: s("CW1"), date: d(2026, 9, 30), value_date: None, lines, rules, text: String::new() })
}

/// WP6 worked example: lines 6,00,000, 3,00,000 and 1,00,000 settled 70 %
/// to asset A, 20 % to asset B, 10 % to expense CC-200: A 7,00,000, B 2,00,000, expense
/// 1,00,000, CWIP 0. CWIP is not depreciated.
/// Rows: AST-040, AST-042, AST-044, AST-062.
#[test]
fn assets_cwip_settlement() {
    let (mut k, _) = site();
    let runs = runs_until(&mut k, (2026, 1), (2026, 6));
    assert!(runs.iter().all(|r| r.lines.is_empty()));
    let doc = ok(&mut k, settle(vec![], rules_70_20_10()));
    assert_eq!(
        lines(&doc),
        want(&[("148400", "-1000000"), ("140710", "700000"), ("121200", "200000"), ("646400", "60000"), ("646400", "30000"), ("646400", "10000")])
    );
    assert!(doc.lines.iter().filter(|l| l.account == "646400").all(|l| l.cost_center.as_deref() == Some("CC-200")));
    assert_eq!(reg(&k, "CW1", "01").cost, Decimal::ZERO);
    assert_eq!(reg(&k, "A", "01").cost, dec("700000"));
    assert_eq!(reg(&k, "B", "01").cost, dec("200000"));
    // Capitalised from CWIP in the acquisition column of the receiver.
    assert!(values(&doc).iter().any(|v| v.asset == "A" && v.ttype == "SETI" && v.column == Column::Acquisition));
    // Fully settled with no value left, the CWIP asset is deactivated (AST-006); a second
    // settlement is refused.
    assert_eq!(asset_err(refuse(&mut k, settle(vec![], rules_70_20_10()))), AssetError::Deactivated(s("CW1")));
}

/// Reversal of the settlement restores 10,00,000 on CWIP and the open lines; a
/// settled line cannot be reversed before its settlement.
/// Rows: AST-041, AST-043, AST-115.
#[test]
fn assets_cwip_settlement_reversal() {
    let (mut k, docs) = site();
    let doc = ok(&mut k, settle(vec![], rules_70_20_10()));
    let e = reverse(&mut k, &docs[0].number, d(2026, 10, 1)).unwrap_err();
    assert!(matches!(asset_err(e), AssetError::ReversalBlocked(_)));
    reverse(&mut k, &doc.number, d(2026, 10, 1)).unwrap();
    assert_eq!(reg(&k, "CW1", "01").cost, dec("1000000"));
    assert_eq!(reg(&k, "A", "01").cost, Decimal::ZERO);
    // The lines are open again: the first one alone can now be settled 100 % to A.
    let one = vec![ItemRef { document: docs[0].number.clone(), line: 1 }];
    let r = vec![SettleRule { receiver: Receiver::Asset(s("A")), pct: Some(dec("100")), equivalence: None, amount: None }];
    let doc = ok(&mut k, settle(one, r));
    assert_eq!(lines(&doc), want(&[("148400", "-600000"), ("140710", "600000")]));
    assert_eq!(reg(&k, "CW1", "01").cost, dec("400000"));
}

/// Distribution by equivalence numbers (3 : 1) and refusal of an incomplete
/// percentage rule.
/// Rows: AST-041.
#[test]
fn assets_cwip_equivalence_and_incomplete_rule() {
    let (mut k, _) = site();
    let incomplete = vec![SettleRule { receiver: Receiver::Asset(s("A")), pct: Some(dec("70")), equivalence: None, amount: None }];
    assert!(matches!(asset_err(refuse(&mut k, settle(vec![], incomplete))), AssetError::NotFullyDistributed { .. }));
    let eq = vec![
        SettleRule { receiver: Receiver::Asset(s("A")), pct: None, equivalence: Some(dec("3")), amount: None },
        SettleRule { receiver: Receiver::Asset(s("B")), pct: None, equivalence: Some(dec("1")), amount: None },
    ];
    let doc = ok(&mut k, settle(vec![], eq));
    assert_eq!(lines(&doc), want(&[("148400", "-1000000"), ("140710", "750000"), ("121200", "250000")]));
}
