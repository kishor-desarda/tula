//! Shared helpers of the general-ledger tests (tests/gl_*.rs).
//!
//! Sample rates: USD -> INR 83 from 1 Apr 2026, 84 from 1 Dec 2026, 85 from 10 Dec 2026.
//! Fiscal year April-March: December is period 9, March period 12, special periods 13-16.
#![allow(dead_code)]

use ledger_kernel::gl::model::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

/// The sample company plus the accounts a general ledger needs.
pub fn cfg() -> Config {
    let mut c = sample::config();
    for p in c.partners.values_mut() {
        p.payment_terms = Some(s("N30"));
    }
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    for (no, name) in [
        ("112800", "Bank ICICI current account"),
        ("140710", "Plant and machinery"),
        ("253800", "Prepaid expenses"),
        ("421200", "Accrued expenses"),
        ("180900", "Receivables: regrouping adjustment"),
        ("422400", "Customer advances (regrouped)"),
        ("222700", "Payables: regrouping adjustment"),
        ("200800", "Vendor advances (regrouped)"),
        ("185700", "Receivables: non-current"),
        ("186010", "Receivables: non-current adjustment"),
        ("181800", "Receivables from affiliated companies"),
        ("182100", "Receivables: affiliated adjustment"),
        ("490900", "Translation reserve"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    c.accounts.insert(s("118400"), Account { open_items: true, ..gl("Cash in transit") });
    c.accounts.insert(s("117010"), Account { currency: Some(s("USD")), ..gl("EEFC bank account (USD)") });
    for (no, name) in [
        ("333000", "Exchange differences (manual entries)"),
        ("602500", "Electricity"),
        ("603000", "Rent"),
        ("641600", "Depreciation"),
        ("820800", "Interest income"),
    ] {
        c.accounts.insert(s(no), Account { pl_type: Some(s("X")), ..gl(name) });
    }
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn ctx(user: &str) -> Context {
    Context { user: Some(s(user)), ..Default::default() }
}

pub fn ctx_groups(user: &str, groups: &[&str]) -> Context {
    Context { user: Some(s(user)), groups: groups.iter().map(|g| s(g)).collect(), ..Default::default() }
}

/// Post as user ACCT, apply and audit.
pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    ok_as(k, r, &ctx("ACCT"))
}

pub fn ok_as(k: &mut Kernel, r: &Request, c: &Context) -> Document {
    let doc = k.execute_with(r, c).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// Post with messages, apply and audit.
pub fn ok_msgs(k: &mut Kernel, r: &Request, c: &Context) -> (Document, Vec<ledger_kernel::rules::Message>) {
    let p = post_with(&k.config, &k.state, r, c).unwrap_or_else(|e| panic!("{e:?}"));
    let out = (p.document.clone(), p.messages.clone());
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    out
}

pub fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    refuse_as(k, r, &ctx("ACCT"))
}

/// A refusal: returns the rejection and checks that nothing changed.
pub fn refuse_as(k: &mut Kernel, r: &Request, c: &Context) -> Rejection {
    let before = k.state.clone();
    let e = k.execute_with(r, c).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

pub fn jl(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount: dec(amount), ..Default::default() }
}

pub fn journal(doc_type: &str, date: Date, cur: &str, lines: Vec<JournalLine>) -> Journal {
    Journal {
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
    }
}

pub fn simple(doc_type: &str, date: Date, debit: &str, credit: &str, amount: &str) -> Journal {
    journal(doc_type, date, "INR", vec![jl(debit, None, amount), jl(credit, None, &format!("-{amount}"))])
}

pub fn gl(r: GlRequest) -> Request {
    Request::Gl(r)
}

pub fn entry(e: Entry) -> Request {
    gl(GlRequest::Entry(e))
}

pub fn plain(j: Journal) -> Request {
    entry(Entry::new(j))
}

pub fn rev(date: Date, number: &str, reason: &str) -> Request {
    Request::Reversal(Reversal { date, document: s(number), reason: s(reason) })
}

pub fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

pub type L = (String, Decimal, Decimal, Decimal);

/// Account, document, company and group currency amount of every line.
pub fn lines(doc: &Document) -> Vec<L> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

pub fn l(account: &str, doc: &str, local: &str, group: &str) -> L {
    (s(account), dec(doc), dec(local), dec(group))
}

pub fn bal(k: &Kernel, a: &str) -> Decimal {
    k.state.balance(a).local
}

pub fn gbal(k: &Kernel, a: &str) -> Decimal {
    k.state.balance(a).group
}

/// Balance of an account in one transaction currency (line currency).
pub fn cbal(k: &Kernel, a: &str, cur: &str) -> Decimal {
    k.state.documents.values().flat_map(|d| d.lines.iter().filter(|l| l.account == a && d.line_currency(l) == cur).map(|l| l.doc)).sum()
}

/// Debits and credits of a document balance in company and group currency.
pub fn balanced(doc: &Document) {
    assert!(doc.lines.iter().map(|l| l.local).sum::<Decimal>().is_zero(), "company currency balances");
    assert!(doc.lines.iter().map(|l| l.group).sum::<Decimal>().is_zero(), "group currency balances");
}
