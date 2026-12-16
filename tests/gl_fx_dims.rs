//! Foreign-currency valuation by profit centre and segment (GL-200) and at a hedged rate per
//! item (GL-201).
//!
//! Sample rates: USD to INR 83 from 1 April 2026, 85 from 10 December 2026. Company currency
//! INR, group currency USD (translated from the document currency), so a USD item carries no
//! group-currency difference: every valuation line has document amount 0 and group amount 0.
//! Profit centres PC-A (segment SEG-1) and PC-B (SEG-2).

mod dims_common;
use dims_common::*;
use ledger_kernel::fx_dims::HedgedRate;
use ledger_kernel::items::ItemExtra;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

type Row = (String, Option<String>, Option<String>, Decimal, Decimal, Decimal);

/// (account, profit centre, segment, document, company (INR), group (USD) amount) per line.
fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.segment.clone(), l.doc, l.local, l.group)).collect()
}

fn r(account: &str, pc: Option<&str>, seg: Option<&str>, local: &str) -> Row {
    (s(account), pc.map(s), seg.map(s), Decimal::ZERO, dec(local), Decimal::ZERO)
}

fn usd(mut j: Journal) -> Request {
    j.currency = s("USD");
    Request::Journal(j)
}

fn valuation(account: &str) -> Request {
    Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: d(2026, 12, 31),
        posting_date: None,
        reversal_date: None,
        account: s(account),
        currency: s("USD"),
    })
}

/// Vendor invoice of 1,000 USD on 1 June 2026 (rate 83): expenses 600 USD on PC-A and 400 USD
/// on PC-B; balance splitting splits the vendor item 600 / 400 (49,800 / 33,200 INR).
/// Valuation on 31 December 2026 at 85: the item is worth -85,000 against -83,000 booked, a loss
/// of 2,000 INR, shared by the item's parts: PC-A 2,000 x 600/1,000 = 1,200, PC-B 800. Each
/// share posts on its own profit centre and segment: payables adjustment 221800 and unrealised
/// loss 331200. The reversal on 1 January 2027 mirrors the four lines with the same profit
/// centres and segments; every profit centre stays balanced throughout.
#[test]
fn gl_200_open_item_valuation_split_by_profit_centre_and_segment() {
    let mut k = Kernel::new(split_cfg());
    let inv = ok(
        &mut k,
        &usd(journal("JE", d(2026, 6, 1), vec![jpc("600500", "PC-A", "600"), jpc("600500", "PC-B", "400"), jp("220900", "V-1", "-1000")])),
    );
    let vendor = inv.lines.iter().find(|l| l.account == "220900").expect("vendor line");
    assert_eq!(parts(vendor), vec![p("PC-A", "-49800"), p("PC-B", "-33200")]);

    let val = ok(&mut k, &valuation("220900"));
    assert_eq!(val.currency, "USD");
    assert_eq!(
        rows(&val),
        vec![
            r("221800", Some("PC-A"), Some("SEG-1"), "-1200"),
            r("331200", Some("PC-A"), Some("SEG-1"), "1200"),
            r("221800", Some("PC-B"), Some("SEG-2"), "-800"),
            r("331200", Some("PC-B"), Some("SEG-2"), "800"),
        ]
    );
    // The valuation record keeps the item's total difference.
    assert_eq!(val.fx_values.iter().map(|v| v.diff_local).sum::<Decimal>(), dec("-2000"));
    assert_eq!(pc_bal(&k, "221800", Some("PC-A")), dec("-1200"));
    assert_eq!(pc_bal(&k, "221800", Some("PC-B")), dec("-800"));
    for pc in ["PC-A", "PC-B"] {
        assert_eq!(pc_total(&k, Some(pc)), Decimal::ZERO, "{pc} balances");
    }

    // Reversal at the start of the next period, per profit centre and segment.
    let due = closing::due_reversals(&k.state, d(2027, 1, 31), "02");
    assert_eq!(due.len(), 1);
    let rev = ok(&mut k, &due[0]);
    assert_eq!(rev.date, d(2027, 1, 1));
    assert_eq!(
        rows(&rev),
        vec![
            r("221800", Some("PC-A"), Some("SEG-1"), "1200"),
            r("331200", Some("PC-A"), Some("SEG-1"), "-1200"),
            r("221800", Some("PC-B"), Some("SEG-2"), "800"),
            r("331200", Some("PC-B"), Some("SEG-2"), "-800"),
        ]
    );
    assert_eq!(pc_bal(&k, "221800", Some("PC-A")), Decimal::ZERO);
    assert_eq!(pc_bal(&k, "221800", Some("PC-B")), Decimal::ZERO);
}

/// Bank account 111400 in USD, valued by its balance: 300 USD received on PC-A and 200 USD on
/// PC-B on 1 June 2026 at 83 (24,900 and 16,600 INR). On 31 December 2026 at 85 each profit
/// centre's balance is valued on its own: PC-A 300 x 85 = 25,500, gain 600; PC-B 200 x 85 =
/// 17,000, gain 400. The account itself is adjusted per profit centre against unrealised gain
/// 331500 on the same profit centre and segment. The valuation records carry the
/// characteristics of each balance.
#[test]
fn gl_200_balance_valuation_per_profit_centre_and_segment() {
    let mut k = kernel();
    ok(
        &mut k,
        &usd(journal(
            "JE",
            d(2026, 6, 1),
            vec![jpc("111400", "PC-A", "300"), jpc("111400", "PC-B", "200"), jpc("860500", "PC-A", "-300"), jpc("860500", "PC-B", "-200")],
        )),
    );
    let val = ok(&mut k, &valuation("111400"));
    assert_eq!(
        rows(&val),
        vec![
            r("111400", Some("PC-A"), Some("SEG-1"), "600"),
            r("331500", Some("PC-A"), Some("SEG-1"), "-600"),
            r("111400", Some("PC-B"), Some("SEG-2"), "400"),
            r("331500", Some("PC-B"), Some("SEG-2"), "-400"),
        ]
    );
    let recs: Vec<_> = val.fx_values.iter().map(|v| (v.profit_center.clone(), v.foreign, v.booked_local, v.diff_local)).collect();
    assert_eq!(recs, vec![(Some(s("PC-A")), dec("300"), dec("24900"), dec("600")), (Some(s("PC-B")), dec("200"), dec("16600"), dec("400")),]);
    assert_eq!(pc_bal(&k, "111400", Some("PC-A")), dec("25500"));
    assert_eq!(pc_bal(&k, "111400", Some("PC-B")), dec("17000"));
}

/// The earlier behaviour stays available: a method with `split_by_dims = false` posts one line
/// pair without profit centre or segment for the whole balance (500 USD: 42,500 - 41,500 =
/// 1,000 gain).
#[test]
fn gl_200_split_can_be_turned_off_per_method() {
    let mut c = cfg();
    if let Some(m) = c.fx_methods.get_mut("INDAS") {
        m.split_by_dims = Some(false);
    }
    let mut k = Kernel::new(c);
    ok(
        &mut k,
        &usd(journal(
            "JE",
            d(2026, 6, 1),
            vec![jpc("111400", "PC-A", "300"), jpc("111400", "PC-B", "200"), jpc("860500", "PC-A", "-300"), jpc("860500", "PC-B", "-200")],
        )),
    );
    let val = ok(&mut k, &valuation("111400"));
    assert_eq!(rows(&val), vec![r("111400", None, None, "1000"), r("331500", None, None, "-1000")]);
}

fn hedged(line: JournalLine, rate: &str, amount: Option<&str>) -> JournalLine {
    let h = HedgedRate { rate: dec(rate), amount: amount.map(dec) };
    JournalLine { ext: Some(ItemExtra { hedged_rate: Some(h), ..Default::default() }), ..line }
}

/// Three vendor items of 1,000 USD each, booked on 1 June 2026 at 83 (-83,000 INR each),
/// valued on 31 December 2026 (key-date rate 85):
/// - fully hedged at 84: -1,000 x 84 = -84,000, loss 1,000 (instead of 2,000 at 85);
/// - 400 USD hedged at 84, the rest at 85: -(400 x 84 + 600 x 85) = -(33,600 + 51,000) =
///   -84,600, loss 1,600;
/// - unhedged: -85,000, loss 2,000.
///
/// The partner's line pair carries the total loss 4,600 (221800 -4,600, 331200 +4,600); the
/// valuation records keep each item's difference. Group currency (USD) is the item currency:
/// no group difference.
#[test]
fn gl_201_items_valued_at_their_hedged_rate() {
    let mut k = kernel();
    let inv = |k: &mut Kernel, vendor: JournalLine| ok(k, &usd(journal("JE", d(2026, 6, 1), vec![jl("600500", "1000"), vendor])));
    let a = inv(&mut k, hedged(jp("220900", "V-1", "-1000"), "84", None));
    let b = inv(&mut k, hedged(jp("220900", "V-1", "-1000"), "84", Some("400")));
    let c = inv(&mut k, jp("220900", "V-1", "-1000"));
    let val = ok(&mut k, &valuation("220900"));
    assert_eq!(rows(&val), vec![r("221800", None, None, "-4600"), r("331200", None, None, "4600")]);
    let diff = |doc: &Document| {
        val.fx_values.iter().find(|v| v.item.as_ref().is_some_and(|i| i.document == doc.number)).map(|v| (v.diff_local, v.diff_group))
    };
    assert_eq!(diff(&a), Some((dec("-1000"), Decimal::ZERO)));
    assert_eq!(diff(&b), Some((dec("-1600"), Decimal::ZERO)));
    assert_eq!(diff(&c), Some((dec("-2000"), Decimal::ZERO)));
}

/// A hedged rate must be positive.
#[test]
fn gl_201_hedged_rate_must_be_positive() {
    let mut k = kernel();
    ok(&mut k, &usd(journal("JE", d(2026, 6, 1), vec![jl("600500", "1000"), hedged(jp("220900", "V-1", "-1000"), "0", None)])));
    let e = refuse(&mut k, &valuation("220900"));
    assert!(e.contains("NotPositive"), "{e}");
}
