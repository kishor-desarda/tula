//! Wave 2: open items and clearing, payment terms, payment run, block release, automatic
//! clearing, bank statement, credit check, interest. Expected numbers worked out by hand.

use ledger_kernel::bank::{self, Match, Statement, StatementLine};
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion, ExceptionReason, PaymentRun};
use ledger_kernel::sample::{self, dec, journal, receipt};
use ledger_kernel::*;
use std::collections::BTreeMap;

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

/// Customer invoice: line 1 = customer item.
fn sale(k: &mut Kernel, date: Date, cur: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, cur, &[("180300", Some("C-1"), amount), ("860500", None, &neg)]))
}

/// Vendor invoice without order: line 1 = vendor item.
fn purchase(k: &mut Kernel, date: Date, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, "INR", &[("220900", Some("V-1"), &neg), ("600500", None, amount)]))
}

fn clearing(date: Date, account: &str, partner: &str, items: Vec<ItemRef>, bank: Option<&str>, mode: ClearingMode) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: bank.map(|a| (s("111400"), dec(a))),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

fn with(mut r: Request, f: impl FnOnce(&mut Clearing)) -> Request {
    if let Request::Clearing(c) = &mut r {
        f(c);
    }
    r
}

type Row = (LineRole, String, rust_decimal::Decimal, rust_decimal::Decimal);

fn lines(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local)).collect()
}

fn row(role: LineRole, acc: &str, doc: &str, local: &str) -> Row {
    (role, s(acc), dec(doc), dec(local))
}

// ---------------------------------------------------------------- payment terms

#[test]
fn eom15_day_limits_fixed_day_and_month_end() {
    // Worked example: up to the 15th -> end of this month; after -> end of next month;
    // 2 % in 10 days, net 30.
    let mut c = sample::config();
    let e = |up_to_day, add_months| TermEntry {
        up_to_day,
        fixed_day: Some(31),
        add_months,
        discount1: Some((10, dec("2"))),
        discount2: None,
        net_days: 30,
    };
    c.payment_terms.insert(
        s("EOM15"),
        PaymentTerm {
            description: s("EOM15"),
            baseline: BaselineRule::DocumentDate,
            entries: vec![e(15, 0), e(31, 1)],
            customers_only: false,
            vendors_only: false,
            payment_block: false,
        },
    );
    let x = terms::due_dates(&c, "EOM15", d(2027, 2, 20)).expect("dates");
    assert_eq!((x.baseline, x.discount1.map(|t| t.0), x.net), (d(2027, 3, 31), Some(d(2027, 4, 10)), d(2027, 4, 30)));
    let y = terms::due_dates(&c, "EOM15", d(2027, 2, 14)).expect("dates");
    assert_eq!((y.baseline, y.discount1.map(|t| t.0), y.net), (d(2027, 2, 28), Some(d(2027, 3, 10)), d(2027, 3, 30)));
    // A term restricted to vendors cannot be used on a customer line (PT9).
    c.payment_terms.get_mut("EOM15").expect("term").vendors_only = true;
    let mut r = journal("JE", d(2026, 5, 10), "INR", &[("180300", Some("C-1"), "100"), ("860500", None, "-100")]);
    if let Request::Journal(j) = &mut r {
        if let Some(l) = j.lines.first_mut() {
            l.terms = Some(s("EOM15"));
        }
    }
    assert_eq!(post(&c, &State::default(), &r).err(), Some(Rejection::TermNotAllowed { terms: s("EOM15"), kind: AccountKind::Customer }));
}

/// Issue 197: a term with discount tiers but no net days is due net on its last discount day.
/// "2 % within 14 days", baseline 1 June 2026: discount and net 15 June. "3 % 10 days / 1 % 30
/// days": net 1 July (the second tier). A term with net days keeps them.
#[test]
fn issue_197_net_due_date_from_discount_days_without_net_days() {
    let mut c = sample::config();
    let term = |discount1, discount2| PaymentTerm {
        description: s("discount only"),
        baseline: BaselineRule::DocumentDate,
        entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1, discount2, net_days: 0 }],
        customers_only: false,
        vendors_only: false,
        payment_block: false,
    };
    c.payment_terms.insert(s("T14"), term(Some((14, dec("2"))), None));
    c.payment_terms.insert(s("T1030"), term(Some((10, dec("3"))), Some((30, dec("1")))));
    let x = terms::due_dates(&c, "T14", d(2026, 6, 1)).expect("dates");
    assert_eq!((x.discount1, x.net), (Some((d(2026, 6, 15), dec("2"))), d(2026, 6, 15)));
    let y = terms::due_dates(&c, "T1030", d(2026, 6, 1)).expect("dates");
    assert_eq!((y.discount1.map(|t| t.0), y.discount2.map(|t| t.0), y.net), (Some(d(2026, 6, 11)), Some(d(2026, 7, 1)), d(2026, 7, 1)));
    let z = terms::due_dates(&c, "2-10N30", d(2026, 6, 1)).expect("dates");
    assert_eq!(z.net, d(2026, 7, 1));
    // An invoice on the discount-only term is not overdue before its discount date.
    let mut k = Kernel::new(c);
    let mut r = journal("JE", d(2026, 6, 1), "INR", &[("180300", Some("C-1"), "1000"), ("860500", None, "-1000")]);
    if let Request::Journal(j) = &mut r {
        if let Some(l) = j.lines.first_mut() {
            l.terms = Some(s("T14"));
        }
    }
    let inv = ok(&mut k, &r);
    assert_eq!(terms::item_due(&k.config, &k.state, &item(&inv, 1)).expect("due").net, d(2026, 6, 15));
}

#[test]
fn credit_memo_without_reference_is_due_at_once_with_reference_follows_invoice() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "1000");
    let cm = ok(&mut k, &journal("JE", d(2026, 5, 12), "INR", &[("180300", Some("C-1"), "-100"), ("860500", None, "100")]));
    let free = terms::item_due(&k.config, &k.state, &item(&cm, 1)).expect("due");
    assert_eq!((free.net, free.discount1), (d(2026, 5, 12), None));
    let mut r = journal("JE", d(2026, 5, 12), "INR", &[("180300", Some("C-1"), "-100"), ("860500", None, "100")]);
    if let Request::Journal(j) = &mut r {
        if let Some(l) = j.lines.first_mut() {
            l.invoice_ref = Some(item(&inv, 1));
        }
    }
    let cm2 = ok(&mut k, &r);
    let linked = terms::item_due(&k.config, &k.state, &item(&cm2, 1)).expect("due");
    assert_eq!(linked.net, d(2026, 6, 9)); // invoice 10 May + 30
}

// ---------------------------------------------------------------- clearing

#[test]
fn short_payment_within_tolerance_is_absorbed_into_discount() {
    // Invoice 1,18,000 on 10 May; 2 % within 10 days = 2,360. Paid 1,15,500 on 20 May.
    // Difference 1,18,000 - 1,15,500 - 2,360 = 140 loss: within 1,000 and 0.5 %, and within
    // the discount adjustment of 200 -> the discount line becomes 2,500 (CL10).
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "118000");
    let p = ok(&mut k, &clearing(d(2026, 5, 20), "180300", "C-1", vec![item(&inv, 1)], Some("115500"), ClearingMode::Full));
    assert_eq!(
        lines(&p),
        vec![
            row(LineRole::Payment, "111400", "115500", "115500"),
            row(LineRole::Clearing, "180300", "-118000", "-118000"),
            row(LineRole::Discount, "564900", "2500", "2500"),
        ]
    );
    assert_eq!(p.clearing_date, Some(d(2026, 5, 20)));
    assert!(k.state.open.is_empty());
    assert_eq!(k.state.balance("180300").local, dec("0"));
}

#[test]
fn outside_tolerance_is_refused_and_residual_item_carries_the_rest() {
    // Paid 1,14,000: difference 1,18,000 - 1,14,000 - 2,360 = 1,640 > 1,000 -> refused.
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "118000");
    let full = clearing(d(2026, 5, 20), "180300", "C-1", vec![item(&inv, 1)], Some("114000"), ClearingMode::Full);
    assert_eq!(k.execute(&full).err(), Some(Rejection::OutsideTolerance { difference: dec("1640.00"), limit: dec("1000") }));
    // Residual: nothing is written off and no discount is taken; the rest (4,000) is a new
    // item referring to the invoice, with the invoice's terms and baseline (CL17).
    let res = with(full, |c| c.mode = ClearingMode::Residual);
    let p = ok(&mut k, &res);
    let r = p.lines.iter().find(|l| l.role == LineRole::Customer).expect("residual");
    assert_eq!(
        (r.doc, r.invoice_ref.clone(), r.terms.clone(), r.baseline),
        (dec("4000"), Some(item(&inv, 1)), Some(s("2-10N30")), Some(d(2026, 5, 10)))
    );
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![item(&p, r.no)]);
}

#[test]
fn vendor_overpayment_gain_goes_to_the_gain_account() {
    // Vendor invoice 50,000 on 1 Jun, paid 49,990 on 25 Jun (no discount after 10 days):
    // the balancing line is a credit of 10 = gain -> credit account of the key.
    let mut k = Kernel::new(sample::config());
    let inv = purchase(&mut k, d(2026, 6, 1), "50000");
    let p = ok(&mut k, &clearing(d(2026, 6, 25), "220900", "V-1", vec![item(&inv, 1)], Some("49990"), ClearingMode::Full));
    assert_eq!(
        lines(&p),
        vec![
            row(LineRole::Payment, "111400", "-49990", "-49990"),
            row(LineRole::Clearing, "220900", "50000", "50000"),
            row(LineRole::PaymentDifference, "408010", "-10", "-10"),
        ]
    );
}

#[test]
fn reason_code_gives_account_and_text() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 7, 1), "INR", "10000");
    let r = with(clearing(d(2026, 8, 15), "180300", "C-1", vec![item(&inv, 1)], Some("9950"), ClearingMode::Full), |c| c.reason = Some(s("BC")));
    let p = ok(&mut k, &r);
    let l = p.lines.iter().find(|l| l.role == LineRole::PaymentDifference).expect("difference");
    assert_eq!((l.account.as_str(), l.doc, l.text.as_deref()), ("621100", dec("50"), Some("Bank charges")));
    let bad = with(clearing(d(2026, 8, 15), "180300", "C-1", vec![], Some("1"), ClearingMode::OnAccount), |c| c.reason = Some(s("ZZ")));
    assert_eq!(k.execute(&bad).err(), Some(Rejection::UnknownReason(s("ZZ"))));
}

#[test]
fn partial_payment_then_final_clearing_and_clearing_date_is_latest() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 6, 10), "INR", "10000");
    // Partial payment dated before the invoice was even posted: allowed as an open item.
    let part = ok(&mut k, &clearing(d(2026, 6, 5), "180300", "C-1", vec![item(&inv, 1)], Some("4000"), ClearingMode::Partial));
    let pl = part.lines.iter().find(|l| l.role == LineRole::Customer).expect("payment item");
    assert_eq!((pl.doc, pl.invoice_ref.clone()), (dec("-4000"), Some(item(&inv, 1))));
    assert_eq!(k.state.open.len(), 2);
    // Final payment on 30 Jun (no discount): clears both; clearing date = 30 Jun.
    let fin = ok(&mut k, &clearing(d(2026, 6, 30), "180300", "C-1", vec![item(&inv, 1), item(&part, pl.no)], Some("6000"), ClearingMode::Full));
    assert!(k.state.open.is_empty());
    assert_eq!(fin.clearing_date, Some(d(2026, 6, 30)));
    // An offset dated before the invoice gets the invoice's date as clearing date (CL21).
    let inv2 = sale(&mut k, d(2026, 7, 20), "INR", "500");
    let cm = ok(&mut k, &journal("JE", d(2026, 7, 1), "INR", &[("180300", Some("C-1"), "-500"), ("860500", None, "500")]));
    let off = with(clearing(d(2026, 7, 2), "180300", "C-1", vec![item(&inv2, 1), item(&cm, 1)], None, ClearingMode::Full), |c| {
        c.discount_override = vec![(item(&inv2, 1), dec("0")), (item(&cm, 1), dec("0"))]
    });
    let o = ok(&mut k, &off);
    assert_eq!((o.lines.len(), o.clearing_date), (0, Some(d(2026, 7, 20))));
}

#[test]
fn foreign_currency_clearing_posts_realised_exchange_gain() {
    // USD 1,000 invoiced at 83 (83,000 INR), paid at 85 (85,000 INR): gain 2,000 in INR, none
    // in USD (group currency = document currency).
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 11, 15), "USD", "1000");
    let r = with(clearing(d(2026, 12, 12), "180300", "C-1", vec![item(&inv, 1)], Some("1000"), ClearingMode::Full), |c| c.currency = s("USD"));
    let p = ok(&mut k, &r);
    assert_eq!(
        lines(&p),
        vec![
            row(LineRole::Payment, "111400", "1000.00", "85000.00"),
            row(LineRole::Clearing, "180300", "-1000.00", "-83000.00"),
            row(LineRole::ExchangeRealised, "330900", "0", "-2000.00"),
        ]
    );
}

#[test]
fn reversing_a_clearing_reopens_and_a_cleared_invoice_cannot_be_reversed() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "118000");
    let p = ok(&mut k, &clearing(d(2026, 5, 20), "180300", "C-1", vec![item(&inv, 1)], Some("115500"), ClearingMode::Full));
    let rev_inv = Request::Reversal(Reversal { date: d(2026, 5, 25), document: inv.number.clone(), reason: s("02") });
    assert_eq!(k.execute(&rev_inv).err(), Some(Rejection::ItemCleared { item: item(&inv, 1), by: p.number.clone() }));
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 5, 25), document: p.number.clone(), reason: s("02") }));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![item(&inv, 1)]);
    // Now the invoice itself can be reversed; it is cleared against its mirror.
    let r = ok(&mut k, &rev_inv);
    assert!(k.state.open.is_empty());
    assert_eq!(k.state.cleared.get(&item(&inv, 1)).map(|x| x.0.clone()), Some(r.number));
}

#[test]
fn clearing_checks_items() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "1000");
    let other = purchase(&mut k, d(2026, 5, 10), "1000");
    let c1 = clearing(d(2026, 5, 30), "180300", "C-1", vec![item(&inv, 1), item(&inv, 1)], Some("1000"), ClearingMode::Full);
    assert_eq!(k.execute(&c1).err(), Some(Rejection::ItemMismatch { item: item(&inv, 1), reason: "listed twice" }));
    let c2 = clearing(d(2026, 5, 30), "180300", "C-1", vec![item(&other, 1)], Some("1000"), ClearingMode::Full);
    assert_eq!(k.execute(&c2).err(), Some(Rejection::ItemMismatch { item: item(&other, 1), reason: "other account" }));
    let c3 = clearing(d(2026, 5, 30), "180300", "C-1", vec![item(&inv, 2)], Some("1000"), ClearingMode::Full);
    assert_eq!(k.execute(&c3).err(), Some(Rejection::ItemNotOpen(item(&inv, 2))));
    let c4 = clearing(d(2026, 5, 30), "860500", "C-1", vec![], Some("1000"), ClearingMode::OnAccount);
    assert_eq!(k.execute(&c4).err(), Some(Rejection::NotOpenItemAccount(s("860500"))));
    let c5 =
        with(clearing(d(2026, 5, 30), "180300", "C-1", vec![item(&inv, 1)], Some("980"), ClearingMode::Full), |c| c.user_group = Some(s("nobody")));
    assert_eq!(k.execute(&c5).err(), Some(Rejection::NoToleranceGroup(s("user group 'nobody'"))));
    // Discount above what the user may grant (3 %).
    let c6 = with(clearing(d(2026, 5, 15), "180300", "C-1", vec![item(&inv, 1)], Some("950"), ClearingMode::Full), |c| {
        c.discount_override = vec![(item(&inv, 1), dec("5"))]
    });
    assert_eq!(k.execute(&c6).err(), Some(Rejection::DiscountTooHigh { pct: dec("5"), max: dec("3") }));
}

// ---------------------------------------------------------------- blocks, payment run

#[test]
fn quantity_block_stops_payment_until_goods_arrive_then_run_pays_with_discount() {
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2026, 11, 1), "PO-I", "M-100", "P1", "10", "600", "INR"));
    let inv = ok(&mut k, &sample::invoice(d(2026, 11, 2), "PO-I", "12", "7200"));
    let vi = inv.lines.iter().find(|l| l.role == LineRole::Vendor).expect("vendor line");
    let it = item(&inv, vi.no);
    assert_eq!(k.state.blocks_of(&it), &[BlockReason::Quantity]);
    // Manual payment of a blocked item is refused (PY9).
    let manual = clearing(d(2026, 11, 3), "220900", "V-1", vec![it.clone()], Some("7056"), ClearingMode::Full);
    assert_eq!(k.execute(&manual).err(), Some(Rejection::PaymentBlocked(it.clone())));
    // Run 6 Nov, next run 13 Nov: the 2 % deadline (12 Nov) would be missed -> due, but
    // blocked -> exception that says the discount is at stake (PY10).
    let run = |date, next| PaymentRun { date, next_date: next, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None };
    let p1 = payments::proposal(&k.config, &k.state, &run(d(2026, 11, 6), d(2026, 11, 13))).expect("proposal");
    assert!(p1.payments.is_empty());
    assert_eq!(p1.exceptions.first().map(|e| e.reason), Some(ExceptionReason::Blocked { discount_lost: true }));
    // Not yet received: automatic release finds nothing.
    assert!(payments::auto_release(&k.state, d(2026, 11, 6), false).expect("release").is_empty());
    ok(&mut k, &receipt(d(2026, 11, 7), "PO-I", "M-100", "P1", "2", "600", "INR"));
    let rel = payments::auto_release(&k.state, d(2026, 11, 7), false).expect("release");
    assert_eq!(rel.len(), 1);
    let chg = ok(&mut k, rel.first().expect("one"));
    assert!(chg.lines.is_empty() && chg.number.starts_with("CH"));
    assert!(k.state.blocks_of(&it).is_empty());
    // Paid: 7,200 - 2 % = 7,056 by NEFT from 111400; discount received 144.
    let r = run(d(2026, 11, 8), d(2026, 11, 13));
    let p2 = payments::proposal(&k.config, &k.state, &r).expect("proposal");
    let pay = p2.payments.first().expect("payment");
    assert_eq!((pay.amount, pay.discount, pay.method.as_deref()), (dec("7056.00"), dec("-144.00"), Some("NEFT")));
    let reqs = payments::payment_requests(&k.config, &r, &p2);
    let doc = ok(&mut k, reqs.first().expect("request"));
    assert_eq!(
        lines(&doc),
        vec![
            row(LineRole::Payment, "111400", "-7056.00", "-7056.00"),
            row(LineRole::Clearing, "220900", "7200.00", "7200.00"),
            row(LineRole::Discount, "952400", "-144.00", "-144.00"),
        ]
    );
}

#[test]
fn run_dates_follow_tolerance_days_and_minimum_discount() {
    // Worked example PY2: tolerance 2 days; baseline 1 Apr, 2 % by 11 Apr, net 1 May.
    let mut c = sample::config();
    c.payment_tolerance_days = 2;
    c.min_discount_pct = Some(dec("1"));
    let dates = terms::due_dates(&c, "2-10N30", d(2026, 4, 1)).expect("dates");
    let run = |date, next| PaymentRun { date, next_date: next, methods: vec![], doc_type: s("PY"), accounts: vec![], user_group: None };
    assert_eq!(payments::due_in_run(&c, &dates, &run(d(2026, 4, 5), d(2026, 4, 12))), None);
    assert_eq!(payments::due_in_run(&c, &dates, &run(d(2026, 4, 12), d(2026, 4, 19))), Some(dec("2")));
    c.min_discount_pct = Some(dec("3"));
    assert_eq!(payments::due_in_run(&c, &dates, &run(d(2026, 4, 12), d(2026, 4, 19))), None);
    assert_eq!(payments::due_in_run(&c, &dates, &run(d(2026, 4, 26), d(2026, 5, 4))), Some(dec("0")));
    c.always_max_discount = true;
    assert_eq!(payments::due_in_run(&c, &dates, &run(d(2026, 4, 12), d(2026, 4, 19))), Some(dec("2")));
}

#[test]
fn change_documents_block_release_and_baseline() {
    let mut k = Kernel::new(sample::config());
    let inv = purchase(&mut k, d(2026, 6, 1), "1000");
    let it = item(&inv, 1);
    let ch = |release: Vec<BlockReason>, block: Vec<BlockReason>, baseline| {
        Request::ChangeItem(ChangeItem { date: d(2026, 6, 3), item: it.clone(), release, block, baseline, user: s("anita") })
    };
    assert_eq!(
        k.execute(&ch(vec![], vec![BlockReason::Price], None)).err(),
        Some(Rejection::ItemMismatch { item: it.clone(), reason: "only a manual block can be set by hand" })
    );
    assert_eq!(
        k.execute(&ch(vec![BlockReason::Manual], vec![], None)).err(),
        Some(Rejection::ItemMismatch { item: it.clone(), reason: "block not set" })
    );
    assert_eq!(k.execute(&ch(vec![], vec![], None)).err(), Some(Rejection::NothingToChange));
    let c1 = ok(&mut k, &ch(vec![], vec![BlockReason::Manual], Some(d(2026, 6, 20))));
    assert_eq!(k.state.blocks_of(&it), &[BlockReason::Manual]);
    assert_eq!(terms::item_due(&k.config, &k.state, &it).expect("due").net, d(2026, 7, 20));
    ok(&mut k, &ch(vec![BlockReason::Manual], vec![], None));
    assert!(k.state.blocks_of(&it).is_empty());
    let rev = Request::Reversal(Reversal { date: d(2026, 6, 3), document: c1.number.clone(), reason: s("02") });
    assert!(matches!(k.execute(&rev).err(), Some(Rejection::ReversalBlocked { .. })));
}

// ---------------------------------------------------------------- automatic clearing, bank

#[test]
fn automatic_clearing_by_assignment() {
    let mut k = Kernel::new(sample::config());
    let jl = |a: &str, p: Option<&str>, amt: &str, asg: &str| JournalLine {
        account: s(a),
        partner: p.map(s),
        amount: dec(amt),
        assignment: Some(s(asg)).filter(|x| !x.is_empty()),
        ..Default::default()
    };
    let j = |date, lines| {
        Request::Journal(Journal {
            doc_type: s("JE"),
            date,
            currency: s("INR"),
            text: String::new(),
            lines,
            import: false,
            reference: None,
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        })
    };
    ok(&mut k, &j(d(2026, 5, 1), vec![jl("180300", Some("C-1"), "1000", "A1"), jl("860500", None, "-1000", "")]));
    ok(&mut k, &j(d(2026, 5, 9), vec![jl("180300", Some("C-1"), "-1000", "A1"), jl("860500", None, "1000", "")]));
    ok(&mut k, &j(d(2026, 5, 9), vec![jl("180300", Some("C-1"), "-300", "B7"), jl("860500", None, "300", "")]));
    let a = AutoClear {
        doc_type: s("AJ"),
        date: None,
        with_tolerance: false,
        rules: vec![AutoClearRule { from_account: s("180300"), to_account: s("180300"), criteria: vec![Criterion::Assignment] }],
    };
    let (reqs, skipped) = payments::auto_clear(&k.state, &a).expect("auto clear");
    assert_eq!((reqs.len(), skipped.len()), (1, 0));
    let doc = ok(&mut k, reqs.first().expect("one"));
    assert_eq!((doc.lines.len(), doc.clears.len(), doc.clearing_date), (0, 2, Some(d(2026, 5, 9))));
    assert_eq!(k.state.open.len(), 1); // B7 has no partner item
}

#[test]
fn bank_statement_finds_our_invoice_number_and_clears() {
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "118000");
    let st = |closing: &str, code: &str| Statement {
        id: s("HDFC-0042"),
        bank_account: s("111400"),
        currency: s("INR"),
        date: d(2026, 5, 20),
        opening: dec("0"),
        closing: dec(closing),
        lines: vec![StatementLine {
            code: s(code),
            amount: dec("115500"),
            note: format!("INV {} PO 4500001 PIN 411001", inv.number),
            partner_bank: None,
            ..Default::default()
        }],
        user_group: None,
    };
    assert_eq!(
        bank::interpret(&k.config, &k.state, &st("115000", "NEFT"), None).err(),
        Some(Rejection::StatementMismatch { expected: dec("115000"), got: dec("115500") })
    );
    assert_eq!(bank::interpret(&k.config, &k.state, &st("115500", "XYZ"), None).err(), Some(Rejection::UnmappedBankCodes(vec![s("XYZ+")])));
    assert_eq!(
        bank::interpret(&k.config, &k.state, &st("115500", "NEFT"), Some(dec("5"))).err(),
        Some(Rejection::StatementMismatch { expected: dec("5"), got: dec("0") })
    );
    let out = bank::interpret(&k.config, &k.state, &st("115500", "NEFT"), Some(dec("0"))).expect("interpreted");
    let x = out.first().expect("line");
    assert_eq!(x.matched, Match::Document);
    ok(&mut k, &x.bank_posting);
    let c = ok(&mut k, x.clearing.as_ref().expect("clearing"));
    assert_eq!(c.lines.iter().find(|l| l.role == LineRole::Discount).map(|l| l.doc), Some(dec("2500")));
    // The two bank clearing lines carry the statement line as assignment and clear each other.
    let a = AutoClear {
        doc_type: s("AJ"),
        date: None,
        with_tolerance: false,
        rules: vec![AutoClearRule { from_account: s("123600"), to_account: s("124800"), criteria: vec![Criterion::Assignment] }],
    };
    let (reqs, _) = payments::auto_clear(&k.state, &a).expect("auto");
    for r in &reqs {
        ok(&mut k, r);
    }
    assert!(k.state.open.is_empty());
    // Unknown note but known payer bank account and nothing of that amount: on account.
    let s2 = Statement {
        id: s("HDFC-0043"),
        opening: dec("115500"),
        closing: dec("117500"),
        lines: vec![StatementLine {
            code: s("NEFT"),
            amount: dec("2000"),
            note: s("advance"),
            partner_bank: Some(s("50100012345678/HDFC0000001")),
            ..Default::default()
        }],
        ..st("0", "NEFT")
    };
    let out = bank::interpret(&k.config, &k.state, &s2, Some(dec("115500"))).expect("interpreted");
    assert_eq!(out.first().map(|x| x.matched), Some(Match::OnAccount));
}

// ---------------------------------------------------------------- credit, interest

#[test]
fn credit_limit_with_seasonal_increase() {
    // Limit 10,00,000, +20 % from 1 Apr to 30 Jun. Receivables 9,50,000, new order 1,80,000.
    let mut c = sample::config();
    if let Some(cd) = c.partners.get_mut("C-1").and_then(|p| p.credit.as_mut()) {
        cd.limit = dec("1000000");
        cd.seasonal = Some((dec("20"), d(2026, 4, 1), d(2026, 6, 30)));
    }
    let mut k = Kernel::new(c);
    sale(&mut k, d(2026, 5, 1), "INR", "950000");
    assert_eq!(credit::check(&k.config, &k.state, "C-1", dec("180000"), d(2026, 5, 10)).expect("ok"), vec![]);
    let warn = credit::check(&k.config, &k.state, "C-1", dec("180000"), d(2026, 7, 10)).expect("warning only");
    assert_eq!(warn.first().map(|m| m.rule.as_str()), Some("CR5"));
    if let Some(cd) = k.config.partners.get_mut("C-1").and_then(|p| p.credit.as_mut()) {
        cd.risk_category = Some(s("HIGH"));
    }
    assert!(matches!(credit::check(&k.config, &k.state, "C-1", dec("180000"), d(2026, 7, 10)), Err(Rejection::Validation(_))));
    if let Some(cd) = k.config.partners.get_mut("C-1").and_then(|p| p.credit.as_mut()) {
        cd.blocked = true;
    }
    let e = credit::check(&k.config, &k.state, "C-1", dec("1"), d(2026, 5, 10));
    assert!(matches!(e, Err(Rejection::Validation(m)) if m.first().map(|x| x.rule.as_str()) == Some("CR7")));
    let e = credit::check(&k.config, &k.state, "NEW", dec("1"), d(2026, 5, 10));
    assert!(matches!(e, Err(Rejection::Validation(m)) if m.first().map(|x| x.rule.as_str()) == Some("CR1")));
}

#[test]
fn interest_day_counts_year_base_and_rate_changes() {
    // 2,00,000 from 15 Dec 2027 to 14 Jan 2028 at 18 %, actual/actual: 30 days, 14 of them in
    // a leap year -> base 365 + 14/30; interest = 2,00,000 x 30 x 18 / (100 x 365.4667) = 2,955.13.
    let t = |dc, rates: Vec<(Date, &str)>| InterestTerms {
        day_count: dc,
        rates: rates.into_iter().map(|(x, r)| (x, dec(r))).collect(),
        tolerance_days: 0,
        minimum_amount: None,
        only_debit_items: true,
        compounding: None,
    };
    let aa = t(DayCount::ActualActual, vec![(d(2020, 1, 1), "18")]);
    assert_eq!(interest::interest(&aa, dec("200000"), d(2027, 12, 15), d(2028, 1, 14)).expect("i").round_dp(2), dec("2955.13"));
    assert_eq!(interest::day_count(DayCount::Thirty360, d(2026, 1, 31), d(2026, 3, 31)), 60);
    // Rate 10 % to 30 Jun, 12 % from 1 Jul, actual/365, 36,500 from 20 Jun to 10 Jul:
    // 10 days x 10 % = 100, 10 days x 12 % = 120.
    let ch = t(DayCount::Actual365, vec![(d(2026, 1, 1), "10"), (d(2026, 7, 1), "12")]);
    assert_eq!(interest::interest(&ch, dec("36500"), d(2026, 6, 20), d(2026, 7, 10)).expect("i"), dec("220"));
    let none = t(DayCount::Actual365, vec![(d(2027, 1, 1), "10")]);
    assert_eq!(interest::interest(&none, dec("100"), d(2026, 6, 20), d(2026, 7, 10)).err(), Some(Rejection::NoInterestRate(d(2026, 6, 21))));
}

/// Issue #249 (APAR-172): 30-day months follow 30E with the end-of-February rule; actual/360
/// and 30-day months over a 365/366 base are available.
#[test]
fn issue_249_thirty_e_day_count_and_new_bases() {
    use ledger_kernel::interest::{day_count, year_base};
    let t = |dc, rate: &str| InterestTerms {
        day_count: dc,
        rates: vec![(d(2020, 1, 1), dec(rate))],
        tolerance_days: 0,
        minimum_amount: None,
        only_debit_items: true,
        compounding: None,
    };
    // 15 Jan -> 31 Mar: 31 Mar counts as 30: 2 x 30 + (30 - 15) = 75 (the US rule gave 76).
    assert_eq!(day_count(DayCount::Thirty360, d(2027, 1, 15), d(2027, 3, 31)), 75);
    // 28 Feb 2027 is the last day of February: counts as 30; to 31 Mar = 30 + (30 - 30) = 30.
    assert_eq!(day_count(DayCount::Thirty360, d(2027, 2, 28), d(2027, 3, 31)), 30);
    // In a leap year 28 Feb is not the last day: 30 + (30 - 28) = 32; 29 Feb counts as 30.
    assert_eq!(day_count(DayCount::Thirty360, d(2028, 2, 28), d(2028, 3, 31)), 32);
    assert_eq!(day_count(DayCount::Thirty360, d(2028, 2, 29), d(2028, 3, 31)), 30);
    // The end date on the last day of February counts as 30 too: 31 Jan -> 28 Feb 2027 = 30.
    assert_eq!(day_count(DayCount::Thirty360, d(2027, 1, 31), d(2027, 2, 28)), 30);
    // Actual/360: 1 Jun -> 1 Jul 2026 = 30 actual days; 36,000 x 30 x 12 / (100 x 360) = 360.
    assert_eq!(day_count(DayCount::Actual360, d(2026, 6, 1), d(2026, 7, 1)), 30);
    assert_eq!(interest::interest(&t(DayCount::Actual360, "12"), dec("36000"), d(2026, 6, 1), d(2026, 7, 1)).expect("i"), dec("360"));
    // 30-day months over 366 in a leap year: 15 Jan -> 31 Mar 2028 = 75 days;
    // 36,600 x 75 x 10 / (100 x 366) = 750.
    assert_eq!(year_base(DayCount::Thirty365, d(2028, 1, 15), d(2028, 3, 31)).expect("b"), dec("366"));
    assert_eq!(interest::interest(&t(DayCount::Thirty365, "10"), dec("36600"), d(2028, 1, 15), d(2028, 3, 31)).expect("i"), dec("750"));
    // Across years the base is blended: 30 Nov 2027 -> 31 Jan 2028 = 60 days (30E), 30 of
    // them in 2028 (a leap year): 365 + 30 / 60 = 365.5. 73,100 x 60 x 10 / (100 x 365.5) = 1,200.
    assert_eq!(day_count(DayCount::Thirty365, d(2027, 11, 30), d(2028, 1, 31)), 60);
    assert_eq!(year_base(DayCount::Thirty365, d(2027, 11, 30), d(2028, 1, 31)).expect("b"), dec("365.5"));
    assert_eq!(interest::interest(&t(DayCount::Thirty365, "10"), dec("73100"), d(2027, 11, 30), d(2028, 1, 31)).expect("i"), dec("1200"));
    // Actual/365 stays as a kernel option (fixed 365 also in a leap year): 36,500 x 30 x 10 /
    // (100 x 365) = 300 for 1 Jun -> 1 Jul 2028.
    assert_eq!(interest::interest(&t(DayCount::Actual365, "10"), dec("36500"), d(2028, 6, 1), d(2028, 7, 1)).expect("i"), dec("300"));
}

#[test]
fn interest_run_on_overdue_customer_items() {
    // Invoice 10,000 on 10 May, net due 9 Jun; key date 9 Jul = 30 days at 18 %, 2026 not a
    // leap year: 10,000 x 30 x 18 / 36,500 = 147.95. A credit memo is skipped (debit items
    // only); a later run continues from the last date.
    let mut k = Kernel::new(sample::config());
    let inv = sale(&mut k, d(2026, 5, 10), "INR", "10000");
    ok(&mut k, &journal("JE", d(2026, 5, 12), "INR", &[("180300", Some("C-1"), "-100"), ("860500", None, "100")]));
    let r = interest::run(&k.config, &k.state, "C-1", d(2026, 7, 9), &BTreeMap::new()).expect("run");
    assert_eq!(r.items.len(), 1);
    assert_eq!((r.total, r.items.first().map(|x| x.days)), (dec("147.95"), Some(30)));
    let last: BTreeMap<_, _> = [(item(&inv, 1), d(2026, 7, 9))].into_iter().collect();
    // 10 more days = 49.32 < minimum 100 -> nothing charged.
    let r2 = interest::run(&k.config, &k.state, "C-1", d(2026, 7, 19), &last).expect("run");
    assert_eq!(r2.total, dec("0"));
}
