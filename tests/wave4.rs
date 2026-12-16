//! Wave 4: foreign currency valuation, balance carry forward, line-item reports. Expected
//! numbers worked out by hand from the sample rates (USD 83 from April, 84 from 1 Dec, 85 from
//! 10 Dec; EUR 90.1234 INR / 1.085 USD).

use ledger_kernel::closing::{self, FxRun};
use ledger_kernel::reports::{self, ItemStatus, Selection};
use ledger_kernel::sample::{dec, journal};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn s(x: &str) -> String {
    x.to_string()
}

fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn kernel() -> Kernel {
    Kernel::new(sample::config())
}

fn sale(k: &mut Kernel, date: Date, cur: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, cur, &[("180300", Some("C-1"), amount), ("860500", None, &neg)]))
}

fn purchase(k: &mut Kernel, date: Date, cur: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, cur, &[("220900", Some("V-1"), &neg), ("600500", None, amount)]))
}

fn valuation(account: &str, cur: &str, key: Date) -> Request {
    dated_valuation(account, cur, key, None, None)
}

fn dated_valuation(account: &str, cur: &str, key: Date, posting_date: Option<Date>, reversal_date: Option<Date>) -> Request {
    Request::FxValuation(FxValuation { method: s("INDAS"), key_date: key, posting_date, reversal_date, account: s(account), currency: s(cur) })
}

fn pay(date: Date, account: &str, partner: &str, cur: &str, items: Vec<ItemRef>, amount: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: Some((s("111400"), dec(amount))),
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

fn bal(k: &Kernel, a: &str) -> Decimal {
    k.state.balance(a).local
}

fn method(k: &mut Kernel, f: impl FnOnce(&mut FxMethod)) {
    if let Some(m) = k.config.fx_methods.get_mut("INDAS") {
        f(m);
    }
}

fn add_rate(k: &mut Kernel, from: &str, to: &str, valid_from: Date, rate: &str) {
    k.config.rates.push(Rate {
        rate_type: s("M"),
        from: s(from),
        to: s(to),
        valid_from,
        rate: dec(rate),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
}

/// The research's worked example: a USD receivable booked at 83 is valued at the closing
/// rate 85 although it was paid after the key date (V3); the valuation is reversed the next
/// day, and the payment books the realised gain against the original value.
#[test]
fn receivable_valued_reversed_and_realised() {
    let mut k = kernel();
    let inv = sale(&mut k, d(2026, 11, 15), "USD", "1000");
    assert_eq!(inv.lines[0].local, dec("83000"));
    ok(&mut k, &pay(d(2027, 1, 5), "180300", "C-1", "USD", vec![item(&inv, 1)], "1000"));
    assert_eq!(bal(&k, "330900"), dec("-2000"), "realised gain 85,000 - 83,000");

    let v = ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
    assert_eq!(v.date, d(2026, 12, 31));
    assert_eq!(v.reverse_on, Some(d(2027, 1, 1)));
    assert_eq!(bal(&k, "180600"), dec("2000"), "adjustment account, never the reconciliation account");
    assert_eq!(bal(&k, "331500"), dec("-2000"));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO, "the customer account itself is untouched");
    assert_eq!(v.fx_values.len(), 1);
    assert_eq!(v.fx_values[0].diff_local, dec("2000"));
    assert_eq!(v.fx_values[0].diff_group, Decimal::ZERO, "USD item: nothing to value in USD");
    assert!(v.lines.iter().all(|l| l.doc.is_zero()), "only the company currency value changes");

    // The same key date cannot be valued twice while the first run stands.
    assert!(matches!(k.execute(&valuation("180300", "USD", d(2026, 12, 31))), Err(Rejection::AlreadyValued(_))));

    let due = closing::due_reversals(&k.state, d(2027, 1, 1), "02");
    assert_eq!(due.len(), 1);
    let r = ok(&mut k, &due[0]);
    assert_eq!(r.date, d(2027, 1, 1));
    assert_eq!(r.fx_values[0].diff_local, dec("-2000"));
    assert_eq!(bal(&k, "180600"), Decimal::ZERO);
    assert_eq!(bal(&k, "331500"), Decimal::ZERO);
    assert!(closing::due_reversals(&k.state, d(2027, 3, 31), "02").is_empty());
    // After the reversal the run can be repeated (each run is independent).
    ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
}

#[test]
fn valuation_reversal_checks_effective_posting_date() {
    let mut k = kernel();
    sale(&mut k, d(2026, 11, 15), "USD", "1000");
    let key = d(2026, 12, 31);
    let posting = d(2027, 1, 2);
    let request = |on| dated_valuation("180300", "USD", key, Some(posting), on);
    let before = k.state.clone();
    // Both the default (key + 1) and an explicit date can predate a deferred posting.
    for on in [None, Some(key)] {
        assert_eq!(k.execute(&request(on)), Err(Rejection::ReversalBeforeOriginal { original: posting }));
    }
    for invalid in [d(2027, 2, 29), d(i32::MAX, 1, 1)] {
        assert_eq!(k.execute(&request(Some(invalid))), Err(Rejection::BadDate(invalid)));
    }
    assert_eq!(k.state, before);

    let v = ok(&mut k, &request(Some(posting)));
    assert_eq!((v.date, v.reverse_on), (posting, Some(posting)));
    assert_eq!((bal(&k, "180600"), bal(&k, "331500")), (dec("2000"), dec("-2000")));
    let due = closing::due_reversals(&k.state, posting, "02");
    assert_eq!(due.len(), 1);
    let reversal = ok(&mut k, &due[0]);
    assert_eq!(reversal.date, posting);
    assert_eq!((bal(&k, "180600"), bal(&k, "331500")), (Decimal::ZERO, Decimal::ZERO));
}

#[test]
fn balance_valuation_checks_only_scheduled_reversals() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", d(2026, 11, 15), "USD", &[("111400", None, "1000"), ("860500", None, "-1000")]));
    let key = d(2026, 12, 31);
    let request = dated_valuation("111400", "USD", key, None, Some(d(2026, 12, 30)));
    method(&mut k, |m| m.reverse_balances = true);
    assert_eq!(k.execute(&request), Err(Rejection::ReversalBeforeOriginal { original: key }));
    method(&mut k, |m| m.reverse_balances = false);
    let v = ok(&mut k, &request);
    assert_eq!(v.reverse_on, None);
    assert_eq!((bal(&k, "111400"), bal(&k, "331500")), (dec("85000"), dec("-2000")));
}

/// A USD payable at 83 valued at 85 is a loss of 2,000 under every principle but "revalue
/// only"; the receivable's gain is posted only by "always" and "revalue only" (V14).
#[test]
fn valuation_principles() {
    let mut k = kernel();
    purchase(&mut k, d(2026, 11, 15), "USD", "1000");
    sale(&mut k, d(2026, 11, 15), "USD", "1000");
    let key = d(2026, 12, 31);

    method(&mut k, |m| m.principle = FxPrinciple::RevalueOnly);
    assert_eq!(k.execute(&valuation("220900", "USD", key)), Err(Rejection::NothingToValue));
    method(&mut k, |m| m.principle = FxPrinciple::LowestValue);
    assert_eq!(k.execute(&valuation("180300", "USD", key)), Err(Rejection::NothingToValue));
    let v = ok(&mut k, &valuation("220900", "USD", key));
    assert_eq!(bal(&k, "221800"), dec("-2000"));
    assert_eq!(bal(&k, "331200"), dec("2000"), "unrealised loss");
    assert_eq!(v.fx_values[0].diff_local, dec("-2000"));
}

/// Strict lowest value: a loss once taken is not written back by a later, smaller loss.
#[test]
fn strict_lowest_value_keeps_the_bigger_loss() {
    let mut k = kernel();
    add_rate(&mut k, "USD", "INR", d(2026, 12, 20), "83.5");
    purchase(&mut k, d(2026, 11, 15), "USD", "1000");
    method(&mut k, |m| m.principle = FxPrinciple::StrictLowestValue);
    // 5 Dec: rate 84 -> loss 1,000.
    let first = ok(&mut k, &valuation("220900", "USD", d(2026, 12, 5)));
    assert_eq!(first.fx_values[0].diff_local, dec("-1000"));
    for r in closing::due_reversals(&k.state, d(2026, 12, 6), "02") {
        ok(&mut k, &r);
    }
    // 31 Dec: rate 83.5 -> new loss only 500; the 1,000 loss stays.
    let second = ok(&mut k, &valuation("220900", "USD", d(2026, 12, 31)));
    assert_eq!(second.fx_values[0].diff_local, dec("-1000"));
    // Plain lowest value would take the smaller loss.
    let mut k2 = kernel();
    add_rate(&mut k2, "USD", "INR", d(2026, 12, 20), "83.5");
    purchase(&mut k2, d(2026, 11, 15), "USD", "1000");
    method(&mut k2, |m| m.principle = FxPrinciple::LowestValue);
    let v = ok(&mut k2, &valuation("220900", "USD", d(2026, 12, 31)));
    assert_eq!(v.fx_values[0].diff_local, dec("-500"));
}

/// Three currencies: a EUR item is valued in INR and in USD; an INR item only in USD
/// (V5, V29).
#[test]
fn company_and_group_currency_valued_separately() {
    let mut k = kernel();
    add_rate(&mut k, "EUR", "INR", d(2026, 12, 1), "92");
    add_rate(&mut k, "EUR", "USD", d(2026, 12, 1), "1.10");
    let e = sale(&mut k, d(2026, 11, 15), "EUR", "1000");
    assert_eq!((e.lines[0].local, e.lines[0].group), (dec("90123.40"), dec("1085.00")));
    let v = ok(&mut k, &valuation("180300", "EUR", d(2026, 12, 31)));
    assert_eq!(v.fx_values[0].diff_local, dec("1876.60"));
    assert_eq!(v.fx_values[0].diff_group, dec("15.00"));
    assert_eq!(v.lines.len(), 4, "a company-currency pair and a group-currency pair");
    assert_eq!(k.state.balance("180600").group, dec("15.00"));

    let i = sale(&mut k, d(2026, 11, 16), "INR", "83000");
    assert_eq!(i.lines[0].group, dec("1000.00"));
    let v = ok(&mut k, &valuation("180300", "INR", d(2026, 12, 31)));
    assert_eq!(v.fx_values[0].diff_local, Decimal::ZERO);
    assert_eq!(v.fx_values[0].diff_group, dec("-23.53"), "83,000 / 85 = 976.47");
    assert!(v.lines.iter().all(|l| l.local.is_zero()));
}

/// Account level: item differences are forced to the difference of the account total, the
/// rounding gap on the largest item (V17). A minimum difference suppresses small amounts.
#[test]
fn account_level_rounding_and_minimum() {
    let setup = |level: FxLevel| {
        let mut k = kernel();
        add_rate(&mut k, "USD", "INR", d(2026, 12, 31), "84.555");
        sale(&mut k, d(2026, 11, 15), "USD", "100.01");
        sale(&mut k, d(2026, 11, 16), "USD", "100.01");
        method(&mut k, |m| m.level = level);
        k
    };
    let key = d(2026, 12, 31);
    let mut k = setup(FxLevel::Invoice);
    let v = ok(&mut k, &valuation("180300", "USD", key));
    let sum: Decimal = v.fx_values.iter().map(|x| x.diff_local).sum();
    assert_eq!(sum, dec("311.04"), "each 100.01 x 84.555 = 8,456.35 - 8,300.83");

    let mut k = setup(FxLevel::Account);
    let v = ok(&mut k, &valuation("180300", "USD", key));
    let diffs: Vec<Decimal> = v.fx_values.iter().map(|x| x.diff_local).collect();
    assert_eq!(diffs.iter().copied().sum::<Decimal>(), dec("311.03"), "200.02 x 84.555 = 16,912.69 - 16,601.66");
    assert!(diffs.contains(&dec("155.51")) && diffs.contains(&dec("155.52")));

    let mut k = setup(FxLevel::Invoice);
    method(&mut k, |m| m.min_difference = dec("200"));
    assert_eq!(k.execute(&valuation("180300", "USD", key)), Err(Rejection::NothingToValue));
}

/// A foreign-currency bank balance is valued on the account itself and, by default, not
/// reversed: the next run posts only the change (V9, V21, V25).
#[test]
fn bank_balance_valuation() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", d(2026, 11, 15), "USD", &[("111400", None, "1000"), ("860500", None, "-1000")]));
    let v = ok(&mut k, &valuation("111400", "USD", d(2026, 12, 31)));
    assert_eq!(v.reverse_on, None);
    assert_eq!(bal(&k, "111400"), dec("85000"));
    assert_eq!(bal(&k, "331500"), dec("-2000"));
    assert_eq!(k.execute(&valuation("111400", "USD", d(2027, 1, 31))), Err(Rejection::NothingToValue), "already at 85");
    add_rate(&mut k, "USD", "INR", d(2027, 1, 15), "86");
    let v = ok(&mut k, &valuation("111400", "USD", d(2027, 1, 31)));
    assert_eq!(v.fx_values[0].diff_local, dec("1000"));
    assert_eq!(bal(&k, "111400"), dec("86000"));
    // P&L accounts are never balance-valued.
    k.config.fx_accounts.push(FxAccountRule { account: s("860500"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    assert_eq!(k.execute(&valuation("860500", "USD", d(2027, 1, 31))), Err(Rejection::NothingToValue));
}

/// A run lists one request per account and currency; a missing account setting stops only
/// that one (V2, V22).
#[test]
fn run_plan_and_missing_settings() {
    let mut k = kernel();
    sale(&mut k, d(2026, 11, 15), "USD", "1000");
    purchase(&mut k, d(2026, 11, 15), "USD", "500");
    ok(&mut k, &journal("JE", d(2026, 11, 15), "USD", &[("111400", None, "10"), ("600500", None, "-10")]));
    k.config.fx_accounts.retain(|r| r.account != "220900");
    let run = FxRun {
        method: s("INDAS"),
        key_date: d(2026, 12, 31),
        posting_date: None,
        reversal_date: None,
        customers: true,
        vendors: true,
        gl_items: true,
        balances: true,
    };
    let plan = closing::fx_plan(&k.config, &k.state, &run);
    let pairs: Vec<(String, String)> = plan
        .iter()
        .filter_map(|r| match r {
            Request::FxValuation(v) => Some((v.account.clone(), v.currency.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(pairs, vec![(s("111400"), s("USD")), (s("180300"), s("USD")), (s("220900"), s("USD"))]);
    let mut posted = 0;
    let mut failed = vec![];
    for r in &plan {
        match k.execute(r) {
            Ok(_) => posted += 1,
            Err(e) => failed.push(e),
        }
    }
    assert_eq!(posted, 2);
    assert_eq!(failed, vec![Rejection::NoFxAccounts { account: s("220900"), currency: s("USD") }]);
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// The research's carry forward example, with a later audit entry into the old year that
/// changes the opening balance without a new run (C3, C5, C8, C12).
#[test]
fn carry_forward_worked_example() {
    let mut k = kernel();
    ok(
        &mut k,
        &journal(
            "JE",
            d(2026, 6, 1),
            "INR",
            &[("111400", None, "1000000"), ("860500", None, "-1200000"), ("600500", None, "300000"), ("473310", None, "-100000")],
        ),
    );
    ok(&mut k, &journal("JE", d(2026, 6, 2), "USD", &[("111400", None, "100"), ("860500", None, "-100")]));
    let o = closing::carry_forward(&k.config, &k.state, 2027, Some(d(2026, 12, 13))).unwrap_or_else(|e| panic!("{e:?}"));
    let line = |o: &closing::Opening, a: &str, c: &str| o.lines.iter().find(|l| l.account == a && l.currency == c).map(|l| (l.doc, l.local));
    assert_eq!(line(&o, "111400", "INR"), Some((dec("1000000"), dec("1000000"))));
    assert_eq!(line(&o, "111400", "USD"), Some((dec("100"), dec("8300"))), "balance-sheet accounts keep their currency");
    assert_eq!(line(&o, "473310", "INR"), Some((dec("-1008300"), dec("-1008300"))), "-100,000 - 1,200,000 - 8,300 + 300,000");
    assert!(o.lines.iter().all(|l| l.account != "860500" && l.account != "600500"));
    assert_eq!(o.lines.iter().map(|l| l.local).sum::<Decimal>(), Decimal::ZERO);
    assert_eq!(o.warnings.len(), 1, "2027 is after the current fiscal year 2026 (C15)");

    ok(&mut k, &journal("JE", d(2027, 3, 31), "INR", &[("600500", None, "10000"), ("111400", None, "-10000")]));
    let o2 = closing::carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(line(&o2, "111400", "INR"), Some((dec("990000"), dec("990000"))));
    assert_eq!(line(&o2, "473310", "INR"), Some((dec("-998300"), dec("-998300"))));
    assert_ne!(o.hash, o2.hash, "the snapshot hash shows the late change");

    // Trial balance of the new year: openings only.
    let tb = closing::trial_balance(&k.config, &k.state, 2027, d(2027, 4, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    let row = tb.iter().find(|r| r.account == "111400").map(|r| (r.opening, r.closing));
    assert_eq!(row, Some((dec("998300"), dec("998300"))));
}

/// Settings are checked before anything is carried (C4).
#[test]
fn carry_forward_consistency_checks() {
    let k = kernel();
    let mut c = k.config.clone();
    c.retained_earnings.clear();
    assert!(closing::carry_forward(&c, &k.state, 2027, None).is_err());
    let mut c = k.config.clone();
    if let Some(a) = c.accounts.get_mut("473310") {
        a.open_items = true;
    }
    assert_eq!(closing::carry_forward_problems(&c), vec![s("retained earnings account 473310 is managed by open items")]);
    let mut c = k.config.clone();
    if let Some(a) = c.accounts.get_mut("473310") {
        a.pl_type = Some(s("X"));
    }
    assert!(closing::carry_forward_problems(&c).iter().any(|p| p.contains("is a P&L account")));
    assert!(closing::carry_forward_problems(&k.config).is_empty());
}

/// Customer and vendor balances open per partner (C18).
#[test]
fn partner_balances_carried_per_partner() {
    let mut k = kernel();
    sale(&mut k, d(2026, 6, 1), "INR", "5000");
    purchase(&mut k, d(2026, 6, 1), "INR", "700");
    let o = closing::carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let c = o.lines.iter().find(|l| l.account == "180300").map(|l| (l.partner.clone(), l.local));
    assert_eq!(c, Some((Some(s("C-1")), dec("5000"))));
    let v = o.lines.iter().find(|l| l.account == "220900").map(|l| (l.partner.clone(), l.local));
    assert_eq!(v, Some((Some(s("V-1")), dec("-700"))));
}

fn sel(status: ItemStatus) -> Selection {
    Selection {
        account: Some(s("220900")),
        partner: None,
        kind: None,
        status,
        due_from: None,
        due_to: None,
        today: d(2026, 11, 27),
        offset: 0,
        limit: None,
    }
}

/// The research's report example, moved into the sample year: invoice 25 Nov, due 25 Dec
/// (2-10N30), paid 10 Dec (L1, L3, L6, L9, L13).
#[test]
fn line_items_on_key_dates() {
    let mut k = kernel();
    let inv = purchase(&mut k, d(2026, 11, 25), "INR", "1000");
    ok(&mut k, &pay(d(2026, 12, 10), "220900", "V-1", "INR", vec![item(&inv, 1)], "1000"));

    let open = reports::line_items(&k.config, &k.state, &sel(ItemStatus::Open { key_date: Some(d(2026, 11, 30)) })).unwrap_or_default();
    assert_eq!(open.len(), 1, "open on 30 Nov although paid since");
    let r = &open[0];
    assert!(r.open);
    assert_eq!(r.due.as_ref().map(|x| x.net), Some(d(2026, 12, 25)));
    assert_eq!(r.days_overdue, Some(-25));
    assert_eq!(r.discount_pct, Some(dec("2")), "paying today (27 Nov) still earns 2 %");

    let cleared =
        reports::line_items(&k.config, &k.state, &sel(ItemStatus::Cleared { from: d(2026, 12, 1), to: d(2026, 12, 31) })).unwrap_or_default();
    let items: Vec<_> = cleared.iter().filter(|r| r.item == item(&inv, 1)).collect();
    assert_eq!(items.len(), 1);
    assert!(!items[0].open);
    assert_eq!(items[0].days_overdue, Some(-15), "paid 15 days early");
    assert_eq!(items[0].discount_pct, Some(Decimal::ZERO), "paid after the discount period");

    let later = reports::line_items(&k.config, &k.state, &sel(ItemStatus::Open { key_date: Some(d(2026, 12, 20)) })).unwrap_or_default();
    assert!(later.iter().all(|r| r.item != item(&inv, 1)), "cleared before 20 Dec");
    let since = reports::line_items(&k.config, &k.state, &sel(ItemStatus::ClearedSince { key_date: d(2026, 11, 30) })).unwrap_or_default();
    assert!(since.iter().any(|r| r.item == item(&inv, 1)));
    let now = reports::line_items(&k.config, &k.state, &sel(ItemStatus::Open { key_date: None })).unwrap_or_default();
    assert!(now.is_empty());
}

/// Valuated amount, effective rate, interest figure, due-date filter, paging, and accounts
/// without open items (L12, L14, L15, L16).
#[test]
fn line_item_figures() {
    let mut k = kernel();
    let inv = sale(&mut k, d(2026, 11, 15), "USD", "1000");
    ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
    let mut q = sel(ItemStatus::Open { key_date: Some(d(2026, 12, 31)) });
    q.account = Some(s("180300"));
    let rows = reports::line_items(&k.config, &k.state, &q).unwrap_or_default();
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(r.item, item(&inv, 1));
    assert_eq!(r.valuated_local, dec("85000"));
    assert_eq!(r.effective_rate, Some(dec("83")));
    // Due 15 Dec, 16 days overdue on 31 Dec: 16 x 83,000 / 36,500 = 36.38.
    assert_eq!(r.days_overdue, Some(16));
    assert_eq!(r.interest_figure, Some(dec("36.38")));
    for rv in closing::due_reversals(&k.state, d(2027, 1, 1), "02") {
        ok(&mut k, &rv);
    }
    q.status = ItemStatus::Open { key_date: Some(d(2027, 1, 1)) };
    let rows = reports::line_items(&k.config, &k.state, &q).unwrap_or_default();
    assert_eq!(rows[0].valuated_local, dec("83000"), "valuation reversed on 1 Jan");

    sale(&mut k, d(2026, 11, 20), "INR", "10");
    q.due_from = Some(d(2026, 12, 16));
    let rows = reports::line_items(&k.config, &k.state, &q).unwrap_or_default();
    assert_eq!(rows.len(), 1, "only the 20 Nov invoice is due after 16 Dec");
    q.due_from = None;
    q.offset = 1;
    q.limit = Some(1);
    let rows = reports::line_items(&k.config, &k.state, &q).unwrap_or_default();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].date, d(2026, 11, 20));

    let mut g = sel(ItemStatus::All { from: d(2026, 11, 1), to: d(2026, 11, 30) });
    g.account = Some(s("860500"));
    let rows = reports::line_items(&k.config, &k.state, &g).unwrap_or_default();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.due.is_none() && !r.open));
    g.status = ItemStatus::Open { key_date: None };
    assert!(reports::line_items(&k.config, &k.state, &g).unwrap_or_default().is_empty());
}
