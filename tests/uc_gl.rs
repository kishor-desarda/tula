//! Use cases: general ledger, period end and controls.
//!
//! One test per use case that the engine covers (by its own requests or by a plain journal).
//! Every figure is worked out by hand in the comments from the sample rates:
//! USD -> INR 83 from 1 Apr 2026, 84 from 1 Dec 2026, 85 from 10 Dec 2026;
//! EUR -> INR 90.1234, EUR -> USD 1.0850. Group currency USD is translated from the document
//! currency, so an INR amount becomes INR / USD-rate (e.g. 10,000 / 84 = 119.0476 -> 119.05).
//! Fiscal year April-March: December is period 9, March period 12, special periods 13-16.
//!
//! Tests marked `#[ignore = "BUG: ..."]` describe engine behaviour that is wrong today; they
//! state the expected result and fail until the engine is fixed (see "Bugs found" in the
//! catalogue).

use ledger_kernel::closing::{self, FxRun, OpeningLine};
use ledger_kernel::reports::{self, ItemStatus, Selection};
use ledger_kernel::rules::*;
use ledger_kernel::sample::{self, dec, journal};
use ledger_kernel::*;
use rust_decimal::Decimal;

const NOV5: Date = Date::new(2026, 11, 5);
const NOV15: Date = Date::new(2026, 11, 15);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC15: Date = Date::new(2026, 12, 15);
const DEC31: Date = Date::new(2026, 12, 31);
const JAN1: Date = Date::new(2027, 1, 1);
const JAN31: Date = Date::new(2027, 1, 31);
const MAR31: Date = Date::new(2027, 3, 31);
const APR1: Date = Date::new(2027, 4, 1);

// ---------------------------------------------------------------- helpers

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn s(x: &str) -> String {
    x.to_string()
}

/// The sample company plus the accounts a real general ledger needs. Partners pay net 30
/// (no cash discount), so payments in these tests clear at face value.
fn cfg() -> Config {
    let mut c = sample::config();
    for p in c.partners.values_mut() {
        p.payment_terms = Some(s("N30"));
    }
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    for (no, name) in [
        ("112800", "Bank ICICI current account"),
        ("101000", "Petty cash"),
        ("140710", "Plant and machinery"),
        ("141400", "Accumulated depreciation"),
        ("200410", "Prepaid expenses"),
        ("232010", "Input CGST"),
        ("235000", "Input SGST"),
        ("235500", "Input IGST"),
        ("195000", "Branch current account"),
        ("278146", "Migration clearing"),
        ("380900", "Output CGST"),
        ("381800", "Output SGST"),
        ("382700", "Output IGST"),
        ("384500", "GST payable to government"),
        ("387200", "TDS payable (contracts, fees)"),
        ("277100", "TDS payable (salaries)"),
        ("389000", "Salaries payable"),
        ("279000", "Provident fund payable"),
        ("421200", "Accrued expenses"),
        ("426010", "Provision for warranty"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    c.accounts.insert(s("118400"), Account { open_items: true, ..gl("Cash in transit") });
    c.accounts.insert(s("117010"), Account { currency: Some(s("USD")), ..gl("EEFC bank account (USD)") });
    for (no, name) in [
        ("531200", "Salaries and wages"),
        ("410100", "Employer PF contribution"),
        ("602000", "Insurance"),
        ("602500", "Electricity"),
        ("603000", "Rent"),
        ("641600", "Depreciation"),
        ("493000", "Warranty expense"),
        ("973600", "Gain on sale of assets"),
        ("976000", "Interest income"),
    ] {
        c.accounts.insert(s(no), Account { pl_type: Some(s("X")), ..gl(name) });
    }
    c
}

/// Open fiscal year 2027 (April 2027 - March 2028) for every account kind except stock.
fn open_2027(c: &mut Config) {
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        c.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

/// Post, apply and audit every invariant.
fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// Post with messages returned, apply and audit.
fn ok_msgs(k: &mut Kernel, r: &Request, ctx: &Context) -> (Document, Vec<Message>) {
    let p = post_with(&k.config, &k.state, r, ctx).unwrap_or_else(|e| panic!("{e:?}"));
    let out = (p.document.clone(), p.messages.clone());
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    out
}

/// A refusal: returns the rejection and checks that nothing changed.
fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

fn jr(doc_type: &str, date: Date, cur: &str, lines: &[(&str, Option<&str>, &str)], f: impl FnOnce(&mut Journal)) -> Request {
    let mut r = journal(doc_type, date, cur, lines);
    if let Request::Journal(j) = &mut r {
        f(j);
    }
    r
}

fn simple(date: Date) -> Request {
    journal("JE", date, "INR", &[("600500", None, "100"), ("111400", None, "-100")])
}

fn rev(date: Date, number: &str, reason: &str) -> Request {
    Request::Reversal(Reversal { date, document: s(number), reason: s(reason) })
}

fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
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

fn valuation(account: &str, cur: &str, key: Date) -> Request {
    Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        account: s(account),
        currency: s(cur),
    })
}

fn method(k: &mut Kernel, f: impl FnOnce(&mut FxMethod)) {
    if let Some(m) = k.config.fx_methods.get_mut("INDAS") {
        f(m);
    }
}

fn add_rate(k: &mut Kernel, valid_from: Date, rate: &str) {
    k.config.rates.push(Rate {
        rate_type: s("M"),
        from: s("USD"),
        to: s("INR"),
        valid_from,
        rate: dec(rate),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
}

fn bal(k: &Kernel, a: &str) -> Decimal {
    k.state.balance(a).local
}

fn gbal(k: &Kernel, a: &str) -> Decimal {
    k.state.balance(a).group
}

type L = (String, Decimal, Decimal, Decimal);

/// Account, document, company and group currency amount of every line.
fn lines(doc: &Document) -> Vec<L> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn exp(v: &[(&str, &str, &str, &str)]) -> Vec<L> {
    v.iter().map(|(a, x, y, z)| (s(a), dec(x), dec(y), dec(z))).collect()
}

type Row = (String, Decimal, Decimal, Decimal, Decimal);

/// Trial balance rows: account, opening, debit, credit, closing.
fn tb(k: &Kernel, year: i32, to: Date) -> Vec<Row> {
    closing::trial_balance(&k.config, &k.state, year, to)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .into_iter()
        .map(|r| (r.account, r.opening, r.debit, r.credit, r.closing))
        .collect()
}

fn exp5(v: &[(&str, &str, &str, &str, &str)]) -> Vec<Row> {
    v.iter().map(|(a, o, dr, cr, c)| (s(a), dec(o), dec(dr), dec(cr), dec(c))).collect()
}

fn ol(account: &str, partner: Option<&str>, cur: &str, doc: &str, local: &str, group: &str) -> OpeningLine {
    OpeningLine { account: s(account), partner: partner.map(s), currency: s(cur), doc: dec(doc), local: dec(local), group: dec(group) }
}

fn opening(k: &Kernel, year: i32) -> closing::Opening {
    closing::carry_forward(&k.config, &k.state, year, None).unwrap_or_else(|e| panic!("{e:?}"))
}

fn warning(rule: &str, text: &str) -> Message {
    Message { rule: s(rule), step: 0, line: None, severity: Severity::Warning, text: s(text) }
}

fn need_cc(skip_on_import: bool) -> Rules {
    Rules {
        validations: vec![Validation {
            name: s("NEED-CC"),
            point: Point::Line,
            active: true,
            skip_on_import,
            steps: vec![ValidationStep {
                when: Cond::Between { field: Field::LineAccount, low: s("510900"), high: s("664883") },
                check: Cond::Filled(Field::LineCostCenter),
                severity: Severity::Error,
                message: s("Account {line.account} needs a cost center"),
            }],
        }],
        ..Rules::default()
    }
}

fn line_sub(name: &str, when: Cond, target: Target, value: Source) -> Rules {
    Rules {
        substitutions: vec![Substitution {
            name: s(name),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep { when, set: vec![Assign { target, value }] }],
        }],
        ..Rules::default()
    }
}

fn cc_error(line: u32, account: &str) -> Rejection {
    Rejection::Validation(vec![Message {
        rule: s("NEED-CC"),
        step: 1,
        line: Some(line),
        severity: Severity::Error,
        text: format!("Account {account} needs a cost center"),
    }])
}

// ================================================================ GL: transactions

/// GL-01. Office rent 10,000 INR paid from the bank on 5 Dec 2026.
/// Group: 10,000 / 84 = 119.0476 -> 119.05.
#[test]
fn gl_01_manual_journal_inr() {
    let mut k = kernel();
    let doc = ok(&mut k, &journal("JE", DEC5, "INR", &[("603000", None, "10000"), ("111400", None, "-10000")]));
    assert_eq!(doc.number, "102600000001");
    assert_eq!((doc.fiscal_year, doc.period), (2026, 9));
    assert_eq!(lines(&doc), exp(&[("603000", "10000", "10000", "119.05"), ("111400", "-10000", "-10000", "-119.05")]));
    assert!(doc.lines.iter().all(|l| l.role == LineRole::Entered && !l.open_item));
    assert_eq!(bal(&k, "603000"), dec("10000"));
    assert_eq!(bal(&k, "111400"), dec("-10000"));
}

/// GL-02. Freight of 1,000 USD at the table rate of the posting date:
/// 5 Dec (84) = 84,000 INR; 12 Dec (85) = 85,000 INR. Group = 1,000 USD both times.
#[test]
fn gl_02_foreign_currency_journal_at_table_rate() {
    let mut k = kernel();
    let a = ok(&mut k, &journal("JE", DEC5, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")]));
    assert_eq!(lines(&a), exp(&[("672400", "1000", "84000", "1000"), ("111400", "-1000", "-84000", "-1000")]));
    let b = ok(&mut k, &journal("JE", DEC12, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")]));
    assert_eq!(lines(&b), exp(&[("672400", "1000", "85000", "1000"), ("111400", "-1000", "-85000", "-1000")]));
    assert_eq!(bal(&k, "672400"), dec("169000"));
}

/// GL-03. Posted on 12 Dec (rate 85) but translated at the invoice date 5 Dec (rate 84):
/// 1,000 USD = 84,000 INR; the posting date still decides the period.
#[test]
fn gl_03_translation_date_differs_from_posting_date() {
    let mut k = kernel();
    let r = jr("JE", DEC12, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")], |j| j.translation_date = Some(DEC5));
    let doc = ok(&mut k, &r);
    assert_eq!(doc.date, DEC12);
    assert_eq!(lines(&doc), exp(&[("672400", "1000", "84000", "1000"), ("111400", "-1000", "-84000", "-1000")]));
}

/// GL-04. Bank's deal rate 84.50 typed on 12 Dec (table 85): deviation 0.5 / 85 = 0.59 %,
/// below 10 %: no message. 1,000 USD = 84,500 INR; group from the document amount = 1,000.
#[test]
fn gl_04_typed_rate_within_tolerance() {
    let mut k = kernel();
    let r = jr("JE", DEC12, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")], |j| j.rate = Some(dec("84.50")));
    let (doc, msgs) = ok_msgs(&mut k, &r, &Context::default());
    assert!(msgs.is_empty());
    assert_eq!(lines(&doc), exp(&[("672400", "1000", "84500", "1000"), ("111400", "-1000", "-84500", "-1000")]));
}

/// GL-05. Typed 95 against table 85: |95 - 85| / 85 = 11.76 % > 10 %: warning by default,
/// refusal when the company makes it an error. Typed 93 (9.41 %) passes silently.
#[test]
fn gl_05_typed_rate_deviation_warns_or_refuses() {
    let mut k = kernel();
    let r95 = jr("JE", DEC12, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")], |j| j.rate = Some(dec("95")));
    let (doc, msgs) = ok_msgs(&mut k, &r95, &Context::default());
    assert_eq!(msgs, vec![warning("B4", "typed rate 95 differs from table rate 85.00 by more than 10%")]);
    assert_eq!(doc.lines[0].local, dec("95000"));
    let r93 = jr("JE", DEC12, "USD", &[("672400", None, "1000"), ("111400", None, "-1000")], |j| j.rate = Some(dec("93")));
    assert!(ok_msgs(&mut k, &r93, &Context::default()).1.is_empty());
    k.config.rate_deviation_is_error = true;
    assert_eq!(refuse(&mut k, &r95), Rejection::RateDeviation { typed: dec("95"), table: dec("85") });
}

/// GL-06. A rate cannot be typed on a company-currency document; a zero rate is refused.
#[test]
fn gl_06_typed_rate_on_inr_document_refused() {
    let mut k = kernel();
    let r = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.rate = Some(dec("1")));
    assert_eq!(refuse(&mut k, &r), Rejection::Internal(s("a rate cannot be typed for a company-currency document")));
    let r = jr("JE", DEC5, "USD", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.rate = Some(Decimal::ZERO));
    assert_eq!(refuse(&mut k, &r), Rejection::NotPositive("rate"));
}

/// GL-07. Structural refusals of a manual journal.
#[test]
fn gl_07_unbalanced_and_malformed_journals_refused() {
    let mut k = kernel();
    // 100 debit, 90 credit: 10 short.
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-90")]);
    assert_eq!(refuse(&mut k, &r), Rejection::Unbalanced { currency: s("INR"), difference: dec("10") });
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::TooFewLines);
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "0"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::ZeroAmount { line: 2 });
    let r = journal("JE", DEC5, "INR", &[("600500", None, "10.005"), ("111400", None, "-10.005")]);
    assert_eq!(refuse(&mut k, &r), Rejection::TooManyDecimals { currency: s("INR"), amount: dec("10.005") });
    // Yen has no decimals.
    let r = journal("JE", DEC5, "JPY", &[("600500", None, "100.5"), ("111400", None, "-100.5")]);
    assert_eq!(refuse(&mut k, &r), Rejection::TooManyDecimals { currency: s("JPY"), amount: dec("100.5") });
    let r = journal("JE", DEC5, "XYZ", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::UnknownCurrency(s("XYZ")));
    let r = journal("JE", DEC5, "INR", &[("999999", None, "100"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::UnknownAccount(s("999999")));
    let r = journal("ZZ", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::UnknownDocType(s("ZZ")));
}

/// GL-08. Rounding, stock and GR/IR accounts are posted only by the engine.
#[test]
fn gl_08_automatic_only_accounts_refused_in_journal() {
    let mut k = kernel();
    for a in ["337200", "441400", "270200", "331200"] {
        let r = journal("JE", DEC5, "INR", &[(a, None, "100"), ("111400", None, "-100")]);
        assert_eq!(refuse(&mut k, &r), Rejection::AutomaticOnly(s(a)));
    }
}

/// GL-09. A customer or vendor line needs the partner.
#[test]
fn gl_09_partner_required_on_customer_and_vendor_lines() {
    let mut k = kernel();
    let r = journal("JE", DEC5, "INR", &[("180300", None, "100"), ("860500", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::PartnerRequired(s("180300")));
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("220900", Some(""), "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::PartnerRequired(s("220900")));
}

/// GL-10. Translation rounding goes to its own line; typed lines stay as entered.
/// EUR 1.11 x 90.1234 = 100.036974 -> 100.04 (twice); -2.22 x 90.1234 = -200.073948 -> -200.07.
/// Local sum +0.01 -> rounding line -0.01. Group: 1.11 x 1.085 = 1.20435 -> 1.20 (twice),
/// -2.22 x 1.085 = -2.4087 -> -2.41; sum -0.01 -> rounding line +0.01.
#[test]
fn gl_10_rounding_line_on_foreign_currency_document() {
    let mut k = kernel();
    let r = journal("JE", DEC5, "EUR", &[("600500", None, "1.11"), ("600500", None, "1.11"), ("111400", None, "-2.22")]);
    let doc = ok(&mut k, &r);
    assert_eq!(
        lines(&doc),
        exp(&[
            ("600500", "1.11", "100.04", "1.20"),
            ("600500", "1.11", "100.04", "1.20"),
            ("111400", "-2.22", "-200.07", "-2.41"),
            ("337200", "0", "-0.01", "0.01"),
        ])
    );
    assert_eq!(doc.lines[3].role, LineRole::Rounding);
    assert_eq!(bal(&k, "337200"), dec("-0.01"));
}

/// GL-11. Monthly rent 50,000 posted three times (Oct, Nov, Dec) from the same template.
/// Journal only today: the caller repeats the request; numbers 1..3 follow without gaps.
#[test]
fn gl_11_recurring_entry_by_reposting() {
    let mut k = kernel();
    let mut numbers = Vec::new();
    for m in [10, 11, 12] {
        let date = d(2026, m, Date::days_in_month(2026, m));
        let doc = ok(&mut k, &journal("JE", date, "INR", &[("603000", None, "50000"), ("111400", None, "-50000")]));
        numbers.push(doc.number);
    }
    assert_eq!(numbers, vec![s("102600000001"), s("102600000002"), s("102600000003")]);
    assert_eq!(bal(&k, "603000"), dec("150000"));
}

/// GL-12. Electricity of December accrued on 31 Dec (20,000) and reversed on 1 Jan.
/// No planned reversal date on a journal yet: the reversal is requested by hand (reason 02,
/// later date); due_reversals does not list accruals.
#[test]
fn gl_12_accrual_with_reversal_next_period() {
    let mut k = kernel();
    let acc = ok(&mut k, &journal("JE", DEC31, "INR", &[("602500", None, "20000"), ("421200", None, "-20000")]));
    assert_eq!(acc.reverse_on, None);
    assert!(closing::due_reversals(&k.state, JAN1, "02").is_empty(), "GAP: accrual has no planned reversal date");
    assert_eq!(refuse(&mut k, &rev(JAN1, &acc.number, "01")), Rejection::ReversalDateNotAllowed { original: DEC31 });
    let r = ok(&mut k, &rev(JAN1, &acc.number, "02"));
    assert_eq!(r.number, "102600000002");
    assert_eq!((r.period, r.reverses.as_deref()), (10, Some("102600000001")));
    // 20,000 / 85 = 235.29 group.
    assert_eq!(lines(&r), exp(&[("602500", "-20000", "-20000", "-235.29"), ("421200", "20000", "20000", "235.29")]));
    assert_eq!(bal(&k, "421200"), Decimal::ZERO);
    // December still carries the expense; the year as a whole does not.
    let dec_rows = tb(&k, 2026, DEC31);
    assert!(dec_rows.contains(&(s("602500"), dec("0"), dec("20000"), dec("0"), dec("20000"))));
}

/// GL-13. Warranty provision 150,000 (31 Dec); 40,000 repairs paid against it (20 Jan);
/// the unused 110,000 released at year end (31 Mar). Expense left: 150,000 - 110,000 = 40,000.
#[test]
fn gl_13_provision_create_utilise_release() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC31, "INR", &[("493000", None, "150000"), ("426010", None, "-150000")]));
    ok(&mut k, &journal("JE", d(2027, 1, 20), "INR", &[("426010", None, "40000"), ("111400", None, "-40000")]));
    ok(&mut k, &journal("JE", MAR31, "INR", &[("426010", None, "110000"), ("493000", None, "-110000")]));
    assert_eq!(bal(&k, "426010"), Decimal::ZERO);
    assert_eq!(bal(&k, "493000"), dec("40000"));
    assert_eq!(bal(&k, "111400"), dec("-40000"));
}

/// GL-14. Annual insurance 120,000 paid on 1 Apr 2026, released 10,000 at each month end.
/// After April-December (9 months): expense 90,000, prepaid left 30,000.
#[test]
fn gl_14_prepaid_expense_monthly_release() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", d(2026, 4, 1), "INR", &[("200410", None, "120000"), ("111400", None, "-120000")]));
    for m in 4..=12 {
        let date = d(2026, m, Date::days_in_month(2026, m));
        ok(&mut k, &journal("JE", date, "INR", &[("602000", None, "10000"), ("200410", None, "-10000")]));
    }
    assert_eq!(bal(&k, "200410"), dec("30000"));
    assert_eq!(bal(&k, "602000"), dec("90000"));
    assert_eq!(k.state.counters.get(&(s("JE"), 2026)), Some(&10));
}

/// GL-15. A machine bought on credit for 1,200,000 (5 Dec): asset debit, vendor open item
/// due 30 days later (4 Jan). Journal only: no asset sub-ledger.
#[test]
fn gl_15_asset_acquisition() {
    let mut k = kernel();
    let doc = ok(&mut k, &journal("JE", DEC5, "INR", &[("140710", None, "1200000"), ("220900", Some("V-1"), "-1200000")]));
    assert!(doc.lines[1].open_item);
    assert!(k.state.open.contains(&item(&doc, 2)));
    let due = terms::item_due(&k.config, &k.state, &item(&doc, 2)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(due.net, JAN1.add_days(3));
    assert_eq!(bal(&k, "140710"), dec("1200000"));
}

/// GL-16. Straight line over 10 years: 1,200,000 / 120 months = 10,000 per month.
/// Journal only: the depreciation amount is computed outside the engine.
#[test]
fn gl_16_depreciation_posting() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "INR", &[("140710", None, "1200000"), ("111400", None, "-1200000")]));
    for date in [DEC31, JAN31] {
        ok(&mut k, &journal("JE", date, "INR", &[("641600", None, "10000"), ("141400", None, "-10000")]));
    }
    // Net book value 1,200,000 - 20,000.
    assert_eq!(bal(&k, "140710") + bal(&k, "141400"), dec("1180000"));
    assert_eq!(bal(&k, "641600"), dec("20000"));
}

/// GL-17. Sale of the machine: cost 1,200,000, accumulated depreciation 300,000,
/// book value 900,000, sold for 1,000,000 -> gain 100,000.
#[test]
fn gl_17_asset_disposal_with_gain() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "INR", &[("140710", None, "1200000"), ("111400", None, "-1200000")]));
    ok(&mut k, &journal("JE", DEC31, "INR", &[("641600", None, "300000"), ("141400", None, "-300000")]));
    let sale = journal(
        "JE",
        MAR31,
        "INR",
        &[("180300", Some("C-1"), "1000000"), ("141400", None, "300000"), ("140710", None, "-1200000"), ("973600", None, "-100000")],
    );
    ok(&mut k, &sale);
    assert_eq!(bal(&k, "140710"), Decimal::ZERO);
    assert_eq!(bal(&k, "141400"), Decimal::ZERO);
    assert_eq!(bal(&k, "973600"), dec("-100000"));
    assert_eq!(bal(&k, "180300"), dec("1000000"));
}

/// GL-18. December payroll: gross 500,000 + employer PF 24,000 = 524,000 cost;
/// PF payable 48,000 (24,000 employee + 24,000 employer), TDS on salary 40,000,
/// net pay 500,000 - 24,000 - 40,000 = 436,000. Then net pay, PF and TDS are paid.
#[test]
fn gl_18_payroll_posting_and_payments() {
    let mut k = kernel();
    let r = journal(
        "JE",
        DEC31,
        "INR",
        &[("531200", None, "500000"), ("410100", None, "24000"), ("279000", None, "-48000"), ("277100", None, "-40000"), ("389000", None, "-436000")],
    );
    ok(&mut k, &r);
    ok(&mut k, &journal("JE", JAN1, "INR", &[("389000", None, "436000"), ("111400", None, "-436000")]));
    ok(&mut k, &journal("JE", d(2027, 1, 7), "INR", &[("277100", None, "40000"), ("111400", None, "-40000")]));
    ok(&mut k, &journal("JE", d(2027, 1, 15), "INR", &[("279000", None, "48000"), ("111400", None, "-48000")]));
    for a in ["389000", "277100", "279000"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
    assert_eq!(bal(&k, "111400"), dec("-524000"));
    assert_eq!(bal(&k, "531200") + bal(&k, "410100"), dec("524000"));
}

/// One month of GST: intra-state sale 100,000 + CGST 9 % + SGST 9 % = 118,000;
/// inter-state sale 200,000 + IGST 18 % = 236,000; intra-state purchase 50,000 + 4,500 + 4,500.
fn gst_month(k: &mut Kernel) {
    ok(
        k,
        &journal(
            "JE",
            DEC5,
            "INR",
            &[("180300", Some("C-1"), "118000"), ("860500", None, "-100000"), ("380900", None, "-9000"), ("381800", None, "-9000")],
        ),
    );
    ok(k, &journal("JE", DEC12, "INR", &[("180300", Some("C-1"), "236000"), ("860500", None, "-200000"), ("382700", None, "-36000")]));
    ok(
        k,
        &journal(
            "JE",
            DEC15,
            "INR",
            &[("600500", None, "50000"), ("232010", None, "4500"), ("235000", None, "4500"), ("220900", Some("V-1"), "-59000")],
        ),
    );
}

/// GL-19. GST on sales and purchases, journal only (no tax codes yet).
/// Output CGST 9,000, SGST 9,000, IGST 36,000; input CGST 4,500, SGST 4,500.
#[test]
fn gl_19_gst_on_sales_and_purchases() {
    let mut k = kernel();
    gst_month(&mut k);
    assert_eq!(
        [bal(&k, "380900"), bal(&k, "381800"), bal(&k, "382700"), bal(&k, "232010"), bal(&k, "235000")],
        [dec("-9000"), dec("-9000"), dec("-36000"), dec("4500"), dec("4500")]
    );
    assert_eq!(bal(&k, "180300"), dec("354000"));
    assert_eq!(bal(&k, "220900"), dec("-59000"));
}

/// GL-20. Monthly set-off (20 Jan): input CGST 4,500 against output CGST 9,000, input SGST
/// 4,500 against output SGST 9,000, IGST 36,000 has no input. Payable 4,500 + 4,500 + 36,000
/// = 45,000, paid the same day. All GST accounts end at zero.
#[test]
fn gl_20_gst_set_off_and_payment() {
    let mut k = kernel();
    gst_month(&mut k);
    let jan20 = d(2027, 1, 20);
    let setoff = journal(
        "JE",
        jan20,
        "INR",
        &[
            ("380900", None, "9000"),
            ("381800", None, "9000"),
            ("382700", None, "36000"),
            ("232010", None, "-4500"),
            ("235000", None, "-4500"),
            ("384500", None, "-45000"),
        ],
    );
    ok(&mut k, &setoff);
    assert_eq!(bal(&k, "384500"), dec("-45000"));
    ok(&mut k, &journal("JE", jan20, "INR", &[("384500", None, "45000"), ("111400", None, "-45000")]));
    for a in ["380900", "381800", "382700", "232010", "235000", "384500"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
    assert_eq!(bal(&k, "111400"), dec("-45000"));
}

/// GL-21. Professional fees 100,000 with TDS 10 %: vendor owed 90,000, TDS payable 10,000,
/// deposited on 7 Jan. The vendor item stays open at 90,000.
#[test]
fn gl_21_tds_deduction_and_deposit() {
    let mut k = kernel();
    let inv = ok(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "100000"), ("220900", Some("V-1"), "-90000"), ("387200", None, "-10000")]));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![item(&inv, 2)]);
    ok(&mut k, &journal("JE", d(2027, 1, 7), "INR", &[("387200", None, "10000"), ("111400", None, "-10000")]));
    assert_eq!(bal(&k, "387200"), Decimal::ZERO);
    assert_eq!(bal(&k, "220900"), dec("-90000"));
}

/// GL-22. Transfer 500,000 from HDFC (111400) to ICICI (112800) the same day.
#[test]
fn gl_22_bank_transfer_between_own_accounts() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "INR", &[("112800", None, "500000"), ("111400", None, "-500000")]));
    assert_eq!((bal(&k, "112800"), bal(&k, "111400")), (dec("500000"), dec("-500000")));
}

/// GL-23. Transfer through cash in transit (an open-item account): out on 5 Dec, in on 7 Dec,
/// then the two items are cleared against each other: a pure grouping with no lines, number
/// from the clearing type (AB, prefix 05), clearing date = the later item date (7 Dec).
#[test]
fn gl_23_bank_transfer_through_cash_in_transit() {
    let mut k = kernel();
    let out = ok(&mut k, &journal("JE", DEC5, "INR", &[("118400", None, "200000"), ("111400", None, "-200000")]));
    let dec7 = d(2026, 12, 7);
    let inn = ok(&mut k, &journal("JE", dec7, "INR", &[("112800", None, "200000"), ("118400", None, "-200000")]));
    assert!(out.lines[0].open_item && inn.lines[1].open_item);
    let r = Request::Clearing(Clearing {
        date: dec7,
        doc_type: s("AJ"),
        currency: s("INR"),
        account: s("118400"),
        partner: None,
        items: vec![item(&out, 1), item(&inn, 2)],
        bank: None,
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    });
    let c = ok(&mut k, &r);
    assert_eq!(c.number, "052600000001");
    assert!(c.lines.is_empty());
    assert_eq!(c.clearing_date, Some(dec7));
    assert!(k.state.open.is_empty());
    assert_eq!(bal(&k, "118400"), Decimal::ZERO);
}

/// GL-24. Petty cash topped up with 10,000; spent 1,250 (stationery) and 600 (courier):
/// 10,000 - 1,850 = 8,150 left.
#[test]
fn gl_24_petty_cash() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC1, "INR", &[("101000", None, "10000"), ("111400", None, "-10000")]));
    ok(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "1250"), ("672400", None, "600"), ("101000", None, "-1850")]));
    assert_eq!(bal(&k, "101000"), dec("8150"));
}

/// GL-25. EEFC account kept in USD: only USD documents post; company-currency (INR) and EUR
/// documents are refused (an INR line would mix INR into the USD balance; issue 123).
/// 1,000 USD export proceeds on 5 Dec = 84,000 INR.
#[test]
fn gl_25_foreign_currency_bank_account_currency() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "USD", &[("117010", None, "1000"), ("860500", None, "-1000")]));
    let inr = journal("JE", DEC5, "INR", &[("621100", None, "500"), ("117010", None, "-500")]);
    assert_eq!(refuse(&mut k, &inr), Rejection::AccountCurrency { account: s("117010"), currency: s("USD") });
    let eur = journal("JE", DEC5, "EUR", &[("117010", None, "10"), ("860500", None, "-10")]);
    assert_eq!(refuse(&mut k, &eur), Rejection::AccountCurrency { account: s("117010"), currency: s("USD") });
    assert_eq!(bal(&k, "117010"), dec("84000"));
}

/// GL-27. Head office funds the branch with 250,000 through the branch current account.
/// Journal only: no branch dimension, so the branch has no balance sheet of its own.
#[test]
fn gl_27_branch_current_account() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "INR", &[("195000", None, "250000"), ("111400", None, "-250000")]));
    assert_eq!(bal(&k, "195000"), dec("250000"));
}

/// GL-29. Expense lines need a cost centre (company validation rule): refused without, the
/// cost centre is kept on the line with.
#[test]
fn gl_29_cost_centre_on_expense_lines() {
    let mut k = kernel();
    k.config.rules = need_cc(false);
    let bare = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &bare), cc_error(1, "600500"));
    let with = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.lines[0].cost_center = Some(s("CC-ADMIN")));
    let doc = ok(&mut k, &with);
    assert_eq!(doc.lines[0].cost_center.as_deref(), Some("CC-ADMIN"));
    assert_eq!(doc.lines[1].cost_center, None);
}

/// GL-30. Opening balances taken over on 1 Apr 2026 with an interface-only document type:
/// customer open item 50,000 against migration clearing. A person cannot post the type; an
/// import can, and the customer item is open.
#[test]
fn gl_30_opening_balance_migration_by_import() {
    let mut c = cfg();
    let mut mg = Series::new("MG", 8, false, None);
    mg.interface_only = true;
    c.series.insert(s("MG"), mg);
    let mut k = Kernel::new(c);
    let lines_ = [("180300", Some("C-1"), "50000"), ("278146", None, "-50000")];
    assert_eq!(refuse(&mut k, &journal("MG", d(2026, 4, 1), "INR", &lines_)), Rejection::InterfaceOnly(s("MG")));
    let doc = ok(&mut k, &jr("MG", d(2026, 4, 1), "INR", &lines_, |j| j.import = true));
    assert_eq!(doc.number, "MG2600000001");
    assert!(k.state.open.contains(&item(&doc, 1)));
}

/// GL-31. Auditor's adjustment after 31 March: 5,000 more electricity accrued in special
/// period 13; the trial balance of the year to 31 March includes it.
#[test]
fn gl_31_year_end_adjustment_in_special_period() {
    let mut k = kernel();
    let r = jr("JE", MAR31, "INR", &[("602500", None, "5000"), ("421200", None, "-5000")], |j| j.special_period = Some(13));
    let doc = ok(&mut k, &r);
    assert_eq!((doc.fiscal_year, doc.period), (2026, 13));
    assert!(tb(&k, 2026, MAR31).contains(&(s("602500"), dec("0"), dec("5000"), dec("0"), dec("5000"))));
}

/// GL-34. Bank charges 590 and interest credited 2,500 from the bank statement.
#[test]
fn gl_34_bank_charges_and_interest_income() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC31, "INR", &[("621100", None, "590"), ("111400", None, "-590")]));
    ok(&mut k, &journal("JE", DEC31, "INR", &[("111400", None, "2500"), ("976000", None, "-2500")]));
    assert_eq!(bal(&k, "111400"), dec("1910"));
    assert_eq!(bal(&k, "976000"), dec("-2500"));
}

// ================================================================ PE: period end

/// PE-01. Vendor postings closed after November (period 8) while G/L stays open.
#[test]
fn pe_01_periods_per_account_type() {
    let mut k = kernel();
    for r in &mut k.config.periods {
        if r.kind == Some(PeriodKind::Vendor) {
            r.to_period = 8;
        }
    }
    let vendor = |date: Date| journal("JE", date, "INR", &[("600500", None, "100"), ("220900", Some("V-1"), "-100")]);
    assert_eq!(refuse(&mut k, &vendor(DEC5)), Rejection::PeriodClosed { fiscal_year: 2026, period: 9, kind: PeriodKind::Vendor });
    ok(&mut k, &vendor(NOV5));
    ok(&mut k, &simple(DEC5));
}

/// PE-02. Expense accounts 510900-664883 closed after November; other G/L accounts open.
#[test]
fn pe_02_account_range_rows() {
    let mut k = kernel();
    let mut r = PeriodRule::new(Some(PeriodKind::Gl), 2026, 1, 8);
    r.from_account = Some(s("510900"));
    r.to_account = Some(s("664883"));
    k.config.periods.push(r);
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::PeriodClosed { fiscal_year: 2026, period: 9, kind: PeriodKind::Gl });
    ok(&mut k, &journal("JE", DEC5, "INR", &[("111400", None, "100"), ("860500", None, "-100")]));
    ok(&mut k, &simple(NOV5));
}

/// PE-03. December (9) open only to the closing team; January onwards (10-16) to everyone;
/// November (8) to nobody.
#[test]
fn pe_03_closing_team_interval() {
    let mut k = kernel();
    k.config.periods.retain(|r| r.kind.is_some());
    let mut h = PeriodRule::new(None, 2026, 9, 9);
    h.group = Some(s("CLOSE"));
    h.second = Some(PeriodInterval { from_year: 2026, from_period: 10, to_year: 2026, to_period: 16 });
    k.config.periods.push(h);
    let team = Context { groups: [s("CLOSE")].into_iter().collect(), ..Context::default() };
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::PeriodClosed { fiscal_year: 2026, period: 9, kind: PeriodKind::Gl });
    ok_msgs(&mut k, &simple(DEC5), &team);
    ok(&mut k, &simple(d(2027, 1, 5)));
    assert_eq!(
        post_with(&k.config, &k.state, &simple(NOV5), &team).err(),
        Some(Rejection::PeriodClosed { fiscal_year: 2026, period: 8, kind: PeriodKind::Gl })
    );
}

/// PE-04. Special periods: only from a date in period 12 (March), only 13..12+n.
#[test]
fn pe_04_special_periods() {
    let mut k = kernel();
    let sp = |date: Date, p: u32| jr("JE", date, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.special_period = Some(p));
    assert_eq!(ok(&mut k, &sp(MAR31, 13)).period, 13);
    assert_eq!(ok(&mut k, &sp(d(2027, 3, 1), 16)).period, 16);
    assert_eq!(refuse(&mut k, &sp(MAR31, 17)), Rejection::SpecialPeriodNotAllowed { period: 17 });
    assert_eq!(refuse(&mut k, &sp(DEC5, 13)), Rejection::SpecialPeriodNotAllowed { period: 13 });
    k.config.special_periods = 2;
    assert_eq!(ok(&mut k, &sp(MAR31, 14)).period, 14);
    assert_eq!(refuse(&mut k, &sp(MAR31, 15)), Rejection::SpecialPeriodNotAllowed { period: 15 });
}

/// PE-05. Stock movements: current material period December (9); November only while
/// back-posting is on; the period moves one step at a time and back-posting switches off.
#[test]
fn pe_05_material_period_current_and_previous() {
    let mut k = kernel();
    k.config.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 9, back_posting: false, back_posting_off_after_change: true });
    ok(&mut k, &sample::receipt(DEC5, "PO1", "M-100", "P1", "1", "5", "USD"));
    let nov = sample::receipt(NOV5, "PO2", "M-100", "P1", "1", "5", "USD");
    assert_eq!(refuse(&mut k, &nov), Rejection::MaterialPeriodClosed { fiscal_year: 2026, period: 8 });
    if let Some(mp) = k.config.material_period.as_mut() {
        mp.back_posting = true;
    }
    ok(&mut k, &nov);
    assert_eq!(
        periods::advance_material_period(&mut k.config, (2026, 11)),
        Err(Rejection::MaterialPeriodStep { current: (2026, 9), requested: (2026, 11) })
    );
    periods::advance_material_period(&mut k.config, (2026, 10)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(k.config.material_period.as_ref().map(|m| (m.period, m.back_posting)), Some((10, false)));
    // The stock row of the period table still ends at period 9.
    let jan = sample::receipt(d(2027, 1, 5), "PO3", "M-100", "P1", "1", "5", "USD");
    assert_eq!(refuse(&mut k, &jan), Rejection::PeriodClosed { fiscal_year: 2026, period: 10, kind: PeriodKind::Material });
}

/// PE-06. Back-posting into FY 2025 (15 Mar 2026 = period 12 of 2025): closed by default;
/// once its period is opened the posting is accepted with a warning, numbered in the 2025
/// series, and the opening balance of 2026 changes by itself (5,000 to retained earnings).
#[test]
fn pe_06_back_posting_into_earlier_year() {
    let mut k = kernel();
    // The sample rates start on 1 Apr 2026; FY 2025 gets the same 83.
    add_rate(&mut k, d(2025, 4, 1), "83");
    let mar15 = d(2026, 3, 15);
    let r = journal("JE", mar15, "INR", &[("600500", None, "5000"), ("111400", None, "-5000")]);
    assert_eq!(refuse(&mut k, &r), Rejection::PeriodClosed { fiscal_year: 2025, period: 12, kind: PeriodKind::Gl });
    k.config.periods.push(PeriodRule::new(None, 2025, 12, 12));
    k.config.periods.push(PeriodRule::new(Some(PeriodKind::Gl), 2025, 12, 12));
    let ctx = Context { today: Some(d(2026, 12, 13)), ..Context::default() };
    let (doc, msgs) = ok_msgs(&mut k, &r, &ctx);
    assert_eq!(doc.number, "102500000001");
    assert_eq!(msgs, vec![warning("B5", "posting into earlier fiscal year 2025")]);
    // 5,000 / 83 = 60.24 group.
    assert_eq!(
        opening(&k, 2026).lines,
        vec![ol("111400", None, "INR", "-5000", "-5000", "-60.24"), ol("473310", None, "INR", "5000", "5000", "60.24")]
    );
}

/// PE-07. Fiscal year 2027 has no period rows yet: 1 Apr 2027 is refused.
#[test]
fn pe_07_posting_into_unopened_year_refused() {
    let mut k = kernel();
    assert_eq!(refuse(&mut k, &simple(APR1)), Rejection::PeriodClosed { fiscal_year: 2027, period: 1, kind: PeriodKind::Gl });
    open_2027(&mut k.config);
    assert_eq!(ok(&mut k, &simple(APR1)).number, "102700000001");
}

/// Customer invoice of 1,000 USD on 15 Nov (rate 83) = 83,000 INR.
fn usd_sale(k: &mut Kernel, date: Date, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, "USD", &[("180300", Some("C-1"), amount), ("860500", None, &neg)]))
}

/// Vendor invoice of 1,000 USD on 15 Nov (rate 83) = 83,000 INR.
fn usd_purchase(k: &mut Kernel, date: Date, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, "USD", &[("220900", Some("V-1"), &neg), ("600500", None, amount)]))
}

/// PE-08. Receivable 1,000 USD booked at 83 (83,000), closing rate 85 (85,000): gain 2,000
/// to the adjustment account 180600, never to the customer account; reversed on 1 Jan.
#[test]
fn pe_08_fx_valuation_customer_open_items() {
    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    let v = ok(&mut k, &valuation("180300", "USD", DEC31));
    assert_eq!(v.number, "FV2600000001");
    assert_eq!(v.text, "FX valuation 180300 USD at 2026-12-31");
    assert_eq!(lines(&v), exp(&[("180600", "0", "2000", "0"), ("331500", "0", "-2000", "0")]));
    assert_eq!(v.lines[0].partner.as_deref(), Some("C-1"));
    assert_eq!(v.reverse_on, Some(JAN1));
    assert_eq!(v.fx_values.len(), 1);
    let fv = &v.fx_values[0];
    assert_eq!(
        (fv.item.clone(), fv.foreign, fv.booked_local, fv.diff_local, fv.diff_group),
        (Some(item(&inv, 1)), dec("1000"), dec("83000"), dec("2000"), dec("0"))
    );
    assert_eq!(bal(&k, "180300"), dec("83000"));
}

/// PE-09. Payable 1,000 USD at 83 (-83,000) valued at 85 (-85,000): loss 2,000.
#[test]
fn pe_09_fx_valuation_vendor_open_items() {
    let mut k = kernel();
    usd_purchase(&mut k, NOV15, "1000");
    let v = ok(&mut k, &valuation("220900", "USD", DEC31));
    assert_eq!(lines(&v), exp(&[("221800", "0", "-2000", "0"), ("331200", "0", "2000", "0")]));
    assert_eq!(v.lines[0].partner.as_deref(), Some("V-1"));
}

/// PE-10. USD bank balance 1,000 received on 5 Dec at 84 (84,000): valued at 85 on 31 Dec
/// the account itself goes up 1,000 and the valuation stays (balances are not reversed).
/// 31 Jan at the same rate: nothing to value. With 86 from 15 Jan: another 1,000.
#[test]
fn pe_10_fx_valuation_of_foreign_currency_bank_balance() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "USD", &[("111400", None, "1000"), ("860500", None, "-1000")]));
    let v = ok(&mut k, &valuation("111400", "USD", DEC31));
    assert_eq!(lines(&v), exp(&[("111400", "0", "1000", "0"), ("331500", "0", "-1000", "0")]));
    assert_eq!(v.reverse_on, None);
    assert_eq!(bal(&k, "111400"), dec("85000"));
    assert_eq!(refuse(&mut k, &valuation("111400", "USD", JAN31)), Rejection::NothingToValue);
    add_rate(&mut k, d(2027, 1, 15), "86");
    let v2 = ok(&mut k, &valuation("111400", "USD", JAN31));
    assert_eq!(lines(&v2), exp(&[("111400", "0", "1000", "0"), ("331500", "0", "-1000", "0")]));
    assert_eq!(bal(&k, "111400"), dec("86000"));
}

/// PE-11. Group currency is valued separately: INR bank balance 84,000 booked on 5 Dec as
/// 84,000 / 84 = 1,000.00 USD; at 85 it is 988.24 USD: group loss 11.76, company currency
/// untouched.
#[test]
fn pe_11_group_currency_valuation_of_inr_balance() {
    let mut k = kernel();
    ok(&mut k, &journal("JE", DEC5, "INR", &[("111400", None, "84000"), ("860500", None, "-84000")]));
    assert_eq!(gbal(&k, "111400"), dec("1000"));
    let v = ok(&mut k, &valuation("111400", "INR", DEC31));
    assert_eq!(lines(&v), exp(&[("111400", "0", "0", "-11.76"), ("331200", "0", "0", "11.76")]));
    assert_eq!((bal(&k, "111400"), gbal(&k, "111400")), (dec("84000"), dec("988.24")));
}

/// PE-12. Lowest value: the receivable's gain (2,000) is not posted, the payable's loss is.
#[test]
fn pe_12_lowest_value_principle() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    usd_purchase(&mut k, NOV15, "1000");
    method(&mut k, |m| m.principle = FxPrinciple::LowestValue);
    assert_eq!(refuse(&mut k, &valuation("180300", "USD", DEC31)), Rejection::NothingToValue);
    let v = ok(&mut k, &valuation("220900", "USD", DEC31));
    assert_eq!(lines(&v), exp(&[("221800", "0", "-2000", "0"), ("331200", "0", "2000", "0")]));
}

/// PE-13. Strict lowest value: payable valued at 85 on 31 Dec (loss 2,000), reversed 1 Jan.
/// The rate falls to 84 on 15 Jan: at 31 Jan the loss would be only 1,000, but the loss once
/// taken stays (2,000). Plain lowest value would post 1,000.
#[test]
fn pe_13_strict_lowest_value_principle() {
    let mut k = kernel();
    usd_purchase(&mut k, NOV15, "1000");
    method(&mut k, |m| m.principle = FxPrinciple::StrictLowestValue);
    ok(&mut k, &valuation("220900", "USD", DEC31));
    for r in closing::due_reversals(&k.state, JAN1, "02") {
        ok(&mut k, &r);
    }
    add_rate(&mut k, d(2027, 1, 15), "84");
    let v = ok(&mut k, &valuation("220900", "USD", JAN31));
    assert_eq!(v.fx_values[0].diff_local, dec("-2000"));
    assert_eq!(lines(&v), exp(&[("221800", "0", "-2000", "0"), ("331200", "0", "2000", "0")]));
    ok(&mut k, &rev(d(2027, 2, 1), &v.number, "02"));
    method(&mut k, |m| m.principle = FxPrinciple::LowestValue);
    let v = ok(&mut k, &valuation("220900", "USD", JAN31));
    assert_eq!(v.fx_values[0].diff_local, dec("-1000"));
}

/// PE-14. Revalue only: gains only. Receivable +2,000 posted; payable loss not.
#[test]
fn pe_14_revalue_only_principle() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    usd_purchase(&mut k, NOV15, "1000");
    method(&mut k, |m| m.principle = FxPrinciple::RevalueOnly);
    assert_eq!(refuse(&mut k, &valuation("220900", "USD", DEC31)), Rejection::NothingToValue);
    let v = ok(&mut k, &valuation("180300", "USD", DEC31));
    assert_eq!(lines(&v), exp(&[("180600", "0", "2000", "0"), ("331500", "0", "-2000", "0")]));
}

/// PE-15. Minimum difference: a 2,000 difference is not posted when the minimum is 2,000,
/// and is posted when it is 1,999.99.
#[test]
fn pe_15_minimum_difference() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    method(&mut k, |m| m.min_difference = dec("2000"));
    assert_eq!(refuse(&mut k, &valuation("180300", "USD", DEC31)), Rejection::NothingToValue);
    method(&mut k, |m| m.min_difference = dec("1999.99"));
    assert_eq!(ok(&mut k, &valuation("180300", "USD", DEC31)).fx_values[0].diff_local, dec("2000"));
}

/// PE-16. Lowest value tested per invoice or per account. Invoice 1,000 USD at 83 (gain
/// 2,000 at 85) and an unrelated credit memo 400 USD on 5 Dec at 84 (-33,600; at 85 -34,000:
/// loss 400). Per invoice: the gain is dropped, the loss of 400 is posted. Per account: the
/// total 600 USD (49,400 -> 51,000) gains 1,600, so nothing is posted.
#[test]
fn pe_16_invoice_level_versus_account_level() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    ok(&mut k, &journal("JE", DEC5, "USD", &[("860500", None, "400"), ("180300", Some("C-1"), "-400")]));
    method(&mut k, |m| m.principle = FxPrinciple::LowestValue);
    let v = ok(&mut k, &valuation("180300", "USD", DEC31));
    assert_eq!(lines(&v), exp(&[("180600", "0", "-400", "0"), ("331200", "0", "400", "0")]));
    ok(&mut k, &rev(JAN1, &v.number, "02"));
    method(&mut k, |m| m.level = FxLevel::Account);
    assert_eq!(refuse(&mut k, &valuation("180300", "USD", DEC31)), Rejection::NothingToValue);
}

/// PE-17. A key date is valued once per method; after reversing the run it can be repeated.
// Valuations carry a planned reversal date (key date + 1); since issue #250 they are
// reversed only on that date, not on their own posting date.
#[test]
fn pe_17_same_key_date_valued_once() {
    let mut k = kernel();
    let invoice = usd_sale(&mut k, NOV15, "1000");
    let request = valuation("180300", "USD", DEC31);
    let first = ok(&mut k, &request);
    assert_eq!(refuse(&mut k, &request), Rejection::AlreadyValued(first.number.clone()));
    let reversed = ok(&mut k, &rev(JAN1, &first.number, "02"));
    let rerun = ok(&mut k, &request);
    assert_eq!(rerun.number, "FV2600000003");
    assert_eq!(lines(&rerun), exp(&[("180600", "0", "2000", "0"), ("331500", "0", "-2000", "0")]));
    assert_eq!(refuse(&mut k, &request), Rejection::AlreadyValued(rerun.number.clone()));

    let mut restored = State::default();
    for document in [invoice, first, reversed, rerun.clone()] {
        restored.apply_document(document).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    assert_eq!(restored, k.state);
    check::audit(&k.config, &restored).expect("restored valuation index must audit");
    assert_eq!(post(&k.config, &restored, &request), Err(Rejection::AlreadyValued(rerun.number.clone())));

    ok(&mut k, &rev(JAN1, &rerun.number, "02"));
    let next = ok(&mut k, &request);
    assert_eq!(lines(&next), lines(&rerun));
    assert_eq!(refuse(&mut k, &request), Rejection::AlreadyValued(next.number));
}

/// An older posting history may already contain a duplicate. Reversing the newest
/// duplicate must still leave the earlier active run protected against another posting.
#[test]
fn pe_17_reversing_legacy_duplicate_preserves_the_active_run() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    let request = valuation("180300", "USD", DEC31);
    let first = ok(&mut k, &request);
    ok(&mut k, &rev(JAN1, &first.number, "02"));
    // The old index kept pointing at the reversed first run even after a rerun.
    let stale_index = k.state.fx_runs.clone();
    let active = ok(&mut k, &request);
    let mut legacy = k.state.clone();
    legacy.fx_runs = stale_index;
    let duplicate = post(&k.config, &legacy, &request).expect("simulate a duplicate from the old index").document;
    k.state.apply_document(duplicate.clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    ok(&mut k, &rev(JAN1, &duplicate.number, "02"));
    assert_eq!(refuse(&mut k, &request), Rejection::AlreadyValued(active.number.clone()));
    ok(&mut k, &rev(JAN1, &active.number, "02"));
    assert_eq!(lines(&ok(&mut k, &request)), lines(&active));
}

/// PE-18. The valuation carries its reversal date (key date + 1); due_reversals lists it
/// once that date is reached, and the reversal mirrors it (gain 2,000 taken back).
#[test]
fn pe_18_valuation_reversed_next_day() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    let v = ok(&mut k, &valuation("180300", "USD", DEC31));
    assert!(closing::due_reversals(&k.state, DEC31, "02").is_empty());
    let due = closing::due_reversals(&k.state, JAN1, "02");
    assert_eq!(due, vec![rev(JAN1, &v.number, "02")]);
    let r = ok(&mut k, &due[0]);
    assert_eq!(lines(&r), exp(&[("180600", "0", "-2000", "0"), ("331500", "0", "2000", "0")]));
    assert_eq!(r.fx_values[0].diff_local, dec("-2000"));
    assert!(closing::due_reversals(&k.state, MAR31, "02").is_empty());
    assert_eq!((bal(&k, "180600"), bal(&k, "331500")), (Decimal::ZERO, Decimal::ZERO));
}

/// PE-19. What is not valued: an unknown method, an account without valuation accounts
/// (bank clearing), a profit-and-loss account even when it has valuation accounts.
#[test]
fn pe_19_accounts_not_valued() {
    let mut k = kernel();
    usd_sale(&mut k, NOV15, "1000");
    let mut r = valuation("180300", "USD", DEC31);
    if let Request::FxValuation(v) = &mut r {
        v.method = s("XX");
    }
    assert_eq!(refuse(&mut k, &r), Rejection::UnknownFxMethod(s("XX")));
    assert_eq!(refuse(&mut k, &valuation("123600", "USD", DEC31)), Rejection::NoFxAccounts { account: s("123600"), currency: s("USD") });
    assert_eq!(refuse(&mut k, &valuation("860500", "USD", DEC31)), Rejection::NoFxAccounts { account: s("860500"), currency: s("USD") });
    k.config.fx_accounts.push(FxAccountRule { account: s("860500"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    assert_eq!(refuse(&mut k, &valuation("860500", "USD", DEC31)), Rejection::NothingToValue);
}

/// PE-20. Open on the key date = posted by then and not cleared by then. Paid on 5 Jan
/// (after the key date): still valued (+2,000), and the payment books the realised gain of
/// 85,000 - 83,000 = 2,000. Paid on 20 Dec (before): nothing to value.
#[test]
fn pe_20_open_at_key_date() {
    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    let p = ok(&mut k, &pay(d(2027, 1, 5), "180300", "C-1", "USD", vec![item(&inv, 1)], "1000"));
    assert_eq!(lines(&p), exp(&[("111400", "1000", "85000", "1000"), ("180300", "-1000", "-83000", "-1000"), ("330900", "0", "-2000", "0")]));
    assert_eq!(ok(&mut k, &valuation("180300", "USD", DEC31)).fx_values[0].diff_local, dec("2000"));

    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    ok(&mut k, &pay(d(2026, 12, 20), "180300", "C-1", "USD", vec![item(&inv, 1)], "1000"));
    assert_eq!(refuse(&mut k, &valuation("180300", "USD", DEC31)), Rejection::NothingToValue);
}

#[test]
fn gl_140_key_date_after_payment_reversal_and_reclearing() {
    let mut k = kernel();
    let inv = item(&usd_sale(&mut k, NOV15, "1000"), 1);
    let payment = |date| pay(date, "180300", "C-1", "USD", vec![inv.clone()], "1000");
    let first = ok(&mut k, &payment(DEC12));
    assert_eq!(lines(&first), exp(&[("111400", "1000", "85000", "1000"), ("180300", "-1000", "-83000", "-1000"), ("330900", "0", "-2000", "0")]));
    let row = |k: &Kernel, status| {
        let sel = Selection {
            account: Some(s("180300")),
            partner: None,
            kind: None,
            status,
            due_from: None,
            due_to: None,
            today: DEC31,
            offset: 0,
            limit: None,
        };
        reports::line_items(&k.config, &k.state, &sel).unwrap().into_iter().find(|r| r.item == inv)
    };
    let open = |k: &Kernel, key_date| row(k, ItemStatus::Open { key_date }).map(|r| r.open);
    assert_eq!(open(&k, Some(DEC12)), None);
    ok(&mut k, &rev(JAN1, &first.number, "02"));
    assert_eq!(open(&k, Some(DEC5)), Some(true));
    assert_eq!(open(&k, Some(DEC12)), None);
    assert_eq!(open(&k, Some(DEC31)), None);
    assert_eq!(open(&k, Some(JAN1)), Some(true));
    assert_eq!(open(&k, None), Some(true));
    assert_eq!(refuse(&mut k, &valuation("180300", "USD", DEC31)), Rejection::NothingToValue);

    let second = ok(&mut k, &payment(JAN31));
    assert_eq!(open(&k, None), None);
    assert_eq!(open(&k, Some(DEC31)), None);
    assert_eq!(open(&k, Some(JAN1)), Some(true));
    assert_eq!(open(&k, Some(JAN31)), None);
    let old = row(&k, ItemStatus::All { from: NOV15, to: DEC31 }).unwrap();
    assert_eq!((old.open, old.cleared_by, old.days_overdue), (false, Some((first.number, DEC12)), Some(-3)));
    assert!(row(&k, ItemStatus::ClearedSince { key_date: DEC31 }).is_none());
    assert_eq!(row(&k, ItemStatus::ClearedSince { key_date: JAN1 }).unwrap().cleared_by, Some((second.number, JAN31)));
    assert!(row(&k, ItemStatus::Cleared { from: DEC1, to: DEC31 }).is_none());

    let mut replay = State::default();
    for n in &k.state.order {
        replay.apply_document(k.state.documents[n].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    assert_eq!(replay, k.state);
    replay.clearing_history.remove(&inv);
    assert!(check::audit(&k.config, &replay).is_err());
}

#[test]
fn gl_140_key_date_backdated_and_same_day_reversals() {
    let mut k = kernel();
    let inv = item(&usd_sale(&mut k, NOV15, "1000"), 1);
    let payment = |date| pay(date, "180300", "C-1", "USD", vec![inv.clone()], "1000");
    let first = ok(&mut k, &payment(DEC12));
    ok(&mut k, &rev(JAN1, &first.number, "02"));
    // A backdated second payment is undone before the first one. The first
    // clearing still covers 31 December, even after both have been reversed.
    let second = ok(&mut k, &payment(DEC5));
    ok(&mut k, &rev(DEC15, &second.number, "02"));
    assert!(!closing::open_at(&k.state, &inv, DEC5));
    assert!(!closing::open_at(&k.state, &inv, DEC31));
    assert!(closing::open_at(&k.state, &inv, JAN1));

    let third = ok(&mut k, &payment(JAN1));
    assert!(!closing::open_at(&k.state, &inv, JAN1));
    ok(&mut k, &rev(JAN1, &third.number, "01"));
    assert!(closing::open_at(&k.state, &inv, JAN1));
}

/// PE-21. GR/IR regrouping at month end: 10 units at 5 USD received on 5 Dec (84) = 4,200
/// INR / 50 USD not yet invoiced; shown as a liability (270800) against the adjustment
/// account, reversed on 1 Jan.
#[test]
fn pe_21_grir_regrouping_at_key_date() {
    let mut k = kernel();
    ok(&mut k, &sample::receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD"));
    let g = ok(&mut k, &Request::GrirRegroup(KeyDate { date: DEC31 }));
    assert_eq!(g.number, "GU2600000001");
    assert_eq!(lines(&g), exp(&[("270600", "4200", "4200", "50"), ("270800", "-4200", "-4200", "-50")]));
    assert_eq!(g.reverse_on, Some(JAN1));
    for r in closing::due_reversals(&k.state, JAN1, "02") {
        ok(&mut k, &r);
    }
    assert_eq!((bal(&k, "270600"), bal(&k, "270800")), (Decimal::ZERO, Decimal::ZERO));
}

/// Data for PE-23/24/28: 1,000 USD sale on 5 Dec (84,000), 10,000 rent from the bank.
fn small_year(k: &mut Kernel) {
    usd_sale(k, DEC5, "1000");
    ok(k, &journal("JE", DEC5, "INR", &[("603000", None, "10000"), ("111400", None, "-10000")]));
}

/// PE-23. Balance-sheet accounts open the new year with their balance per partner and
/// currency, in all three currencies: bank -10,000 INR (group -119.05); customer C-1
/// 1,000 USD / 84,000 INR / 1,000 USD.
#[test]
fn pe_23_carry_forward_balance_sheet_accounts() {
    let mut k = kernel();
    small_year(&mut k);
    let o = opening(&k, 2027);
    assert_eq!(o.year, 2027);
    assert_eq!(o.lines[0], ol("111400", None, "INR", "-10000", "-10000", "-119.05"));
    assert_eq!(o.lines[1], ol("180300", Some("C-1"), "USD", "1000", "84000", "1000"));
    assert_eq!(o.hash.len(), 64);
    assert!(o.warnings.is_empty());
}

/// PE-24. P&L accounts go to retained earnings in company currency: revenue -84,000 +
/// rent 10,000 = -74,000 (group -1,000 + 119.05 = -880.95). A dividend of 20,000 posted
/// directly to retained earnings is carried the same way: -74,000 + 20,000 = -54,000.
#[test]
fn pe_24_retained_earnings() {
    let mut k = kernel();
    small_year(&mut k);
    let o = opening(&k, 2027);
    assert_eq!(o.lines.len(), 3);
    assert_eq!(o.lines[2], ol("473310", None, "INR", "-74000", "-74000", "-880.95"));
    assert!(o.lines.iter().all(|l| !["860500", "603000"].contains(&l.account.as_str())));
    // 20,000 / 85 = 235.29 group.
    ok(&mut k, &journal("JE", DEC31, "INR", &[("473310", None, "20000"), ("111400", None, "-20000")]));
    let o = opening(&k, 2027);
    assert_eq!(o.lines[2], ol("473310", None, "INR", "-54000", "-54000", "-645.66"));
    let sum: Decimal = o.lines.iter().map(|l| l.local).sum();
    assert_eq!(sum, Decimal::ZERO);
}

/// PE-25. Carry forward stops when settings are wrong; the trial balance too.
#[test]
fn pe_25_carry_forward_settings_check() {
    let mut k = kernel();
    small_year(&mut k);
    k.config.retained_earnings.clear();
    let want = vec![s("P&L account type X has no retained earnings account")];
    assert_eq!(closing::carry_forward(&k.config, &k.state, 2027, None).err(), Some(want.clone()));
    assert_eq!(closing::trial_balance(&k.config, &k.state, 2026, DEC31).err(), Some(want));
    k.config.retained_earnings.insert(s("X"), s("600500"));
    assert_eq!(closing::carry_forward(&k.config, &k.state, 2027, None).err(), Some(vec![s("retained earnings account 600500 is a P&L account")]));
}

/// PE-26. A late posting into the old year (31 Mar) changes the opening of the new year by
/// itself, and with it the snapshot hash.
#[test]
fn pe_26_late_posting_updates_opening() {
    let mut k = kernel();
    small_year(&mut k);
    let before = opening(&k, 2027);
    ok(&mut k, &journal("JE", MAR31, "INR", &[("602500", None, "1000"), ("421200", None, "-1000")]));
    let after = opening(&k, 2027);
    assert_ne!(before.hash, after.hash);
    // 1,000 / 85 = 11.76 group.
    assert!(after.lines.contains(&ol("421200", None, "INR", "-1000", "-1000", "-11.76")));
    assert!(after.lines.contains(&ol("473310", None, "INR", "-73000", "-73000", "-869.19")));
}

/// PE-27. Carrying forward beyond the current fiscal year warns (today 13 Dec 2026 is in
/// FY 2026); from 2 Apr 2027 on it does not.
#[test]
fn pe_27_carry_forward_beyond_current_year_warns() {
    let mut k = kernel();
    small_year(&mut k);
    let o = closing::carry_forward(&k.config, &k.state, 2027, Some(d(2026, 12, 13))).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(o.warnings, vec![s("C15: carrying forward into 2027, after the current fiscal year 2026")]);
    let o = closing::carry_forward(&k.config, &k.state, 2027, Some(d(2027, 4, 2))).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(o.warnings.is_empty());
}

/// PE-28. Trial balance: opening, debits and credits of the year to a date, closing.
/// FY 2026 to 31 Dec: no opening; FY 2027: only the carried balances.
#[test]
fn pe_28_trial_balance() {
    let mut k = kernel();
    small_year(&mut k);
    assert_eq!(
        tb(&k, 2026, DEC31),
        exp5(&[
            ("111400", "0", "0", "10000", "-10000"),
            ("180300", "0", "84000", "0", "84000"),
            ("603000", "0", "10000", "0", "10000"),
            ("860500", "0", "0", "84000", "-84000"),
        ])
    );
    assert!(tb(&k, 2026, NOV15).is_empty());
    assert_eq!(
        tb(&k, 2027, d(2027, 4, 30)),
        exp5(&[("111400", "-10000", "0", "0", "-10000"), ("180300", "84000", "0", "0", "84000"), ("473310", "-74000", "0", "0", "-74000"),])
    );
}

/// PE-29. G/L account line items (no open-item management): listed in the "all items" view
/// only, without due dates; not in the "open items" view.
#[test]
fn pe_29_gl_line_items() {
    let mut k = kernel();
    let a = ok(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "1250"), ("111400", None, "-1250")]));
    let b = ok(&mut k, &journal("JE", DEC12, "INR", &[("600500", None, "600"), ("111400", None, "-600")]));
    ok(&mut k, &journal("JE", d(2027, 1, 5), "INR", &[("600500", None, "999"), ("111400", None, "-999")]));
    let sel = |status| Selection {
        account: Some(s("600500")),
        partner: None,
        kind: None,
        status,
        due_from: None,
        due_to: None,
        today: DEC31,
        offset: 0,
        limit: None,
    };
    let rows = reports::line_items(&k.config, &k.state, &sel(ItemStatus::All { from: DEC1, to: DEC31 })).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<(ItemRef, Decimal, bool)> = rows.iter().map(|r| (r.item.clone(), r.local, r.open)).collect();
    assert_eq!(got, vec![(item(&a, 1), dec("1250"), false), (item(&b, 1), dec("600"), false)]);
    assert!(rows.iter().all(|r| r.due.is_none() && r.days_overdue.is_none()));
    let open = reports::line_items(&k.config, &k.state, &sel(ItemStatus::Open { key_date: Some(DEC31) })).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(open.is_empty());
}

/// PE-30. Customer open items at 31 Dec after the valuation: 1,000 USD booked 83,000,
/// valuated 85,000; net due 15 Nov + 30 = 15 Dec, 16 days overdue; interest figure
/// 16 x 83,000 / 36,500 = 36.38. On 1 Jan (valuation reversed) the valuated amount is 83,000.
#[test]
fn pe_30_customer_open_items_at_key_date() {
    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    ok(&mut k, &valuation("180300", "USD", DEC31));
    for r in closing::due_reversals(&k.state, JAN1, "02") {
        ok(&mut k, &r);
    }
    let sel = |key| Selection {
        account: Some(s("180300")),
        partner: Some(s("C-1")),
        kind: None,
        status: ItemStatus::Open { key_date: Some(key) },
        due_from: None,
        due_to: None,
        today: key,
        offset: 0,
        limit: None,
    };
    let rows = reports::line_items(&k.config, &k.state, &sel(DEC31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(r.item, item(&inv, 1));
    assert!(r.open);
    assert_eq!((r.doc, r.local, r.valuated_local), (dec("1000"), dec("83000"), dec("85000")));
    assert_eq!(r.due.as_ref().map(|x| x.net), Some(DEC15));
    assert_eq!((r.days_overdue, r.effective_rate, r.interest_figure), (Some(16), Some(dec("83")), Some(dec("36.38"))));
    let rows = reports::line_items(&k.config, &k.state, &sel(JAN1)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows[0].valuated_local, dec("83000"));
}

/// PE-31 + PE-32. Month-end close of December and year-end close of FY 2026, end to end.
///
/// December (rate 84 from 1 Dec, 85 from 10 Dec):
///   1 Dec  vendor bill 50,000 INR (600500 / 220900 V-1)               SA 102600000001
///   1 Dec  customer invoice 10,000 USD = 840,000 INR                   SA 102600000002
///   5 Dec  vendor paid 50,000 from bank (group 50,000/84 = 595.24)     ZP 152600000001
///  12 Dec  customer invoice 5,000 USD = 425,000 INR                    SA 102600000003
///  15 Dec  payroll: salaries 300,000; payable 270,000; TDS 30,000      SA 102600000004
///  31 Dec  electricity accrued 20,000 (602500 / 421200)                SA 102600000005
/// Month-end valuation at 31 Dec (closing rate 85), one request per account and currency:
///   111400 INR: group value -595.24 -> -50,000/85 = -588.24: group gain 7.00  FV2600000001
///   180300 USD: 10,000 x 85 - 840,000 = +10,000; 5,000 x 85 - 425,000 = 0   FV2600000002
///   220900 INR: the only item was cleared on 5 Dec: nothing to value.
/// Trial balance to 31 Dec. 1 Jan: valuation of open items reversed (due list), accrual
/// reversed by hand. Year end 31 Mar: valuation again (+10,000; bank already at closing
/// value), trial balance, carry forward. Retained earnings = -(1,265,000 revenue + 10,000
/// unrealised gain) + 50,000 + 300,000 = -925,000. 1 Apr: valuation reversed in FY 2027,
/// opening unchanged; then FY 2026 is closed.
#[test]
fn pe_31_month_end_and_year_end_close() {
    let mut c = cfg();
    open_2027(&mut c);
    let mut k = Kernel::new(c);

    // ---- a month of mixed postings
    let bill = ok(&mut k, &journal("JE", DEC1, "INR", &[("600500", None, "50000"), ("220900", Some("V-1"), "-50000")]));
    let inv1 = ok(&mut k, &journal("JE", DEC1, "USD", &[("180300", Some("C-1"), "10000"), ("860500", None, "-10000")]));
    let pmt = ok(&mut k, &pay(DEC5, "220900", "V-1", "INR", vec![item(&bill, 2)], "50000"));
    let inv2 = ok(&mut k, &journal("JE", DEC12, "USD", &[("180300", Some("C-1"), "5000"), ("860500", None, "-5000")]));
    let payroll = ok(&mut k, &journal("JE", DEC15, "INR", &[("531200", None, "300000"), ("389000", None, "-270000"), ("387200", None, "-30000")]));
    let accrual = ok(&mut k, &journal("JE", DEC31, "INR", &[("602500", None, "20000"), ("421200", None, "-20000")]));
    let numbers: Vec<&str> = [&bill, &inv1, &pmt, &inv2, &payroll, &accrual].iter().map(|x| x.number.as_str()).collect();
    assert_eq!(numbers, ["102600000001", "102600000002", "152600000001", "102600000003", "102600000004", "102600000005"]);
    assert_eq!(lines(&pmt), exp(&[("111400", "-50000", "-50000", "-595.24"), ("220900", "50000", "50000", "595.24")]));
    // 300,000/85 = 3,529.41; 270,000/85 = 3,176.47; 30,000/85 = 352.94: no rounding line.
    assert_eq!(payroll.lines.len(), 3);

    // ---- month-end valuation
    let run = |key: Date| FxRun {
        method: s("INDAS"),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        customers: true,
        vendors: true,
        gl_items: true,
        balances: true,
    };
    let plan = closing::fx_plan(&k.config, &k.state, &run(DEC31));
    assert_eq!(plan, vec![valuation("111400", "INR", DEC31), valuation("180300", "USD", DEC31), valuation("220900", "INR", DEC31)]);
    let fv_bank = ok(&mut k, &plan[0]);
    assert_eq!(fv_bank.number, "FV2600000001");
    assert_eq!(lines(&fv_bank), exp(&[("111400", "0", "0", "7.00"), ("331500", "0", "0", "-7.00")]));
    assert_eq!(fv_bank.reverse_on, None);
    let fv_cust = ok(&mut k, &plan[1]);
    assert_eq!(fv_cust.number, "FV2600000002");
    assert_eq!(lines(&fv_cust), exp(&[("180600", "0", "10000", "0"), ("331500", "0", "-10000", "0")]));
    let diffs: Vec<(Option<ItemRef>, Decimal)> = fv_cust.fx_values.iter().map(|v| (v.item.clone(), v.diff_local)).collect();
    assert_eq!(diffs, vec![(Some(item(&inv1, 1)), dec("10000")), (Some(item(&inv2, 1)), dec("0"))]);
    assert_eq!(refuse(&mut k, &plan[2]), Rejection::NothingToValue);

    // ---- trial balance at the end of December
    assert_eq!(
        tb(&k, 2026, DEC31),
        exp5(&[
            ("111400", "0", "0", "50000", "-50000"),
            ("180300", "0", "1265000", "0", "1265000"),
            ("180600", "0", "10000", "0", "10000"),
            ("220900", "0", "50000", "50000", "0"),
            ("331500", "0", "0", "10000", "-10000"),
            ("387200", "0", "0", "30000", "-30000"),
            ("389000", "0", "0", "270000", "-270000"),
            ("421200", "0", "0", "20000", "-20000"),
            ("531200", "0", "300000", "0", "300000"),
            ("600500", "0", "50000", "0", "50000"),
            ("602500", "0", "20000", "0", "20000"),
            ("860500", "0", "0", "1265000", "-1265000"),
        ])
    );

    // ---- 1 January: reversals
    let due = closing::due_reversals(&k.state, JAN1, "02");
    assert_eq!(due, vec![rev(JAN1, "FV2600000002", "02")]);
    assert_eq!(ok(&mut k, &due[0]).number, "FV2600000003");
    assert_eq!(ok(&mut k, &rev(JAN1, &accrual.number, "02")).number, "102600000006");
    assert!(closing::due_reversals(&k.state, MAR31, "02").is_empty());
    assert_eq!((bal(&k, "180600"), bal(&k, "421200")), (Decimal::ZERO, Decimal::ZERO));

    // ---- year end: valuation at 31 March
    let plan = closing::fx_plan(&k.config, &k.state, &run(MAR31));
    assert_eq!(plan.len(), 3);
    assert_eq!(refuse(&mut k, &plan[0]), Rejection::NothingToValue, "bank already carries the closing value");
    let fv_ye = ok(&mut k, &plan[1]);
    assert_eq!(fv_ye.number, "FV2600000004");
    assert_eq!(lines(&fv_ye), exp(&[("180600", "0", "10000", "0"), ("331500", "0", "-10000", "0")]));
    assert_eq!(fv_ye.reverse_on, Some(APR1));
    assert_eq!(refuse(&mut k, &plan[2]), Rejection::NothingToValue);

    assert_eq!(
        tb(&k, 2026, MAR31),
        exp5(&[
            ("111400", "0", "0", "50000", "-50000"),
            ("180300", "0", "1265000", "0", "1265000"),
            ("180600", "0", "20000", "10000", "10000"),
            ("220900", "0", "50000", "50000", "0"),
            ("331500", "0", "10000", "20000", "-10000"),
            ("387200", "0", "0", "30000", "-30000"),
            ("389000", "0", "0", "270000", "-270000"),
            ("421200", "0", "20000", "20000", "0"),
            ("531200", "0", "300000", "0", "300000"),
            ("600500", "0", "50000", "0", "50000"),
            ("602500", "0", "20000", "20000", "0"),
            ("860500", "0", "0", "1265000", "-1265000"),
        ])
    );

    // ---- carry forward into FY 2027
    // Group: bank -595.24 + 7.00 = -588.24; payroll -352.94 / -3,176.47; retained earnings
    // -15,000 revenue + 595.24 bill + 3,529.41 salaries - 7.00 bank gain = -10,882.35
    // (accrual 235.29 and its reversal cancel). Vendor and accrual accounts are at zero.
    let o = opening(&k, 2027);
    assert_eq!(
        o.lines,
        vec![
            ol("111400", None, "INR", "-50000", "-50000", "-588.24"),
            ol("180300", Some("C-1"), "USD", "15000", "1265000", "15000"),
            ol("180600", Some("C-1"), "USD", "0", "10000", "0"),
            ol("387200", None, "INR", "-30000", "-30000", "-352.94"),
            ol("389000", None, "INR", "-270000", "-270000", "-3176.47"),
            ol("473310", None, "INR", "-925000", "-925000", "-10882.35"),
        ]
    );

    // ---- 1 April: the year-end valuation is reversed in the new year
    let due = closing::due_reversals(&k.state, APR1, "02");
    assert_eq!(due, vec![rev(APR1, "FV2600000004", "02")]);
    let r = ok(&mut k, &due[0]);
    assert_eq!((r.number.as_str(), r.fiscal_year, r.period), ("FV2700000001", 2027, 1));
    assert_eq!(opening(&k, 2027).hash, o.hash, "a posting in the new year does not change its opening");
    assert_eq!(
        tb(&k, 2027, APR1),
        exp5(&[
            ("111400", "-50000", "0", "0", "-50000"),
            ("180300", "1265000", "0", "0", "1265000"),
            ("180600", "10000", "0", "10000", "0"),
            ("331500", "0", "10000", "0", "10000"),
            ("387200", "-30000", "0", "0", "-30000"),
            ("389000", "-270000", "0", "0", "-270000"),
            ("473310", "-925000", "0", "0", "-925000"),
        ])
    );

    // ---- close FY 2026
    k.config.periods.retain(|r| r.fiscal_year != 2026);
    assert_eq!(refuse(&mut k, &simple(MAR31)), Rejection::PeriodClosed { fiscal_year: 2026, period: 12, kind: PeriodKind::Gl });
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// PE-33. After the year is closed (its period rows removed), nothing posts into it, not even
/// a special period, while the new year is open.
#[test]
fn pe_33_old_year_blocked_after_close() {
    let mut c = cfg();
    open_2027(&mut c);
    let mut k = Kernel::new(c);
    ok(&mut k, &simple(MAR31));
    k.config.periods.retain(|r| r.fiscal_year != 2026);
    assert_eq!(refuse(&mut k, &simple(MAR31)), Rejection::PeriodClosed { fiscal_year: 2026, period: 12, kind: PeriodKind::Gl });
    let sp = jr("JE", MAR31, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.special_period = Some(13));
    assert_eq!(refuse(&mut k, &sp), Rejection::PeriodClosed { fiscal_year: 2026, period: 13, kind: PeriodKind::Gl });
    ok(&mut k, &simple(APR1));
}

// ================================================================ CT: controls

/// CT-01. Every document balances in document, company and group currency and carries a
/// SHA-256 hash of its content.
#[test]
fn ct_01_balanced_in_three_currencies_and_hashed() {
    let mut k = kernel();
    let docs = [
        ok(&mut k, &journal("JE", DEC5, "EUR", &[("600500", None, "1.11"), ("600500", None, "1.11"), ("111400", None, "-2.22")])),
        ok(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")])),
    ];
    for doc in &docs {
        let sum = |f: fn(&Line) -> Decimal| doc.lines.iter().map(f).sum::<Decimal>();
        assert_eq!((sum(|l| l.doc), sum(|l| l.local), sum(|l| l.group)), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
        assert_eq!(doc.hash.len(), 64);
        assert!(doc.verify());
        check::document(doc).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// CT-02. A refused request changes nothing and uses no number: after a refused journal and a
/// refused validation, the next document is still number 1.
#[test]
fn ct_02_refusal_changes_nothing() {
    let mut k = kernel();
    k.config.rules = need_cc(false);
    refuse(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-90")]));
    refuse(&mut k, &simple(DEC5));
    assert_eq!(k.state, State::default());
    k.config.rules = Rules::default();
    assert_eq!(ok(&mut k, &simple(DEC5)).number, "102600000001");
}

/// CT-03. GST tax invoices use the legal gapless series (RV, "INV" + year + 7 digits = 12
/// characters); their reversal is a credit note in its own legal series (CN).
#[test]
fn ct_03_legal_series_and_credit_note_on_reversal() {
    let mut k = kernel();
    let sale = [("180300", Some("C-1"), "118000"), ("860500", None, "-100000"), ("380900", None, "-9000"), ("381800", None, "-9000")];
    let a = ok(&mut k, &journal("SI", DEC5, "INR", &sale));
    let b = ok(&mut k, &journal("SI", DEC5, "INR", &sale));
    assert_eq!((a.number.as_str(), b.number.as_str()), ("INV260000001", "INV260000002"));
    assert!(a.legal_numbering);
    let cn = ok(&mut k, &rev(DEC12, &a.number, "02"));
    assert_eq!((cn.number.as_str(), cn.doc_type.as_str(), cn.legal_numbering), ("CN260000001", "CN", true));
    assert_eq!(k.state.counters.get(&(s("SI"), 2026)), Some(&2));
    assert_eq!(k.state.counters.get(&(s("CN"), 2026)), Some(&1));
}

/// CT-04. A legal number longer than 16 characters is refused: "SAMPLE-INV-" + "26" +
/// 7 digits = 20 characters.
#[test]
fn ct_04_legal_number_too_long() {
    let mut k = kernel();
    if let Some(x) = k.config.series.get_mut("SI") {
        x.prefix = s("SAMPLE-INV-");
    }
    let r = journal("SI", DEC5, "INR", &[("180300", Some("C-1"), "100"), ("860500", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::NumberTooLong { number: s("SAMPLE-INV-260000001") });
}

/// CT-05. Per-year ranges restart at the year change; the old year continues its own series.
#[test]
fn ct_05_numbering_at_year_change() {
    let mut c = cfg();
    open_2027(&mut c);
    let mut k = Kernel::new(c);
    assert_eq!(ok(&mut k, &simple(MAR31)).number, "102600000001");
    assert_eq!(ok(&mut k, &simple(APR1)).number, "102700000001");
    assert_eq!(ok(&mut k, &simple(MAR31)).number, "102600000002");
    assert_eq!(ok(&mut k, &simple(APR1)).number, "102700000002");
}

/// CT-06. A continuous range has no year in the number and does not restart.
#[test]
fn ct_06_continuous_range() {
    let mut c = cfg();
    open_2027(&mut c);
    if let Some(x) = c.series.get_mut("JE") {
        x.continuous = true;
    }
    let mut k = Kernel::new(c);
    let a = ok(&mut k, &simple(MAR31));
    let b = ok(&mut k, &simple(APR1));
    assert_eq!((a.number.as_str(), b.number.as_str()), ("1000000001", "1000000002"));
    assert_eq!(b.range, Some((s("JE"), 0)));
}

/// CT-07. Two document types share one range: SB draws from SA's series.
#[test]
fn ct_07_shared_range() {
    let mut c = cfg();
    let mut sb = Series::new("XX", 8, false, None);
    sb.number_range = Some(s("JE"));
    c.series.insert(s("SB"), sb);
    let mut k = Kernel::new(c);
    ok(&mut k, &simple(DEC5));
    let b = ok(&mut k, &journal("SB", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]));
    assert_eq!((b.number.as_str(), b.doc_type.as_str(), b.range.clone()), ("102600000002", "SB", Some((s("JE"), 2026))));
}

/// CT-08. External numbers: required, unique, not allowed on internal types.
#[test]
fn ct_08_external_numbering() {
    let mut c = cfg();
    let mut ex = Series::new("", 0, false, None);
    ex.external = true;
    c.series.insert(s("EX"), ex);
    let mut k = Kernel::new(c);
    let with = |t: &str, n: Option<&str>| jr(t, DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.number = n.map(s));
    assert_eq!(refuse(&mut k, &with("EX", None)), Rejection::NumberRequired);
    assert_eq!(refuse(&mut k, &with("EX", Some("  "))), Rejection::NumberRequired);
    let doc = ok(&mut k, &with("EX", Some("TALLY-2026-0042")));
    assert!(doc.external_number);
    assert_eq!(refuse(&mut k, &with("EX", Some("TALLY-2026-0042"))), Rejection::NumberTaken(s("TALLY-2026-0042")));
    assert_eq!(refuse(&mut k, &with("JE", Some("X1"))), Rejection::NumberNotAllowed);
    assert!(k.state.counters.is_empty(), "external numbers count in no sequence");
}

/// CT-09. A range of 4 numbers warning when 25 % is left (the percentage is the share
/// remaining, issue 203): number 3 warns (3 x 100 >= 4 x (100 - 25)), number 4 warns, number 5
/// is refused (never wraps around).
#[test]
fn ct_09_range_exhausted_and_fill_warning() {
    let mut k = kernel();
    if let Some(x) = k.config.series.get_mut("JE") {
        x.last_number = Some(4);
        x.warn_percent = Some(25);
    }
    let warn = warning("N6", "only 25% of number range JE left");
    for (n, warns) in [(1, false), (2, false), (3, true), (4, true)] {
        let (doc, msgs) = ok_msgs(&mut k, &simple(DEC5), &Context::default());
        assert_eq!(doc.number, format!("10260000000{n}"));
        assert_eq!(msgs.contains(&warn), warns, "number {n}");
    }
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::RangeExhausted { doc_type: s("JE") });
}

/// CT-11. Reversal reasons decide the date: unknown reason, a date before the original and
/// another date under reason 01 are refused; 01 on the same date and 02 later are accepted.
#[test]
fn ct_11_reversal_reasons_and_dates() {
    let mut k = kernel();
    let a = ok(&mut k, &simple(DEC5));
    let b = ok(&mut k, &simple(DEC5));
    assert_eq!(refuse(&mut k, &rev(DEC5, &a.number, "ZZ")), Rejection::ReversalReasonUnknown(s("ZZ")));
    assert_eq!(refuse(&mut k, &rev(DEC5, &a.number, "")), Rejection::ReversalReasonUnknown(s("")));
    assert_eq!(refuse(&mut k, &rev(NOV5, &a.number, "02")), Rejection::ReversalBeforeOriginal { original: DEC5 });
    assert_eq!(refuse(&mut k, &rev(DEC12, &a.number, "01")), Rejection::ReversalDateNotAllowed { original: DEC5 });
    let ra = ok(&mut k, &rev(DEC5, &a.number, "01"));
    assert_eq!((ra.date, ra.reversal_reason.as_deref(), ra.text.as_str()), (DEC5, Some("01"), "Reversal of 102600000001"));
    assert_eq!(lines(&ra), exp(&[("600500", "-100", "-100", "-1.19"), ("111400", "100", "100", "1.19")]));
    let rb = ok(&mut k, &rev(DEC12, &b.number, "02"));
    assert_eq!(rb.date, DEC12);
    assert_eq!(bal(&k, "600500"), Decimal::ZERO);
}

/// CT-12. A reversal cannot be reversed; a document cannot be reversed twice; an unknown
/// document cannot be reversed.
#[test]
fn ct_12_reversal_of_reversal_refused() {
    let mut k = kernel();
    let a = ok(&mut k, &simple(DEC5));
    let r = ok(&mut k, &rev(DEC5, &a.number, "01"));
    assert_eq!(refuse(&mut k, &rev(DEC5, &r.number, "01")), Rejection::CannotReverseReversal(r.number.clone()));
    assert_eq!(refuse(&mut k, &rev(DEC5, &a.number, "01")), Rejection::AlreadyReversed(a.number.clone()));
    assert_eq!(refuse(&mut k, &rev(DEC5, "102600009999", "01")), Rejection::DocumentNotFound(s("102600009999")));
}

/// CT-13. Negative posting (reason 03, allowed by the company and both document types): the
/// account turnover is as if neither document existed. Without the company switch it is a
/// normal reversal (debit 100 and credit 100).
#[test]
fn ct_13_negative_posting_reversal() {
    let run = |allowed: bool| {
        let mut k = kernel();
        k.config.negative_postings_allowed = allowed;
        if let Some(x) = k.config.series.get_mut("JE") {
            x.negative_postings = true;
        }
        let a = ok(&mut k, &simple(DEC5));
        let r = ok(&mut k, &rev(DEC5, &a.number, "03"));
        let t = k.state.turnover.get("600500").copied().unwrap_or_default();
        (r.lines.iter().all(|l| l.negative), t.debit, t.credit)
    };
    assert_eq!(run(true), (true, dec("0"), dec("0")));
    assert_eq!(run(false), (false, dec("100"), dec("100")));
}

/// CT-14. An invoice paid by a clearing cannot be reversed; reverse the payment first (the
/// invoice item opens again), then the invoice.
#[test]
fn ct_14_reversal_of_cleared_items() {
    let mut k = kernel();
    let inv = ok(&mut k, &journal("JE", DEC5, "INR", &[("180300", Some("C-1"), "10000"), ("860500", None, "-10000")]));
    let p = ok(&mut k, &pay(DEC5, "180300", "C-1", "INR", vec![item(&inv, 1)], "10000"));
    assert_eq!(p.number, "152600000001");
    assert_eq!(refuse(&mut k, &rev(DEC5, &inv.number, "01")), Rejection::ItemCleared { item: item(&inv, 1), by: p.number.clone() });
    let rp = ok(&mut k, &rev(DEC5, &p.number, "01"));
    assert_eq!(rp.number, "152600000002");
    assert!(k.state.open.contains(&item(&inv, 1)));
    let ri = ok(&mut k, &rev(DEC5, &inv.number, "01"));
    assert_eq!(k.state.cleared.get(&item(&inv, 1)).map(|x| x.0.clone()), Some(ri.number));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
}

/// CT-15. November is closed after posting: the same-date reversal is refused by the period;
/// a reversal dated in December (reason 02) is accepted.
#[test]
fn ct_15_reversal_into_closed_period() {
    let mut k = kernel();
    let a = ok(&mut k, &simple(NOV5));
    for r in &mut k.config.periods {
        r.from_period = 9;
    }
    assert_eq!(refuse(&mut k, &rev(NOV5, &a.number, "02")), Rejection::PeriodClosed { fiscal_year: 2026, period: 8, kind: PeriodKind::Gl });
    assert_eq!(refuse(&mut k, &rev(DEC5, &a.number, "01")), Rejection::ReversalDateNotAllowed { original: NOV5 });
    assert_eq!(ok(&mut k, &rev(DEC5, &a.number, "02")).period, 9);
}

/// CT-16. A document type with external numbers cannot be reversed (nobody types a number
/// for the reversal).
#[test]
fn ct_16_reversal_of_external_number_type_refused() {
    let mut c = cfg();
    let mut ex = Series::new("", 0, false, None);
    ex.external = true;
    c.series.insert(s("EX"), ex);
    let mut k = Kernel::new(c);
    let doc = ok(&mut k, &jr("EX", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.number = Some(s("OLD-1"))));
    assert_eq!(refuse(&mut k, &rev(DEC5, &doc.number, "01")), Rejection::ExternalReversalType(s("EX")));
}

/// CT-17. Today a reversal of a special-period document lands in period 12 (the reversal has
/// no period of its own). Recorded as a gap in the catalogue.
#[test]
fn ct_17_reversal_of_special_period_document() {
    let mut k = kernel();
    let a = ok(&mut k, &jr("JE", MAR31, "INR", &[("602500", None, "5000"), ("421200", None, "-5000")], |j| j.special_period = Some(13)));
    let r = ok(&mut k, &rev(MAR31, &a.number, "01"));
    assert_eq!((a.period, r.period), (13, 12));
}

/// CT-19. Validation rules: an error refuses and names the line; a warning posts and is
/// returned. Warning: bank credits above 200,000.
#[test]
fn ct_19_validation_error_and_warning() {
    let mut k = kernel();
    let mut rules = need_cc(false);
    rules.validations.push(Validation {
        name: s("BIG-PAYMENT"),
        point: Point::Line,
        active: true,
        skip_on_import: false,
        steps: vec![ValidationStep {
            when: Cond::All(vec![
                Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("111400") },
                Cond::Cmp { field: Field::LineSide, op: Op::Eq, value: s("Credit") },
            ]),
            check: Cond::Cmp { field: Field::LineLocal, op: Op::Ge, value: s("-200000") },
            severity: Severity::Warning,
            message: s("Large payment {line.local} from bank"),
        }],
    });
    k.config.rules = rules;
    let r = journal("JE", DEC5, "INR", &[("600500", None, "250000"), ("111400", None, "-250000")]);
    assert_eq!(refuse(&mut k, &r), cc_error(1, "600500"));
    let r = jr("JE", DEC5, "INR", &[("600500", None, "250000"), ("111400", None, "-250000")], |j| j.lines[0].cost_center = Some(s("CC1")));
    let (_, msgs) = ok_msgs(&mut k, &r, &Context::default());
    assert_eq!(
        msgs,
        vec![Message { rule: s("BIG-PAYMENT"), step: 1, line: Some(2), severity: Severity::Warning, text: s("Large payment -250000 from bank") }]
    );
}

/// CT-20. Substitution fills the cost centre from a table keyed by account; the validation
/// then sees it.
#[test]
fn ct_20_substitution_from_table() {
    let mut k = kernel();
    let mut rules = line_sub(
        "CC-BY-ACCOUNT",
        Cond::Between { field: Field::LineAccount, low: s("510900"), high: s("707589") },
        Target::LineCostCenter,
        Source::Lookup { table: s("CC"), key: Field::LineAccount, default: None },
    );
    rules.tables.insert(s("CC"), [(s("600500"), s("CC-ADMIN")), (s("672400"), s("CC-LOG"))].into_iter().collect());
    rules.validations = need_cc(false).validations;
    k.config.rules = rules;
    let doc = ok(&mut k, &journal("JE", DEC5, "INR", &[("600500", None, "100"), ("672400", None, "50"), ("111400", None, "-150")]));
    let cc: Vec<Option<&str>> = doc.lines.iter().map(|l| l.cost_center.as_deref()).collect();
    assert_eq!(cc, vec![Some("CC-ADMIN"), Some("CC-LOG"), None]);
    // 603000 has no table entry: no fill, so the validation refuses.
    assert_eq!(refuse(&mut k, &journal("JE", DEC5, "INR", &[("603000", None, "100"), ("111400", None, "-100")])), cc_error(1, "603000"));
}

/// CT-21. Substitutions may not touch customer lines or lines the engine generated.
#[test]
fn ct_21_substitution_limits() {
    let mut k = kernel();
    k.config.rules = line_sub("CC-ALL", Cond::Like { field: Field::LineAccount, pattern: s("18*") }, Target::LineCostCenter, Source::Const(s("CC1")));
    let r = journal("JE", DEC5, "INR", &[("180300", Some("C-1"), "100"), ("860500", None, "-100")]);
    assert_eq!(refuse(&mut k, &r), Rejection::SubstitutionRefused { rule: s("CC-ALL"), reason: s("account 180300 is not a general-ledger account") });
    k.config.rules =
        line_sub("MOVE", Cond::Cmp { field: Field::LineRole, op: Op::Eq, value: s("Rounding") }, Target::LineAccount, Source::Const(s("600500")));
    let r = journal("JE", DEC5, "EUR", &[("600500", None, "1.11"), ("600500", None, "1.11"), ("111400", None, "-2.22")]);
    assert_eq!(refuse(&mut k, &r), Rejection::SubstitutionRefused { rule: s("MOVE"), reason: s("line 4 was generated by the system") });
}

/// CT-22. A faulty rule configuration refuses every posting until fixed (fails closed).
#[test]
fn ct_22_faulty_rules_fail_closed() {
    let mut k = kernel();
    let bad = |point: Point, check: Cond| Rules {
        validations: vec![Validation {
            name: s("BAD"),
            point,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep { when: Cond::True, check, severity: Severity::Error, message: s("x") }],
        }],
        ..Rules::default()
    };
    k.config.rules = bad(Point::Line, Cond::InSet { field: Field::LineAccount, set: s("NOPE") });
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::RuleError(s("set NOPE not found")));
    k.config.rules = bad(Point::Header, Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("1") });
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::RuleError(s("validation BAD step 1: line.account used outside a line rule")));
}

/// CT-23. A rule marked "skip on import" does not run for imports.
#[test]
fn ct_23_rules_skipped_on_import() {
    let mut k = kernel();
    k.config.rules = need_cc(true);
    assert_eq!(refuse(&mut k, &simple(DEC5)), cc_error(1, "600500"));
    ok(&mut k, &jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.import = true));
}

/// CT-24. Field status: required cost centre, hidden assignment cleared, conflict refused.
#[test]
fn ct_24_field_status() {
    let mut k = kernel();
    k.config
        .field_status_groups
        .insert(s("EXP"), [(LineField::CostCenter, FieldStatus::Required), (LineField::Assignment, FieldStatus::Hidden)].into_iter().collect());
    if let Some(a) = k.config.accounts.get_mut("600500") {
        a.field_status_group = Some(s("EXP"));
    }
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::FieldRequired { line: 1, field: LineField::CostCenter });
    let r = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| {
        j.lines[0].cost_center = Some(s("CC1"));
        j.lines[0].assignment = Some(s("A1"));
    });
    let doc = ok(&mut k, &r);
    assert_eq!((doc.lines[0].cost_center.as_deref(), doc.lines[0].assignment.as_deref()), (Some("CC1"), None));
    k.config.role_field_status.insert(LineRole::Entered, [(LineField::CostCenter, FieldStatus::Hidden)].into_iter().collect());
    assert_eq!(refuse(&mut k, &r), Rejection::FieldStatusConflict { line: 1, field: LineField::CostCenter });
}

/// CT-25. Document type controls: header text required, allowed account kinds, one partner
/// per document, line limit.
#[test]
fn ct_25_document_type_controls() {
    let mut k = kernel();
    let set = |k: &mut Kernel, f: fn(&mut Series)| {
        k.config.series.insert(s("JE"), Series::new("10", 8, false, None));
        if let Some(x) = k.config.series.get_mut("JE") {
            f(x);
        }
    };
    set(&mut k, |x| x.require_text = true);
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::HeaderFieldRequired { field: "text" });
    ok(&mut k, &jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.text = s("Rent December")));
    set(&mut k, |x| x.allowed_kinds = vec![AccountKind::Gl]);
    let vendor = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("220900", Some("V-1"), "-100")]);
    assert_eq!(refuse(&mut k, &vendor), Rejection::KindNotAllowed { doc_type: s("JE"), account: s("220900") });
    set(&mut k, |x| x.single_partner = true);
    let two = journal("JE", DEC5, "INR", &[("600500", None, "200"), ("220900", Some("V-1"), "-100"), ("220900", Some("V-2"), "-100")]);
    assert_eq!(refuse(&mut k, &two), Rejection::MultiplePartners);
    set(&mut k, |_| {});
    k.config.max_lines = Some(2);
    let three = journal("JE", DEC5, "INR", &[("600500", None, "60"), ("600500", None, "40"), ("111400", None, "-100")]);
    assert_eq!(refuse(&mut k, &three), Rejection::TooManyLines { max: 2 });
}

/// CT-26. Tampering: changing a stored amount breaks the document hash; re-hashing it does
/// not help (the indexes and balances no longer match); changing a balance alone is caught.
#[test]
fn ct_26_tampering_detected() {
    let mut k = kernel();
    let a = ok(&mut k, &simple(DEC5));
    ok(&mut k, &simple(DEC12));
    let mut st = k.state.clone();
    if let Some(doc) = st.documents.get_mut(&a.number) {
        doc.lines[0].local += dec("1");
        doc.lines[1].local -= dec("1");
    }
    assert_eq!(check::audit(&k.config, &st), Err(format!("document {} hash does not match content", a.number)));
    if let Some(doc) = st.documents.get_mut(&a.number) {
        doc.hash = doc.compute_hash().unwrap_or_else(|e| panic!("{e:?}"));
    }
    assert_eq!(check::audit(&k.config, &st), Err(s("daily totals or valuation indexes differ from the documents")));
    let mut st = k.state.clone();
    if let Some(b) = st.balances.get_mut("600500") {
        b.local += dec("1");
    }
    assert_eq!(check::audit(&k.config, &st), Err(s("account balances differ from the documents")));
}

/// CT-27. Restore and replay: the stored documents (JSON) replayed in order rebuild exactly
/// the same state, and the same request on the same state gives the same document and hash.
#[test]
fn ct_27_restore_replay_determinism() {
    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    ok(&mut k, &journal("JE", DEC5, "EUR", &[("600500", None, "1.11"), ("600500", None, "1.11"), ("111400", None, "-2.22")]));
    ok(&mut k, &valuation("180300", "USD", DEC31));
    for r in closing::due_reversals(&k.state, JAN1, "02") {
        ok(&mut k, &r);
    }
    ok(&mut k, &pay(d(2027, 1, 5), "180300", "C-1", "USD", vec![item(&inv, 1)], "1000"));
    let stored: Vec<String> = k.state.order.iter().map(|n| serde_json::to_string(&k.state.documents[n]).unwrap_or_else(|e| panic!("{e}"))).collect();
    let mut st = State::default();
    for t in &stored {
        st.apply_document(serde_json::from_str(t).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    assert_eq!(st, k.state);
    check::audit(&k.config, &st).unwrap_or_else(|e| panic!("{e}"));
    let r = simple(d(2027, 1, 6));
    let p1 = post(&k.config, &k.state, &r);
    let p2 = post(&k.config, &st, &r);
    assert_eq!(p1, p2);
}

/// CT-28. A document lost from the middle of a series (e.g. a restore that skipped it) must
/// be reported by the audit as a numbering gap.
#[test]
fn ct_28_lost_document_in_series_detected() {
    let mut k = kernel();
    let docs = [ok(&mut k, &simple(DEC5)), ok(&mut k, &simple(DEC5)), ok(&mut k, &simple(DEC5))];
    let mut st = State::default();
    st.apply_document(docs[0].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    st.apply_document(docs[2].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    // Numbers 102600000001 and 102600000003 with counter 2: 102600000002 is missing.
    let res = check::audit(&k.config, &st);
    assert!(res.as_ref().is_err_and(|e| e.starts_with("numbering gap")), "{res:?}");
}

/// CT-30. A date that does not exist (30 February) is refused.
#[test]
fn ct_30_invalid_calendar_date_refused() {
    let mut k = kernel();
    for bad in [d(2027, 2, 30), d(2026, 4, 31)] {
        assert_eq!(k.execute(&simple(bad)).err(), Some(Rejection::BadDate(bad)));
    }
}

/// CT-31. A blocked account refuses; an account marked for deletion posts with a warning.
#[test]
fn ct_31_blocked_and_deletion_flag() {
    let mut k = kernel();
    if let Some(a) = k.config.accounts.get_mut("600500") {
        a.blocked = true;
    }
    assert_eq!(refuse(&mut k, &simple(DEC5)), Rejection::AccountBlocked(s("600500")));
    if let Some(a) = k.config.accounts.get_mut("600500") {
        a.blocked = false;
        a.marked_for_deletion = true;
    }
    let (_, msgs) = ok_msgs(&mut k, &simple(DEC5), &Context::default());
    assert_eq!(msgs, vec![warning("P6", "account 600500 is marked for deletion")]);
}

/// CT-33. Sub-ledger = reconciliation account: removing an open customer item from the state
/// is caught by the audit.
#[test]
fn ct_33_subledger_matches_reconciliation_account() {
    let mut k = kernel();
    let inv = usd_sale(&mut k, NOV15, "1000");
    let mut st = k.state.clone();
    st.open.remove(&item(&inv, 1));
    assert_eq!(check::audit(&k.config, &st), Err(s("open or cleared item index differs from the items")));
}

/// CT-37. A substitution that moves a line to a blocked account must be refused like a typed
/// line to that account.
#[test]
fn ct_37_substituted_account_still_checked() {
    let mut k = kernel();
    if let Some(a) = k.config.accounts.get_mut("602000") {
        a.blocked = true;
    }
    k.config.rules =
        line_sub("MOVE", Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("600500") }, Target::LineAccount, Source::Const(s("602000")));
    assert_eq!(k.execute(&simple(DEC5)).err(), Some(Rejection::AccountBlocked(s("602000"))));
}

/// CT-38. The trial balance's debit and credit columns must agree with the account turnover
/// the engine keeps: after a negative-posting reversal, 600500 has no debit and no credit.
#[test]
fn ct_38_trial_balance_respects_negative_postings() {
    let mut k = kernel();
    k.config.negative_postings_allowed = true;
    if let Some(x) = k.config.series.get_mut("JE") {
        x.negative_postings = true;
    }
    let a = ok(&mut k, &simple(DEC5));
    ok(&mut k, &rev(DEC5, &a.number, "03"));
    let t = k.state.turnover.get("600500").copied().unwrap_or_default();
    assert_eq!((t.debit, t.credit), (dec("0"), dec("0")));
    let rows = tb(&k, 2026, DEC31);
    assert!(rows.contains(&(s("600500"), dec("0"), dec("0"), dec("0"), dec("0"))), "{rows:?}");
}
