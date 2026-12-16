//! Order-to-cash and receivables use cases of the sample company (catalogue:
//! docs/usecases/o2c.md). One test per use case that the engine, or a plain journal, covers
//! today; tests marked `//!
//! Every expected number is worked out by hand in the comment above it, from the sample
//! rates: USD 83 INR from April, 84 from 1 Dec, 85 from 10 Dec; EUR 90.1234 INR / 1.085 USD.
//! Group currency is USD: an INR amount before December is amount / 83, rounded to the cent.
//! The sample company is extended here (GST, TDS, TCS, advance, export and project accounts,
//! export and project customers); nothing under src/ is changed.

use ledger_kernel::bank::{self, Match, Statement, StatementLine};
use ledger_kernel::closing;
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion};
use ledger_kernel::reports::{self, ItemStatus, Selection};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- company

const C4_BANK: &str = "31234567890/SBIN0001234";

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn s(x: &str) -> String {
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

fn customer(name: &str, terms: &str, limit: &str, tolerance: Option<&str>, bank: Option<&str>, interest: Option<&str>) -> Partner {
    Partner {
        name: s(name),
        kind: AccountKind::Customer,
        account: Some(s("180300")),
        tolerance_group: tolerance.map(s),
        payment_terms: Some(s(terms)),
        bank_account: bank.map(s),
        credit: Some(CreditData { limit: dec(limit), risk_category: Some(s("LOW")), blocked: false, next_review: None, seasonal: None }),
        interest: interest.map(s),
    }
}

/// The sample company plus what order-to-cash needs.
fn cfg() -> Config {
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, a) in [
        ("112800", Account { currency: Some(s("USD")), ..gl("EEFC account (USD)") }),
        ("184500", Account::new("Advances from customers", AccountKind::Customer, false)),
        ("200410", gl("Contract assets (unbilled revenue)")),
        ("185100", gl("Allowance for doubtful debts")),
        ("128000", gl("TDS receivable (deducted by customers)")),
        ("128100", gl("IGST refund receivable (exports)")),
        ("128200", gl("Export incentives receivable")),
        ("232500", gl("Output CGST")),
        ("233010", gl("Output SGST")),
        ("233500", gl("Output IGST")),
        ("234000", gl("GST paid on advances (adjustable)")),
        ("235500", gl("TCS payable")),
        ("840900", Account::new("Finished goods stock", AccountKind::Gl, true)),
        ("664900", pl("Cost of goods sold")),
        ("864000", pl("Export sales")),
        ("865000", pl("Erection and commissioning income")),
        ("806100", pl("Other operating income")),
        ("806200", pl("Scrap sales")),
        ("806300", pl("Spares sales")),
        ("867000", pl("Export incentives")),
        ("782400", pl("Bad debts written off")),
        ("784800", pl("Provision for doubtful debts")),
        ("820800", pl("Interest income")),
        ("584900", pl("Round off")),
    ] {
        c.accounts.insert(s(no), a);
    }
    c.fx_accounts.push(FxAccountRule { account: s("112800"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    for (k, t) in [("IMM", net_term("Due at once", 0)), ("N60", net_term("Net 60 days", 60)), ("N365", net_term("Retention, 12 months", 365))] {
        c.payment_terms.insert(s(k), t);
    }
    c.partners
        .insert(s("C-2"), customer("Nordic Board AB (export)", "N60", "50000000", Some("EXPORT"), Some("SE4550000000058398257466/ESSESESS"), None));
    c.partners.insert(s("C-3"), customer("Kraft Mills Ltd (also a supplier)", "N30", "5000000", None, None, None));
    c.partners.insert(s("C-4"), customer("Andhra Board Mills (projects)", "N30", "50000000", None, Some(C4_BANK), Some("18")));
    c.partners.insert(
        s("V-3"),
        Partner {
            name: s("Kraft Mills Ltd (as supplier)"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    c.partner_tolerances.insert(
        s("EXPORT"),
        ToleranceGroup {
            loss_abs: Some(dec("5000")),
            loss_pct: Some(dec("1")),
            gain_abs: Some(dec("5000")),
            gain_pct: Some(dec("1")),
            ..Default::default()
        },
    );
    c.user_tolerances.insert(s("JUNIOR"), ToleranceGroup { loss_abs: Some(dec("100")), gain_abs: Some(dec("100")), ..Default::default() });
    c.difference_reasons.insert(s("TD"), DifferenceReason { text: s("TDS deducted by customer"), account: Some(s("128000")), disputed: false });
    c.series.insert(s("DN"), Series::new("DN", 7, true, Some("CN")));
    c.materials.insert(
        s("FG-1"),
        Material { description: s("Headbox HB-1200"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("FINISHED")),
        account: s("840900"),
        credit_account: None,
        modifier: None,
    });
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("664900"),
        credit_account: None,
        modifier: Some(s("COGS")),
    });
    for (k, desc, kind) in [("GI_DELIVERY", "Delivery to customer", MovementKind::Issue), ("GR_CUST_RETURN", "Return from customer", MovementKind::Receipt)] {
        c.movement_types.insert(
            s(k),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("COGS")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

// ---------------------------------------------------------------- helpers

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// The request is refused and nothing changes.
fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    e
}

fn it(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.balance(account).local
}

fn jl(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    jd(account, partner, dec(amount))
}

fn jd(account: &str, partner: Option<&str>, amount: Decimal) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount, ..Default::default() }
}

fn with_terms(mut l: JournalLine, terms: &str) -> JournalLine {
    l.terms = Some(s(terms));
    l
}

fn with_ref(mut l: JournalLine, invoice: &ItemRef) -> JournalLine {
    l.invoice_ref = Some(invoice.clone());
    l
}

fn with_baseline(mut l: JournalLine, baseline: Date) -> JournalLine {
    l.baseline = Some(baseline);
    l
}

fn jr(doc_type: &str, date: Date, cur: &str, lines: Vec<JournalLine>) -> Request {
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

fn pct(base: Decimal, p: &str) -> Decimal {
    (base * dec(p) / Decimal::ONE_HUNDRED).round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Intra-state tax invoice (RV): customer (line 1) = base + 9 % CGST + 9 % SGST.
fn intra(k: &mut Kernel, date: Date, partner: &str, base: &str) -> Document {
    let b = dec(base);
    let t = pct(b, "9");
    ok(
        k,
        &jr("SI", date, "INR", vec![jd("180300", Some(partner), b + t + t), jd("860500", None, -b), jd("232500", None, -t), jd("233010", None, -t)]),
    )
}

/// Inter-state tax invoice (RV): customer (line 1) = base + 18 % IGST.
fn inter(k: &mut Kernel, date: Date, partner: &str, base: &str) -> Document {
    let b = dec(base);
    let t = pct(b, "18");
    ok(k, &jr("SI", date, "INR", vec![jd("180300", Some(partner), b + t), jd("860500", None, -b), jd("233500", None, -t)]))
}

/// Invoice without tax (RV): customer (line 1) against domestic sales.
fn plain(k: &mut Kernel, date: Date, partner: &str, amount: &str) -> Document {
    let a = dec(amount);
    ok(k, &jr("SI", date, "INR", vec![jd("180300", Some(partner), a), jd("860500", None, -a)]))
}

/// Export invoice under LUT (zero-rated, RV): customer (line 1) against export sales.
fn export(k: &mut Kernel, date: Date, partner: &str, cur: &str, amount: &str) -> Document {
    let a = dec(amount);
    ok(k, &jr("SI", date, cur, vec![jd("180300", Some(partner), a), jd("864000", None, -a)]))
}

fn bank(amount: &str) -> Option<(&'static str, &str)> {
    Some(("111400", amount))
}

fn eefc(amount: &str) -> Option<(&'static str, &str)> {
    Some(("112800", amount))
}

/// Incoming payment / clearing on the customer account 180300.
fn pay(date: Date, cur: &str, partner: &str, items: Vec<ItemRef>, bank: Option<(&str, &str)>, mode: ClearingMode) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s("180300"),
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
    })
}

fn with(mut r: Request, f: impl FnOnce(&mut Clearing)) -> Request {
    if let Request::Clearing(c) = &mut r {
        f(c);
    }
    r
}

fn no_discount(items: &[ItemRef]) -> Vec<(ItemRef, Decimal)> {
    items.iter().map(|i| (i.clone(), Decimal::ZERO)).collect()
}

fn rev(date: Date, doc: &Document, reason: &str) -> Request {
    Request::Reversal(Reversal { date, document: doc.number.clone(), reason: s(reason) })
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

fn movement(mt: &str, date: Date, qty: &str, value: Option<&str>) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s(mt),
        date,
        material: s("FG-1"),
        plant: s("P1"),
        quantity: dec(qty),
        value: value.map(dec),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    })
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

fn set_credit(k: &mut Kernel, partner: &str, f: impl FnOnce(&mut CreditData)) {
    if let Some(c) = k.config.partners.get_mut(partner).and_then(|p| p.credit.as_mut()) {
        f(c);
    }
}

fn rules_of(m: &[rules::Message]) -> Vec<&str> {
    m.iter().map(|x| x.rule.as_str()).collect()
}

fn due(k: &Kernel, item: &ItemRef) -> Date {
    terms::item_due(&k.config, &k.state, item).unwrap_or_else(|e| panic!("{e:?}")).net
}

type Row = (LineRole, String, Decimal, Decimal);

/// (role, account, document amount, company amount) of every line.
fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local)).collect()
}

fn row(role: LineRole, account: &str, doc: &str, local: &str) -> Row {
    (role, s(account), dec(doc), dec(local))
}

fn group(doc: &Document) -> Vec<Decimal> {
    doc.lines.iter().map(|l| l.group).collect()
}

fn decs(xs: &[&str]) -> Vec<Decimal> {
    xs.iter().copied().map(dec).collect()
}

use ledger_kernel::LineRole::{
    Clearing as Clr, Customer as Cust, Discount as Disc, Entered as Ent, ExchangeRealised as Fx, Payment as Pay, PaymentDifference as Diff,
};

// ================================================================ A. credit management

#[test]
fn o2c_01_credit_limit_check() {
    let mut k = kernel();
    // Open invoice 90,00,000 (C-1: limit 1,00,00,000, risk LOW = warn only).
    plain(&mut k, d(2026, 5, 10), "C-1", "9000000");
    assert_eq!(credit::receivables(&k.config, &k.state, "C-1").expect("exposure"), dec("9000000"));
    // New sale 15,00,000: exposure 1,05,00,000 > 1,00,00,000 -> warning CR5, not refused.
    let w = credit::check(&k.config, &k.state, "C-1", dec("1500000"), d(2026, 6, 1)).expect("warning only");
    assert_eq!(rules_of(&w), ["CR5"]);
    assert_eq!(w[0].severity, rules::Severity::Warning);
    // An advance of 20,00,000 lowers the exposure: 70,00,000 + 15,00,000 = 85,00,000, no message.
    ok(&mut k, &pay(d(2026, 5, 20), "INR", "C-1", vec![], bank("2000000"), ClearingMode::OnAccount));
    assert!(credit::check(&k.config, &k.state, "C-1", dec("1500000"), d(2026, 6, 1)).expect("ok").is_empty());
    // Risk HIGH refuses: within the limit, but above its document value limit of 5,00,000.
    set_credit(&mut k, "C-1", |c| c.risk_category = Some(s("HIGH")));
    let e = credit::check(&k.config, &k.state, "C-1", dec("1500000"), d(2026, 6, 1));
    assert!(matches!(e, Err(Rejection::Validation(m)) if rules_of(&m) == ["CR6"]));
    // Blocked in credit management: always refused (CR7). No credit data: limit 0 (CR1).
    set_credit(&mut k, "C-1", |c| c.blocked = true);
    let e = credit::check(&k.config, &k.state, "C-1", dec("1"), d(2026, 6, 1));
    assert!(matches!(e, Err(Rejection::Validation(m)) if rules_of(&m) == ["CR7"]));
    let e = credit::check(&k.config, &k.state, "C-9", dec("1"), d(2026, 6, 1));
    assert!(matches!(e, Err(Rejection::Validation(m)) if rules_of(&m) == ["CR1"]));
}

#[test]
fn o2c_02_credit_check_on_overdue_items() {
    let mut k = kernel();
    k.config
        .risk_categories
        .insert(s("WATCH"), RiskCategory { refuse: true, max_overdue_pct: Some(dec("50")), max_oldest_item_days: Some(30), ..Default::default() });
    set_credit(&mut k, "C-4", |c| c.risk_category = Some(s("WATCH")));
    // C-4 pays net 30: 1,00,000 of 1 May due 31 May; 50,000 of 1 Jul due 31 Jul.
    let a = plain(&mut k, d(2026, 5, 1), "C-4", "100000");
    plain(&mut k, d(2026, 7, 1), "C-4", "50000");
    // On 15 Jul: overdue 1,00,000 of 1,50,000 = 66.7 % > 50 %; oldest item 31 May -> 15 Jul =
    // 30 + 15 = 45 days > 30. Risk WATCH refuses.
    match credit::check(&k.config, &k.state, "C-4", dec("10000"), d(2026, 7, 15)) {
        Err(Rejection::Validation(m)) => {
            let texts: Vec<&str> = m.iter().map(|x| x.text.as_str()).collect();
            assert_eq!(texts, ["overdue items are 66.7% of the balance", "oldest overdue item is 45 days late"]);
            assert_eq!(rules_of(&m), ["CR6", "CR6"]);
        }
        other => panic!("{other:?}"),
    }
    // Once the old invoice is paid the new order passes.
    ok(&mut k, &pay(d(2026, 7, 15), "INR", "C-4", vec![it(&a, 1)], bank("100000"), ClearingMode::Full));
    assert!(credit::check(&k.config, &k.state, "C-4", dec("10000"), d(2026, 7, 15)).expect("ok").is_empty());
}

#[test]
fn o2c_03_posting_block_on_the_receivables_account() {
    // Only an account-level block exists: blocking 180300 stops every customer.
    let mut k = kernel();
    let adv = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-4", vec![], bank("1000"), ClearingMode::OnAccount));
    if let Some(a) = k.config.accounts.get_mut("180300") {
        a.blocked = true;
    }
    let inv = jr("SI", d(2026, 6, 2), "INR", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]);
    assert_eq!(refused(&mut k, &inv), Rejection::AccountBlocked(s("180300")));
    let p = pay(d(2026, 6, 2), "INR", "C-1", vec![], bank("1000"), ClearingMode::OnAccount);
    assert_eq!(refused(&mut k, &p), Rejection::AccountBlocked(s("180300")));
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 2), &adv, "02")), Rejection::AccountBlocked(s("180300")));
}

// ================================================================ B. advances

#[test]
fn o2c_05_advance_in_inr_on_account() {
    let mut k = kernel();
    // 5,00,000 received 1 Jun against a proforma: bank Dr 5,00,000, customer Cr 5,00,000;
    // group 5,00,000 / 83 = 6,024.0964 -> 6,024.10.
    let a = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-1", vec![], bank("500000"), ClearingMode::OnAccount));
    assert_eq!(rows(&a), vec![row(Pay, "111400", "500000", "500000"), row(Cust, "180300", "-500000", "-500000")]);
    assert_eq!(group(&a), decs(&["6024.10", "-6024.10"]));
    let l = &a.lines[1];
    assert!(l.open_item);
    assert_eq!((l.baseline, l.invoice_ref.clone(), l.partner.as_deref()), (Some(d(2026, 6, 1)), None, Some("C-1")));
    assert_eq!(bal(&k, "180300"), dec("-500000"));
    // A payment on account names no items, needs money, and a positive amount.
    let with_item = pay(d(2026, 6, 2), "INR", "C-1", vec![it(&a, 2)], bank("1"), ClearingMode::OnAccount);
    assert_eq!(refused(&mut k, &with_item), Rejection::ItemMismatch { item: it(&a, 2), reason: "a payment on account clears no items" });
    assert_eq!(refused(&mut k, &pay(d(2026, 6, 2), "INR", "C-1", vec![], None, ClearingMode::OnAccount)), Rejection::NotPositive("payment amount"));
    assert_eq!(
        refused(&mut k, &pay(d(2026, 6, 2), "INR", "C-1", vec![], bank("0"), ClearingMode::OnAccount)),
        Rejection::NotPositive("payment amount")
    );
    assert_eq!(
        refused(&mut k, &pay(d(2026, 6, 2), "INR", "C-1", vec![], bank("10.005"), ClearingMode::OnAccount)),
        Rejection::TooManyDecimals { currency: s("INR"), amount: dec("10.005") }
    );
}

#[test]
fn o2c_06_advance_on_liability_account_is_not_revalued() {
    let mut k = kernel();
    // USD 20,000 advance from C-2 into the EEFC account on 1 Oct at 83 = 16,60,000, posted to
    // the advances account 184500 (a liability), due at once.
    let adv = ok(&mut k, &jr("PY", d(2026, 10, 1), "USD", vec![jl("112800", None, "20000"), with_terms(jl("184500", Some("C-2"), "-20000"), "IMM")]));
    assert_eq!(rows(&adv), vec![row(Ent, "112800", "20000", "1660000"), row(Ent, "184500", "-20000", "-1660000")]);
    assert_eq!(group(&adv), decs(&["20000", "-20000"]));
    assert!(adv.lines[1].open_item);
    // Non-monetary (Ind AS 21): no valuation accounts for 184500, so it is never revalued.
    assert_eq!(refused(&mut k, &valuation("184500", "USD", d(2026, 12, 31))), Rejection::NoFxAccounts { account: s("184500"), currency: s("USD") });
    // The same advance on account of 180300 would be revalued as if it were monetary:
    // -5,000 x 85 = -4,25,000 against -4,15,000 = unrealised loss 10,000 (see O2C-62).
    ok(&mut k, &pay(d(2026, 10, 1), "USD", "C-2", vec![], eefc("5000"), ClearingMode::OnAccount));
    let v = ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
    assert_eq!(rows(&v), vec![row(LineRole::FxValuation, "180600", "0", "-10000"), row(LineRole::FxValuation, "331200", "0", "10000")]);
}

#[test]
fn o2c_07_advance_in_usd_and_its_adjustment() {
    let mut k = kernel();
    // 1 Oct: USD 20,000 advance from C-2 on account at 83 = 16,60,000.
    let adv = ok(&mut k, &pay(d(2026, 10, 1), "USD", "C-2", vec![], eefc("20000"), ClearingMode::OnAccount));
    assert_eq!(rows(&adv), vec![row(Pay, "112800", "20000", "1660000"), row(Cust, "180300", "-20000", "-1660000")]);
    // 5 Dec: export invoice USD 1,00,000 at 84 = 84,00,000.
    let inv = export(&mut k, d(2026, 12, 5), "C-2", "USD", "100000");
    assert_eq!(inv.lines[0].local, dec("8400000"));
    // 15 Dec: balance USD 80,000 received at 85 = 68,00,000. Items cleared at book value
    // 84,00,000 - 16,60,000 = 67,40,000; realised gain 68,00,000 - 67,40,000 = 60,000 (INR
    // only; USD is the group currency, so no group difference).
    let p = ok(&mut k, &pay(d(2026, 12, 15), "USD", "C-2", vec![it(&inv, 1), it(&adv, 2)], eefc("80000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "112800", "80000", "6800000"), row(Clr, "180300", "-80000", "-6740000"), row(Fx, "330900", "0", "-60000")]);
    assert_eq!(group(&p), decs(&["80000", "-80000", "0"]));
    assert!(k.state.open.is_empty());
    // Revenue at the invoice rate 84,00,000 and gain 60,000: Ind AS 21 Appendix B would give
    // 83,80,000 and 80,000 (same total; GAP O2C-09).
    assert_eq!((bal(&k, "864000"), bal(&k, "330900")), (dec("-8400000"), dec("-60000")));
}

/// C-1: advance 5,00,000 on 1 Jun; tax invoice 10,00,000 + 18 % GST = 11,80,000 on 1 Sep
/// (2 % until 11 Sep); balance 6,80,000 paid on 20 Sep, after the discount period.
fn advance_then_invoice() -> (Kernel, Document, Document) {
    let mut k = kernel();
    let adv = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-1", vec![], bank("500000"), ClearingMode::OnAccount));
    let inv = intra(&mut k, d(2026, 9, 1), "C-1", "1000000");
    (k, adv, inv)
}

#[test]
fn o2c_08_advance_adjusted_against_final_invoice() {
    // Workaround for the bug below: the caller fixes the discount of the advance at 0 %.
    // 11,80,000 - 5,00,000 = 6,80,000 paid; nothing else.
    let (mut k, adv, inv) = advance_then_invoice();
    let items = vec![it(&inv, 1), it(&adv, 2)];
    let r = with(pay(d(2026, 9, 20), "INR", "C-1", items.clone(), bank("680000"), ClearingMode::Full), |c| c.discount_override = no_discount(&items));
    let p = ok(&mut k, &r);
    assert_eq!(rows(&p), vec![row(Pay, "111400", "680000", "680000"), row(Clr, "180300", "-680000", "-680000")]);
    assert!(k.state.open.is_empty());
    assert_eq!(bal(&k, "564900"), Decimal::ZERO);
}

#[test]
fn o2c_08_advance_adjusted_after_discount_period_bug() {
    // Expected: as above without any override (no discount is due on 20 Sep).
    // Actual: the advance item carries C-1's terms 2-10N30 and always gets tier 1, so the
    // engine takes a discount of 2 % x -5,00,000 = -10,000, the difference becomes 10,000 and
    // the clearing is refused with OutsideTolerance { difference: 10000, limit: 1000 }.
    let (mut k, adv, inv) = advance_then_invoice();
    let p = ok(&mut k, &pay(d(2026, 9, 20), "INR", "C-1", vec![it(&inv, 1), it(&adv, 2)], bank("680000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "680000", "680000"), row(Clr, "180300", "-680000", "-680000")]);
}

#[test]
fn o2c_10_advance_transferred_from_liability_account_to_receivable() {
    let mut k = kernel();
    // 1 Jun: 5,00,000 advance to 184500 (due at once).
    let adv =
        ok(&mut k, &jr("PY", d(2026, 6, 1), "INR", vec![jl("111400", None, "500000"), with_terms(jl("184500", Some("C-1"), "-500000"), "IMM")]));
    // 1 Sep: invoice 11,80,000; the advance moves to the receivable, linked to the invoice.
    let inv = intra(&mut k, d(2026, 9, 1), "C-1", "1000000");
    let tr = ok(
        &mut k,
        &jr(
            "JE",
            d(2026, 9, 1),
            "INR",
            vec![with_terms(jl("184500", Some("C-1"), "500000"), "IMM"), with_ref(jl("180300", Some("C-1"), "-500000"), &it(&inv, 1))],
        ),
    );
    // Advance account: advance and transfer net to zero -> a clearing without lines.
    let c = ok(&mut k, &with(pay(d(2026, 9, 1), "INR", "C-1", vec![it(&adv, 2), it(&tr, 1)], None, ClearingMode::Full), |c| c.account = s("184500")));
    assert_eq!((c.lines.len(), c.clears.len(), c.clearing_date), (0, 2, Some(d(2026, 9, 1))));
    // Receivable: 11,80,000 - 5,00,000 = 6,80,000 paid on 20 Sep (no discount after 11 Sep;
    // the transfer follows the invoice's terms).
    assert_eq!(due(&k, &it(&tr, 2)), d(2026, 10, 1));
    let p = ok(&mut k, &pay(d(2026, 9, 20), "INR", "C-1", vec![it(&inv, 1), it(&tr, 2)], bank("680000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "680000", "680000"), row(Clr, "180300", "-680000", "-680000")]);
    assert!(k.state.open.is_empty());
    assert_eq!((bal(&k, "184500"), bal(&k, "180300")), (Decimal::ZERO, Decimal::ZERO));
}

#[test]
fn o2c_11_gst_on_advance_for_services() {
    let mut k = kernel();
    // Erection advance 1,18,000 incl. IGST 18,000 (services: tax due on receipt).
    let a = ok(
        &mut k,
        &jr(
            "PY",
            d(2026, 7, 1),
            "INR",
            vec![
                jl("111400", None, "118000"),
                with_terms(jl("184500", Some("C-4"), "-118000"), "IMM"),
                jl("234000", None, "18000"),
                jl("233500", None, "-18000"),
            ],
        ),
    );
    assert_eq!(a.lines.iter().filter(|l| l.open_item).count(), 1);
    assert_eq!((bal(&k, "184500"), bal(&k, "233500"), bal(&k, "234000")), (dec("-118000"), dec("-18000"), dec("18000")));
}

#[test]
fn o2c_12_refund_of_unused_advance() {
    let mut k = kernel();
    let adv = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-1", vec![], bank("50000"), ClearingMode::OnAccount));
    // The refund clears the advance: the item is a customer credit, so the money goes out
    // (bank Cr 50,000, customer Dr 50,000), and a refund takes no cash discount.
    let p = ok(&mut k, &pay(d(2026, 7, 10), "INR", "C-1", vec![it(&adv, 2)], bank("50000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "-50000", "-50000"), row(Clr, "180300", "50000", "50000")]);
    assert!(k.state.open.is_empty());
    assert_eq!(bal(&k, "111400"), Decimal::ZERO);
}

// ================================================================ C. billing

#[test]
fn o2c_13_domestic_intra_state_invoice() {
    let mut k = kernel();
    // A refused invoice uses no number of the gapless GST series.
    let bad = jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-1"), "100"), jl("860500", None, "-90")]);
    assert_eq!(refused(&mut k, &bad), Rejection::Unbalanced { currency: s("INR"), difference: dec("10") });
    // 10,00,000 + CGST 9 % 90,000 + SGST 9 % 90,000 = 11,80,000. Group at 83:
    // 11,80,000 -> 14,216.87; 10,00,000 -> 12,048.19; 90,000 -> 1,084.34 (sum 0, no rounding).
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    assert_eq!((inv.number.as_str(), inv.doc_type.as_str(), inv.legal_numbering), ("INV260000001", "SI", true));
    assert_eq!(
        rows(&inv),
        vec![
            row(Ent, "180300", "1180000", "1180000"),
            row(Ent, "860500", "-1000000", "-1000000"),
            row(Ent, "232500", "-90000", "-90000"),
            row(Ent, "233010", "-90000", "-90000"),
        ]
    );
    assert_eq!(group(&inv), decs(&["14216.87", "-12048.19", "-1084.34", "-1084.34"]));
    // C-1 terms 2-10N30: 2 % until 11 Jun, net 1 Jul.
    let dd = terms::item_due(&k.config, &k.state, &it(&inv, 1)).expect("due");
    assert_eq!((dd.discount1, dd.net), (Some((d(2026, 6, 11), dec("2"))), d(2026, 7, 1)));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![it(&inv, 1)]);
}

#[test]
fn o2c_14_inter_state_invoice_with_igst() {
    let mut k = kernel();
    // 5,00,000 + IGST 18 % 90,000 = 5,90,000. Group: 7,108.43 / -6,024.10 / -1,084.34 = -0.01
    // -> a rounding line of +0.01 USD on 337200 (company currency balances exactly).
    let inv = inter(&mut k, d(2026, 6, 10), "C-4", "500000");
    assert_eq!(
        rows(&inv),
        vec![
            row(Ent, "180300", "590000", "590000"),
            row(Ent, "860500", "-500000", "-500000"),
            row(Ent, "233500", "-90000", "-90000"),
            row(LineRole::Rounding, "337200", "0", "0"),
        ]
    );
    assert_eq!(group(&inv), decs(&["7108.43", "-6024.10", "-1084.34", "0.01"]));
    assert_eq!(due(&k, &it(&inv, 1)), d(2026, 7, 10));
}

#[test]
fn o2c_15_export_under_lut_in_usd() {
    let mut k = kernel();
    // USD 1,00,000 on 15 Nov at 83 = 83,00,000; zero-rated, no IGST. Net 60: 14 Jan 2027.
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "100000");
    assert_eq!(rows(&inv), vec![row(Ent, "180300", "100000", "8300000"), row(Ent, "864000", "-100000", "-8300000")]);
    assert_eq!(group(&inv), decs(&["100000", "-100000"]));
    assert_eq!(due(&k, &it(&inv, 1)), d(2027, 1, 14));
}

#[test]
fn o2c_16_export_with_igst_paid_for_refund() {
    let mut k = kernel();
    // USD 1,00,000 export; IGST 18 % = USD 18,000 = 14,94,000 paid by us and claimed back:
    // refund receivable Dr / output IGST Cr; the customer owes only USD 1,00,000.
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 11, 15),
            "USD",
            vec![jl("180300", Some("C-2"), "100000"), jl("864000", None, "-100000"), jl("128100", None, "18000"), jl("233500", None, "-18000")],
        ),
    );
    assert_eq!(rows(&inv)[2..], [row(Ent, "128100", "18000", "1494000"), row(Ent, "233500", "-18000", "-1494000")]);
    assert_eq!(inv.lines.iter().filter(|l| l.open_item).count(), 1);
    assert_eq!((bal(&k, "180300"), bal(&k, "128100")), (dec("8300000"), dec("1494000")));
}

#[test]
fn o2c_17_sale_in_euro() {
    let mut k = kernel();
    // EUR 50,000 on 20 Nov: x 90.1234 = 45,06,170.00 INR; x 1.085 = 54,250.00 USD.
    let inv = export(&mut k, d(2026, 11, 20), "C-2", "EUR", "50000");
    assert_eq!(rows(&inv), vec![row(Ent, "180300", "50000", "4506170"), row(Ent, "864000", "-50000", "-4506170")]);
    assert_eq!(group(&inv), decs(&["54250", "-54250"]));
}

#[test]
fn o2c_18_machinery_contract_in_installments() {
    let mut k = kernel();
    // Contract 1,00,00,000 + IGST 18,00,000 = 1,18,00,000 (C-4, net 30, no discount):
    // 10 % advance, 60 % on dispatch, 20 % 30 days after commissioning, 10 % retention.
    // 1 Jul: advance 11,80,000 on account.
    let adv = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![], bank("1180000"), ClearingMode::OnAccount));
    // 1 Aug: one tax invoice on dispatch, the customer side split by installment.
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 8, 1),
            "INR",
            vec![
                with_terms(jl("180300", Some("C-4"), "1180000"), "IMM"),
                jl("180300", Some("C-4"), "7080000"),
                with_baseline(jl("180300", Some("C-4"), "2360000"), d(2027, 3, 31)),
                with_terms(jl("180300", Some("C-4"), "1180000"), "N365"),
                jl("860500", None, "-10000000"),
                jl("233500", None, "-1800000"),
            ],
        ),
    );
    // Due: at once 1 Aug; 1 Aug + 30 = 31 Aug; placeholder 31 Mar 2027 + 30 = 30 Apr 2027;
    // 1 Aug 2026 + 365 = 1 Aug 2027.
    let dues: Vec<Date> = (1..=4).map(|l| due(&k, &it(&inv, l))).collect();
    assert_eq!(dues, [d(2026, 8, 1), d(2026, 8, 31), d(2027, 4, 30), d(2027, 8, 1)]);
    // The advance settles the first installment: nets to zero, no lines.
    let c = ok(&mut k, &pay(d(2026, 8, 1), "INR", "C-4", vec![it(&inv, 1), it(&adv, 2)], None, ClearingMode::Full));
    assert_eq!((c.lines.len(), c.clears.len()), (0, 2));
    // Commissioned 15 Oct: the third installment's baseline moves -> due 14 Nov.
    let ch = ok(
        &mut k,
        &Request::ChangeItem(ChangeItem {
            date: d(2026, 10, 15),
            item: it(&inv, 3),
            release: vec![],
            block: vec![],
            baseline: Some(d(2026, 10, 15)),
            user: s("anita"),
        }),
    );
    assert!(ch.lines.is_empty());
    assert_eq!(due(&k, &it(&inv, 3)), d(2026, 11, 14));
    // Dispatch installment paid 31 Aug.
    let p = ok(&mut k, &pay(d(2026, 8, 31), "INR", "C-4", vec![it(&inv, 2)], bank("7080000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "7080000", "7080000"), row(Clr, "180300", "-7080000", "-7080000")]);
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![it(&inv, 3), it(&inv, 4)]);
    assert_eq!(bal(&k, "180300"), dec("3540000"));
}

#[test]
fn o2c_19_retention_money() {
    let mut k = kernel();
    // 10,00,000 + IGST 1,80,000 = 11,80,000: 90 % = 10,62,000 net 30, 10 % = 1,18,000
    // retained for 12 months (due 1 Aug 2027).
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 8, 1),
            "INR",
            vec![
                jl("180300", Some("C-4"), "1062000"),
                with_terms(jl("180300", Some("C-4"), "118000"), "N365"),
                jl("860500", None, "-1000000"),
                jl("233500", None, "-180000"),
            ],
        ),
    );
    ok(&mut k, &pay(d(2026, 8, 31), "INR", "C-4", vec![it(&inv, 1)], bank("1062000"), ClearingMode::Full));
    // At the year end the retention is open and not yet due: 1 Aug 2027 - 31 Mar 2027 = 123 days.
    let sel = Selection {
        account: Some(s("180300")),
        partner: Some(s("C-4")),
        kind: None,
        status: ItemStatus::Open { key_date: Some(d(2027, 3, 31)) },
        due_from: None,
        due_to: None,
        today: d(2027, 3, 31),
        offset: 0,
        limit: None,
    };
    let r = reports::line_items(&k.config, &k.state, &sel).expect("report");
    assert_eq!(r.iter().map(|x| (x.item.clone(), x.local, x.days_overdue)).collect::<Vec<_>>(), vec![(it(&inv, 2), dec("118000"), Some(-123))]);
    // No interest on it: not due. (The 90 % was paid on its due date: 0 days late.)
    let i = interest::run(&k.config, &k.state, "C-4", d(2027, 3, 31), &BTreeMap::new()).expect("interest");
    assert_eq!((i.items.len(), i.total), (0, Decimal::ZERO));
}

#[test]
fn o2c_20_tcs_on_scrap_sale() {
    let mut k = kernel();
    // Scrap 1,00,000 + CGST 9,000 + SGST 9,000 = 1,18,000; TCS 1 % x 1,18,000 = 1,180.
    // Customer owes 1,19,180.
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 9, 1),
            "INR",
            vec![
                jl("180300", Some("C-1"), "119180"),
                jl("806200", None, "-100000"),
                jl("232500", None, "-9000"),
                jl("233010", None, "-9000"),
                jl("235500", None, "-1180"),
            ],
        ),
    );
    assert_eq!(inv.lines.len(), 5);
    assert_eq!((bal(&k, "180300"), bal(&k, "235500"), bal(&k, "806200")), (dec("119180"), dec("-1180"), dec("-100000")));
}

#[test]
fn o2c_21_cash_sale_of_spares() {
    let mut k = kernel();
    // Counter sale 10,000 + CGST 900 + SGST 900, paid at once: no customer item.
    ok(
        &mut k,
        &jr(
            "JE",
            d(2026, 9, 1),
            "INR",
            vec![jl("111400", None, "11800"), jl("806300", None, "-10000"), jl("232500", None, "-900"), jl("233010", None, "-900")],
        ),
    );
    assert!(k.state.open.is_empty());
    assert_eq!(bal(&k, "111400"), dec("11800"));
}

#[test]
fn o2c_22_invoice_rounded_to_the_rupee() {
    let mut k = kernel();
    // 10,001.25 + 9 % 900.1125 -> 900.11 twice = 11,801.47, billed 11,801.00: round off Dr 0.47.
    // Group at 83: 142.18 - 120.50 - 10.84 - 10.84 + 0.01 = 0.01 -> rounding line -0.01.
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 6, 1),
            "INR",
            vec![
                jl("180300", Some("C-4"), "11801"),
                jl("860500", None, "-10001.25"),
                jl("232500", None, "-900.11"),
                jl("233010", None, "-900.11"),
                jl("584900", None, "0.47"),
            ],
        ),
    );
    assert_eq!(group(&inv), decs(&["142.18", "-120.50", "-10.84", "-10.84", "0.01", "-0.01"]));
    assert_eq!(inv.lines.last().map(|l| (l.role, l.account.as_str(), l.local)), Some((LineRole::Rounding, "337200", Decimal::ZERO)));
}

#[test]
fn o2c_23_delivery_posts_cost_of_goods_sold() {
    let mut k = kernel();
    // Two headboxes in stock at 20,00,000 (initial entry); one delivered on 1 Aug at the
    // moving average 10,00,000: COGS Dr / finished goods Cr.
    ok(&mut k, &movement("GR_INITIAL", d(2026, 7, 1), "2", Some("2000000")));
    let gi = ok(&mut k, &movement("GI_DELIVERY", d(2026, 8, 1), "1", None));
    assert_eq!(gi.doc_type, "GIN");
    assert_eq!(rows(&gi), vec![row(LineRole::Offsetting, "664900", "1000000", "1000000"), row(LineRole::Stock, "840900", "-1000000", "-1000000")]);
    assert_eq!(k.state.stock_of("FG-1", "P1").local, dec("1000000"));
    assert_eq!(
        refused(&mut k, &movement("GI_DELIVERY", d(2026, 8, 2), "2", None)),
        Rejection::InsufficientStock { material: s("FG-1"), plant: s("P1"), available: dec("1"), requested: dec("2") }
    );
}

#[test]
fn o2c_24_contract_asset_for_work_not_yet_billed() {
    let mut k = kernel();
    // Over-time revenue on a machinery project at 31 Dec: 20,00,000 earned, not billed;
    // reversed on 1 Jan when the milestone invoice follows.
    let acc = ok(&mut k, &jr("JE", d(2026, 12, 31), "INR", vec![jl("200410", None, "2000000"), jl("860500", None, "-2000000")]));
    assert_eq!(bal(&k, "200410"), dec("2000000"));
    let r = ok(&mut k, &rev(d(2027, 1, 1), &acc, "02"));
    assert_eq!((r.doc_type.as_str(), r.reverses.as_deref()), ("JE", Some(acc.number.as_str())));
    assert_eq!((bal(&k, "200410"), bal(&k, "860500")), (Decimal::ZERO, Decimal::ZERO));
}

#[test]
fn o2c_25_export_incentive_receivable() {
    let mut k = kernel();
    // Duty remission (RoDTEP) of 30,000 earned on an export shipment.
    ok(&mut k, &jr("JE", d(2026, 12, 15), "INR", vec![jl("128200", None, "30000"), jl("867000", None, "-30000")]));
    assert_eq!((bal(&k, "128200"), bal(&k, "867000")), (dec("30000"), dec("-30000")));
}

// ================================================================ D. receipts

#[test]
fn o2c_26_payment_with_cash_discount() {
    let mut k = kernel();
    // Invoice 11,80,000 on 1 Jun; paid 5 Jun with 2 % = 23,600 (on the gross, no GST change):
    // bank 11,56,400. Group: 13,932.53 - 14,216.87 + 284.34 = 0.
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    let p = ok(&mut k, &pay(d(2026, 6, 5), "INR", "C-1", vec![it(&inv, 1)], bank("1156400"), ClearingMode::Full));
    assert_eq!(
        rows(&p),
        vec![row(Pay, "111400", "1156400", "1156400"), row(Clr, "180300", "-1180000", "-1180000"), row(Disc, "564900", "23600", "23600")]
    );
    assert_eq!(group(&p), decs(&["13932.53", "-14216.87", "284.34"]));
    assert_eq!((p.clearing_date, k.state.open.len()), (Some(d(2026, 6, 5)), 0));
}

#[test]
fn o2c_27_payment_without_discount() {
    // After the discount period (1 Jul): full amount, nothing else.
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("1180000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "1180000", "1180000"), row(Clr, "180300", "-1180000", "-1180000")]);
    // Within the discount period but the customer pays the gross: the engine would take
    // 23,600 discount and leave a gain of 23,600, outside tolerance; the clerk says 0 %.
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    let r = pay(d(2026, 6, 5), "INR", "C-1", vec![it(&inv, 1)], bank("1180000"), ClearingMode::Full);
    assert_eq!(refused(&mut k, &r), Rejection::OutsideTolerance { difference: dec("-23600"), limit: dec("1000") });
    let p = ok(&mut k, &with(r, |c| c.discount_override = no_discount(&[it(&inv, 1)])));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "1180000", "1180000"), row(Clr, "180300", "-1180000", "-1180000")]);
}

#[test]
fn o2c_28_partial_payment() {
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    // 20 Jun: 5,00,000 on account of the invoice; the invoice stays open at 11,80,000.
    let part = ok(&mut k, &pay(d(2026, 6, 20), "INR", "C-1", vec![it(&inv, 1)], bank("500000"), ClearingMode::Partial));
    assert_eq!(rows(&part), vec![row(Pay, "111400", "500000", "500000"), row(Cust, "180300", "-500000", "-500000")]);
    assert_eq!(part.lines[1].invoice_ref, Some(it(&inv, 1)));
    assert_eq!(due(&k, &it(&part, 2)), d(2026, 7, 1), "follows the invoice");
    assert_eq!((k.state.open.len(), bal(&k, "180300")), (2, dec("680000")));
    // A partial payment must name the invoice.
    assert_eq!(refused(&mut k, &pay(d(2026, 6, 20), "INR", "C-1", vec![], bank("1"), ClearingMode::Partial)), Rejection::NothingToClear);
    // 1 Jul: the rest 6,80,000 clears both.
    let fin = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1), it(&part, 2)], bank("680000"), ClearingMode::Full));
    assert_eq!(rows(&fin), vec![row(Pay, "111400", "680000", "680000"), row(Clr, "180300", "-680000", "-680000")]);
    assert!(k.state.open.is_empty());
}

/// Invoice 1,18,000 to C-1 on 1 Jun (1,00,000 + 18 % GST); payments from 1 Jul (no discount).
fn small_invoice() -> (Kernel, Document) {
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "100000");
    (k, inv)
}

#[test]
fn o2c_29_short_payment_within_tolerance() {
    let (mut k, inv) = small_invoice();
    // 1,17,500 paid: loss 500 <= 1,000 and 500 / 1,18,000 = 0.42 % <= 0.5 % -> written off.
    let r = pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("117500"), ClearingMode::Full);
    // A junior clerk may write off only 100.
    let junior = with(r.clone(), |c| c.user_group = Some(s("JUNIOR")));
    assert_eq!(refused(&mut k, &junior), Rejection::OutsideTolerance { difference: dec("500"), limit: dec("100") });
    let p = ok(&mut k, &r);
    assert_eq!(rows(&p), vec![row(Pay, "111400", "117500", "117500"), row(Clr, "180300", "-118000", "-118000"), row(Diff, "406400", "500", "500")]);
}

#[test]
fn o2c_30_short_payment_outside_tolerance_leaves_residual() {
    let (mut k, inv) = small_invoice();
    // 1,00,000 paid: 18,000 short > 1,000 -> refused as a full clearing.
    let r = pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("100000"), ClearingMode::Full);
    assert_eq!(refused(&mut k, &r), Rejection::OutsideTolerance { difference: dec("18000"), limit: dec("1000") });
    // Residual: the invoice clears, a new item of 18,000 keeps the invoice's terms and baseline.
    let p = ok(&mut k, &with(r, |c| c.mode = ClearingMode::Residual));
    assert_eq!(
        rows(&p),
        vec![row(Pay, "111400", "100000", "100000"), row(Clr, "180300", "-118000", "-118000"), row(Cust, "180300", "18000", "18000")]
    );
    let res = &p.lines[2];
    assert_eq!((res.invoice_ref.clone(), res.terms.as_deref(), res.baseline), (Some(it(&inv, 1)), Some("2-10N30"), Some(d(2026, 6, 1))));
    assert_eq!(due(&k, &it(&p, 3)), d(2026, 7, 1));
    let fin = ok(&mut k, &pay(d(2026, 7, 15), "INR", "C-1", vec![it(&p, 3)], bank("18000"), ClearingMode::Full));
    assert_eq!(rows(&fin), vec![row(Pay, "111400", "18000", "18000"), row(Clr, "180300", "-18000", "-18000")]);
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_31_short_payment_disputed() {
    let (mut k, inv) = small_invoice();
    // 1,10,000 paid; 8,000 withheld for a quality complaint: residual item marked disputed.
    let r = with(pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("110000"), ClearingMode::Residual), |c| c.reason = Some(s("QD")));
    let p = ok(&mut k, &r);
    let res = &p.lines[2];
    assert_eq!((res.role, res.local, res.reason.as_deref(), res.text.as_deref()), (Cust, dec("8000"), Some("QD"), Some("Quality deduction")));
    // Complaint accepted: credit note 8,000 incl. GST = 6,779.66 + 610.17 + 610.17, linked to
    // the residual item; both clear without money.
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 7, 15),
            "INR",
            vec![
                jl("860500", None, "6779.66"),
                jl("232500", None, "610.17"),
                jl("233010", None, "610.17"),
                with_ref(jl("180300", Some("C-1"), "-8000"), &it(&p, 3)),
            ],
        ),
    );
    let c = ok(&mut k, &pay(d(2026, 7, 15), "INR", "C-1", vec![it(&p, 3), it(&cn, 4)], None, ClearingMode::Full));
    assert_eq!((c.lines.len(), c.clears.len()), (0, 2));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_32_bank_charges_deducted() {
    let (mut k, inv) = small_invoice();
    // 1,17,950 received; 50 bank charges (reason BC) go to the bank charges account.
    let p = ok(&mut k, &with(pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("117950"), ClearingMode::Full), |c| c.reason = Some(s("BC"))));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "117950", "117950"), row(Clr, "180300", "-118000", "-118000"), row(Diff, "621100", "50", "50")]);
    assert_eq!(p.lines[2].text.as_deref(), Some("Bank charges"));
    let bad = with(pay(d(2026, 7, 1), "INR", "C-1", vec![], bank("1"), ClearingMode::OnAccount), |c| c.reason = Some(s("XX")));
    assert_eq!(refused(&mut k, &bad), Rejection::UnknownReason(s("XX")));
}

#[test]
fn o2c_33_overpayment_within_tolerance() {
    let (mut k, inv) = small_invoice();
    // 1,18,300 received: gain 300 (0.25 %) -> payment difference gain account.
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("118300"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "118300", "118300"), row(Clr, "180300", "-118000", "-118000"), row(Diff, "408010", "-300", "-300")]);
}

#[test]
fn o2c_34_overpayment_kept_as_credit_and_used_later() {
    let (mut k, inv) = small_invoice();
    // 1,28,000 received: 10,000 too much, outside tolerance.
    let r = pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("128000"), ClearingMode::Full);
    assert_eq!(refused(&mut k, &r), Rejection::OutsideTolerance { difference: dec("-10000"), limit: dec("1000") });
    let p = ok(&mut k, &with(r, |c| c.mode = ClearingMode::Residual));
    assert_eq!(p.lines[2].local, dec("-10000"));
    // Next invoice 50,000 on 1 Aug; on 1 Sep the customer pays 40,000 and the credit covers the rest.
    let inv2 = plain(&mut k, d(2026, 8, 1), "C-1", "50000");
    let q = ok(&mut k, &pay(d(2026, 9, 1), "INR", "C-1", vec![it(&inv2, 1), it(&p, 3)], bank("40000"), ClearingMode::Full));
    assert_eq!(rows(&q), vec![row(Pay, "111400", "40000", "40000"), row(Clr, "180300", "-40000", "-40000")]);
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_35_payment_on_account_cleared_automatically() {
    let mut k = kernel();
    // 59,000 received 1 Jun before the invoice; invoice 50,000 + IGST 9,000 on 5 Jun.
    let oa = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-4", vec![], bank("59000"), ClearingMode::OnAccount));
    let inv = inter(&mut k, d(2026, 6, 5), "C-4", "50000");
    // Automatic clearing: same account, partner and currency, nets to zero.
    let rule = AutoClearRule { from_account: s("180300"), to_account: s("180300"), criteria: vec![] };
    let (reqs, skipped) =
        payments::auto_clear(&k.state, &AutoClear { doc_type: s("AJ"), date: None, with_tolerance: false, rules: vec![rule] }).expect("auto");
    assert_eq!((reqs.len(), skipped.len()), (1, 0));
    let c = ok(&mut k, &reqs[0]);
    assert_eq!((c.lines.len(), c.clears.clone(), c.clearing_date), (0, vec![it(&oa, 2), it(&inv, 1)], Some(d(2026, 6, 5))));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_36_one_receipt_for_several_invoices_and_a_credit_note() {
    let mut k = kernel();
    // 1,18,000 (1 Jun) + 59,000 (5 Jun) - credit note 11,800 (10 Jun, for the first) = 1,65,200.
    let a = intra(&mut k, d(2026, 6, 1), "C-4", "100000");
    let b = intra(&mut k, d(2026, 6, 5), "C-4", "50000");
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 10),
            "INR",
            vec![
                jl("860500", None, "10000"),
                jl("232500", None, "900"),
                jl("233010", None, "900"),
                with_ref(jl("180300", Some("C-4"), "-11800"), &it(&a, 1)),
            ],
        ),
    );
    assert_eq!(cn.number, "CN260000001");
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![it(&a, 1), it(&b, 1), it(&cn, 4)], bank("165200"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "165200", "165200"), row(Clr, "180300", "-165200", "-165200")]);
    assert_eq!(p.clears.len(), 4, "three items and the clearing line itself");
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_37_tds_deducted_by_customer_within_tolerance() {
    let mut k = kernel();
    // Goods 5,00,000 + IGST 90,000 = 5,90,000; buyer deducts TDS 0.1 % of 5,00,000 = 500 and
    // pays 5,89,500. Reason TD books the 500 to TDS receivable (0.08 %, within tolerance).
    let inv = inter(&mut k, d(2026, 10, 1), "C-4", "500000");
    let p =
        ok(&mut k, &with(pay(d(2026, 10, 31), "INR", "C-4", vec![it(&inv, 1)], bank("589500"), ClearingMode::Full), |c| c.reason = Some(s("TD"))));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "589500", "589500"), row(Clr, "180300", "-590000", "-590000"), row(Diff, "128000", "500", "500")]);
    assert_eq!((p.lines[2].reason.as_deref(), p.lines[2].text.as_deref()), (Some("TD"), Some("TDS deducted by customer")));
}

#[test]
fn o2c_38_tds_on_service_invoice_above_tolerance() {
    let mut k = kernel();
    // Erection service 2,00,000 + IGST 36,000 = 2,36,000; TDS 2 % x 2,00,000 = 4,000;
    // received 2,32,000. 4,000 > 1,000: the reason code cannot carry it.
    let inv = ok(
        &mut k,
        &jr("SI", d(2026, 10, 1), "INR", vec![jl("180300", Some("C-4"), "236000"), jl("865000", None, "-200000"), jl("233500", None, "-36000")]),
    );
    let r = with(pay(d(2026, 10, 31), "INR", "C-4", vec![it(&inv, 1)], bank("232000"), ClearingMode::Full), |c| c.reason = Some(s("TD")));
    assert_eq!(refused(&mut k, &r), Rejection::OutsideTolerance { difference: dec("4000"), limit: dec("1000") });
    // Journal: TDS receivable Dr 4,000 / customer Cr 4,000 (for the invoice), then clear.
    let tds =
        ok(&mut k, &jr("JE", d(2026, 10, 31), "INR", vec![jl("128000", None, "4000"), with_ref(jl("180300", Some("C-4"), "-4000"), &it(&inv, 1))]));
    let p = ok(&mut k, &pay(d(2026, 10, 31), "INR", "C-4", vec![it(&inv, 1), it(&tds, 2)], bank("232000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "232000", "232000"), row(Clr, "180300", "-232000", "-232000")]);
    assert_eq!(bal(&k, "128000"), dec("4000"));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_39_foreign_currency_receipts_realise_gains_and_losses() {
    let mut k = kernel();
    add_rate(&mut k, "USD", "INR", d(2027, 1, 1), "84.20");
    add_rate(&mut k, "EUR", "INR", d(2026, 12, 1), "92");
    add_rate(&mut k, "EUR", "USD", d(2026, 12, 1), "1.10");
    // Gain: USD 10,000 billed 15 Nov at 83 = 8,30,000, received 12 Dec at 85 = 8,50,000.
    let a = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let p = ok(&mut k, &pay(d(2026, 12, 12), "USD", "C-2", vec![it(&a, 1)], eefc("10000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "112800", "10000", "850000"), row(Clr, "180300", "-10000", "-830000"), row(Fx, "330900", "0", "-20000")]);
    // Loss: USD 10,000 billed 15 Dec at 85 = 8,50,000, received 10 Jan at 84.20 = 8,42,000.
    let b = export(&mut k, d(2026, 12, 15), "C-2", "USD", "10000");
    let q = ok(&mut k, &pay(d(2027, 1, 10), "USD", "C-2", vec![it(&b, 1)], eefc("10000"), ClearingMode::Full));
    assert_eq!(rows(&q), vec![row(Pay, "112800", "10000", "842000"), row(Clr, "180300", "-10000", "-850000"), row(Fx, "330600", "0", "8000")]);
    // Three currencies: EUR 50,000 billed 20 Nov = 45,06,170.00 INR / 54,250 USD, received
    // 15 Dec at 92 / 1.10 = 46,00,000 INR / 55,000 USD: gain 93,830 INR and 750 USD.
    let c = export(&mut k, d(2026, 11, 20), "C-2", "EUR", "50000");
    let r = ok(&mut k, &pay(d(2026, 12, 15), "EUR", "C-2", vec![it(&c, 1)], bank("50000"), ClearingMode::Full));
    assert_eq!(rows(&r), vec![row(Pay, "111400", "50000", "4600000"), row(Clr, "180300", "-50000", "-4506170"), row(Fx, "330900", "0", "-93830")]);
    assert_eq!(group(&r), decs(&["55000", "-54250", "-750"]));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
}

#[test]
fn o2c_40_export_proceeds_at_the_banks_rate() {
    let mut k = kernel();
    // USD 10,000 billed 15 Nov at 83 = 8,30,000. The bank converts on 12 Dec at 84.65 and
    // credits 8,46,500 INR. Receipt as a USD journal with the bank's rate, then cleared:
    // gain 8,46,500 - 8,30,000 = 16,500.
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let mut r = jr("PY", d(2026, 12, 12), "USD", vec![jl("111400", None, "10000"), with_ref(jl("180300", Some("C-2"), "-10000"), &it(&inv, 1))]);
    if let Request::Journal(j) = &mut r {
        j.rate = Some(dec("84.65"));
    }
    let rc = ok(&mut k, &r);
    assert_eq!(rows(&rc), vec![row(Ent, "111400", "10000", "846500"), row(Ent, "180300", "-10000", "-846500")]);
    assert_eq!(group(&rc), decs(&["10000", "-10000"]));
    let c = ok(&mut k, &pay(d(2026, 12, 12), "USD", "C-2", vec![it(&inv, 1), it(&rc, 2)], None, ClearingMode::Full));
    assert_eq!(rows(&c), vec![row(Clr, "180300", "0", "16500"), row(Fx, "330900", "0", "-16500")]);
    assert_eq!((bal(&k, "180300"), bal(&k, "111400")), (Decimal::ZERO, dec("846500")));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_41_payment_in_another_currency_is_refused() {
    let mut k = kernel();
    // USD invoice paid in INR, or in EUR: a clearing takes items of its own currency only.
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let inr = pay(d(2026, 12, 12), "INR", "C-2", vec![it(&inv, 1)], bank("846500"), ClearingMode::Full);
    assert_eq!(refused(&mut k, &inr), Rejection::ItemMismatch { item: it(&inv, 1), reason: "other currency" });
    let eur = pay(d(2026, 12, 12), "EUR", "C-2", vec![it(&inv, 1)], bank("9200"), ClearingMode::Full);
    assert_eq!(refused(&mut k, &eur), Rejection::ItemMismatch { item: it(&inv, 1), reason: "other currency" });
}

#[test]
fn o2c_42_foreign_bank_charges_on_export_receipt() {
    let mut k = kernel();
    // USD 10,000 billed 15 Nov at 83; USD 9,975 arrives 12 Dec at 85, USD 25 kept by the
    // foreign bank. C-2's tolerance profile EXPORT allows 5,000 INR = 58.82 USD and 1 %.
    // Bank 9,975 x 85 = 8,47,875; charges 25 x 85 = 2,125; item 8,30,000;
    // gain 8,47,875 + 2,125 - 8,30,000 = 20,000.
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let r = with(pay(d(2026, 12, 12), "USD", "C-2", vec![it(&inv, 1)], eefc("9975"), ClearingMode::Full), |c| c.reason = Some(s("BC")));
    let p = ok(&mut k, &r);
    assert_eq!(
        rows(&p),
        vec![
            row(Pay, "112800", "9975", "847875"),
            row(Clr, "180300", "-10000", "-830000"),
            row(Diff, "621100", "25", "2125"),
            row(Fx, "330900", "0", "-20000"),
        ]
    );
    assert_eq!(group(&p), decs(&["9975", "-10000", "25", "0"]));
    // With the default group (1,000 INR = 1,000 / 85 = 11.76 USD) the same receipt is refused.
    let inv2 = export(&mut k, d(2026, 11, 15), "C-1", "USD", "10000");
    let r2 = with(pay(d(2026, 12, 12), "USD", "C-1", vec![it(&inv2, 1)], eefc("9975"), ClearingMode::Full), |c| c.reason = Some(s("BC")));
    assert_eq!(refused(&mut k, &r2), Rejection::OutsideTolerance { difference: dec("25"), limit: dec("11.76") });
}

fn stl(amount: &str, note: &str, partner_bank: Option<&str>) -> StatementLine {
    StatementLine { code: s("NEFT"), amount: dec(amount), note: s(note), partner_bank: partner_bank.map(s), ..Default::default() }
}

fn statement(id: &str, date: Date, opening: &str, closing: &str, lines: Vec<StatementLine>) -> Statement {
    Statement {
        id: s(id),
        bank_account: s("111400"),
        currency: s("INR"),
        date,
        opening: dec(opening),
        closing: dec(closing),
        lines,
        user_group: None,
    }
}

/// Post what the statement interpretation returned, then pair the bank clearing lines.
fn post_statement(k: &mut Kernel, out: &[bank::Interpreted]) {
    for x in out {
        ok(k, &x.bank_posting);
        if let Some(c) = &x.clearing {
            ok(k, c);
        }
    }
    let rule = AutoClearRule { from_account: s("123600"), to_account: s("123600"), criteria: vec![Criterion::Assignment] };
    let (reqs, _) =
        payments::auto_clear(&k.state, &AutoClear { doc_type: s("AJ"), date: None, with_tolerance: false, rules: vec![rule] }).expect("auto");
    for r in &reqs {
        ok(k, r);
    }
}

#[test]
fn o2c_43_bank_statement_matching() {
    let mut k = kernel();
    let a = inter(&mut k, d(2026, 6, 1), "C-4", "100000"); // 1,18,000
    let b = inter(&mut k, d(2026, 6, 5), "C-4", "50000"); // 59,000
                                                          // Line 1 names our invoice number; line 2 has no usable note, but the payer's bank
                                                          // account is C-4's and exactly one item of C-4 is 59,000.
    let st = statement(
        "HDFC-7",
        d(2026, 6, 20),
        "0",
        "177000",
        vec![stl("118000", &format!("UTR 991 {}", a.number), None), stl("59000", "PAYMENT", Some(C4_BANK))],
    );
    let out = bank::interpret(&k.config, &k.state, &st, Some(dec("0"))).expect("interpreted");
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), [Match::Document, Match::PartnerAmount]);
    post_statement(&mut k, &out);
    assert!(k.state.open.is_empty(), "invoices and bank clearing lines all cleared");
    assert_eq!((bal(&k, "111400"), bal(&k, "123600"), bal(&k, "180300")), (dec("177000"), Decimal::ZERO, Decimal::ZERO));
    assert!(k.state.cleared.contains_key(&it(&a, 1)) && k.state.cleared.contains_key(&it(&b, 1)));
    // The next statement must start where this one ended.
    let next = statement("HDFC-8", d(2026, 6, 21), "0", "1", vec![stl("1", "X", None)]);
    assert_eq!(
        bank::interpret(&k.config, &k.state, &next, Some(dec("177000"))).err(),
        Some(Rejection::StatementMismatch { expected: dec("177000"), got: dec("0") })
    );
}

#[test]
fn o2c_44_unmatched_receipts() {
    let mut k = kernel();
    // Known payer, nothing of 7,000 open: on account. Unknown payer: only the bank side; the
    // amount waits on the bank clearing account for a person.
    let st = statement("HDFC-9", d(2026, 6, 20), "0", "12000", vec![stl("7000", "ADVANCE PO 4711", Some(C4_BANK)), stl("5000", "TRF", None)]);
    let out = bank::interpret(&k.config, &k.state, &st, None).expect("interpreted");
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), [Match::OnAccount, Match::None]);
    assert!(out[1].clearing.is_none());
    post_statement(&mut k, &out);
    assert_eq!((bal(&k, "180300"), bal(&k, "123600"), bal(&k, "111400")), (dec("-7000"), dec("-5000"), dec("12000")));
    assert_eq!(k.state.open.len(), 2);
    // Unknown transaction codes stop the whole statement.
    let rtgs = Statement {
        lines: vec![StatementLine { code: s("RTGS"), ..stl("12000", "", None) }],
        ..statement("HDFC-10", d(2026, 6, 21), "0", "12000", vec![])
    };
    assert_eq!(bank::interpret(&k.config, &k.state, &rtgs, None).err(), Some(Rejection::UnmappedBankCodes(vec![s("RTGS+")])));
}

#[test]
fn o2c_45_netting_customer_and_vendor() {
    let mut k = kernel();
    // Kraft Mills buys a machine part (1,18,000) and sold us pulp samples (50,000).
    let inv = inter(&mut k, d(2026, 6, 1), "C-3", "100000");
    let vinv = ok(&mut k, &jr("JE", d(2026, 6, 1), "INR", vec![jl("220900", Some("V-3"), "-50000"), jl("600500", None, "50000")]));
    // One clearing cannot take both accounts.
    let both = pay(d(2026, 6, 30), "INR", "C-3", vec![it(&inv, 1), it(&vinv, 1)], None, ClearingMode::Full);
    assert_eq!(refused(&mut k, &both), Rejection::ItemMismatch { item: it(&vinv, 1), reason: "other account" });
    // Netting journal: vendor Dr 50,000 / customer Cr 50,000 (for the invoice); then each side clears.
    let net = ok(
        &mut k,
        &jr("JE", d(2026, 6, 30), "INR", vec![jl("220900", Some("V-3"), "50000"), with_ref(jl("180300", Some("C-3"), "-50000"), &it(&inv, 1))]),
    );
    let v =
        ok(&mut k, &with(pay(d(2026, 6, 30), "INR", "V-3", vec![it(&vinv, 1), it(&net, 1)], None, ClearingMode::Full), |c| c.account = s("220900")));
    assert_eq!((v.lines.len(), v.clears.len()), (0, 2));
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-3", vec![it(&inv, 1), it(&net, 2)], bank("68000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "68000", "68000"), row(Clr, "180300", "-68000", "-68000")]);
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_46_cheque_bounce_reverses_the_receipt() {
    let mut k = kernel();
    let inv = inter(&mut k, d(2026, 6, 1), "C-4", "100000");
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![it(&inv, 1)], bank("118000"), ClearingMode::Full));
    // Returned unpaid on 5 Jul: the receipt is reversed (a later date needs reason 02).
    assert_eq!(refused(&mut k, &rev(d(2026, 7, 5), &p, "01")), Rejection::ReversalDateNotAllowed { original: d(2026, 7, 1) });
    let r = ok(&mut k, &rev(d(2026, 7, 5), &p, "02"));
    assert_eq!(rows(&r), vec![row(Pay, "111400", "-118000", "-118000"), row(Clr, "180300", "118000", "118000")]);
    assert_eq!(r.reverses.as_deref(), Some(p.number.as_str()));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![it(&inv, 1)], "the invoice is open again");
    // Bounce charges of 590 recovered from the customer.
    ok(&mut k, &jr("JE", d(2026, 7, 5), "INR", vec![jl("180300", Some("C-4"), "590"), jl("806100", None, "-590")]));
    assert_eq!((bal(&k, "180300"), bal(&k, "111400")), (dec("118590"), Decimal::ZERO));
}

// ================================================================ E. adjustments

#[test]
fn o2c_49_credit_note_with_invoice_reference() {
    let mut k = kernel();
    // 11,80,000 on 1 Jun; 5 % price reduction on 15 Jun: 50,000 + 4,500 + 4,500 = 59,000.
    let inv = intra(&mut k, d(2026, 6, 1), "C-4", "1000000");
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 15),
            "INR",
            vec![
                jl("860500", None, "50000"),
                jl("232500", None, "4500"),
                jl("233010", None, "4500"),
                with_ref(jl("180300", Some("C-4"), "-59000"), &it(&inv, 1)),
            ],
        ),
    );
    assert_eq!((cn.number.as_str(), cn.legal_numbering), ("CN260000001", true));
    assert_eq!(due(&k, &it(&cn, 4)), d(2026, 7, 1), "due with the invoice");
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![it(&inv, 1), it(&cn, 4)], bank("1121000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "1121000", "1121000"), row(Clr, "180300", "-1121000", "-1121000")]);
    assert_eq!((bal(&k, "232500"), bal(&k, "860500")), (dec("-85500"), dec("-950000")));
}

#[test]
fn o2c_50_credit_note_without_reference() {
    let mut k = kernel();
    // Goodwill credit 11,800 on 15 Jun, not tied to an invoice: due at once, no discount.
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 15),
            "INR",
            vec![jl("860500", None, "10000"), jl("232500", None, "900"), jl("233010", None, "900"), jl("180300", Some("C-4"), "-11800")],
        ),
    );
    let dd = terms::item_due(&k.config, &k.state, &it(&cn, 4)).expect("due");
    assert_eq!((dd.net, dd.discount1), (d(2026, 6, 15), None));
}

#[test]
fn o2c_51_debit_note() {
    let mut k = kernel();
    // Price escalation billed 20 Jun: 20,000 + CGST 1,800 + SGST 1,800 = 23,600, net 30.
    let dn = ok(
        &mut k,
        &jr(
            "DN",
            d(2026, 6, 20),
            "INR",
            vec![jl("180300", Some("C-4"), "23600"), jl("860500", None, "-20000"), jl("232500", None, "-1800"), jl("233010", None, "-1800")],
        ),
    );
    assert_eq!((dn.number.as_str(), dn.legal_numbering), ("DN260000001", true));
    assert_eq!(due(&k, &it(&dn, 1)), d(2026, 7, 20));
}

#[test]
fn o2c_52_sales_return() {
    let mut k = kernel();
    ok(&mut k, &movement("GR_INITIAL", d(2026, 7, 1), "2", Some("2000000")));
    ok(&mut k, &movement("GI_DELIVERY", d(2026, 8, 1), "1", None));
    // Sold for 15,00,000 + IGST 2,70,000 = 17,70,000; returned 20 Aug.
    let inv = inter(&mut k, d(2026, 8, 1), "C-4", "1500000");
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 8, 20),
            "INR",
            vec![jl("860500", None, "1500000"), jl("233500", None, "270000"), with_ref(jl("180300", Some("C-4"), "-1770000"), &it(&inv, 1))],
        ),
    );
    let c = ok(&mut k, &pay(d(2026, 8, 20), "INR", "C-4", vec![it(&inv, 1), it(&cn, 3)], None, ClearingMode::Full));
    assert_eq!(c.lines.len(), 0);
    // The headbox comes back into stock at its cost 10,00,000: stock Dr / COGS Cr.
    let gr = ok(&mut k, &movement("GR_CUST_RETURN", d(2026, 8, 20), "1", Some("1000000")));
    assert_eq!(rows(&gr), vec![row(LineRole::Stock, "840900", "1000000", "1000000"), row(LineRole::Offsetting, "664900", "-1000000", "-1000000")]);
    let st = k.state.stock_of("FG-1", "P1");
    assert_eq!((st.quantity, st.local), (dec("2"), dec("2000000")));
    assert_eq!((bal(&k, "664900"), bal(&k, "180300"), bal(&k, "860500")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
}

#[test]
fn o2c_53_bad_debt_written_off() {
    let mut k = kernel();
    let inv = inter(&mut k, d(2026, 6, 1), "C-4", "100000");
    // Customer insolvent: 1,18,000 written off on 31 Dec (no GST relief in India).
    let wo = ok(
        &mut k,
        &jr("JE", d(2026, 12, 31), "INR", vec![jl("782400", None, "118000"), with_ref(jl("180300", Some("C-4"), "-118000"), &it(&inv, 1))]),
    );
    // INR nets to zero, but in USD the invoice is 1,18,000 / 83 = 1,421.69 and the write-off
    // 1,18,000 / 85 = 1,388.24: the clearing realises a group-currency loss of 33.45.
    let c = ok(&mut k, &pay(d(2026, 12, 31), "INR", "C-4", vec![it(&inv, 1), it(&wo, 2)], None, ClearingMode::Full));
    assert_eq!(rows(&c), vec![row(Clr, "180300", "0", "0"), row(Fx, "330600", "0", "0")]);
    assert_eq!(group(&c), decs(&["-33.45", "33.45"]));
    assert!(k.state.open.is_empty());
    assert_eq!((bal(&k, "180300"), bal(&k, "782400"), bal(&k, "233500")), (Decimal::ZERO, dec("118000"), dec("-18000")));
}

#[test]
fn o2c_54_expected_credit_loss_in_special_period() {
    let mut k = kernel();
    // Year-end allowance 50,000 in special period 13 (dated 31 Mar 2027, period 12 date).
    let mut r = jr("JE", d(2027, 3, 31), "INR", vec![jl("784800", None, "50000"), jl("185100", None, "-50000")]);
    if let Request::Journal(j) = &mut r {
        j.special_period = Some(13);
    }
    let doc = ok(&mut k, &r);
    assert_eq!((doc.fiscal_year, doc.period), (2026, 13));
    // A special period needs a date in the last normal period.
    let mut early = jr("JE", d(2027, 2, 28), "INR", vec![jl("784800", None, "1"), jl("185100", None, "-1")]);
    if let Request::Journal(j) = &mut early {
        j.special_period = Some(13);
    }
    assert_eq!(refused(&mut k, &early), Rejection::SpecialPeriodNotAllowed { period: 13 });
}

#[test]
fn o2c_55_small_differences_cleared_automatically() {
    let mut k = kernel();
    // Invoice 1,000.50; customer paid 1,000 on account. Automatic clearing within
    // tolerance writes off 0.50 (0.05 %).
    let inv = plain(&mut k, d(2026, 6, 1), "C-4", "1000.50");
    let oa = ok(&mut k, &pay(d(2026, 6, 10), "INR", "C-4", vec![], bank("1000"), ClearingMode::OnAccount));
    let rule = AutoClearRule { from_account: s("180300"), to_account: s("180300"), criteria: vec![] };
    let ac = AutoClear { doc_type: s("AJ"), date: None, with_tolerance: true, rules: vec![rule] };
    let (reqs, _) = payments::auto_clear(&k.state, &ac).expect("auto");
    let c = ok(&mut k, &reqs[0]);
    assert_eq!(rows(&c), vec![row(Clr, "180300", "-0.50", "-0.50"), row(Diff, "406400", "0.50", "0.50")]);
    assert_eq!((c.clearing_date, c.clears.len()), (Some(d(2026, 6, 10)), 3));
    assert!(!k.state.open.contains(&it(&inv, 1)) && !k.state.open.contains(&it(&oa, 2)));
}

#[test]
fn o2c_56_old_credit_balance_written_back() {
    let mut k = kernel();
    // Unclaimed advance of 25,000 taken to income at the year end.
    let oa = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-4", vec![], bank("25000"), ClearingMode::OnAccount));
    let wb = ok(&mut k, &jr("JE", d(2027, 3, 31), "INR", vec![jl("180300", Some("C-4"), "25000"), jl("806100", None, "-25000")]));
    // Group currency: -25,000 / 83 = -301.20 against 25,000 / 85 = 294.12 -> gain 7.08 USD.
    let c = ok(&mut k, &pay(d(2027, 3, 31), "INR", "C-4", vec![it(&oa, 2), it(&wb, 1)], None, ClearingMode::Full));
    assert_eq!(rows(&c), vec![row(Clr, "180300", "0", "0"), row(Fx, "330900", "0", "0")]);
    assert_eq!(group(&c), decs(&["7.08", "-7.08"]));
    assert!(k.state.open.is_empty());
    assert_eq!((bal(&k, "180300"), bal(&k, "806100")), (Decimal::ZERO, dec("-25000")));
}

#[test]
fn o2c_57_interest_on_arrears() {
    let mut k = kernel();
    // 10,00,000 on 1 Jun, net due 1 Jul (2-10N30), unpaid on 31 Jul: 30 days at 18 %,
    // 2026 not a leap year: 10,00,000 x 30 x 18 / 36,500 = 14,794.52.
    plain(&mut k, d(2026, 6, 1), "C-1", "1000000");
    let r = interest::run(&k.config, &k.state, "C-1", d(2026, 7, 31), &BTreeMap::new()).expect("interest");
    assert_eq!(r.items.len(), 1);
    assert_eq!((r.items[0].from, r.items[0].days, r.total), (d(2026, 7, 1), 30, dec("14794.52")));
    // Debit note with GST on the interest (part of the value of supply):
    // 9 % x 14,794.52 = 1,331.5068 -> 1,331.51 each; total 17,457.54.
    let dn = ok(
        &mut k,
        &jr(
            "DN",
            d(2026, 7, 31),
            "INR",
            vec![
                jl("180300", Some("C-1"), "17457.54"),
                jl("820800", None, "-14794.52"),
                jl("232500", None, "-1331.51"),
                jl("233010", None, "-1331.51"),
            ],
        ),
    );
    assert_eq!(dn.number, "DN260000001");
    // Paid before its due date: no interest (C-4 has the same interest terms).
    let mut k = kernel();
    let inv = plain(&mut k, d(2026, 6, 1), "C-4", "1000000");
    ok(&mut k, &pay(d(2026, 6, 25), "INR", "C-4", vec![it(&inv, 1)], bank("1000000"), ClearingMode::Full));
    let r = interest::run(&k.config, &k.state, "C-4", d(2026, 7, 31), &BTreeMap::new()).expect("interest");
    assert_eq!(r.total, Decimal::ZERO);
}

#[test]
fn o2c_57_interest_ignores_partial_payment_bug() {
    // 10,00,000 on 1 Jun, due 1 Jul; 6,00,000 paid on the due date (partial payment linked to
    // the invoice). Expected on 31 Jul: 4,00,000 x 30 x 18 / 36,500 = 5,917.81.
    // Actual: 14,794.52 - the partial payment is a credit item, skipped ("only debit items"),
    // and the invoice is charged on its full amount.
    let mut k = kernel();
    let inv = plain(&mut k, d(2026, 6, 1), "C-1", "1000000");
    ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-1", vec![it(&inv, 1)], bank("600000"), ClearingMode::Partial));
    let r = interest::run(&k.config, &k.state, "C-1", d(2026, 7, 31), &BTreeMap::new()).expect("interest");
    assert_eq!(r.total, dec("5917.81"));
}

#[test]
fn o2c_58_overdue_items_for_dunning() {
    let mut k = kernel();
    // C-4 (net 30): invoice 1 Jun (due 1 Jul), credit note without reference 15 Jun (due at
    // once), invoice 1 Aug (due 31 Aug). On 15 Aug: 45 and 61 days overdue, -16 not yet due.
    let a = plain(&mut k, d(2026, 6, 1), "C-4", "118000");
    let cn = ok(&mut k, &jr("CN", d(2026, 6, 15), "INR", vec![jl("860500", None, "11800"), jl("180300", Some("C-4"), "-11800")]));
    let b = plain(&mut k, d(2026, 8, 1), "C-4", "59000");
    let sel = Selection {
        account: Some(s("180300")),
        partner: Some(s("C-4")),
        kind: None,
        status: ItemStatus::Open { key_date: Some(d(2026, 8, 15)) },
        due_from: None,
        due_to: None,
        today: d(2026, 8, 15),
        offset: 0,
        limit: None,
    };
    let r = reports::line_items(&k.config, &k.state, &sel).expect("report");
    let got: Vec<(ItemRef, Option<i64>)> = r.iter().map(|x| (x.item.clone(), x.days_overdue)).collect();
    assert_eq!(got, vec![(it(&a, 1), Some(45)), (it(&cn, 2), Some(61)), (it(&b, 1), Some(-16))]);
    // Due on or before 14 Aug: what a dunning run would pick.
    let r = reports::line_items(&k.config, &k.state, &Selection { due_to: Some(d(2026, 8, 14)), ..sel }).expect("report");
    assert_eq!(r.iter().map(|x| x.local).sum::<Decimal>(), dec("106200"));
}

#[test]
fn o2c_59_blocked_item_set_and_released() {
    let mut k = kernel();
    let inv = inter(&mut k, d(2026, 6, 1), "C-4", "100000");
    let block = |date, release: Vec<BlockReason>, block: Vec<BlockReason>| {
        Request::ChangeItem(ChangeItem { date, item: it(&inv, 1), release, block, baseline: None, user: s("anita") })
    };
    // Disputed: a manual block, recorded in a change document (no lines, own number).
    let ch = ok(&mut k, &block(d(2026, 6, 10), vec![], vec![BlockReason::Manual]));
    assert!(ch.lines.is_empty() && ch.number.starts_with("CH"));
    assert_eq!(k.state.blocks_of(&it(&inv, 1)), &[BlockReason::Manual]);
    assert_eq!(
        refused(&mut k, &rev(d(2026, 6, 11), &ch, "02")),
        Rejection::ReversalBlocked { document: ch.number.clone(), reason: "a change document is not reversed; post a new change" }
    );
    ok(&mut k, &block(d(2026, 6, 20), vec![BlockReason::Manual], vec![]));
    assert!(k.state.blocks_of(&it(&inv, 1)).is_empty());
    ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![it(&inv, 1)], bank("118000"), ClearingMode::Full));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_59_blocked_item_refuses_incoming_payment_bug() {
    // Expected: money received from the customer clears the blocked (disputed) invoice; a
    // block on a receivable should stop dunning and automatic debits, not incoming money.
    // Actual: Rejection::PaymentBlocked(item) - the vendor rule "a blocked item cannot be paid
    // by hand" (PY9) is applied to customers too.
    let mut k = kernel();
    let inv = inter(&mut k, d(2026, 6, 1), "C-4", "100000");
    ok(
        &mut k,
        &Request::ChangeItem(ChangeItem {
            date: d(2026, 6, 10),
            item: it(&inv, 1),
            release: vec![],
            block: vec![BlockReason::Manual],
            baseline: None,
            user: s("anita"),
        }),
    );
    let p = ok(&mut k, &pay(d(2026, 7, 1), "INR", "C-4", vec![it(&inv, 1)], bank("118000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "111400", "118000", "118000"), row(Clr, "180300", "-118000", "-118000")]);
}

// ================================================================ F. period end

#[test]
fn o2c_60_month_end_valuation_of_receivables() {
    let mut k = kernel();
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    // 30 Nov: still 83, nothing to value.
    assert_eq!(refused(&mut k, &valuation("180300", "USD", d(2026, 11, 30))), Rejection::NothingToValue);
    // 31 Dec at 85: 8,50,000 - 8,30,000 = 20,000 unrealised gain on the adjustment account;
    // reversed on 1 Jan.
    let v = ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
    assert_eq!(rows(&v), vec![row(LineRole::FxValuation, "180600", "0", "20000"), row(LineRole::FxValuation, "331500", "0", "-20000")]);
    assert_eq!((v.lines[0].partner.as_deref(), v.reverse_on), (Some("C-2"), Some(d(2027, 1, 1))));
    assert_eq!((v.fx_values[0].item.clone(), v.fx_values[0].diff_local, v.fx_values[0].diff_group), (Some(it(&inv, 1)), dec("20000"), Decimal::ZERO));
    assert_eq!(bal(&k, "180300"), dec("830000"), "the receivable itself keeps its book value");
    for r in closing::due_reversals(&k.state, d(2027, 1, 1), "02") {
        ok(&mut k, &r);
    }
    assert_eq!((bal(&k, "180600"), bal(&k, "331500")), (Decimal::ZERO, Decimal::ZERO));
    // Paid 10 Jan at 85: the realised gain is 20,000 against the original 8,30,000.
    let p = ok(&mut k, &pay(d(2027, 1, 10), "USD", "C-2", vec![it(&inv, 1)], eefc("10000"), ClearingMode::Full));
    assert_eq!(p.lines.last().map(|l| (l.account.as_str(), l.local)), Some(("330900", dec("-20000"))));
}

#[test]
fn o2c_61_valuation_of_partly_paid_invoice() {
    let mut k = kernel();
    // USD 10,000 billed 15 Nov at 83 = 8,30,000; USD 4,000 received 12 Dec at 85 = 3,40,000.
    let inv = export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let part = ok(&mut k, &pay(d(2026, 12, 12), "USD", "C-2", vec![it(&inv, 1)], eefc("4000"), ClearingMode::Partial));
    // 31 Dec: net USD 6,000 x 85 = 5,10,000 against 8,30,000 - 3,40,000 = 4,90,000 -> 20,000.
    let v = ok(&mut k, &valuation("180300", "USD", d(2026, 12, 31)));
    let diffs: Vec<(Option<ItemRef>, Decimal)> = v.fx_values.iter().map(|x| (x.item.clone(), x.diff_local)).collect();
    assert_eq!(diffs, vec![(Some(it(&part, 2)), Decimal::ZERO), (Some(it(&inv, 1)), dec("20000"))], "payment (15..) sorts before invoice (INV..)");
    assert_eq!(bal(&k, "180600"), dec("20000"));
    for r in closing::due_reversals(&k.state, d(2027, 1, 1), "02") {
        ok(&mut k, &r);
    }
    // Rest USD 6,000 on 5 Jan at 85 = 5,10,000 against 4,90,000: realised 20,000 in total.
    let p = ok(&mut k, &pay(d(2027, 1, 5), "USD", "C-2", vec![it(&inv, 1), it(&part, 2)], eefc("6000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(Pay, "112800", "6000", "510000"), row(Clr, "180300", "-6000", "-490000"), row(Fx, "330900", "0", "-20000")]);
}

#[test]
fn o2c_63_customer_balances_carried_forward() {
    let mut k = kernel();
    inter(&mut k, d(2026, 6, 1), "C-4", "100000");
    export(&mut k, d(2026, 11, 15), "C-2", "USD", "10000");
    let o = closing::carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let line =
        |p: &str| o.lines.iter().find(|l| l.account == "180300" && l.partner.as_deref() == Some(p)).map(|l| (l.currency.clone(), l.doc, l.local));
    assert_eq!(line("C-4"), Some((s("INR"), dec("118000"), dec("118000"))));
    assert_eq!(line("C-2"), Some((s("USD"), dec("10000"), dec("830000"))));
}

#[test]
fn o2c_64_documents_in_a_closed_period() {
    let mut k = kernel();
    // Customer postings for April-November are closed except for the closing team.
    k.config.periods.retain(|p| p.kind != Some(PeriodKind::Customer));
    k.config.periods.push(PeriodRule {
        group: Some(s("CLOSE")),
        second: Some(PeriodInterval { from_year: 2026, from_period: 9, to_year: 2026, to_period: 16 }),
        ..PeriodRule::new(Some(PeriodKind::Customer), 2026, 1, 16)
    });
    let inv = jr("SI", d(2026, 11, 15), "INR", vec![jl("180300", Some("C-4"), "59000"), jl("860500", None, "-59000")]);
    assert_eq!(refused(&mut k, &inv), Rejection::PeriodClosed { fiscal_year: 2026, period: 8, kind: PeriodKind::Customer });
    let team = Context { groups: [s("CLOSE")].into_iter().collect(), ..Default::default() };
    let doc = k.execute_with(&inv, &team).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(doc.period, 8);
    // G/L-only postings into November are still open.
    ok(&mut k, &jr("JE", d(2026, 11, 30), "INR", vec![jl("600500", None, "100"), jl("111400", None, "-100")]));
    // The payment in December clears the November invoice.
    let p = ok(&mut k, &pay(d(2026, 12, 5), "INR", "C-4", vec![it(&doc, 1)], bank("59000"), ClearingMode::Full));
    assert_eq!((p.period, p.clearing_date), (9, Some(d(2026, 12, 5))));
}

// ================================================================ G. reversals

#[test]
fn o2c_65_invoice_reversed_by_credit_note() {
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-4", "100000");
    // Group at 83: 1,421.69 - 1,204.82 - 108.43 - 108.43 = 0.01 -> the invoice has a rounding
    // line of -0.01 USD. Same day, reason 01: document type CN from the legal credit note
    // series, exact mirror including the rounding line.
    assert_eq!(group(&inv), decs(&["1421.69", "-1204.82", "-108.43", "-108.43", "-0.01"]));
    let cn = ok(&mut k, &rev(d(2026, 6, 1), &inv, "01"));
    assert_eq!((cn.doc_type.as_str(), cn.number.as_str(), cn.legal_numbering), ("CN", "CN260000001", true));
    assert_eq!(cn.reverses.as_deref(), Some(inv.number.as_str()));
    assert_eq!(
        rows(&cn),
        vec![
            row(Ent, "180300", "-118000", "-118000"),
            row(Ent, "860500", "100000", "100000"),
            row(Ent, "232500", "9000", "9000"),
            row(Ent, "233010", "9000", "9000"),
            row(LineRole::Rounding, "337200", "0", "0")
        ]
    );
    assert_eq!(group(&cn), group(&inv).into_iter().map(|g| -g).collect::<Vec<_>>());
    assert!(k.state.open.is_empty());
    assert_eq!((bal(&k, "180300"), bal(&k, "232500")), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 1), &inv, "01")), Rejection::AlreadyReversed(inv.number.clone()));
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 1), &cn, "01")), Rejection::CannotReverseReversal(cn.number.clone()));
}

#[test]
fn o2c_66_reversal_of_a_cleared_invoice_and_of_a_discounted_payment() {
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-1", "1000000");
    let p = ok(&mut k, &pay(d(2026, 6, 5), "INR", "C-1", vec![it(&inv, 1)], bank("1156400"), ClearingMode::Full));
    // The paid invoice cannot be reversed while the payment stands.
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 8), &inv, "02")), Rejection::ItemCleared { item: it(&inv, 1), by: p.number.clone() });
    // Reversing the payment takes back the discount and re-opens the invoice.
    let rp = ok(&mut k, &rev(d(2026, 6, 8), &p, "02"));
    assert_eq!(
        rows(&rp),
        vec![row(Pay, "111400", "-1156400", "-1156400"), row(Clr, "180300", "1180000", "1180000"), row(Disc, "564900", "-23600", "-23600")]
    );
    assert_eq!((bal(&k, "564900"), k.state.open.iter().cloned().collect::<Vec<_>>()), (Decimal::ZERO, vec![it(&inv, 1)]));
    let cn = ok(&mut k, &rev(d(2026, 6, 8), &inv, "02"));
    assert_eq!(cn.doc_type, "CN");
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_67_reversal_rules() {
    let mut k = kernel();
    let inv = plain(&mut k, d(2026, 6, 10), "C-4", "118000");
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 10), &inv, "99")), Rejection::ReversalReasonUnknown(s("99")));
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 5), &inv, "02")), Rejection::ReversalBeforeOriginal { original: d(2026, 6, 10) });
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 12), &inv, "01")), Rejection::ReversalDateNotAllowed { original: d(2026, 6, 10) });
    let ghost = Request::Reversal(Reversal { date: d(2026, 6, 12), document: s("INV269999999"), reason: s("02") });
    assert_eq!(refused(&mut k, &ghost), Rejection::DocumentNotFound(s("INV269999999")));
    // Negative posting (reason 03, allowed for invoices and credit notes): the cancellation
    // leaves no turnover on the customer account.
    k.config.negative_postings_allowed = true;
    for t in ["SI", "CN"] {
        if let Some(x) = k.config.series.get_mut(t) {
            x.negative_postings = true;
        }
    }
    let cn = ok(&mut k, &rev(d(2026, 6, 12), &inv, "03"));
    assert!(cn.lines.iter().all(|l| l.negative));
    assert_eq!(k.state.turnover.get("180300").copied(), Some(Turnover { debit: Decimal::ZERO, credit: Decimal::ZERO }));
}

#[test]
fn o2c_68_reversal_of_a_document_from_a_closed_period() {
    let mut k = kernel();
    let inv = plain(&mut k, d(2026, 10, 15), "C-4", "59000");
    // October is closed for customers afterwards.
    k.config.periods.retain(|p| p.kind != Some(PeriodKind::Customer));
    k.config.periods.push(PeriodRule::new(Some(PeriodKind::Customer), 2026, 8, 16));
    assert_eq!(
        refused(&mut k, &rev(d(2026, 10, 15), &inv, "01")),
        Rejection::PeriodClosed { fiscal_year: 2026, period: 7, kind: PeriodKind::Customer }
    );
    let cn = ok(&mut k, &rev(d(2026, 11, 5), &inv, "02"));
    assert_eq!((cn.doc_type.as_str(), cn.period, cn.clearing_date), ("CN", 8, Some(d(2026, 11, 5))));
    assert!(k.state.open.is_empty());
}

#[test]
fn o2c_69_reversal_of_an_advance() {
    let mut k = kernel();
    let adv = ok(&mut k, &pay(d(2026, 6, 1), "INR", "C-4", vec![], bank("50000"), ClearingMode::OnAccount));
    let r = ok(&mut k, &rev(d(2026, 6, 3), &adv, "02"));
    assert_eq!(rows(&r), vec![row(Pay, "111400", "-50000", "-50000"), row(Cust, "180300", "50000", "50000")]);
    assert!(k.state.open.is_empty());
    // An advance already used against an invoice cannot be reversed until that clearing is.
    let adv = ok(&mut k, &pay(d(2026, 6, 5), "INR", "C-4", vec![], bank("59000"), ClearingMode::OnAccount));
    let inv = inter(&mut k, d(2026, 6, 6), "C-4", "50000");
    let c = ok(&mut k, &pay(d(2026, 6, 6), "INR", "C-4", vec![it(&inv, 1), it(&adv, 2)], None, ClearingMode::Full));
    assert_eq!(refused(&mut k, &rev(d(2026, 6, 7), &adv, "02")), Rejection::ItemCleared { item: it(&adv, 2), by: c.number.clone() });
    ok(&mut k, &rev(d(2026, 6, 7), &c, "02"));
    ok(&mut k, &rev(d(2026, 6, 7), &adv, "02"));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![it(&inv, 1)]);
}

#[test]
fn o2c_70_reversal_of_a_credit_note() {
    let mut k = kernel();
    let inv = intra(&mut k, d(2026, 6, 1), "C-4", "100000");
    let cn = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 15),
            "INR",
            vec![
                jl("860500", None, "10000"),
                jl("232500", None, "900"),
                jl("233010", None, "900"),
                with_ref(jl("180300", Some("C-4"), "-11800"), &it(&inv, 1)),
            ],
        ),
    );
    // Issued in error: reversed on 16 Jun; the credit note series has no own reversal type.
    let r = ok(&mut k, &rev(d(2026, 6, 16), &cn, "02"));
    assert_eq!((r.doc_type.as_str(), r.number.as_str()), ("CN", "CN260000002"));
    assert_eq!(k.state.open.iter().cloned().collect::<Vec<_>>(), vec![it(&inv, 1)]);
    assert_eq!(bal(&k, "180300"), dec("118000"));
}
