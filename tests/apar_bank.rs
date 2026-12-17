//! Build, payables/receivables area (the payables and receivables spec): WP5 payment program,
//! WP6 cheques and outgoing-payment reconciliation, WP7 bank collection side. Test names carry
//! the inventory ids. Every expected posting is worked out by hand in the comment above it;
//! the audit runs after every posting.
//!
//! Sample company: INR, USD 83 / 84 from 1 Dec / 85 from 10 Dec. V-1 and C-1 pay on 2-10N30;
//! the other partners here on N30 unless stated.

use ledger_kernel::bank::{self, AdviceLine, LockboxFile, LockboxLine, Match, PaymentAdvice, Statement, StatementLine};
use ledger_kernel::banking::*;
use ledger_kernel::cash::{self, CashBook, CashEntry};
use ledger_kernel::cheques::{self, ChequeEvent, ChequeKey, ChequeRequest, ChequeState, DepositCheque, DepositSlip, Pdc};
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion, ExceptionReason, PaymentRun, ProposalEdit, RunOptions};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use LineRole as L;

// ---------------------------------------------------------------- helpers

fn s(x: &str) -> String {
    x.to_string()
}

fn nov(d: u32) -> Date {
    Date::new(2026, 11, d)
}

fn de(d: u32) -> Date {
    Date::new(2026, 12, d)
}

fn partner(name: &str, kind: AccountKind, terms: &str, bank: Option<&str>) -> Partner {
    Partner {
        name: s(name),
        kind,
        account: Some(s(if kind == AccountKind::Customer { "180300" } else { "220900" })),
        tolerance_group: None,
        payment_terms: Some(s(terms)),
        bank_account: bank.map(s),
        credit: None,
        interest: None,
    }
}

fn method(code: &str, bank: &str, currencies: &[&str], bank_details: bool) -> PaymentMethod {
    PaymentMethod {
        code: s(code),
        bank_account: s(bank),
        currencies: currencies.iter().map(|c| s(c)).collect(),
        min_amount: None,
        max_amount: None,
        needs_bank_details: bank_details,
    }
}

fn rule(account: &str, i: Interpretation) -> BankRule {
    BankRule { clearing_account: s(account), doc_type: s("BR"), interpretation: i }
}

fn cfg() -> Config {
    let mut c = sample::config();
    for (no, name, open) in [
        ("112800", "Bank ICICI current account", false),
        ("127210", "Cheques issued", true),
        ("113400", "Cheques in hand", true),
        ("100500", "Cash", false),
    ] {
        c.accounts.insert(s(no), Account { open_items: open, ..Account::new(name, AccountKind::Gl, false) });
    }
    for (code, days) in [("N45", 45), ("N60", 60)] {
        let mut t = c.payment_terms.get("N30").cloned().expect("N30");
        t.description = s(code);
        if let Some(e) = t.entries.first_mut() {
            e.net_days = days;
        }
        c.payment_terms.insert(s(code), t);
    }
    use AccountKind::*;
    for (id, p) in [
        ("V-2", partner("Bearing Traders", Vendor, "N30", Some("00022222222/SBIN0000002"))),
        ("V-3", partner("Local Fabricator", Vendor, "N30", None)),
        ("V-4", partner("Maschinenbau GmbH", Vendor, "N30", Some("DE89370400440532013000"))),
        ("V-5", Partner { interest: Some(s("MSME")), ..partner("Precision Works (MSME)", Vendor, "N45", Some("00055555555/SBIN0000005")) }),
        ("C-2", partner("Krishna Tissue", Customer, "N30", Some("50200022222222/HDFC0000002"))),
        ("C-3", partner("Shakti Boards", Customer, "N30", Some("50300033333333/HDFC0000003"))),
        ("C-4", partner("Export Customer", Customer, "N30", None)),
    ] {
        c.partners.insert(s(id), p);
    }
    c.payment_methods.push(method("CHQ", "127210", &["INR"], false));
    c.payment_methods.push(method("DD", "111400", &["INR"], false));
    c.payment_methods.push(method("WIRE", "112800", &[], true));
    c.payment_methods.push(method("NEFTO", "124800", &["INR"], true));
    let b = &mut c.banking;
    b.country = Some(s("IN"));
    b.methods.insert(s("NEFT"), MethodControls::default());
    b.methods.insert(s("CHQ"), MethodControls { cheque: true, ..Default::default() });
    b.methods.insert(s("DD"), MethodControls { incoming: true, needs_mandate: true, ..Default::default() });
    b.methods.insert(s("WIRE"), MethodControls { foreign_partner: true, foreign_currency: true, bank_abroad: true, ..Default::default() });
    b.partners.insert(s("C-3"), PartnerPayment { mandate: Some(s("MANDATE-C3")), ..Default::default() });
    b.partners.insert(s("V-4"), PartnerPayment { country: Some(s("DE")), bank_country: Some(s("DE")), ..Default::default() });
    b.partners.insert(s("V-5"), PartnerPayment { msme: true, ..Default::default() });
    // Country rules configured explicitly (the India pack's values; the kernel has no
    // default): micro and small suppliers at most 45 days, cheques valid for 90 days.
    b.msme_max_days = Some(45);
    b.cheque_validity_days = Some(90);
    b.cheque_lots.push(ChequeLot { id: s("L1"), bank_account: s("127210"), from: 123, to: 140, digits: 6 });
    for (k, v) in [("01", "Spoiled in printing"), ("02", "Lost / wrong payee"), ("03", "Stale")] {
        b.void_reasons.insert(s(k), s(v));
    }
    b.charges_reason = Some(s("BC"));
    for (k, kind, acc) in [
        ("EXP", CashKind::Expense, Some("600500")),
        ("REV", CashKind::Revenue, Some("860500")),
        ("B2C", CashKind::FromBank, Some("111400")),
        ("C2B", CashKind::ToBank, Some("111400")),
        ("CUS", CashKind::Customer, None),
        ("VEN", CashKind::Vendor, None),
    ] {
        b.cash_transactions.insert(s(k), CashTransaction { kind, account: acc.map(s), text: s(k) });
    }
    for (k, r) in [
        ("CHQ-", rule("127210", Interpretation::ChequeNumber)),
        ("PAY-", rule("124800", Interpretation::PaymentDocument)),
        ("DEP+", rule("113400", Interpretation::Assignment)),
        ("RET-", rule("123600", Interpretation::Return)),
        ("LBX+", rule("123600", Interpretation::Standard)),
    ] {
        c.bank_rules.insert(s(k), r);
    }
    c.interest_terms.insert(
        s("MSME"),
        InterestTerms {
            day_count: DayCount::ActualActual,
            rates: vec![(Date::new(2020, 1, 1), dec("19.5"))],
            tolerance_days: 0,
            minimum_amount: None,
            only_debit_items: true,
            // Micro and small suppliers: monthly rests (the India pack's MSMED setting,
            // configured here explicitly; the kernel has no default).
            compounding: Some(Compounding::MonthlyRests),
        },
    );
    c
}

fn kernel_with(f: impl FnOnce(&mut Config)) -> Kernel {
    let mut c = cfg();
    f(&mut c);
    Kernel::new(c)
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before);
    e
}

type Row = (LineRole, String, Decimal);

/// Lines in company currency. Lines with no company-currency amount (exchange differences
/// and rounding in group currency only, from USD rates moving between postings) are left out.
fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().filter(|l| !l.local.is_zero()).map(|l| (l.role, l.account.clone(), l.local)).collect()
}

fn row(role: LineRole, acc: &str, local: &str) -> Row {
    (role, s(acc), dec(local))
}

fn it(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

fn bal(k: &Kernel, acc: &str) -> Decimal {
    k.state.balance(acc).local
}

/// Vendor bill (line 1 = vendor item).
fn bill(k: &mut Kernel, date: Date, vendor: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &sample::journal("JE", date, "INR", &[("220900", Some(vendor), &neg), ("600500", None, amount)]))
}

/// Customer invoice (line 1 = customer item).
fn inv(k: &mut Kernel, date: Date, customer: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &sample::journal("JE", date, "INR", &[("180300", Some(customer), amount), ("860500", None, &neg)]))
}

fn inv_ref(k: &mut Kernel, date: Date, customer: &str, amount: &str, reference: &str) -> Document {
    let neg = format!("-{amount}");
    let mut r = sample::journal("JE", date, "INR", &[("180300", Some(customer), amount), ("860500", None, &neg)]);
    if let Request::Journal(j) = &mut r {
        j.reference = Some(s(reference));
    }
    ok(k, &r)
}

fn run(date: Date, next: Date, methods: &[&str]) -> PaymentRun {
    PaymentRun { date, next_date: next, methods: methods.iter().map(|m| s(m)).collect(), doc_type: s("PY"), accounts: vec![], user_group: None }
}

fn opts(kinds: &[AccountKind]) -> RunOptions {
    RunOptions { kinds: kinds.to_vec(), ..Default::default() }
}

fn clearing(date: Date, account: &str, partner: &str, items: Vec<ItemRef>, bank: Option<(&str, &str)>, mode: ClearingMode) -> Clearing {
    Clearing {
        date,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: bank.map(|(a, x)| (s(a), dec(x))),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    }
}

fn stl(code: &str, amount: &str, note: &str) -> StatementLine {
    StatementLine { code: s(code), amount: dec(amount), note: s(note), ..Default::default() }
}

fn statement(id: &str, date: Date, lines: Vec<StatementLine>) -> Statement {
    let closing = lines.iter().map(|l| l.amount).sum();
    Statement { id: s(id), bank_account: s("111400"), currency: s("INR"), date, opening: Decimal::ZERO, closing, lines, user_group: None }
}

/// Post what the interpretation returned, then pair the clearing-account items by assignment.
fn post_statement(k: &mut Kernel, out: &[bank::Interpreted]) -> Vec<Document> {
    let mut docs = Vec::new();
    for x in out {
        docs.push(ok(k, &x.bank_posting));
        if let Some(c) = &x.clearing {
            docs.push(ok(k, c));
        }
    }
    let rule = AutoClearRule { from_account: s("123600"), to_account: s("126610"), criteria: vec![Criterion::Assignment] };
    let (reqs, _) =
        payments::auto_clear(&k.state, &AutoClear { doc_type: s("AJ"), date: None, with_tolerance: false, rules: vec![rule] }).expect("auto");
    for r in reqs {
        if let Request::Clearing(c) = &r {
            if cfg().accounts.get(&c.account).is_some_and(|a| a.kind == AccountKind::Gl) {
                docs.push(ok(k, &r));
            }
        }
    }
    docs
}

fn cheque(k: &mut Kernel, date: Date, vendor: &str, items: Vec<ItemRef>, amount: &str, number: Option<&str>) -> Document {
    ok(
        k,
        &Request::Cheque(ChequeRequest::Pay {
            clearing: clearing(date, "220900", vendor, items, Some(("127210", amount)), ClearingMode::Full),
            lot: None,
            number: number.map(s),
            withholding: false,
        }),
    )
}

fn key(n: &str) -> ChequeKey {
    ChequeKey { lot: s("L1"), number: s(n) }
}

fn reasons(p: &payments::Proposal) -> Vec<(Option<String>, ExceptionReason)> {
    p.exceptions.iter().map(|e| (e.partner.clone(), e.reason)).collect()
}

// ================================================================ WP5 payment program

#[test]
fn apar_118_direct_debit_collection_by_the_run() {
    // C-3 (mandate) 59,000 and C-2 (no mandate) 20,000 on 1 Nov, N30 -> due 1 Dec. Run 28 Nov
    // (next 5 Dec) with direct debit, customers: C-3 collected 59,000 -> Dr Bank 59,000 /
    // Cr C-3 59,000; C-2 is an exception for the missing mandate.
    let mut k = kernel();
    let a = inv(&mut k, nov(1), "C-3", "59000");
    inv(&mut k, nov(1), "C-2", "20000");
    let r = run(nov(28), de(5), &["DD"]);
    let p = payments::proposal_with(&k.config, &k.state, &r, &opts(&[AccountKind::Customer])).expect("proposal");
    assert_eq!(reasons(&p), vec![(Some(s("C-2")), ExceptionReason::NoMandate)]);
    assert_eq!(p.payments.len(), 1);
    let x = &p.payments[0];
    assert_eq!((x.partner.as_deref(), x.amount, x.method.as_deref(), x.bank.as_deref()), (Some("C-3"), dec("-59000"), Some("DD"), Some("111400")));
    // The plain vendor run never touches customers.
    assert!(payments::proposal(&k.config, &k.state, &r).expect("vendors").payments.is_empty());
    let reqs = payments::payment_requests(&k.config, &r, &p);
    let d = ok(&mut k, &reqs[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "59000"), row(L::Clearing, "180300", "-59000")]);
    assert!(k.state.cleared.contains_key(&it(&a, 1)));
}

#[test]
fn apar_119_customer_refund_and_vendor_debit_collected_by_the_run() {
    // C-2 credit memo 10,000 (we owe the customer) paid out by NEFT: Dr C-2 10,000 / Cr Bank.
    // V-2 credit memo 5,000 (vendor owes us): with NEFT only -> exception "receivable"; with
    // direct debit and a mandate -> collected: Dr Bank 5,000 / Cr V-2 5,000.
    let mut k = kernel_with(|c| {
        c.banking.partners.insert(s("V-2"), PartnerPayment { mandate: Some(s("MANDATE-V2")), ..Default::default() });
    });
    ok(&mut k, &sample::journal("JE", nov(2), "INR", &[("180300", Some("C-2"), "-10000"), ("860500", None, "10000")]));
    ok(&mut k, &sample::journal("JE", nov(2), "INR", &[("220900", Some("V-2"), "5000"), ("600500", None, "-5000")]));
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal_with(&k.config, &k.state, &r, &opts(&[AccountKind::Customer, AccountKind::Vendor])).expect("proposal");
    assert_eq!(reasons(&p), vec![(Some(s("V-2")), ExceptionReason::Receivable)]);
    assert_eq!(p.payments.iter().map(|x| (x.partner.clone(), x.amount)).collect::<Vec<_>>(), vec![(Some(s("C-2")), dec("10000"))]);
    let q = payments::payment_requests(&k.config, &r, &p);
    let d = ok(&mut k, &q[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-10000"), row(L::Clearing, "180300", "10000")]);
    let r2 = run(nov(28), de(5), &["NEFT", "DD"]);
    let p2 = payments::proposal_with(&k.config, &k.state, &r2, &opts(&[AccountKind::Vendor])).expect("proposal");
    assert!(p2.exceptions.is_empty());
    assert_eq!((p2.payments[0].amount, p2.payments[0].method.as_deref()), (dec("-5000"), Some("DD")));
    let q2 = payments::payment_requests(&k.config, &r2, &p2);
    let d2 = ok(&mut k, &q2[0]);
    assert_eq!(rows(&d2), vec![row(L::Payment, "111400", "5000"), row(L::Clearing, "220900", "-5000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn apar_120_method_selection_controls() {
    // V-3 has no bank details: NEFT refuses -> "no bank details"; with CHQ (address required,
    // none) still that reason; with an address the cheque method pays.
    let mut k = kernel_with(|c| {
        if let Some(m) = c.banking.methods.get_mut("CHQ") {
            m.needs_address = true;
        }
        if let Some(m) = c.payment_methods.iter_mut().find(|m| m.code == "NEFT") {
            m.max_amount = Some(dec("100000"));
        }
    });
    bill(&mut k, nov(1), "V-3", "30000");
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT"])).expect("p");
    assert_eq!(reasons(&p), vec![(Some(s("V-3")), ExceptionReason::NoBankDetails)]);
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT", "CHQ"])).expect("p");
    assert_eq!(reasons(&p), vec![(Some(s("V-3")), ExceptionReason::NoBankDetails)]);
    k.config.banking.partners.insert(s("V-3"), PartnerPayment { address: Some(s("MIDC Pune")), ..Default::default() });
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT", "CHQ"])).expect("p");
    assert_eq!(p.payments[0].method.as_deref(), Some("CHQ"));
    // Amount band: NEFT up to 1,00,000; V-2's 1,50,000 goes by cheque (V-2 has no address
    // either: give it one), 90,000 by NEFT.
    k.config.banking.partners.insert(s("V-2"), PartnerPayment { address: Some(s("Mumbai")), ..Default::default() });
    bill(&mut k, nov(1), "V-2", "150000");
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT", "CHQ"])).expect("p");
    let v2 = p.payments.iter().find(|x| x.partner.as_deref() == Some("V-2")).expect("V-2");
    assert_eq!((v2.amount, v2.method.as_deref()), (dec("150000"), Some("CHQ")));
    // Foreign partner, currency and bank: V-4 USD 1,000 on 2 Dec. NEFT (INR only) does not
    // fit; WIRE allows all three and pays from ICICI.
    let neg = "-1000";
    ok(&mut k, &sample::journal("JE", de(2), "USD", &[("220900", Some("V-4"), neg), ("600500", None, "1000")]));
    let r = run(de(28), Date::new(2027, 1, 5), &["NEFT", "WIRE"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    let v4 = p.payments.iter().find(|x| x.partner.as_deref() == Some("V-4")).expect("V-4");
    assert_eq!((v4.amount, v4.method.as_deref(), v4.bank.as_deref()), (dec("1000"), Some("WIRE"), Some("112800")));
    // Without "foreign partner allowed" the wire does not fit either.
    if let Some(m) = k.config.banking.methods.get_mut("WIRE") {
        m.foreign_partner = false;
    }
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert!(reasons(&p).contains(&(Some(s("V-4")), ExceptionReason::NoMethod)));
    // A partner bank abroad needs its own permission even for a domestic-currency payment.
    if let Some(m) = k.config.banking.methods.get_mut("WIRE") {
        m.foreign_partner = true;
        m.bank_abroad = false;
    }
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert!(reasons(&p).contains(&(Some(s("V-4")), ExceptionReason::NoMethod)));
}

#[test]
fn apar_121_partner_methods_and_method_fixed_on_the_item() {
    // V-2 may only be paid by cheque: CHQ although NEFT comes first in the run.
    let mut k = kernel_with(|c| {
        c.banking.partners.insert(s("V-2"), PartnerPayment { methods: vec![s("CHQ")], ..Default::default() });
        if let Some(m) = c.payment_methods.iter_mut().find(|m| m.code == "NEFT") {
            m.max_amount = Some(dec("100000"));
        }
    });
    bill(&mut k, nov(1), "V-2", "40000");
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT", "CHQ"])).expect("p");
    assert_eq!(p.payments[0].method.as_deref(), Some("CHQ"));
    // An item fixed to RTGS: not in the run -> exception; an item fixed to NEFT above its
    // band is still paid by NEFT (a deliberate choice).
    let fixed = |k: &mut Kernel, m: &str, amount: &str| {
        let mut r = sample::journal("JE", nov(1), "INR", &[("220900", Some("V-1"), &format!("-{amount}")), ("600500", None, amount)]);
        if let Request::Journal(j) = &mut r {
            j.lines[0].payment_method = Some(s(m));
        }
        ok(k, &r)
    };
    fixed(&mut k, "RTGS", "10000");
    fixed(&mut k, "NEFT", "150000");
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT", "CHQ"])).expect("p");
    assert_eq!(reasons(&p), vec![(Some(s("V-1")), ExceptionReason::MethodNotInRun)]);
    let v1 = p.payments.iter().find(|x| x.partner.as_deref() == Some("V-1")).expect("V-1");
    assert_eq!((v1.amount, v1.method.as_deref()), (dec("150000"), Some("NEFT")));
}

#[test]
fn apar_122_company_minimum_amounts() {
    // Minimum outgoing 1,000: a 500 bill waits; minimum incoming 1,000: a 600 collection waits.
    let mut k = kernel_with(|c| {
        c.banking.min_outgoing = Some(dec("1000"));
        c.banking.min_incoming = Some(dec("1000"));
    });
    bill(&mut k, nov(1), "V-2", "500");
    bill(&mut k, nov(1), "V-1", "1000");
    inv(&mut k, nov(1), "C-3", "600");
    let r = run(nov(28), de(5), &["NEFT", "DD"]);
    let p = payments::proposal_with(&k.config, &k.state, &r, &opts(&[AccountKind::Vendor, AccountKind::Customer])).expect("p");
    assert_eq!(reasons(&p), vec![(Some(s("C-3")), ExceptionReason::BelowMinimum), (Some(s("V-2")), ExceptionReason::BelowMinimum)]);
    assert_eq!(p.payments.iter().map(|x| (x.partner.clone(), x.amount)).collect::<Vec<_>>(), vec![(Some(s("V-1")), dec("1000"))]);
}

#[test]
fn apar_123_individual_payment_per_due_day_and_split() {
    // Individual payment: V-2's bills 10,000 and 20,000 -> two payments.
    let mut k = kernel_with(|c| {
        c.banking.partners.insert(s("V-2"), PartnerPayment { individual_payment: true, ..Default::default() });
    });
    bill(&mut k, nov(1), "V-2", "10000");
    bill(&mut k, nov(1), "V-2", "20000");
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!(p.payments.iter().map(|x| x.amount).collect::<Vec<_>>(), vec![dec("10000"), dec("20000")]);
    for q in payments::payment_requests(&k.config, &r, &p) {
        ok(&mut k, &q);
    }
    assert_eq!(bal(&k, "220900"), dec("0"));
    // Per due day: due 1 Dec and 3 Dec -> two payments; the same day -> one.
    let mut k = kernel_with(|c| {
        c.banking.methods.insert(s("NEFT"), MethodControls { per_due_day: true, ..Default::default() });
    });
    bill(&mut k, nov(1), "V-2", "10000");
    bill(&mut k, nov(3), "V-2", "20000");
    bill(&mut k, nov(3), "V-2", "5000");
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT"])).expect("p");
    assert_eq!(p.payments.iter().map(|x| x.amount).collect::<Vec<_>>(), vec![dec("10000"), dec("25000")]);
    // Split above 1,00,000: 60,000 + 50,000 + 30,000 and a credit memo of 5,000 -> 55,000
    // (60,000 less the credit memo) and 80,000.
    let mut k = kernel_with(|c| {
        c.banking.methods.insert(s("NEFT"), MethodControls { split_above: Some(dec("100000")), ..Default::default() });
    });
    bill(&mut k, nov(1), "V-2", "60000");
    bill(&mut k, nov(1), "V-2", "50000");
    bill(&mut k, nov(1), "V-2", "30000");
    ok(&mut k, &sample::journal("JE", nov(2), "INR", &[("220900", Some("V-2"), "5000"), ("600500", None, "-5000")]));
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!(p.payments.iter().map(|x| x.amount).collect::<Vec<_>>(), vec![dec("55000"), dec("80000")]);
    for q in payments::payment_requests(&k.config, &r, &p) {
        ok(&mut k, &q);
    }
    assert_eq!((bal(&k, "220900"), bal(&k, "111400")), (dec("0"), dec("-135000")));
}

#[test]
fn apar_124_bank_ranking_and_amounts_available() {
    // NEFT/INR: HDFC (111400, value date +1, charges OUR) then ICICI (112800); HDFC has
    // 1,00,000 available. V-1 80,000 -> HDFC; V-2 50,000 would take HDFC to -30,000 -> ICICI.
    let mut k = kernel_with(|c| {
        c.banking.ranking.push(BankRank {
            method: s("NEFT"),
            currency: s("INR"),
            banks: vec![
                HouseBank { account: s("111400"), value_days: 1, charges: Some(s("OUR")) },
                HouseBank { account: s("112800"), value_days: 0, charges: None },
            ],
        });
        c.banking.available.insert(s("111400"), dec("100000"));
    });
    bill(&mut k, nov(1), "V-1", "80000");
    bill(&mut k, nov(1), "V-2", "50000");
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!(
        p.payments.iter().map(|x| (x.partner.clone(), x.amount, x.bank.clone(), x.value_date)).collect::<Vec<_>>(),
        vec![(Some(s("V-1")), dec("80000"), Some(s("111400")), Some(nov(29))), (Some(s("V-2")), dec("50000"), Some(s("112800")), Some(nov(28)))]
    );
    // ICICI limited to 40,000 for this run: V-2 cannot be paid.
    let o = RunOptions { available: [(s("112800"), dec("40000"))].into_iter().collect(), ..Default::default() };
    let p2 = payments::proposal_with(&k.config, &k.state, &r, &o).expect("p");
    assert_eq!(reasons(&p2), vec![(Some(s("V-2")), ExceptionReason::NoBankFunds)]);
    let reqs = payments::payment_requests(&k.config, &r, &p);
    ok(&mut k, &reqs[0]);
    let d = ok(&mut k, &reqs[1]);
    assert_eq!(rows(&d), vec![row(L::Payment, "112800", "-50000"), row(L::Clearing, "220900", "50000")]);
}

#[test]
fn apar_129_disputed_item_is_an_exception() {
    // V-2 bill 1,00,000; paid 90,000 with 10,000 kept in dispute (reason QD, residual item).
    // The run lists the disputed residual instead of skipping it silently.
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "100000");
    let mut c = clearing(nov(5), "220900", "V-2", vec![it(&b, 1)], Some(("111400", "90000")), ClearingMode::Residual);
    c.reason = Some(s("QD"));
    let d = ok(&mut k, &Request::Clearing(c));
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-90000"), row(L::Clearing, "220900", "100000"), row(L::Vendor, "220900", "-10000")]);
    let p = payments::proposal(&k.config, &k.state, &run(nov(28), de(5), &["NEFT"])).expect("p");
    assert!(p.payments.is_empty());
    assert_eq!(p.exceptions[0].reason, ExceptionReason::Disputed);
    assert_eq!(p.exceptions[0].items, vec![it(&d, 3)]);
}

#[test]
fn apar_116_proposal_edited_and_checked_again() {
    // V-2: A 10,000, B 20,000, C 30,000 -> one NEFT payment of 60,000. Edits: A not paid, B
    // blocked, the rest by cheque: one cheque payment of 30,000 and a block for B.
    let mut k = kernel();
    let a = bill(&mut k, nov(1), "V-2", "10000");
    let b = bill(&mut k, nov(1), "V-2", "20000");
    let c = bill(&mut k, nov(1), "V-2", "30000");
    let r = run(nov(28), de(5), &["NEFT", "CHQ"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!((p.payments.len(), p.payments[0].amount), (1, dec("60000")));
    let edits = vec![
        ProposalEdit::RemoveItem(it(&a, 1)),
        ProposalEdit::Block(it(&b, 1)),
        ProposalEdit::ChangeMethod { account: s("220900"), partner: Some(s("V-2")), method: s("CHQ") },
    ];
    let e = payments::edit_proposal(&k.config, &k.state, &r, &p, &edits, "treasurer").expect("edit");
    assert_eq!(e.log.len(), 3);
    assert_eq!(e.log[1].user, "treasurer");
    let x = &e.proposal.payments[0];
    assert_eq!((x.amount, x.method.as_deref(), x.bank.as_deref(), x.items.len()), (dec("30000"), Some("CHQ"), Some("127210"), 1));
    assert_eq!(e.proposal.exceptions.iter().map(|x| x.reason).collect::<Vec<_>>(), vec![ExceptionReason::Blocked { discount_lost: false }]);
    // Wrong edits are refused: a bank not ranked for the method, an item not in the proposal,
    // a method not in the run.
    let bad = |edits: Vec<ProposalEdit>| payments::edit_proposal(&k.config, &k.state, &r, &e.proposal, &edits, "t").is_err();
    assert!(bad(vec![ProposalEdit::ChangeBank { account: s("220900"), partner: Some(s("V-2")), bank: s("112800") }]));
    assert!(bad(vec![ProposalEdit::RemoveItem(it(&a, 1))]));
    assert!(bad(vec![ProposalEdit::ChangeMethod { account: s("220900"), partner: Some(s("V-2")), method: s("DD") }]));
    for q in &e.blocks {
        ok(&mut k, q);
    }
    assert_eq!(k.state.blocks_of(&it(&b, 1)), &[BlockReason::Manual]);
    // The proposal is checked against the state again: C paid by hand meanwhile -> refused.
    let stale = e.proposal.clone();
    let paid = ok(&mut k, &Request::Clearing(clearing(nov(28), "220900", "V-2", vec![it(&c, 1)], Some(("111400", "30000")), ClearingMode::Full)));
    assert_eq!(
        payments::edit_proposal(&k.config, &k.state, &r, &stale, &[], "t").err(),
        Some(Rejection::ItemCleared { item: it(&c, 1), by: paid.number.clone() })
    );
}

#[test]
fn bank_output_requires_complete_matching_live_payments() {
    // Two equal payments from the same bank must still match their own invoices.
    let mut k = kernel_with(|c| {
        c.banking.partners.insert(s("V-2"), PartnerPayment { individual_payment: true, ..Default::default() });
    });
    bill(&mut k, nov(1), "V-2", "10000");
    bill(&mut k, nov(2), "V-2", "10000");
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("proposal");
    let docs: Vec<_> = payments::payment_requests(&k.config, &r, &p).iter().map(|q| ok(&mut k, q)).collect();
    assert_eq!(docs.len(), 2);
    let output = |batch: &payments::Proposal, posted: &[Document]| payments::posted_payment_medium(&k.config, &k.state, &r, batch, posted);
    assert_eq!(output(&p, &docs).expect("two posted payments").len(), 2);
    assert!(matches!(output(&p, &[]), Err(Rejection::ProposalInvalid(_))));
    assert!(output(&p, &docs[..1]).is_err());
    assert!(output(&p, &[docs[1].clone(), docs[0].clone()]).is_err());
    assert!(output(&p, &[docs[0].clone(), docs[0].clone()]).is_err());
    let mut changed = p.clone();
    changed.payments[0].amount += dec("1");
    assert!(output(&changed, &docs).is_err());
    let mut redirected = p.clone();
    redirected.payments[0].payee = Some(s("V-1"));
    assert!(output(&redirected, &docs).is_err());
    let mut discounted = p.clone();
    discounted.payments[0].items[0].1 = dec("2");
    assert!(output(&discounted, &docs).is_err());
    let mut altered = docs.clone();
    altered[0].text = s("different");
    assert!(output(&p, &altered).is_err());
}

#[test]
fn apar_130_payment_medium_and_advice_notes() {
    // V-1 50,000 on 20 Nov (2 % until 30 Nov): paid 49,000; V-2 eleven bills of 1,000 by
    // cheque: 11,000, too many items for the form -> separate advice.
    let mut k = kernel_with(|c| {
        c.banking.partners.insert(s("V-2"), PartnerPayment { methods: vec![s("CHQ")], address: Some(s("Mumbai")), ..Default::default() });
    });
    let a = bill(&mut k, nov(20), "V-1", "50000");
    for _ in 0..11 {
        bill(&mut k, nov(1), "V-2", "1000");
    }
    let r = run(nov(28), de(5), &["NEFT", "CHQ"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    let preview = payments::payment_medium(&k.config, &k.state, &r, &p, &[]).expect("medium");
    assert_eq!(preview.iter().map(|x| (x.amount, x.document.clone())).collect::<Vec<_>>(), vec![(dec("49000"), None), (dec("11000"), None)]);
    let docs: Vec<Document> = payments::payment_requests(&k.config, &r, &p).iter().map(|q| ok(&mut k, q)).collect();
    let m = payments::payment_medium(&k.config, &k.state, &r, &p, &docs).expect("medium");
    let v1 = &m[0];
    assert_eq!(
        (v1.method.as_str(), v1.incoming, v1.house_bank.as_str(), v1.name.as_deref(), v1.partner_bank.as_deref(), v1.document.as_deref()),
        ("NEFT", false, "111400", Some("Steel Supplier"), Some("00012345678/SBIN0000001"), Some(docs[0].number.as_str()))
    );
    assert_eq!(
        v1.items.iter().map(|x| (x.item.clone(), x.gross, x.discount, x.net)).collect::<Vec<_>>(),
        vec![(it(&a, 1), dec("50000"), dec("1000"), dec("49000"))]
    );
    assert!(!v1.separate_advice);
    let v2 = &m[1];
    assert_eq!((v2.cheque.as_deref(), v2.address.as_deref(), v2.items.len(), v2.separate_advice), (Some("000123"), Some("Mumbai"), 11, true));
    assert_eq!(v2.items.iter().map(|x| x.net).sum::<Decimal>(), v2.amount);
    assert_eq!(payments::advice_notes(&m).len(), 1);
}

#[test]
fn apar_134_partial_payment_taken_into_the_run() {
    // Bill 1,00,000; 40,000 paid on account of it on 5 Nov. The run pays the rest, 60,000,
    // clearing both: Dr V-2 60,000 / Cr Bank 60,000.
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "100000");
    let part = ok(&mut k, &Request::Clearing(clearing(nov(5), "220900", "V-2", vec![it(&b, 1)], Some(("111400", "40000")), ClearingMode::Partial)));
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!(p.payments[0].amount, dec("60000"));
    assert_eq!(p.payments[0].items.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), vec![it(&b, 1), it(&part, 2)]);
    let q = payments::payment_requests(&k.config, &r, &p);
    let d = ok(&mut k, &q[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-60000"), row(L::Clearing, "220900", "60000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn apar_135_msme_terms_and_interest() {
    // V-5 is a micro enterprise: 60-day terms are refused (MSMED Act, 45 days).
    let mut k = kernel();
    let mut r = sample::journal("JE", Date::new(2026, 10, 1), "INR", &[("220900", Some("V-5"), "-100000"), ("600500", None, "100000")]);
    if let Request::Journal(j) = &mut r {
        j.lines[0].terms = Some(s("N60"));
    }
    assert_eq!(refused(&mut k, &r), Rejection::MsmeTermsTooLong { terms: s("N60"), days: 60 });
    // On its own 45 days: due 15 Nov; paid 15 Dec, 30 days late. Interest at three times the
    // bank rate (19.5 %), compound with monthly rests (MSMED Act s.16, issue #257): one whole
    // month, 1,00,000 x 19.5 % / 12 = 1,625.00. (Simple interest gave 1,602.74, which this
    // test asserted before.)
    let b = bill(&mut k, Date::new(2026, 10, 1), "V-5", "100000");
    ok(&mut k, &Request::Clearing(clearing(de(15), "220900", "V-5", vec![it(&b, 1)], Some(("111400", "100000")), ClearingMode::Full)));
    let i = interest::run(&k.config, &k.state, "V-5", de(31), &BTreeMap::new()).expect("interest");
    assert_eq!(i.items.iter().map(|x| (x.from, x.to, x.days, x.amount)).collect::<Vec<_>>(), vec![(nov(15), de(15), 30, dec("1625.00"))]);
}

// ================================================================ WP6 cheques

#[test]
fn apar_136_102_cheque_numbers_from_the_lot_at_payment() {
    // Run pays V-2 25,000 by cheque: Dr V-2 / Cr cheques issued 25,000, cheque 000123 (first
    // of lot L1), its number the assignment of the payment line.
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "25000");
    let r = run(nov(28), de(5), &["CHQ"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    let reqs = payments::payment_requests(&k.config, &r, &p);
    assert!(matches!(reqs[0], Request::Cheque(ChequeRequest::Pay { .. })));
    let d = ok(&mut k, &reqs[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "127210", "-25000"), row(L::Clearing, "220900", "25000")]);
    assert_eq!(
        d.cheques,
        vec![ChequeEvent::Issued {
            lot: s("L1"),
            number: s("000123"),
            payment: None,
            amount: dec("25000"),
            currency: s("INR"),
            partner: Some(s("V-2")),
            manual: false
        }]
    );
    assert_eq!(d.lines[0].assignment.as_deref(), Some("000123"));
    assert_eq!(k.state.register.by_payment.get(&d.number), Some(&key("000123")));
    assert!(k.state.cleared.contains_key(&it(&b, 1)));
    // A number given by hand (125), then the next free one (124); used or foreign numbers
    // are refused.
    let b2 = bill(&mut k, nov(1), "V-2", "10000");
    let b3 = bill(&mut k, nov(1), "V-2", "5000");
    ok(
        &mut k,
        &Request::Cheque(ChequeRequest::Pay {
            clearing: clearing(nov(28), "220900", "V-2", vec![it(&b2, 1)], Some(("127210", "10000")), ClearingMode::Full),
            lot: Some(s("L1")),
            number: Some(s("125")),
            withholding: false,
        }),
    );
    let again = Request::Cheque(ChequeRequest::Pay {
        clearing: clearing(nov(28), "220900", "V-2", vec![it(&b3, 1)], Some(("127210", "5000")), ClearingMode::Full),
        lot: None,
        number: Some(s("125")),
        withholding: false,
    });
    assert_eq!(refused(&mut k, &again), Rejection::Cheque { number: s("125"), reason: "number already used" });
    let outside = Request::Cheque(ChequeRequest::Pay {
        clearing: clearing(nov(28), "220900", "V-2", vec![it(&b3, 1)], Some(("127210", "5000")), ClearingMode::Full),
        lot: None,
        number: Some(s("999")),
        withholding: false,
    });
    assert_eq!(refused(&mut k, &outside), Rejection::Cheque { number: s("999"), reason: "not in the lot" });
    let d3 = cheque(&mut k, nov(28), "V-2", vec![it(&b3, 1)], "5000", None);
    assert_eq!(k.state.register.by_payment.get(&d3.number), Some(&key("000124")));
    // A cheque only pays money out; and only from a bank account with a lot.
    let c = inv(&mut k, nov(1), "C-2", "1000");
    let incoming = Request::Cheque(ChequeRequest::Pay {
        clearing: clearing(nov(28), "180300", "C-2", vec![it(&c, 1)], Some(("127210", "1000")), ClearingMode::Full),
        lot: None,
        number: None,
        withholding: false,
    });
    assert_eq!(refused(&mut k, &incoming), Rejection::Cheque { number: s(""), reason: "a cheque pays money out" });
}

#[test]
fn apar_137_void_unused_and_spoiled_leaves() {
    // Leaf 126 spoiled in printing: voided, no posting; the next cheque skips it.
    let mut k = kernel();
    let void = |n: &str, r: &str| Request::Cheque(ChequeRequest::Void { lot: s("L1"), number: s(n), reason: s(r), date: nov(28) });
    let d = ok(&mut k, &void("126", "01"));
    assert!(d.lines.is_empty());
    assert_eq!(d.cheques, vec![ChequeEvent::Voided { lot: s("L1"), number: s("000126"), reason: s("01") }]);
    assert_eq!(k.state.register.cheques.get(&key("000126")).and_then(|c| c.voided.clone()), Some((nov(28), s("01"))));
    assert_eq!(refused(&mut k, &void("126", "01")), Rejection::Cheque { number: s("126"), reason: "already void" });
    assert_eq!(refused(&mut k, &void("127", "99")), Rejection::Cheque { number: s("127"), reason: "unknown void reason" });
    assert_eq!(refused(&mut k, &void("200", "01")), Rejection::Cheque { number: s("200"), reason: "not in the lot" });
    let b = bill(&mut k, nov(1), "V-2", "1000");
    cheque(&mut k, nov(28), "V-2", vec![it(&b, 1)], "1000", Some("123"));
    assert_eq!(refused(&mut k, &void("123", "01")), Rejection::Cheque { number: s("123"), reason: "issued: reissue it or cancel the payment" });
    // Next free numbers: 124, 125, then 127 (126 is void).
    for _ in 0..3 {
        let b = bill(&mut k, nov(1), "V-2", "1000");
        cheque(&mut k, nov(28), "V-2", vec![it(&b, 1)], "1000", None);
    }
    for n in ["000124", "000125", "000127"] {
        assert!(k.state.register.live(&key(n)).is_some());
    }
}

#[test]
fn apar_138_132_reissue_and_cancel_a_cheque_payment() {
    // Cheque 000123 for 25,000 lost: reissued as 000124 for the same payment (no posting).
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "25000");
    let p = cheque(&mut k, nov(28), "V-2", vec![it(&b, 1)], "25000", None);
    let re = ok(
        &mut k,
        &Request::Cheque(ChequeRequest::Reissue { lot: s("L1"), number: s("000123"), reason: s("02"), date: de(1), new_lot: None, new_number: None }),
    );
    assert!(re.lines.is_empty());
    assert_eq!(k.state.register.by_payment.get(&p.number), Some(&key("000124")));
    assert_eq!(cheques::state_of(&k.config, &k.state, &k.state.register.cheques[&key("000123")], de(1)), ChequeState::Voided);
    // Then the payment is cancelled with its cheque: the payment is reversed (exact mirror)
    // and the bill is open again.
    let c = ok(
        &mut k,
        &Request::Cheque(ChequeRequest::Cancel { lot: s("L1"), number: s("000124"), reason: s("02"), reversal_reason: s("02"), date: de(10) }),
    );
    assert_eq!(c.reverses.as_deref(), Some(p.number.as_str()));
    assert_eq!(rows(&c), vec![row(L::Payment, "127210", "25000"), row(L::Clearing, "220900", "-25000")]);
    assert!(k.state.open.contains(&it(&b, 1)));
    assert_eq!(k.state.register.cheques[&key("000124")].voided, Some((de(10), s("02"))));
    assert!(k.state.register.by_payment.is_empty());
    let again = Request::Cheque(ChequeRequest::Cancel { lot: s("L1"), number: s("000124"), reason: s("02"), reversal_reason: s("02"), date: de(10) });
    assert_eq!(refused(&mut k, &again), Rejection::Cheque { number: s("000124"), reason: "not an issued cheque" });
    // A payment reversed by a plain reversal takes its cheque with it.
    let p2 = cheque(&mut k, de(10), "V-2", vec![it(&b, 1)], "25000", None);
    ok(&mut k, &Request::Reversal(Reversal { date: de(10), document: p2.number.clone(), reason: s("01") }));
    assert_eq!(k.state.register.cheques[&key("000125")].voided, Some((de(10), s(cheques::REVERSED))));
}

#[test]
fn apar_139_147_125_cheque_encashment_and_own_payments_on_the_statement() {
    // Cheque 000123 for 25,000 is presented: statement debit 25,100 incl. 100 charges, note
    // "CHQ 000123". Dr cheques issued 25,000, Dr bank charges 100 / Cr Bank 25,100; the
    // cheque is cashed and can no longer be cancelled.
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "25000");
    let p = cheque(&mut k, nov(28), "V-2", vec![it(&b, 1)], "25000", None);
    assert_eq!(bal(&k, "127210"), dec("-25000"));
    let line = StatementLine { charges: dec("100"), ..stl("CHQ", "-25100", "CHQ 000123 PRESENTED") };
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-12", de(5), vec![line]), None).expect("interpret");
    assert_eq!(out[0].matched, Match::Cheque);
    let d = post_statement(&mut k, &out);
    assert_eq!(
        rows(&d[0]),
        vec![row(L::Payment, "111400", "-25100"), row(L::Clearing, "127210", "25000"), row(L::PaymentDifference, "621100", "100")]
    );
    let c = k.state.register.cheques[&key("000123")].clone();
    assert_eq!(cheques::state_of(&k.config, &k.state, &c, de(5)), ChequeState::Cashed(de(5)));
    assert_eq!(bal(&k, "127210"), dec("0"));
    let cancel = Request::Cheque(ChequeRequest::Cancel { lot: s("L1"), number: s("000123"), reason: s("02"), reversal_reason: s("02"), date: de(6) });
    assert_eq!(refused(&mut k, &cancel), Rejection::Cheque { number: s("000123"), reason: "already cashed" });
    let _ = p;
    // A number that is not ours: only the bank side, waiting on the clearing account.
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-13", de(6), vec![stl("CHQ", "-700", "CHQ 999999")]), None).expect("i");
    assert_eq!(out[0].matched, Match::None);
    assert_eq!(rows(&ok(&mut k, &out[0].bank_posting)), vec![row(L::Entered, "111400", "-700"), row(L::Entered, "127210", "700")]);
    // Transfer paid through the outgoing clearing account: our payment document number in the
    // note clears it (Dr outgoing clearing 30,000 / Cr Bank).
    let b2 = bill(&mut k, nov(1), "V-2", "30000");
    let r = run(nov(28), de(5), &["NEFTO"]);
    let pp = payments::proposal(&k.config, &k.state, &r).expect("p");
    let q = payments::payment_requests(&k.config, &r, &pp);
    let pd = ok(&mut k, &q[0]);
    assert_eq!(rows(&pd), vec![row(L::Payment, "124800", "-30000"), row(L::Clearing, "220900", "30000")]);
    assert!(k.state.cleared.contains_key(&it(&b2, 1)));
    let note = format!("NEFT REF {}", pd.number);
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-14", de(7), vec![stl("PAY", "-30000", &note)]), None).expect("i");
    assert_eq!(out[0].matched, Match::Payment);
    assert_eq!(rows(&ok(&mut k, &out[0].bank_posting)), vec![row(L::Payment, "111400", "-30000"), row(L::Clearing, "124800", "30000")]);
    assert_eq!(bal(&k, "124800"), dec("0"));
}

#[test]
fn apar_140_cheque_written_by_hand_for_a_posted_payment() {
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "25000");
    let p = ok(&mut k, &Request::Clearing(clearing(nov(28), "220900", "V-2", vec![it(&b, 1)], Some(("127210", "25000")), ClearingMode::Full)));
    let m = ok(&mut k, &Request::Cheque(ChequeRequest::Manual { payment: p.number.clone(), lot: s("L1"), number: s("130"), date: nov(28) }));
    assert!(m.lines.is_empty());
    assert_eq!(
        m.cheques,
        vec![ChequeEvent::Issued {
            lot: s("L1"),
            number: s("000130"),
            payment: Some(p.number.clone()),
            amount: dec("25000"),
            currency: s("INR"),
            partner: Some(s("V-2")),
            manual: true
        }]
    );
    let again = Request::Cheque(ChequeRequest::Manual { payment: p.number.clone(), lot: s("L1"), number: s("131"), date: nov(28) });
    assert_eq!(refused(&mut k, &again), Rejection::Cheque { number: s("131"), reason: "the payment already has a cheque" });
    let not_payment = Request::Cheque(ChequeRequest::Manual { payment: b.number.clone(), lot: s("L1"), number: s("131"), date: nov(28) });
    assert_eq!(refused(&mut k, &not_payment), Rejection::Cheque { number: s("131"), reason: "not an outgoing payment" });
}

#[test]
fn apar_141_stale_cheque_listed_and_cancelled() {
    // Cheque of 1 Sep, valid 90 days: stale from 1 Dec (not on 30 Nov). Cancelled with the
    // reason "stale": payment reversed on 1 Dec, the vendor is owed again.
    let mut k = kernel();
    let b = bill(&mut k, Date::new(2026, 8, 1), "V-2", "25000");
    cheque(&mut k, Date::new(2026, 9, 1), "V-2", vec![it(&b, 1)], "25000", None);
    assert!(cheques::stale(&k.config, &k.state, nov(30)).is_empty());
    assert_eq!(cheques::stale(&k.config, &k.state, de(1)).iter().map(|c| c.key.clone()).collect::<Vec<_>>(), vec![key("000123")]);
    ok(&mut k, &Request::Cheque(ChequeRequest::Cancel { lot: s("L1"), number: s("000123"), reason: s("03"), reversal_reason: s("02"), date: de(1) }));
    assert!(k.state.open.contains(&it(&b, 1)));
    assert_eq!((bal(&k, "220900"), bal(&k, "127210")), (dec("-25000"), dec("0")));
    assert!(cheques::stale(&k.config, &k.state, de(1)).is_empty());
}

// ================================================================ WP7 collection side

#[test]
fn apar_156_cheque_deposit_slip_cleared_by_the_bank_credit() {
    // C-1 59,000 for invoice X (no discount any more on 20 Nov) and C-2 1,18,000 on account,
    // deposited on slip DEP-7: Dr cheques in hand 59,000 / Cr C-1 (clears X); Dr cheques in
    // hand 1,18,000 / Cr C-2. The bank credits 1,77,000 "DEPOSIT DEP-7": Dr Bank / Cr cheques
    // in hand 1,77,000, both cheques cleared.
    let mut k = kernel();
    let x = inv(&mut k, nov(1), "C-1", "59000");
    let slip = DepositSlip {
        id: s("DEP-7"),
        date: nov(20),
        doc_type: s("BR"),
        currency: s("INR"),
        account: s("113400"),
        cheques: vec![
            DepositCheque { cheque: s("100201"), account: s("180300"), partner: s("C-1"), amount: dec("59000"), items: vec![it(&x, 1)], pdc: None },
            DepositCheque { cheque: s("220014"), account: s("180300"), partner: s("C-2"), amount: dec("118000"), items: vec![], pdc: None },
        ],
        user_group: None,
    };
    let d: Vec<Document> = cheques::deposit_requests(&slip).iter().map(|r| ok(&mut k, r)).collect();
    assert_eq!(rows(&d[0]), vec![row(L::Payment, "113400", "59000"), row(L::Clearing, "180300", "-59000")]);
    assert_eq!(rows(&d[1]), vec![row(L::Payment, "113400", "118000"), row(L::Customer, "180300", "-118000")]);
    assert!(k.state.cleared.contains_key(&it(&x, 1)));
    assert_eq!(k.state.register.received.get("220014"), Some(&vec![d[1].number.clone()]));
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-20", nov(21), vec![stl("DEP", "177000", "DEPOSIT DEP-7")]), None).expect("i");
    assert_eq!(out[0].matched, Match::Assignment);
    let p = post_statement(&mut k, &out);
    assert_eq!(rows(&p[0]), vec![row(L::Payment, "111400", "177000"), row(L::Clearing, "113400", "-177000")]);
    assert_eq!(bal(&k, "113400"), dec("0"));
}

#[test]
fn apar_157_post_dated_cheque_held_until_its_date() {
    // C-2 gives cheque 777001 for 59,000 dated 20 Dec on 5 Dec: held, no posting. Deposit on
    // 10 Dec refused; on 20 Dec it posts and leaves the register.
    let mut k = kernel();
    let x = inv(&mut k, nov(1), "C-2", "59000");
    let pdc = Pdc {
        id: s("PDC-1"),
        date: de(5),
        account: s("180300"),
        partner: s("C-2"),
        cheque: s("777001"),
        bank: Some(s("HDFC0000002")),
        amount: dec("59000"),
        currency: s("INR"),
        due: de(20),
        items: vec![it(&x, 1)],
    };
    let d = ok(&mut k, &Request::Cheque(ChequeRequest::PdcReceive(pdc.clone())));
    assert!(d.lines.is_empty());
    assert_eq!(bal(&k, "180300"), dec("59000"));
    assert!(cheques::pdc_due(&k.state, de(19)).is_empty());
    assert_eq!(cheques::pdc_due(&k.state, de(20)), vec![&pdc]);
    let dep = |date: Date, amount: &str| {
        let mut c = clearing(date, "180300", "C-2", vec![it(&x, 1)], Some(("113400", amount)), ClearingMode::Full);
        c.doc_type = s("BR");
        Request::Cheque(ChequeRequest::Deposit { clearing: c, cheque: s("777001"), pdc: Some(s("PDC-1")) })
    };
    assert_eq!(refused(&mut k, &dep(de(10), "59000")), Rejection::Cheque { number: s("777001"), reason: "post-dated cheque not yet due" });
    assert_eq!(
        refused(&mut k, &dep(de(20), "50000")),
        Rejection::Cheque { number: s("777001"), reason: "deposit differs from the post-dated cheque" }
    );
    let p = ok(&mut k, &dep(de(20), "59000"));
    assert_eq!(rows(&p), vec![row(L::Payment, "113400", "59000"), row(L::Clearing, "180300", "-59000")]);
    assert_eq!(k.state.register.pdcs["PDC-1"].deposited.as_deref(), Some(p.number.as_str()));
    assert_eq!(refused(&mut k, &dep(de(21), "59000")), Rejection::Cheque { number: s("777001"), reason: "post-dated cheque not on hold" });
    // Another one given back before its date.
    let p2 = Pdc { id: s("PDC-2"), cheque: s("777002"), items: vec![], ..pdc };
    ok(&mut k, &Request::Cheque(ChequeRequest::PdcReceive(p2)));
    ok(&mut k, &Request::Cheque(ChequeRequest::PdcCancel { id: s("PDC-2"), reason: s("customer paid by NEFT"), date: de(6) }));
    assert!(cheques::pdc_due(&k.state, de(31)).is_empty());
}

#[test]
fn apar_154_returned_cheque_debits_the_customer_again() {
    // C-2's cheque 445566 (59,000) deposited and credited, then returned unpaid with 500
    // charges: Cr Bank 59,500 / Dr C-2 59,000 (due as the invoice, 1 Dec) / Dr bank charges
    // 500. With charges passed on, the 500 is a debit on C-2 too.
    for to_partner in [false, true] {
        let mut k = kernel_with(|c| c.banking.return_charges_to_partner = to_partner);
        let x = inv(&mut k, nov(1), "C-2", "59000");
        let slip = DepositSlip {
            id: s("DEP-1"),
            date: nov(20),
            doc_type: s("BR"),
            currency: s("INR"),
            account: s("113400"),
            cheques: vec![DepositCheque {
                cheque: s("445566"),
                account: s("180300"),
                partner: s("C-2"),
                amount: dec("59000"),
                items: vec![it(&x, 1)],
                pdc: None,
            }],
            user_group: None,
        };
        for r in cheques::deposit_requests(&slip) {
            ok(&mut k, &r);
        }
        let out = bank::interpret(&k.config, &k.state, &statement("HDFC-21", nov(21), vec![stl("DEP", "59000", "DEP-1")]), None).expect("i");
        post_statement(&mut k, &out);
        let ret = StatementLine { charges: dec("500"), ..stl("RET", "-59500", "CHQ 445566 RETURNED UNPAID") };
        let out = bank::interpret(&k.config, &k.state, &statement("HDFC-22", nov(25), vec![ret]), None).expect("i");
        assert_eq!(out[0].matched, Match::Returned);
        let d = ok(&mut k, &out[0].bank_posting);
        let charges = if to_partner { row(L::Entered, "180300", "500") } else { row(L::Entered, "621100", "500") };
        assert_eq!(rows(&d), vec![row(L::Entered, "111400", "-59500"), row(L::Entered, "180300", "59000"), charges]);
        assert_eq!(d.lines[1].invoice_ref, Some(it(&x, 1)));
        assert_eq!(terms::item_due(&k.config, &k.state, &it(&d, 2)).expect("due").net, de(1));
        assert_eq!(bal(&k, "180300"), if to_partner { dec("59500") } else { dec("59000") });
    }
}

#[test]
fn apar_100_149_payment_advice_settles_items_with_deductions() {
    // C-2: A 1,00,000 (their ref SI-100) and B 50,000. Advice ADV-9: A paid 99,400 less 600
    // bank charges, B paid in full. Statement credit 1,49,400 "REMITTANCE ADV-9": Dr bank
    // clearing 1,49,400, Dr bank charges 600 / Cr C-2 1,50,000.
    let mut k = kernel();
    let a = inv_ref(&mut k, nov(1), "C-2", "100000", "SI-100");
    let b = inv(&mut k, nov(1), "C-2", "50000");
    let adv = PaymentAdvice {
        id: s("ADV-9"),
        account: s("180300"),
        partner: s("C-2"),
        currency: s("INR"),
        lines: vec![
            AdviceLine { reference: Some(s("SI-100")), amount: dec("99400"), deduction: dec("600"), reason: Some(s("BC")), ..Default::default() },
            AdviceLine { document: Some(b.number.clone()), amount: dec("50000"), ..Default::default() },
        ],
    };
    assert_eq!(bank::advice_items(&k.state, &adv).expect("items"), vec![it(&a, 1), it(&b, 1)]);
    let st = statement("HDFC-30", nov(25), vec![stl("NEFT", "149400", "REMITTANCE ADV-9")]);
    let out = bank::interpret_with(&k.config, &k.state, &st, None, &[adv]).expect("i");
    assert_eq!(out[0].matched, Match::Advice);
    let d = post_statement(&mut k, &out);
    assert_eq!(
        rows(&d[1]),
        vec![row(L::Payment, "123600", "149400"), row(L::Clearing, "180300", "-150000"), row(L::PaymentDifference, "621100", "600")]
    );
    assert_eq!((bal(&k, "180300"), bal(&k, "123600")), (dec("0"), dec("0")));
    // A disputed deduction (quality, 5,000 of 40,000) stays open as a residual item.
    let c = inv(&mut k, nov(1), "C-2", "40000");
    let adv = PaymentAdvice {
        id: s("ADV-10"),
        account: s("180300"),
        partner: s("C-2"),
        currency: s("INR"),
        lines: vec![AdviceLine {
            document: Some(c.number.clone()),
            amount: dec("35000"),
            deduction: dec("5000"),
            reason: Some(s("QD")),
            ..Default::default()
        }],
    };
    let r = bank::advice_clearing(&k.config, &k.state, &adv, nov(26), "BR", (s("111400"), dec("35000")), None, None).expect("advice");
    let d = ok(&mut k, &r);
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "35000"), row(L::Clearing, "180300", "-40000"), row(L::Customer, "180300", "5000")]);
    assert_eq!(d.lines[2].reason.as_deref(), Some("QD"));
}

#[test]
fn apar_150_151_statement_charges_and_foreign_currency_amount() {
    // Charges inside a credit: C-2 pays 59,000, the bank keeps 100: line 58,900 with charges
    // 100 -> Dr Bank 58,900, Dr charges 100 / Cr bank clearing 59,000; the invoice clears in
    // full.
    let mut k = kernel();
    let x = inv(&mut k, nov(1), "C-2", "59000");
    let line = StatementLine { charges: dec("100"), ..stl("NEFT", "58900", &format!("INV {}", x.number)) };
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-40", nov(25), vec![line]), None).expect("i");
    assert_eq!(out[0].matched, Match::Document);
    let d = post_statement(&mut k, &out);
    assert_eq!(rows(&d[0]), vec![row(L::Entered, "111400", "58900"), row(L::Entered, "621100", "100"), row(L::Entered, "123600", "-59000")]);
    assert_eq!(rows(&d[1]), vec![row(L::Payment, "123600", "59000"), row(L::Clearing, "180300", "-59000")]);
    assert_eq!(bal(&k, "123600"), dec("0"));
    // C-4 owes USD 10,000 (2 Dec at 84 = 8,40,000). On 15 Dec (table 85) the bank credits
    // INR 8,48,000 for USD 10,000 (84.80). Bank side posted in USD at 84.80; the customer
    // cleared at 85 (gain 10,000) and the clearing-account pair at 84.80 vs 85 (loss 2,000):
    // net realised gain 8,000 = 8,48,000 - 8,40,000.
    let u = ok(&mut k, &sample::journal("JE", de(2), "USD", &[("180300", Some("C-4"), "10000"), ("860500", None, "-10000")]));
    let line = StatementLine { original: Some((s("USD"), dec("10000"))), ..stl("NEFT", "848000", &format!("INV {}", u.number)) };
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-41", de(15), vec![line]), None).expect("i");
    let d = post_statement(&mut k, &out);
    assert_eq!(
        d[0].lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect::<Vec<_>>(),
        vec![(s("111400"), dec("10000"), dec("848000")), (s("123600"), dec("-10000"), dec("-848000"))]
    );
    assert!(k.state.cleared.contains_key(&it(&u, 1)));
    assert_eq!(bal(&k, "123600"), dec("0"));
    assert_eq!(bal(&k, "330600") + bal(&k, "330900"), dec("-8000"));
    assert_eq!(bal(&k, "111400"), dec("906900"));
}

#[test]
fn apar_152_155_unmatched_line_post_processed_and_kept_out_of_dunning() {
    // 20,000 from C-2's bank without a reference while C-2 has two items of 20,000: payment on
    // account, and C-2 is kept out of dunning for 14 days. An unknown payer's 7,000 waits on
    // the bank clearing account until a person names the items (C-3's invoice): Dr bank
    // clearing 7,000 / Cr C-3, and the clearing account is empty again.
    let mut k = kernel();
    let x = inv(&mut k, nov(1), "C-2", "20000");
    inv(&mut k, nov(2), "C-2", "20000");
    let y = inv(&mut k, nov(3), "C-3", "7000");
    let l1 = StatementLine { partner_bank: Some(s("50200022222222/HDFC0000002")), ..stl("NEFT", "20000", "PAYMENT") };
    let st = statement("HDFC-50", nov(25), vec![l1, stl("NEFT", "7000", "MISC")]);
    let out = bank::interpret(&k.config, &k.state, &st, None).expect("i");
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), vec![Match::OnAccount, Match::None]);
    assert_eq!(bank::dunning_blocks(&k.config, nov(25), &out), vec![(s("C-2"), de(9))]);
    post_statement(&mut k, &out);
    assert_eq!(bal(&k, "123600"), dec("-7000"));
    let _ = x;
    let r =
        bank::process_line(&k.state, "HDFC-50", 2, "180300", Some("C-3"), vec![it(&y, 1)], ClearingMode::Full, "BR", nov(26), None).expect("line");
    let d = ok(&mut k, &r);
    assert_eq!(rows(&d), vec![row(L::Payment, "123600", "7000"), row(L::Clearing, "180300", "-7000")]);
    post_statement(&mut k, &[]);
    assert_eq!(bal(&k, "123600"), dec("0"));
    assert_eq!(
        bank::process_line(&k.state, "HDFC-50", 2, "180300", Some("C-3"), vec![], ClearingMode::OnAccount, "BR", nov(26), None).err(),
        Some(Rejection::BankLine { line: 2, reason: "no open statement line with this assignment" })
    );
}

#[test]
fn apar_158_lockbox_file_with_invoice_lists() {
    // Collection file LB-5: C-2 pays 1,18,000 for its invoices SI-1 (1,00,000) and B (18,000);
    // C-1 (known by its bank account) 5,000 with no list -> on account.
    let mut k = kernel();
    let a = inv_ref(&mut k, nov(1), "C-2", "100000", "SI-1");
    let b = inv(&mut k, nov(1), "C-2", "18000");
    let f = LockboxFile {
        id: s("LB-5"),
        code: s("LBX"),
        bank_account: s("111400"),
        currency: s("INR"),
        date: nov(25),
        lines: vec![
            LockboxLine {
                amount: dec("118000"),
                partner: Some(s("C-2")),
                cheque: Some(s("300001")),
                invoices: vec![
                    AdviceLine { reference: Some(s("SI-1")), amount: dec("100000"), ..Default::default() },
                    AdviceLine { document: Some(b.number.clone()), amount: dec("18000"), ..Default::default() },
                ],
                ..Default::default()
            },
            LockboxLine { amount: dec("5000"), partner_bank: Some(s("50100012345678/HDFC0000001")), ..Default::default() },
        ],
        user_group: None,
    };
    let out = bank::lockbox(&k.config, &k.state, &f).expect("lockbox");
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), vec![Match::Advice, Match::OnAccount]);
    let d = post_statement(&mut k, &out);
    assert_eq!(rows(&d[1]), vec![row(L::Payment, "123600", "118000"), row(L::Clearing, "180300", "-118000")]);
    assert_eq!(rows(&d[3]), vec![row(L::Payment, "123600", "5000"), row(L::Customer, "180300", "-5000")]);
    assert!(k.state.cleared.contains_key(&it(&a, 1)) && k.state.cleared.contains_key(&it(&b, 1)));
    assert_eq!((bal(&k, "123600"), bal(&k, "111400")), (dec("0"), dec("123000")));
}

#[test]
fn apar_159_160_cash_journal() {
    // Cash 10,000 on 1 Dec. 2 Dec: conveyance 1,250 paid, 5,000 drawn from the bank -> 8,750,
    // 13,750. An expense of 20,000 would leave -6,250: refused.
    let mut k = kernel();
    let open = ok(&mut k, &sample::journal("JE", de(1), "INR", &[("100500", None, "10000"), ("111400", None, "-10000")]));
    let entry = |t: &str, amount: &str| CashEntry { transaction: s(t), amount: dec(amount), text: s(t), ..Default::default() };
    let book = |entries: Vec<CashEntry>| CashBook {
        cash_account: s("100500"),
        currency: s("INR"),
        date: de(2),
        doc_type: s("JE"),
        entries,
        user_group: None,
    };
    let b = book(vec![entry("EXP", "-1250"), entry("B2C", "5000"), entry("REV", "300")]);
    // The third entry is deleted before posting.
    let b = b.without(2);
    let r = cash::cash_journal(&k.config, &k.state, &b).expect("cash");
    assert_eq!((r.opening, r.running.clone(), r.closing), (dec("10000"), vec![dec("8750"), dec("13750")], dec("13750")));
    let d: Vec<Document> = r.requests.iter().map(|q| ok(&mut k, q)).collect();
    assert_eq!(rows(&d[0]), vec![row(L::Entered, "100500", "-1250"), row(L::Entered, "600500", "1250")]);
    assert_eq!(rows(&d[1]), vec![row(L::Entered, "100500", "5000"), row(L::Entered, "111400", "-5000")]);
    assert_eq!(
        cash::cash_journal(&k.config, &k.state, &book(vec![entry("EXP", "-20000")])).err(),
        Some(Rejection::NegativeCash { entry: 1, balance: dec("-6250") })
    );
    assert_eq!(cash::cash_journal(&k.config, &k.state, &book(vec![entry("EXP", "100")])).err(), Some(Rejection::NotPositive("cash paid out")));
    // Customer pays an invoice in cash; a vendor gets an advance in cash.
    let x = inv(&mut k, nov(1), "C-2", "3000");
    let cus = CashEntry { partner: Some(s("C-2")), items: vec![it(&x, 1)], ..entry("CUS", "3000") };
    let ven = CashEntry { partner: Some(s("V-2")), ..entry("VEN", "-2000") };
    let r = cash::cash_journal(&k.config, &k.state, &book(vec![cus, ven])).expect("cash");
    let d2: Vec<Document> = r.requests.iter().map(|q| ok(&mut k, q)).collect();
    assert_eq!(rows(&d2[0]), vec![row(L::Payment, "100500", "3000"), row(L::Clearing, "180300", "-3000")]);
    assert_eq!(rows(&d2[1]), vec![row(L::Payment, "100500", "-2000"), row(L::Vendor, "220900", "2000")]);
    assert_eq!(cash::balance(&k.state, "100500", "INR"), dec("14750"));
    // Reversal of the bank withdrawal is fine (9,750 left); of the opening 10,000 after
    // spending 9,750 more it would make the cash negative.
    let rev = cash::cash_reversal(&k.state, "100500", &d[1].number, de(2), "01").expect("reverse");
    ok(&mut k, &rev);
    let spend = cash::cash_journal(&k.config, &k.state, &book(vec![entry("EXP", "-9750")])).expect("cash");
    ok(&mut k, &spend.requests[0]);
    assert_eq!(
        cash::cash_reversal(&k.state, "100500", &open.number, de(2), "02").err(),
        Some(Rejection::NegativeCash { entry: 1, balance: dec("-10000") })
    );
}

#[test]
fn apar_161_bank_reconciliation_statement() {
    // Bank 5,00,000. Cheque 000123 of 25,000 not presented; deposit of 59,000 not credited;
    // 2,000 received on the statement but not yet applied. Book (bank + clearing accounts)
    // 5,34,000; less deposits not credited 59,000, plus cheques not presented 25,000, plus
    // credits not in the book 2,000 = 5,02,000 = bank statement.
    let mut k = kernel();
    ok(&mut k, &sample::journal("JE", nov(1), "INR", &[("111400", None, "500000"), ("860500", None, "-500000")]));
    let b = bill(&mut k, nov(1), "V-2", "25000");
    cheque(&mut k, nov(20), "V-2", vec![it(&b, 1)], "25000", None);
    let x = inv(&mut k, nov(1), "C-2", "59000");
    let slip = DepositSlip {
        id: s("DEP-9"),
        date: nov(25),
        doc_type: s("BR"),
        currency: s("INR"),
        account: s("113400"),
        cheques: vec![DepositCheque {
            cheque: s("1"),
            account: s("180300"),
            partner: s("C-2"),
            amount: dec("59000"),
            items: vec![it(&x, 1)],
            pdc: None,
        }],
        user_group: None,
    };
    for r in cheques::deposit_requests(&slip) {
        ok(&mut k, &r);
    }
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-60", nov(28), vec![stl("NEFT", "2000", "UNKNOWN")]), None).expect("i");
    post_statement(&mut k, &out);
    let accs: Vec<String> = ["123600", "124800", "127210", "113400"].iter().map(|a| s(a)).collect();
    let rec = bank::reconciliation(&k.state, "111400", &accs, "INR", nov(30), dec("502000")).expect("recon");
    assert_eq!((rec.bank_book, rec.clearing_book, rec.per_bank, rec.difference), (dec("502000"), dec("32000"), dec("502000"), dec("0")));
    assert_eq!(
        rec.not_in_bank.iter().map(|x| (x.account.clone(), x.amount)).collect::<Vec<_>>(),
        vec![(s("127210"), dec("-25000")), (s("113400"), dec("59000"))]
    );
    assert_eq!(rec.not_in_book.iter().map(|x| x.amount).collect::<Vec<_>>(), vec![dec("-2000")]);
    // At 24 Nov the deposit did not exist yet; a statement showing 5,01,000 is 1,000 off.
    let early = bank::reconciliation(&k.state, "111400", &accs, "INR", nov(24), dec("501000")).expect("recon");
    assert_eq!((early.not_in_bank.len(), early.per_bank, early.difference), (1, dec("500000"), dec("1000")));
}

/// Issue #257 (APAR-135): MSME interest compounds with monthly rests from the due date. At
/// 18 % on 1,00,000 from 15 Nov 2026 to 30 Jan 2027: 15 Dec +1,500.00 (1,01,500.00), 15 Jan
/// +1,522.50 (1,03,022.50), then 15 days on 1,03,022.50 at 18 % / 365 = 762.0842: total
/// 3,784.5842. A run to 15 Dec (1,500) and a later run to 30 Jan charge 1,500 + 2,284.5842.
#[test]
fn issue_257_msme_interest_compound_monthly_rests() {
    let t = InterestTerms {
        day_count: DayCount::Actual365,
        rates: vec![(Date::new(2020, 1, 1), dec("18"))],
        tolerance_days: 0,
        minimum_amount: None,
        only_debit_items: false,
        compounding: None,
    };
    let c = |from: Date, to: Date| interest::compound_monthly(&t, dec("100000"), from, to).expect("compound");
    assert_eq!(c(nov(15), Date::new(2027, 1, 30)).round_dp(4), dec("3784.5842"));
    assert_eq!(c(nov(15), de(15)), dec("1500"));
    assert_eq!((c(nov(15), Date::new(2027, 1, 30)) - c(nov(15), de(15))).round_dp(4), dec("2284.5842"));
    assert_eq!(c(nov(15), nov(15)), dec("0"));
    // Through the interest run of the micro-enterprise vendor V-5, continued from 15 Dec.
    let mut k = kernel();
    k.config.interest_terms.values_mut().for_each(|x| {
        x.rates = vec![(Date::new(2020, 1, 1), dec("18"))];
        x.day_count = DayCount::Actual365;
    });
    let b = bill(&mut k, Date::new(2026, 10, 1), "V-5", "100000");
    let last: BTreeMap<ItemRef, Date> = [(it(&b, 1), de(15))].into_iter().collect();
    let i = interest::run(&k.config, &k.state, "V-5", Date::new(2027, 1, 30), &last).expect("interest");
    assert_eq!(i.items.iter().map(|x| (x.from, x.to, x.amount)).collect::<Vec<_>>(), vec![(de(15), Date::new(2027, 1, 30), dec("2284.58"))]);
}

// ================================================================ review fixes

/// Issue #160: branch V-3 is managed by its head office V-2. V-3's bill of 25,000 (due 1 Dec)
/// is proposed as one NEFT payment of V-2 with V-3's item. Re-validated without edits it
/// stays 25,000 for V-2 and pays: Cr bank 25,000 / Dr V-3 25,000.
#[test]
fn issue_160_edit_proposal_keeps_branch_items_of_the_head_office() {
    let mut k = kernel_with(|c| {
        c.apar.partner_controls.entry(s("V-3")).or_default().head_office = Some(s("V-2"));
    });
    let b = bill(&mut k, nov(1), "V-3", "25000");
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    assert_eq!((p.payments.len(), p.payments[0].partner.as_deref(), p.payments[0].amount), (1, Some("V-2"), dec("25000")));
    let e = payments::edit_proposal(&k.config, &k.state, &r, &p, &[], "t").expect("edit");
    assert_eq!(e.proposal, p);
    let q = payments::payment_requests(&k.config, &r, &e.proposal);
    let d = ok(&mut k, &q[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-25000"), row(L::Clearing, "220900", "25000")]);
    assert!(k.state.cleared.contains_key(&it(&b, 1)));
}

/// Issue #161 (1): the configuration makes 10,000 available on bank 111400, the run 5,00,000.
/// The run pays V-2's 50,000 from 111400; the edit with the run's options keeps it (the
/// configuration's 10,000 alone refuses it), and a run allowing only 1,000 refuses it.
#[test]
fn issue_161_edit_proposal_uses_the_runs_available_amounts() {
    let mut k = kernel_with(|c| {
        c.banking.available.insert(s("111400"), dec("10000"));
    });
    bill(&mut k, nov(1), "V-2", "50000");
    let r = run(nov(28), de(5), &["NEFT"]);
    let o = RunOptions { available: [(s("111400"), dec("500000"))].into_iter().collect(), ..Default::default() };
    let p = payments::proposal_with(&k.config, &k.state, &r, &o).expect("p");
    assert_eq!((p.payments[0].amount, p.payments[0].bank.as_deref()), (dec("50000"), Some("111400")));
    let e = payments::edit_proposal_with(&k.config, &k.state, &r, &o, &p, &[], "t").expect("edit");
    assert_eq!(e.proposal, p);
    assert_eq!(
        payments::edit_proposal(&k.config, &k.state, &r, &p, &[], "t").err(),
        Some(Rejection::ProposalInvalid(s("bank 111400 has only 10000 available")))
    );
    let low = RunOptions { available: [(s("111400"), dec("1000"))].into_iter().collect(), ..Default::default() };
    assert_eq!(
        payments::edit_proposal_with(&k.config, &k.state, &r, &low, &p, &[], "t").err(),
        Some(Rejection::ProposalInvalid(s("bank 111400 has only 1000 available")))
    );
}

/// Issue #161 (2): V-3 (no bank details, cheque only) has V-2 as alternative payee, which
/// takes NEFT. The proposal pays V-3's 25,000 to V-2 by NEFT; the edit checks the methods and
/// bank details of the payee V-2 as well and keeps it.
#[test]
fn issue_161_edit_proposal_checks_the_payee() {
    let mut k = kernel_with(|c| {
        c.apar.partner_controls.entry(s("V-3")).or_default().alt_payee = Some(s("V-2"));
        c.banking.partners.insert(s("V-2"), PartnerPayment { methods: vec![s("NEFT")], ..Default::default() });
        c.banking.partners.insert(s("V-3"), PartnerPayment { methods: vec![s("CHQ")], ..Default::default() });
    });
    bill(&mut k, nov(1), "V-3", "25000");
    let r = run(nov(28), de(5), &["NEFT", "CHQ"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("p");
    let x = &p.payments[0];
    assert_eq!((x.partner.as_deref(), x.payee.as_deref(), x.method.as_deref(), x.amount), (Some("V-3"), Some("V-2"), Some("NEFT"), dec("25000")));
    let e = payments::edit_proposal(&k.config, &k.state, &r, &p, &[], "t").expect("edit");
    assert_eq!(e.proposal, p);
}

/// Issue #159: V-4 is paid USD 10,000 through the outgoing clearing account on 5 Dec at 84:
/// Cr 124800 8,40,000. On 15 Dec (table 85) the bank debits INR 8,48,000 for USD 10,000
/// (84.80) and names the payment. The bank moves by the statement's 8,48,000 (not 8,50,000 at
/// the table rate); 124800 is cleared at its book 8,40,000 and the 8,000 difference is a
/// realised loss.
#[test]
fn issue_159_own_payment_in_foreign_currency_at_the_banks_rate() {
    let mut k = kernel();
    let u = ok(&mut k, &sample::journal("JE", de(2), "USD", &[("220900", Some("V-4"), "-10000"), ("600500", None, "10000")]));
    let pay = Clearing { currency: s("USD"), ..clearing(de(5), "220900", "V-4", vec![it(&u, 1)], Some(("124800", "10000")), ClearingMode::Full) };
    let pd = ok(&mut k, &Request::Clearing(pay));
    assert_eq!(bal(&k, "124800"), dec("-840000"));
    let bank_before = bal(&k, "111400");
    let line = StatementLine { original: Some((s("USD"), dec("10000"))), ..stl("PAY", "-848000", &format!("NEFT REF {}", pd.number)) };
    let out = bank::interpret(&k.config, &k.state, &statement("HDFC-70", de(15), vec![line]), None).expect("i");
    assert_eq!(out[0].matched, Match::Payment);
    let d = ok(&mut k, &out[0].bank_posting);
    assert_eq!(d.lines.iter().find(|l| l.account == "111400").map(|l| (l.doc, l.local)), Some((dec("-10000"), dec("-848000"))));
    assert_eq!(bal(&k, "111400") - bank_before, dec("-848000"));
    assert_eq!(bal(&k, "124800"), dec("0"));
    let realised: Decimal = d.lines.iter().filter(|l| l.role == L::ExchangeRealised).map(|l| l.local).sum();
    assert_eq!(realised, dec("8000"));
}

/// Issue #170: V-2's bill of 1,000 is paid in cash. An entry typed as received (+1,000) is
/// refused: the item sends the cash out. Typed as paid (-1,000) with no cash it is refused as
/// negative cash; with 5,000 in hand it leaves 4,000 and posts Cr cash 1,000 / Dr V-2 1,000.
#[test]
fn issue_170_cash_entry_sign_must_follow_its_items() {
    let mut k = kernel();
    let b = bill(&mut k, nov(1), "V-2", "1000");
    let book = |amount: &str| CashBook {
        cash_account: s("100500"),
        currency: s("INR"),
        date: de(2),
        doc_type: s("JE"),
        entries: vec![CashEntry {
            transaction: s("VEN"),
            amount: dec(amount),
            text: s("VEN"),
            partner: Some(s("V-2")),
            items: vec![it(&b, 1)],
            ..Default::default()
        }],
        user_group: None,
    };
    assert_eq!(cash::cash_journal(&k.config, &k.state, &book("1000")).err(), Some(Rejection::NotPositive("cash direction differs from the items")));
    assert_eq!(cash::cash_journal(&k.config, &k.state, &book("-1000")).err(), Some(Rejection::NegativeCash { entry: 1, balance: dec("-1000") }));
    ok(&mut k, &sample::journal("JE", de(1), "INR", &[("100500", None, "5000"), ("111400", None, "-5000")]));
    let r = cash::cash_journal(&k.config, &k.state, &book("-1000")).expect("cash");
    assert_eq!((r.running.clone(), r.closing), (vec![dec("4000")], dec("4000")));
    let d = ok(&mut k, &r.requests[0]);
    assert_eq!(rows(&d), vec![row(L::Payment, "100500", "-1000"), row(L::Clearing, "220900", "1000")]);
}

/// Issue #169: C-2 has interest terms of 12 % a year (Actual/365) on all items. An unapplied
/// credit memo of 36,500 (no invoice reference) earns 36,500 x 12 % / 365 = 12 a day of
/// credit interest: its base is -36,500 and its interest negative, never charged to C-2.
#[test]
fn issue_169_credit_item_without_invoice_reference_earns_credit_interest() {
    let mut k = kernel_with(|c| {
        c.interest_terms.insert(
            s("IT12"),
            InterestTerms {
                day_count: DayCount::Actual365,
                rates: vec![(Date::new(2020, 1, 1), dec("12"))],
                tolerance_days: 0,
                minimum_amount: None,
                only_debit_items: false,
                compounding: None,
            },
        );
        if let Some(p) = c.partners.get_mut("C-2") {
            p.interest = Some(s("IT12"));
        }
    });
    let cm = ok(&mut k, &sample::journal("JE", nov(1), "INR", &[("180300", Some("C-2"), "-36500"), ("860500", None, "36500")]));
    let i = interest::run(&k.config, &k.state, "C-2", de(31), &BTreeMap::new()).expect("interest");
    assert_eq!(i.items.len(), 1);
    let x = &i.items[0];
    assert_eq!(x.item, it(&cm, 1));
    assert!(x.days > 0);
    assert_eq!((x.base, x.amount), (dec("-36500"), dec("-12") * Decimal::from(x.days)));
    assert_eq!(i.total, x.amount);
}

#[test]
fn fixed_cash_discount_is_the_same_in_proposal_edit_and_advice() {
    let mut k = kernel();
    let mut bill = sample::journal("JE", nov(20), "INR", &[("220900", Some("V-1"), "-50000"), ("600500", None, "50000")]);
    if let Request::Journal(j) = &mut bill {
        j.lines[0].ext = Some(items::ItemExtra { discount_amount: Some(dec("750")), ..Default::default() });
    }
    ok(&mut k, &bill);
    // The fixed 750 replaces the standard 2% of 50,000. Bank movement = 49,250.
    let r = run(nov(28), de(5), &["NEFT"]);
    let p = payments::proposal(&k.config, &k.state, &r).expect("proposal");
    assert_eq!(p.payments[0].amount, dec("49250"));
    let edited = payments::edit_proposal(&k.config, &k.state, &r, &p, &[], "treasurer").expect("recheck");
    assert_eq!(edited.proposal, p);
    let docs: Vec<_> = payments::payment_requests(&k.config, &r, &p).iter().map(|q| ok(&mut k, q)).collect();
    let records = payments::posted_payment_medium(&k.config, &k.state, &r, &p, &docs).expect("payment");
    assert_eq!((records[0].amount, records[0].items[0].discount), (dec("49250"), dec("750")));
}
