//! Shared company for the payables/receivables tests (the payables and receivables spec): the sample
//! company plus special-ledger accounts and transactions, partners for netting, head office,
//! one-time accounts and dunning. Rates: USD 83 INR from April 2026, 84 from 1 Dec, 85 from
//! 10 Dec; EUR 90.1234 INR / 1.085 USD. Group currency USD.
#![allow(dead_code)]

use ledger_kernel::items::{AparSettings, PartnerControl, SpecialClass, SpecialLedger};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

fn net_term(description: &str, net_days: u32) -> PaymentTerm {
    PaymentTerm {
        description: s(description),
        baseline: BaselineRule::DocumentDate,
        entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1: None, discount2: None, net_days }],
        customers_only: false,
        vendors_only: false,
        payment_block: false,
    }
}

pub fn partner(name: &str, kind: AccountKind, terms: &str) -> Partner {
    Partner {
        name: s(name),
        kind,
        account: Some(s(if kind == AccountKind::Vendor { "220900" } else { "180300" })),
        tolerance_group: None,
        payment_terms: Some(s(terms)),
        bank_account: None,
        credit: None,
        interest: None,
    }
}

fn special(kind: AccountKind, ind: &str, class: SpecialClass, normal: &str, acc: &str) -> SpecialLedger {
    SpecialLedger {
        kind,
        indicator: s(ind),
        description: String::new(),
        class,
        accounts: [(s(normal), s(acc))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    }
}

/// The sample company plus what the payables/receivables tests need.
pub fn cfg() -> Config {
    use AccountKind::*;
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, Gl, false) };
    for (no, a) in [
        ("117010", Account { currency: Some(s("USD")), ..gl("EEFC bank account (USD)") }),
        ("181500", Account::new("Advances from customers", Customer, false)),
        ("184200", Account::new("Down-payment requests (customers)", Customer, false)),
        ("182400", Account::new("Bills receivable", Customer, false)),
        ("182700", Account::new("Guarantees received", Customer, false)),
        ("183010", Account::new("Security deposits received", Customer, false)),
        ("183300", Account::new("Doubtful receivables", Customer, false)),
        ("183600", Account::new("Individual value adjustments", Customer, false)),
        ("183900", Account::new("Bill requests (customers)", Customer, false)),
        ("223600", Account::new("Advances to vendors", Vendor, false)),
        ("224500", Account::new("Down-payment requests (vendors)", Vendor, false)),
        ("225400", Account::new("Bills payable", Vendor, false)),
        ("226300", Account::new("Payment requests (vendors)", Vendor, false)),
        ("277800", gl("Guarantees: offsetting account")),
        ("237500", gl("Output GST")),
        ("234500", gl("GST on advances: clearing")),
        ("345600", Account { open_items: true, ..gl("Liability from bills discounted") }),
        ("126010", Account { open_items: true, ..gl("Bills at bank for collection") }),
        ("185100", gl("Provision for doubtful debts")),
        ("622200", pl("Bill discounting charges")),
        ("782400", pl("Bad debts written off")),
        ("784800", pl("Provision for doubtful debts (expense)")),
        ("820800", pl("Interest income")),
        ("821600", pl("Interest expense")),
        ("822400", pl("Dunning charges income")),
        ("677200", pl("Freight deducted by customers")),
    ] {
        c.accounts.insert(s(no), a);
    }
    c.payment_terms.insert(s("IMM"), net_term("Due at once", 0));
    c.payment_terms.insert(s("N90"), net_term("Net 90 days", 90));
    for (k, p) in [
        ("C-3", partner("Kraft Mills Ltd (customer)", Customer, "N30")),
        ("V-3", partner("Kraft Mills Ltd (supplier)", Vendor, "N30")),
        ("C-4", Partner { interest: Some(s("18")), ..partner("Andhra Board Mills", Customer, "N30") }),
        ("H-1", partner("Head office customer", Customer, "N30")),
        ("B-1", partner("Branch customer", Customer, "N30")),
        ("C-9", partner("One-time customers", Customer, "N30")),
        ("V-9", partner("One-time vendors", Vendor, "N30")),
        ("V-4", Partner { bank_account: Some(s("111/HDFC0000001")), ..partner("Transporter", Vendor, "N30") }),
        ("V-5", Partner { bank_account: Some(s("222/ICIC0000001")), ..partner("Factoring company", Vendor, "N30") }),
        ("V-6", partner("MSME supplier", Vendor, "N30")),
    ] {
        c.partners.insert(s(k), p);
    }
    c.series.insert(s("CR"), Series::new("CR", 8, false, None));
    c.series.insert(s("CD"), Series::new("CD", 8, false, None));
    c.series.insert(s("WX"), Series::new("WX", 8, false, None));
    c.series.insert(s("IN"), Series::new("IN", 8, false, None));
    c.series.insert(s("MA"), Series::new("MA", 8, false, None));
    c.series.insert(s("PV"), Series::new("PV", 8, false, None));
    c.difference_reasons.insert(s("FR"), DifferenceReason { text: s("Freight deducted"), account: Some(s("677200")), disputed: false });

    let mut a = AparSettings::default();
    let mut req = special(Customer, "F", SpecialClass::Request, "180300", "184200");
    req.targets = vec![s("A")];
    let mut vreq = special(Vendor, "F", SpecialClass::Request, "220900", "224500");
    vreq.targets = vec![s("A")];
    let mut preq = special(Vendor, "P", SpecialClass::Request, "220900", "226300");
    preq.targets = vec![s("")];
    let mut breq = special(Customer, "R", SpecialClass::Request, "180300", "183900");
    breq.targets = vec![s("W")];
    let mut guar = special(Customer, "G", SpecialClass::Statistical, "180300", "182700");
    guar.offset_account = Some(s("277800"));
    let mut dep = special(Customer, "H", SpecialClass::Other, "180300", "183010");
    dep.credit_relevant = true;
    a.special_ledger = vec![
        special(Customer, "A", SpecialClass::DownPayment, "180300", "181500"),
        req,
        special(Customer, "W", SpecialClass::Bill, "180300", "182400"),
        breq,
        guar,
        dep,
        special(Customer, "E", SpecialClass::Other, "180300", "183300"),
        special(Customer, "V", SpecialClass::ValueAdjustment, "180300", "183600"),
        special(Vendor, "A", SpecialClass::DownPayment, "220900", "223600"),
        vreq,
        special(Vendor, "W", SpecialClass::Bill, "220900", "225400"),
        preq,
    ];
    let ctl = |f: &dyn Fn(&mut PartnerControl)| {
        let mut p = PartnerControl::default();
        f(&mut p);
        p
    };
    a.partner_controls = [
        (
            "C-3",
            ctl(&|p| {
                p.linked_partner = Some(s("V-3"));
                p.net_with = true;
            }),
        ),
        (
            "V-3",
            ctl(&|p| {
                p.linked_partner = Some(s("C-3"));
                p.net_with = true;
            }),
        ),
        ("B-1", ctl(&|p| p.head_office = Some(s("H-1")))),
        ("C-9", ctl(&|p| p.one_time = true)),
        ("V-9", ctl(&|p| p.one_time = true)),
        ("V-4", ctl(&|p| p.alt_payee = Some(s("V-5")))),
        (
            "V-6",
            ctl(&|p| {
                p.payee_in_document = true;
                p.permitted_payees = vec![s("V-5")];
            }),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (s(k), v))
    .collect::<BTreeMap<_, _>>();
    a.tax_accounts = vec![s("237500")];
    c.apar = a;
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

// ---------------------------------------------------------------- helpers

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// Post and return the document with the engine's messages (warnings).
pub fn ok_msgs(k: &mut Kernel, r: &Request) -> (Document, Vec<String>) {
    let p = engine::post(&k.config, &k.state, r).unwrap_or_else(|e| panic!("{e:?}"));
    let rules = p.messages.iter().map(|m| m.rule.clone()).collect();
    let doc = p.document.clone();
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    (doc, rules)
}

/// The request is refused and nothing changes.
pub fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    e
}

pub fn it(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.balance(account).local
}

pub fn jl(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount: dec(amount), ..Default::default() }
}

pub fn jr(doc_type: &str, date: Date, cur: &str, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: s(doc_type),
        date,
        currency: s(cur),
        text: String::new(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

pub fn jr_ref(doc_type: &str, date: Date, cur: &str, reference: &str, lines: Vec<JournalLine>) -> Request {
    match jr(doc_type, date, cur, lines) {
        Request::Journal(mut j) => {
            j.reference = Some(s(reference));
            Request::Journal(j)
        }
        _ => unreachable!(),
    }
}

/// Invoice without tax on the customer account 180300 (line 1) against sales.
pub fn invoice(k: &mut Kernel, date: Date, partner: &str, amount: &str) -> Document {
    ok(k, &jr("SI", date, "INR", vec![jl("180300", Some(partner), amount), jl("860500", None, &format!("-{amount}"))]))
}

/// Vendor invoice (line 1 = vendor credit) against office expenses.
pub fn vendor_invoice(k: &mut Kernel, date: Date, partner: &str, amount: &str) -> Document {
    ok(k, &jr("PI", date, "INR", vec![jl("220900", Some(partner), &format!("-{amount}")), jl("600500", None, amount)]))
}

pub fn clearing(
    date: Date,
    cur: &str,
    account: &str,
    partner: &str,
    items: Vec<ItemRef>,
    bank: Option<(&str, &str)>,
    mode: ClearingMode,
) -> Clearing {
    Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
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

pub fn items(r: items::ItemRequest) -> Request {
    Request::Items(r)
}

/// (account, partner, local amount) of each line.
pub fn rows(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect()
}

pub fn row(account: &str, partner: Option<&str>, amount: &str) -> (String, Option<String>, Decimal) {
    (s(account), partner.map(s), dec(amount))
}

pub fn is_open(k: &Kernel, r: &ItemRef) -> bool {
    k.state.open.contains(r)
}
