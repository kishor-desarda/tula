//! Shared helpers of the ledger-dimension tests (tests/dims_*.rs).
//!
//! Master data: cost centres CC-100 (profit centre PC-A) and CC-200 (PC-B); profit centres
//! PC-A and PC-C in segment SEG-1, PC-B in SEG-2. Fiscal year April-March, 2026 open.
#![allow(dead_code)]

use ledger_kernel::dims::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub const FROM: Date = Date { y: 2000, m: 1, d: 1 };
pub const TO: Date = Date { y: 9999, m: 12, d: 31 };

pub fn pc(segment: &str) -> ProfitCenter {
    ProfitCenter { segment: Some(s(segment)), ..Default::default() }
}

/// Sample company with cost centres, profit centres and segments (no splitting).
pub fn cfg() -> Config {
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    c.accounts.insert(s("231520"), gl("Input GST"));
    c.accounts.insert(s("271600"), gl("Zero-balance clearing (profit centre / segment)"));
    c.accounts.insert(s("271800"), gl("Assessment clearing"));
    c.accounts.insert(s("112800"), gl("Bank ICICI current account"));
    c.accounts.insert(s("181200"), gl("Receivables: profit-centre adjustment"));
    for (no, name) in [("602500", "Electricity"), ("603000", "Rent"), ("641600", "Depreciation"), ("733300", "Assessment: shared services")] {
        c.accounts.insert(s(no), Account { pl_type: Some(s("X")), ..gl(name) });
    }
    let x = &mut c.dims;
    x.cost_centers.insert(s("CC-100"), CostCenter::new(FROM, TO, Some("PC-A")));
    x.cost_centers.insert(s("CC-200"), CostCenter::new(FROM, TO, Some("PC-B")));
    x.profit_centers.insert(s("PC-A"), pc("SEG-1"));
    x.profit_centers.insert(s("PC-B"), pc("SEG-2"));
    x.profit_centers.insert(s("PC-C"), pc("SEG-1"));
    x.segments.insert(s("SEG-1"), s("Paper machines"));
    x.segments.insert(s("SEG-2"), s("Spares and service"));
    c
}

/// `cfg()` plus standard online splitting with zero-balancing on 271600.
pub fn split_cfg() -> Config {
    let mut c = cfg();
    c.dims.splitting = Some(Splitting { zero_balance_account: Some(s("271600")), ..Default::default() });
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

pub fn ok_msgs(k: &mut Kernel, r: &Request) -> (Document, Vec<ledger_kernel::rules::Message>) {
    let p = post(&k.config, &k.state, r).unwrap_or_else(|e| panic!("{e:?}"));
    let out = (p.document.clone(), p.messages.clone());
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    out
}

/// A refusal: returns the rejection text and checks that nothing changed.
pub fn refuse(k: &mut Kernel, r: &Request) -> String {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    match e {
        Rejection::Dimension(t) => t,
        other => format!("{other:?}"),
    }
}

pub fn jl(account: &str, amount: &str) -> JournalLine {
    JournalLine { account: s(account), amount: dec(amount), ..Default::default() }
}

pub fn jp(account: &str, partner: &str, amount: &str) -> JournalLine {
    JournalLine { account: s(account), partner: Some(s(partner)), amount: dec(amount), ..Default::default() }
}

pub fn jcc(account: &str, cc: &str, amount: &str) -> JournalLine {
    JournalLine { account: s(account), cost_center: Some(s(cc)), amount: dec(amount), ..Default::default() }
}

pub fn jpc(account: &str, pc: &str, amount: &str) -> JournalLine {
    JournalLine { account: s(account), profit_center: Some(s(pc)), amount: dec(amount), ..Default::default() }
}

pub fn journal(doc_type: &str, date: Date, lines: Vec<JournalLine>) -> Journal {
    Journal {
        doc_type: s(doc_type),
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
    }
}

pub fn j(doc_type: &str, date: Date, lines: Vec<JournalLine>) -> Request {
    Request::Journal(journal(doc_type, date, lines))
}

/// (account, profit centre, segment, company-currency amount) of every line.
pub fn dims_of(doc: &Document) -> Vec<(String, Option<String>, Option<String>, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.segment.clone(), l.local)).collect()
}

pub fn row(account: &str, pc: Option<&str>, seg: Option<&str>, amount: &str) -> (String, Option<String>, Option<String>, Decimal) {
    (s(account), pc.map(s), seg.map(s), dec(amount))
}

/// General-ledger view (account, profit centre, company-currency amount) of a document,
/// in line order.
pub fn view(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    doc.lines.iter().flat_map(|l| gl_view(l).into_iter().map(move |p| (l.account.clone(), p.profit_center.clone(), p.local))).collect()
}

pub fn v(account: &str, pc: Option<&str>, amount: &str) -> (String, Option<String>, Decimal) {
    (s(account), pc.map(s), dec(amount))
}

/// Balance of an account for one profit centre (general-ledger view).
pub fn pc_bal(k: &Kernel, account: &str, pc: Option<&str>) -> Decimal {
    k.state.dims.balances.iter().filter(|((a, (p, _)), _)| a == account && p.as_deref() == pc).map(|(_, b)| b.local).sum()
}

/// Sum over all accounts of one profit centre.
pub fn pc_total(k: &Kernel, pc: Option<&str>) -> Decimal {
    k.state.dims.balances.iter().filter(|((_, (p, _)), _)| p.as_deref() == pc).map(|(_, b)| b.local).sum()
}

/// Payment of vendor items of V-1 from bank 111400.
pub fn pay(date: Date, items: Vec<ItemRef>, amount: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("220900"),
        partner: Some(s("V-1")),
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

pub fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

/// Parts (profit centre, company-currency amount) of a line.
pub fn parts(l: &Line) -> Vec<(Option<String>, Decimal)> {
    gl_view(l).into_iter().map(|p| (p.profit_center, p.local)).collect()
}

pub fn p(pc: &str, amount: &str) -> (Option<String>, Decimal) {
    (Some(s(pc)), dec(amount))
}
