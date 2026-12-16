//! General-ledger extension, package 3: document date, typed company/group amounts per line,
//! company-currency-only lines, currency exchange with realised difference, rate types per
//! document type, spreads, alternative rate types, fixed rates, translation date basis and
//! translation of balances (the general-ledger spec WP3).

mod gl_common;

use ledger_kernel::gl::currency;
use ledger_kernel::gl::model::*;
use ledger_kernel::gl::runs;
use ledger_kernel::reports::{line_items, ItemStatus, Selection};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use gl_common::*;
use rust_decimal::Decimal;

const NOV28: Date = Date::new(2026, 11, 28);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC20: Date = Date::new(2026, 12, 20);
const DEC31: Date = Date::new(2026, 12, 31);
const JAN1: Date = Date::new(2027, 1, 1);

fn rate(rt: &str, from: &str, to: &str, valid_from: Date, r: &str) -> Rate {
    Rate {
        rate_type: s(rt),
        from: s(from),
        to: s(to),
        valid_from,
        rate: dec(r),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    }
}

fn typed(account: &str, amount: &str, local: &str) -> JournalLine {
    JournalLine { local: Some(dec(local)), ..jl(account, None, amount) }
}

/// GL-022 (GL-35): EEFC account - USD 1,000 bought at 84 (84,000) sold at 85.20: the bank
/// gets 85,200, the USD account leaves at its booked 84,000, the gain of 1,200 is posted in
/// company currency; the group remainder goes to the exchange-difference line.
#[test]
fn gl_022_eefc_currency_exchange() {
    let mut k = kernel();
    ok(&mut k, &plain(journal("JE", DEC1, "USD", vec![jl("117010", None, "1000"), jl("111400", None, "-1000")])));
    assert_eq!((cbal(&k, "117010", "USD"), bal(&k, "117010")), (dec("1000"), dec("84000")));
    let sell = journal(
        "JE",
        DEC12,
        "INR",
        vec![
            jl("111400", None, "85200"),
            JournalLine { currency: Some(s("USD")), ..typed("117010", "-1000", "-84000") },
            JournalLine { category: Some(LineCategory::ExchangeDifference), ..jl("333000", None, "-1200") },
        ],
    );
    let doc = ok(&mut k, &plain(sell));
    assert_eq!(
        lines(&doc),
        vec![l("111400", "85200", "85200", "1002.35"), l("117010", "-1000", "-84000", "-1000"), l("333000", "-1200", "-1200", "-2.35")]
    );
    assert_eq!(doc.lines[1].currency, Some(s("USD")));
    balanced(&doc);
    assert_eq!((cbal(&k, "117010", "USD"), bal(&k, "117010"), gbal(&k, "117010")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(bal(&k, "333000"), dec("-1200"));
    // The USD line reports the booked rate, even though the journal is in INR.
    let selection = Selection {
        account: None,
        partner: None,
        kind: None,
        status: ItemStatus::All { from: DEC12, to: DEC12 },
        due_from: None,
        due_to: None,
        today: DEC12,
        offset: 0,
        limit: None,
    };
    let rows = line_items(&k.config, &k.state, &selection).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        rows.iter().map(|r| (r.currency.as_str(), r.doc, r.local, r.effective_rate)).collect::<Vec<_>>(),
        vec![
            ("INR", dec("85200"), dec("85200"), None),
            ("USD", dec("-1000"), dec("-84000"), Some(dec("84"))),
            ("INR", dec("-1200"), dec("-1200"), None),
        ]
    );
    // Its reversal mirrors the own-currency line exactly.
    let r = ok(&mut k, &rev(DEC12, &doc.number, "01"));
    assert_eq!(r.lines[1].currency, Some(s("USD")));
    assert_eq!((cbal(&k, "117010", "USD"), bal(&k, "117010")), (dec("1000"), dec("84000")));
    // A line in its own currency needs a company-currency document.
    let bad = journal("JE", DEC12, "EUR", vec![jl("600500", None, "10"), JournalLine { currency: Some(s("USD")), ..jl("111400", None, "-10") }]);
    assert!(matches!(refuse(&mut k, &plain(bad)), Rejection::GlInvalid(_)));
}

/// GL-022: a company-currency-only line (no transaction amount) on a G/L account without open
/// items; refused on an open-item account; a zero line without company amount is refused.
#[test]
fn gl_022_company_currency_only_line() {
    let mut k = kernel();
    let doc = ok(
        &mut k,
        &plain(journal(
            "JE",
            DEC12,
            "USD",
            vec![
                typed("117010", "1000", "85000"),
                typed("112800", "-1000", "-85200"),
                JournalLine { category: Some(LineCategory::ExchangeDifference), ..typed("333000", "0", "200") },
            ],
        )),
    );
    assert_eq!(lines(&doc), vec![l("117010", "1000", "85000", "1000"), l("112800", "-1000", "-85200", "-1000"), l("333000", "0", "200", "0")]);
    balanced(&doc);
    let on_items =
        journal("JE", DEC12, "USD", vec![typed("117010", "1000", "85000"), typed("112800", "-1000", "-85200"), typed("118400", "0", "200")]);
    assert!(matches!(refuse(&mut k, &plain(on_items)), Rejection::GlInvalid(_)));
    let zero = journal("JE", DEC12, "USD", vec![jl("117010", None, "1000"), jl("112800", None, "-1000"), jl("333000", None, "0")]);
    assert_eq!(refuse(&mut k, &plain(zero)), Rejection::ZeroAmount { line: 3 });
}

/// GL-023: typed company-currency amounts per line are checked against the table rate: a
/// warning above the deviation limit, an error when the company says so.
#[test]
fn gl_023_typed_local_amount_deviation() {
    let mut k = kernel();
    let j = || journal("JE", DEC12, "USD", vec![typed("117010", "1000", "95000"), typed("112800", "-1000", "-95000")]);
    let (doc, msgs) = ok_msgs(&mut k, &plain(j()), &ctx("ACCT"));
    assert_eq!(doc.lines[0].local, dec("95000"));
    assert_eq!(msgs.iter().filter(|m| m.rule == "GL-023").count(), 2, "{msgs:?}");
    k.config.rate_deviation_is_error = true;
    assert_eq!(refuse(&mut k, &plain(j())), Rejection::RateDeviation { typed: dec("95"), table: dec("85") });
    let other_sign = journal("JE", DEC12, "USD", vec![typed("117010", "1000", "-85000"), typed("112800", "-1000", "85000")]);
    assert!(matches!(refuse(&mut k, &plain(other_sign)), Rejection::GlInvalid(_)));
}

/// GL-011, GL-089: the document date is kept apart from the posting date; it sets the
/// baseline of a document-date payment term, and the group currency can be translated at it.
#[test]
fn gl_011_document_date_and_group_date_basis() {
    let mut k = kernel();
    let inv = journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "1000"), jl("860500", None, "-1000")]);
    let doc = ok(&mut k, &entry(Entry { document_date: Some(NOV28), ..Entry::new(inv) }));
    assert_eq!(doc.gl().and_then(|x| x.document_date), Some(NOV28));
    assert_eq!(doc.lines[0].baseline, Some(NOV28), "N30 counts from the document date");
    assert_eq!(doc.period, 9, "the period follows the posting date");

    let exp = || Entry { document_date: Some(DEC5), ..Entry::new(simple("JE", DEC12, "600500", "111400", "8400")) };
    // Default: the translation (= posting) date, 85.
    let a = ok(&mut k, &entry(exp()));
    assert_eq!(a.lines[0].group, dec("98.82"));
    // By document date: 84.
    k.config.gl.group_date_basis = DateBasis::DocumentDate;
    let b = ok(&mut k, &entry(exp()));
    assert_eq!(b.lines[0].group, dec("100"));
}

/// GL-028: exchange-rate type per document type.
#[test]
fn gl_028_rate_type_per_document_type() {
    let mut k = kernel();
    k.config.rates.push(rate("B", "USD", "INR", d(2026, 4, 1), "86"));
    k.config.series.insert(s("SB"), Series { rate_type: Some(s("B")), ..Series::new("13", 8, false, None) });
    let j = |t: &str| plain(journal(t, DEC12, "USD", vec![jl("600500", None, "100"), jl("111400", None, "-100")]));
    assert_eq!(ok(&mut k, &j("SB")).lines[0].local, dec("8600"));
    assert_eq!(ok(&mut k, &j("JE")).lines[0].local, dec("8500"));
}

/// GL-095, GL-096: buying and selling rates from the average rate plus a spread; another rate
/// type for one currency pair from a date.
#[test]
fn gl_095_spread_and_alternative_rate_types() {
    let mut k = kernel();
    k.config.gl.rate_spreads.insert(s("G"), RateSpread { base_type: s("M"), spread: dec("0.50") });
    k.config.gl.rate_spreads.insert(s("K"), RateSpread { base_type: s("M"), spread: dec("-0.50") });
    k.config.series.insert(s("SG"), Series { rate_type: Some(s("G")), ..Series::new("14", 8, false, None) });
    k.config.series.insert(s("SK"), Series { rate_type: Some(s("K")), ..Series::new("15", 8, false, None) });
    let j = |t: &str, date: Date| plain(journal(t, date, "USD", vec![jl("600500", None, "100"), jl("111400", None, "-100")]));
    assert_eq!(ok(&mut k, &j("SG", DEC12)).lines[0].local, dec("8550"));
    assert_eq!(ok(&mut k, &j("SK", DEC12)).lines[0].local, dec("8450"));

    k.config.rates.push(rate("B", "USD", "INR", d(2026, 4, 1), "86"));
    k.config.gl.alternative_rate_types.push(AlternativeRateType {
        rate_type: s("M"),
        from: s("USD"),
        to: s("INR"),
        valid_from: Date::new(2026, 12, 10),
        use_type: s("B"),
    });
    assert_eq!(ok(&mut k, &j("JE", DEC5)).lines[0].local, dec("8400"), "before the date: M");
    assert_eq!(ok(&mut k, &j("JE", DEC12)).lines[0].local, dec("8600"), "from the date: B");
    assert_eq!(ok(&mut k, &j("JE", DEC12)).lines[0].group, dec("100"));
}

/// GL-093, GL-036: rows of a fixed rate type may not change once used; open-item management
/// and company-currency-only management cannot be switched with items or balances in the way.
#[test]
fn gl_093_config_change_checks() {
    let mut k = kernel();
    k.config.gl.fixed_rate_types.insert(s("F"));
    k.config.rates.push(rate("F", "USD", "INR", d(2026, 4, 1), "80"));
    ok(&mut k, &plain(simple("JE", DEC5, "118400", "111400", "100")));
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "100")));
    let old = k.config.clone();

    let mut new = old.clone();
    for r in new.rates.iter_mut().filter(|r| r.rate_type == "F") {
        r.rate = dec("81");
    }
    let p = currency::config_change_problems(&old, &new, &k.state);
    assert!(p.iter().any(|x| x.contains("changed after use")), "{p:?}");
    let mut later = old.clone();
    later.rates.push(rate("F", "USD", "INR", d(2027, 6, 1), "82"));
    later.rates.push(rate("M", "USD", "INR", d(2026, 12, 2), "84.10"));
    assert!(currency::config_change_problems(&old, &later, &k.state).is_empty());

    let mut sw = old.clone();
    if let Some(a) = sw.accounts.get_mut("118400") {
        a.open_items = false;
        a.local_only = true;
    }
    if let Some(a) = sw.accounts.get_mut("602500") {
        a.open_items = true;
    }
    if let Some(a) = sw.accounts.get_mut("253800") {
        a.open_items = true;
    }
    let p = currency::config_change_problems(&old, &sw, &k.state);
    assert_eq!(p.len(), 3, "{p:?}");
    assert!(p.iter().any(|x| x.starts_with("account 118400: open items exist; clear")));
    assert!(p.iter().any(|x| x.starts_with("account 118400: open items exist; company-currency-only")));
    assert!(p.iter().any(|x| x.starts_with("account 602500: balance not zero")));
}

/// GL-100: translation of balances into the group currency at the closing rate, against the
/// translation accounts, reversed on the next day; historical-rate accounts stay.
/// (A second run at the same key date finds the first one and posts nothing.)
#[test]
fn gl_100_translation_of_balances() {
    let mut k = kernel();
    k.config.gl.translation = Some(TranslationSettings { doc_type: s("JE"), gain: s("490900"), loss: s("490900"), classes: Default::default() });
    ok(&mut k, &plain(simple("JE", DEC12, "140710", "111400", "85000")));
    assert_eq!((gbal(&k, "140710"), gbal(&k, "111400")), (dec("1000"), dec("-1000")));
    k.config.rates.push(rate("M", "USD", "INR", DEC20, "80"));
    let tr = |accounts: Vec<String>| gl(GlRequest::Translation(Translation { key_date: DEC31, reversal_date: None, accounts }));
    let doc = ok(&mut k, &tr(vec![]));
    assert_eq!(
        lines(&doc),
        vec![l("111400", "0", "0", "-62.50"), l("490900", "0", "0", "62.50"), l("140710", "0", "0", "62.50"), l("490900", "0", "0", "-62.50")]
    );
    assert_eq!(doc.reverse_on, Some(JAN1));
    assert_eq!((gbal(&k, "140710"), gbal(&k, "111400")), (dec("1062.50"), dec("-1062.50")));
    let rv = {
        let plan = runs::accrual_reversals(&k.state, JAN1, "02");
        runs::execute_run(&mut k, &plan, &ctx("ACCT"))
    };
    assert!(rv.iter().all(|r| r.result.is_ok()));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(gbal(&k, "140710"), dec("1000"));
    // Fixed assets at historical rate are not translated.
    if let Some(t) = k.config.gl.translation.as_mut() {
        t.classes.insert(s("140710"), RateClass::Historical);
    }
    let doc = ok(&mut k, &gl(GlRequest::Translation(Translation { key_date: JAN1, reversal_date: None, accounts: vec![] })));
    assert_eq!(lines(&doc), vec![l("111400", "0", "0", "-62.50"), l("490900", "0", "0", "62.50")]);
    assert_eq!(currency::rate_class(&k.config, "602500"), RateClass::Average);
}

fn fx_key(account: &str, key: Date) -> Request {
    Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        account: s(account),
        currency: s("USD"),
    })
}

fn usd_sale(k: &mut Kernel, date: Date) -> Document {
    ok(k, &plain(journal("JE", date, "USD", vec![jl("180300", Some("C-1"), "1000"), jl("860500", None, "-1000")])))
}

fn receive(date: Date, inv: &Document, usd: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s("USD"),
        account: s("180300"),
        partner: Some(s("C-1")),
        items: vec![item(inv, 1)],
        bank: Some((s("111400"), dec(usd))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

/// GL-146: delta mode. USD 1,000 receivable booked at 83 (83,000) on 15 Nov.
/// 5 Dec at 84: +1,000 (not reversed). 31 Dec at 85: full 2,000, standing 1,000 -> +1,000.
/// 31 Jan at 82: full -1,000, standing 2,000 -> -3,000 (loss). Paid 5 Feb at 82: realised
/// loss 1,000 (82,000 - 83,000). 28 Feb: the cleared item's standing -1,000 is reset (+1,000).
/// Unrealised result over the life of the item: -2,000 + 3,000 - 1,000 = 0.
#[test]
fn gl_146_delta_valuation_without_reversal() {
    let mut k = kernel();
    if let Some(m) = k.config.fx_methods.get_mut("INDAS") {
        m.delta = true;
    }
    k.config.rates.push(rate("M", "USD", "INR", d(2027, 1, 15), "82"));
    let inv = usd_sale(&mut k, d(2026, 11, 15));
    assert_eq!(inv.lines[0].local, dec("83000"));

    let v1 = ok(&mut k, &fx_key("180300", DEC5));
    assert_eq!(v1.reverse_on, None, "delta mode never reverses");
    assert_eq!(v1.fx_values[0].diff_local, dec("1000"));
    assert_eq!(bal(&k, "180600"), dec("1000"));

    let v2 = ok(&mut k, &fx_key("180300", DEC31));
    assert_eq!(v2.fx_values[0].diff_local, dec("1000"), "85,000 - 83,000 - 1,000 standing");
    assert_eq!(bal(&k, "180600"), dec("2000"));
    assert_eq!(bal(&k, "331500"), dec("-2000"));
    assert_eq!(closing::valuation_of(&k.state, &item(&inv, 1), DEC31), (dec("2000"), Decimal::ZERO));

    let v3 = ok(&mut k, &fx_key("180300", d(2027, 1, 31)));
    assert_eq!(v3.fx_values[0].diff_local, dec("-3000"), "82,000 - 83,000 - 2,000 standing");
    assert_eq!(bal(&k, "180600"), dec("-1000"));
    assert_eq!(bal(&k, "331200"), dec("3000"));

    ok(&mut k, &receive(d(2027, 2, 5), &inv, "1000"));
    assert_eq!(bal(&k, "330600"), dec("1000"), "realised loss on the booked 83,000");

    let v4 = ok(&mut k, &fx_key("180300", d(2027, 2, 28)));
    assert_eq!(v4.fx_values.len(), 1);
    assert_eq!(v4.fx_values[0].item, Some(item(&inv, 1)));
    assert_eq!(v4.fx_values[0].diff_local, dec("1000"), "reset of the cleared item");
    assert_eq!(bal(&k, "180600"), Decimal::ZERO);
    assert_eq!(bal(&k, "331500") + bal(&k, "331200"), Decimal::ZERO);
    assert!(matches!(k.execute(&fx_key("180300", d(2027, 3, 31))), Err(Rejection::NothingToValue)));
}

/// GL-149: valuation without reversal for open items (balance-sheet preparation). USD 1,000
/// receivable at 83 valued 31 Dec at 85: +2,000 stays (no reversal date, nothing due). A run
/// on 31 Jan, still at 85, posts nothing more (the standing 2,000 counts); at 86 from 1 Mar
/// the 31 Mar run posts +1,000.
#[test]
fn gl_149_valuation_not_reversed_for_open_items() {
    let mut k = kernel();
    if let Some(m) = k.config.fx_methods.get_mut("INDAS") {
        m.reverse_items = Some(false);
    }
    let inv = usd_sale(&mut k, d(2026, 11, 15));
    let v = ok(&mut k, &fx_key("180300", DEC31));
    assert_eq!(v.reverse_on, None);
    assert_eq!(v.fx_values[0].diff_local, dec("2000"));
    assert!(closing::due_reversals(&k.state, d(2027, 3, 31), "02").is_empty());
    assert_eq!(bal(&k, "180600"), dec("2000"));
    assert!(matches!(k.execute(&fx_key("180300", d(2027, 1, 31))), Err(Rejection::NothingToValue)));
    k.config.rates.push(rate("M", "USD", "INR", d(2027, 3, 1), "86"));
    let v2 = ok(&mut k, &fx_key("180300", d(2027, 3, 31)));
    assert_eq!(v2.fx_values[0].diff_local, dec("1000"), "86,000 - 83,000 - 2,000 standing");
    assert_eq!(bal(&k, "180600"), dec("3000"));
    assert_eq!(bal(&k, "331500"), dec("-3000"));
    assert_eq!(closing::valuation_of(&k.state, &item(&inv, 1), d(2027, 3, 31)).0, dec("3000"));
}

/// GL-148: foreign-currency GR/IR. PO-148 received 10 @ USD 100 on 2 Nov at 83 (GR/IR credit
/// 83,000); 4 invoiced on 3 Nov for USD 400 (GR/IR debit 33,200): USD 600 received, not
/// invoiced, booked at -49,800. Valued 31 Dec at 85: -51,000, a loss of 1,200 on the GR/IR
/// adjustment account (GR/IR itself untouched), reversed on 1 Jan.
#[test]
fn gl_148_foreign_currency_grir_valuation() {
    use ledger_kernel::sample::{invoice, receipt};
    let mut k = kernel();
    k.config.accounts.insert(s("191190X"), Account::new("GR/IR: foreign currency valuation", AccountKind::Gl, false));
    k.config.fx_accounts.push(FxAccountRule {
        account: s("270200"),
        currency: None,
        adjustment: Some(s("191190X")),
        gain: s("331500"),
        loss: s("331200"),
    });
    k.config.gl.grir_fx_valuation = true;
    ok(&mut k, &receipt(d(2026, 11, 2), "PO-148", "M-100", "P1", "10", "100", "USD"));
    ok(&mut k, &invoice(d(2026, 11, 3), "PO-148", "4", "400"));
    assert_eq!((cbal(&k, "270200", "USD"), bal(&k, "270200")), (dec("-600"), dec("-49800")));
    let v = ok(&mut k, &fx_key("270200", DEC31));
    assert_eq!(v.reverse_on, Some(JAN1));
    assert_eq!(v.fx_values.len(), 1);
    assert_eq!((v.fx_values[0].foreign, v.fx_values[0].booked_local, v.fx_values[0].diff_local), (dec("-600"), dec("-49800"), dec("-1200")));
    assert_eq!(bal(&k, "191190X"), dec("-1200"));
    assert_eq!(bal(&k, "331200"), dec("1200"));
    assert_eq!(bal(&k, "270200"), dec("-49800"), "GR/IR keeps its booked value");
}

/// GL-094: fixed euro conversion rates (DEM 1.95583, FRF 6.55957 per euro). DEM 1,000 =
/// EUR 511.29 (1,000 / 1.95583 = 511.2918...); EUR 100 = FRF 655.96 (655.957); DEM 1,000 in
/// FRF goes through the euro rounded to 3 decimals: 511.292 x 6.55957 = 3,353.8557 ->
/// 3,353.86 (a direct cross rate would give 3,353.85). Pairs outside the fixed rates (USD to
/// INR) still use the rate table: USD 100 = INR 8,300 on 1 Nov.
#[test]
fn gl_094_fixed_euro_rates_and_triangulation() {
    let mut k = kernel();
    k.config.gl.fixed_euro_rates = [(s("DEM"), dec("1.95583")), (s("FRF"), dec("6.55957"))].into_iter().collect();
    k.config.currency_decimals.insert(s("DEM"), 2);
    k.config.currency_decimals.insert(s("FRF"), 2);
    let t = |amount: &str, from: &str, to: &str| engine::translate(&k.config, dec(amount), from, to, NOV28).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(t("1000", "DEM", "EUR"), dec("511.29"));
    assert_eq!(t("100", "EUR", "FRF"), dec("655.96"));
    assert_eq!(t("1000", "DEM", "FRF"), dec("3353.86"));
    assert_eq!(t("100", "USD", "INR"), dec("8300"));
}

fn fx_by(method: &str, account: &str, key: Date) -> Request {
    Request::FxValuation(FxValuation {
        method: s(method),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        account: s(account),
        currency: s("USD"),
    })
}

/// GL-149 with a reversing method beside it: USD 1,000 receivable booked at 83. The
/// year-end method YE (no reversal for open items) values it on 31 Dec at 85: +2,000 stands.
/// The monthly method INDAS (reversed the next day) values it on 28 Feb at 86: the full
/// difference 3,000 less the standing 2,000 = +1,000, so the adjustment account shows
/// 3,000 (not 5,000); after the reversal on 1 Mar it shows the standing 2,000 again.
#[test]
fn gl_149_reversing_run_counts_the_standing_valuation() {
    let mut k = kernel();
    let mut ye = k.config.fx_methods.get("INDAS").cloned().unwrap_or_else(|| panic!("INDAS"));
    ye.reverse_items = Some(false);
    k.config.fx_methods.insert(s("YE"), ye);
    k.config.rates.push(rate("M", "USD", "INR", d(2027, 2, 1), "86"));
    usd_sale(&mut k, d(2026, 11, 15));
    let y = ok(&mut k, &fx_by("YE", "180300", DEC31));
    assert_eq!((y.reverse_on, y.fx_values[0].diff_local), (None, dec("2000")));
    let m = ok(&mut k, &fx_by("INDAS", "180300", d(2027, 2, 28)));
    assert_eq!(m.reverse_on, Some(d(2027, 3, 1)));
    assert_eq!(m.fx_values[0].diff_local, dec("1000"), "86,000 - 83,000 - 2,000 standing");
    assert_eq!(bal(&k, "180600"), dec("3000"));
    let due = closing::due_reversals(&k.state, d(2027, 3, 1), "02");
    assert_eq!(due.len(), 1);
    ok(&mut k, &due[0]);
    assert_eq!(bal(&k, "180600"), dec("2000"));
}

/// GL-141, GL-142: an INR journal contains both a USD bank balance and a USD open item.
#[test]
fn gl_141_142_fx_plan_uses_line_currency() {
    use ledger_kernel::closing::{fx_plan, FxRun};

    let mut k = kernel();
    k.config.accounts.insert(s("109090"), Account::new("Cash in transit: valuation", AccountKind::Gl, true));
    let j = journal(
        "JE",
        DEC1,
        "INR",
        vec![
            JournalLine { currency: Some(s("USD")), ..typed("117010", "1000", "84000") },
            JournalLine { currency: Some(s("USD")), ..typed("118400", "500", "42000") },
            jl("112800", None, "-126000"),
        ],
    );
    ok(&mut k, &plain(j));
    let run = FxRun {
        method: s("INDAS"),
        key_date: DEC31,
        posting_date: None,
        reversal_date: None,
        customers: false,
        vendors: false,
        gl_items: true,
        balances: true,
    };
    let rules = |currency: Option<&str>| {
        [("117010", None), ("118400", Some("109090"))].map(|(account, adjustment)| FxAccountRule {
            account: s(account),
            currency: currency.map(s),
            adjustment: adjustment.map(s),
            gain: s("331500"),
            loss: s("331200"),
        })
    };
    k.config.fx_accounts = rules(Some("INR")).into();
    assert!(fx_plan(&k.config, &k.state, &run).is_empty());
    k.config.fx_accounts = rules(Some("USD")).into();
    let plan = fx_plan(&k.config, &k.state, &run);
    let valuation = |account| {
        Request::FxValuation(FxValuation {
            method: s("INDAS"),
            key_date: DEC31,
            posting_date: None,
            reversal_date: None,
            account: s(account),
            currency: s("USD"),
        })
    };
    assert_eq!(plan, [valuation("117010"), valuation("118400")]);
    // Generic rules also qualify, but an exact match wins even when listed last.
    k.config.fx_accounts = rules(None).map(|rule| FxAccountRule { gain: s("333000"), ..rule }).into();
    assert_eq!(fx_plan(&k.config, &k.state, &run), plan);
    k.config.fx_accounts.extend(rules(Some("USD")));
    let bank = ok(&mut k, &plan[0]);
    assert_eq!(lines(&bank), [l("117010", "0", "1000", "0"), l("331500", "0", "-1000", "0")]);
    let item = ok(&mut k, &plan[1]);
    assert_eq!(lines(&item), [l("109090", "0", "500", "0"), l("331500", "0", "-500", "0")]);
}
