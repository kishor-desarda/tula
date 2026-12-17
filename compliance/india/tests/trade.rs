//! India pack, foreign trade: exports under bond refused beyond the bond's free balance
//! (issue #230, TRD-039) and merchanting limits dated by the rules in force (issue #231,
//! TRD-069). Set-up shared with the kernel's trade tests.

#[path = "../../../tests/tax_common/mod.rs"]
mod tax_common;
#[path = "../../../tests/trade_common/mod.rs"]
mod trade_common;

use ledger_compliance_india::{configure_trade, merchanting_limits, India, ID};
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::trade::regime::*;
use ledger_kernel::trade::TradeRequest;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;
use trade_common::*;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

/// Trade sample with the overseas buyer C-9.
fn kernel_c9() -> Kernel {
    let mut k = trade_kernel();
    let base = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    k.config.partners.insert(s("C-9"), base);
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    k
}

/// Post through the India hook; on success apply and audit, on refusal the state is unchanged.
fn pk(k: &mut Kernel, r: &Request) -> Result<Document, Rejection> {
    let p = post_localized(&k.config, &k.state, r, &India)?;
    let doc = p.document.clone();
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    Ok(doc)
}

/// Export of USD `usd` (at 83) to C-9 without payment of tax under bond `bond`.
fn under(date: Date, usd: &str, bond: &str) -> Request {
    let neg = format!("-{usd}");
    let h = TaxHeader { lut: Some(s(bond)), ..Default::default() };
    tj("SI", date, "USD", &[("180300", Some("C-9"), usd, None), ("864500", None, &neg, code_of("S0"))], h)
}

/// (account, document, company, group) of the lines on `acc`.
fn amounts(doc: &Document, acc: &str) -> Vec<(Decimal, Decimal, Decimal)> {
    doc.lines.iter().filter(|l| l.account == acc).map(|l| (l.doc, l.local, l.group)).collect()
}

fn refused(reason: &str) -> Rejection {
    Rejection::Localization { pack: s(ID), reason: s(reason) }
}

/// Issue #230: running bond B-1 of 30,000 securing 18 % of the export value.
/// * A, 1 July, USD 1,000 x 83 = 83,000: secures 14,940; free 30,000 - 14,940 = 15,060.
/// * B, 3 July, USD 1,000: 14,940; free 15,060 - 14,940 = 120.
/// * C, 4 July, USD 100 x 83 = 8,300: secures 1,494 > 120: refused.
/// * D, back-dated 2 July, USD 100: free 15,060 on 2 July, but B leaves 120 from 3 July on,
///   and D would take that below zero: refused.
/// * The shipping bill of A on 5 July restores 14,940: free 120 + 14,940 = 15,060; C on 6
///   July posts (Dr customer USD 100 / INR 8,300 / USD 100, Cr export revenue the same),
///   free 15,060 - 1,494 = 13,566.
/// * E, 7 July, USD 1,000 (14,940 > 13,566) is refused; with `allow_excess` on the bond it
///   posts and the register shows the bond exceeded: 13,566 - 14,940 = -1,374.
#[test]
fn issue_230_export_under_bond_refused_beyond_the_free_balance() {
    let mut k = kernel_c9();
    k.config.trade.bonds.insert(s("B-1"), Bond { kind: BondKind::Running, amount: dec("30000"), ..Bond::default() });
    let a = pk(&mut k, &under(d(2026, 7, 1), "1000", "B-1")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(amounts(&a, "180300"), vec![(dec("1000"), dec("83000"), dec("1000"))]);
    assert_eq!(amounts(&a, "864500"), vec![(dec("-1000"), dec("-83000"), dec("-1000"))]);
    pk(&mut k, &under(d(2026, 7, 3), "1000", "B-1")).unwrap_or_else(|e| panic!("{e:?}"));
    let before = k.state.clone();
    let c = under(d(2026, 7, 4), "100", "B-1");
    assert_eq!(pk(&mut k, &c), Err(refused("export under bond B-1 secures tax 1494.00, more than the bond's free balance 120.00")));
    let back = under(d(2026, 7, 2), "100", "B-1");
    assert_eq!(pk(&mut k, &back), Err(refused("export under bond B-1 secures tax 1494.00, more than the bond's free balance 120.00")));
    assert_eq!(k.state, before, "a refusal must not change the state");
    // Proof of export for A restores its 14,940.
    pk(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-1", d(2026, 7, 5), vec![partner_item(&a, "180300")], "1000"))))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let c = pk(&mut k, &under(d(2026, 7, 6), "100", "B-1")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(amounts(&c, "180300"), vec![(dec("100"), dec("8300"), dec("100"))]);
    assert_eq!(amounts(&c, "864500"), vec![(dec("-100"), dec("-8300"), dec("-100"))]);
    let r = bond_register(&k.config, &k.state, "B-1", d(2026, 7, 31)).unwrap_or_else(|| panic!("no bond"));
    assert_eq!((r.entries.last().and_then(|e| e.balance), r.outstanding, r.exceeded), (Some(dec("13566")), dec("16434"), false));
    let e = under(d(2026, 7, 7), "1000", "B-1");
    assert_eq!(pk(&mut k, &e), Err(refused("export under bond B-1 secures tax 14940.00, more than the bond's free balance 13566.00")));
    // The earlier behaviour as an option: accepted, the register shows the excess.
    if let Some(b) = k.config.trade.bonds.get_mut("B-1") {
        b.allow_excess = true;
    }
    pk(&mut k, &e).unwrap_or_else(|e| panic!("{e:?}"));
    let r = bond_register(&k.config, &k.state, "B-1", d(2026, 7, 31)).unwrap_or_else(|| panic!("no bond"));
    assert_eq!((r.entries.last().and_then(|e| e.balance), r.outstanding, r.exceeded), (Some(dec("-1374")), dec("31374"), true));
}

/// A letter of undertaking carries no amount: never refused.
#[test]
fn issue_230_letter_of_undertaking_is_not_limited() {
    let mut k = kernel_c9();
    k.config.trade.bonds.insert(s("LUT-1"), Bond { kind: BondKind::Undertaking, ..Bond::default() });
    let doc = pk(&mut k, &under(d(2026, 7, 1), "100000", "LUT-1")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(amounts(&doc, "180300"), vec![(dec("100000"), dec("8300000"), dec("100000"))]);
}

fn rows(k: &Kernel, key: Date) -> Vec<(String, i64, bool, MerchantingStatus, Date, bool)> {
    merchanting(&k.config, &k.state, key)
        .iter()
        .map(|r| (r.trade.clone(), r.outlay_days, r.outlay_exceeded, r.status, r.due, r.completion_limit))
        .collect()
}

/// Issue #231: merchanting limits dated by the rules in force (pack `configure_trade`).
/// * M-1 starts 1 July 2026 (rules from 1 October 2025: 9 months overall, outlay 6 months):
///   bought USD 10,000 x 83 = 8,30,000, sold 5 July USD 11,000 = 9,13,000, supplier paid 10
///   July, not realised. On 1 December: outlay 144 days, within 6 months (to 10 January
///   2027): open, due 1 April 2027. On 1 May 2027: 295 days, over: overdue.
/// * M-2 starts 1 October 2026 (regulations of 2026: no overall limit, 6 months between the
///   two remittances in either order): proceeds realised 20 October first, supplier not paid.
///   On 1 December: 42 days, open, second remittance due 20 April 2027. On 1 May 2027: 193
///   days, over: overdue.
/// * M-3 starts 2 October 2026: realised 25 October, paid 2 November: 8 days, completed,
///   due 25 April 2027.
///
/// Without limits the kernel checks nothing; with one limit of 9 / 4 months for every date
/// (payment before realisation only) M-1 is over its outlay on 1 December and M-2 has no
/// outlay.
#[test]
fn issue_231_merchanting_limits_dated_by_the_rules_in_force() {
    let mut k = trade_kernel();
    configure_trade(&mut k.config);
    assert_eq!(k.config.trade.merchanting_limits, merchanting_limits());
    let buy = |k: &mut Kernel, date: Date, usd: &str| {
        let neg = format!("-{usd}");
        ok(k, &jr("PI", date, "USD", &[("220900", Some("V-1"), &neg, None), ("510900", None, usd, None)]))
    };
    let p1 = buy(&mut k, d(2026, 7, 1), "10000");
    assert_eq!(amounts(&p1, "220900"), vec![(dec("-10000"), dec("-830000"), dec("-10000"))]);
    assert_eq!(amounts(&p1, "510900"), vec![(dec("10000"), dec("830000"), dec("10000"))]);
    let s1 = export_invoice(&mut k, d(2026, 7, 5), "11000");
    assert_eq!(amounts(&s1, "180300"), vec![(dec("11000"), dec("913000"), dec("11000"))]);
    assert_eq!(amounts(&s1, "864000"), vec![(dec("-11000"), dec("-913000"), dec("-11000"))]);
    let p2 = buy(&mut k, d(2026, 10, 1), "10000");
    let s2 = export_invoice(&mut k, d(2026, 10, 5), "11000");
    let p3 = buy(&mut k, d(2026, 10, 2), "5000");
    let s3 = export_invoice(&mut k, d(2026, 10, 6), "6000");
    for (id, p, sl) in [("M-1", &p1, &s1), ("M-2", &p2, &s2), ("M-3", &p3, &s3)] {
        k.config.trade.merchanting.insert(s(id), Merchanting { purchase: partner_item(p, "220900"), sale: partner_item(sl, "180300") });
    }
    let pay = |date: Date, doc: &Document, usd: &str| {
        Request::Clearing(clearing(date, "USD", "220900", "V-1", vec![partner_item(doc, "220900")], usd, ClearingMode::Full))
    };
    let realise = |date: Date, doc: &Document, usd: &str| {
        Request::Clearing(clearing(date, "USD", "180300", "C-1", vec![partner_item(doc, "180300")], usd, ClearingMode::Full))
    };
    ok(&mut k, &pay(d(2026, 7, 10), &p1, "10000"));
    ok(&mut k, &realise(d(2026, 10, 20), &s2, "11000"));
    ok(&mut k, &realise(d(2026, 10, 25), &s3, "6000"));
    ok(&mut k, &pay(d(2026, 11, 2), &p3, "5000"));
    use MerchantingStatus::*;
    assert_eq!(
        rows(&k, d(2026, 12, 1)),
        vec![
            (s("M-1"), 144, false, Open, d(2027, 4, 1), true),
            (s("M-2"), 42, false, Open, d(2027, 4, 20), false),
            (s("M-3"), 8, false, Completed, d(2027, 4, 25), false),
        ]
    );
    assert_eq!(
        rows(&k, d(2027, 5, 1)),
        vec![
            (s("M-1"), 295, true, Overdue, d(2027, 4, 1), true),
            (s("M-2"), 193, true, Overdue, d(2027, 4, 20), false),
            (s("M-3"), 8, false, Completed, d(2027, 4, 25), false),
        ]
    );
    // Without any limits the kernel checks no time limit: nothing exceeded, nothing due
    // (due = the earlier invoice date).
    k.config.trade.merchanting_limits.clear();
    assert_eq!(
        rows(&k, d(2027, 5, 1)),
        vec![
            (s("M-1"), 295, false, Open, d(2026, 7, 1), false),
            (s("M-2"), 0, false, Open, d(2026, 10, 1), false),
            (s("M-3"), 0, false, Completed, d(2026, 10, 2), false),
        ]
    );
    // A single limit of 9 / 4 months for every date (configured explicitly).
    k.config.trade.merchanting_limits =
        vec![MerchantingLimit { from: d(2000, 1, 1), completion_months: Some(9), outlay_months: 4, either_order: false }];
    assert_eq!(
        rows(&k, d(2026, 12, 1)),
        vec![
            (s("M-1"), 144, true, Open, d(2027, 4, 1), true),
            (s("M-2"), 0, false, Open, d(2027, 7, 1), true),
            (s("M-3"), 0, false, Completed, d(2027, 7, 2), true),
        ]
    );
}
