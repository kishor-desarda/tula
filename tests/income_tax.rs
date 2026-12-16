//! The company's own income tax (the income-tax spec): current tax provision, true-up
//! and set-off of prepayments; deferred tax on temporary differences with the movement split
//! between profit or loss, OCI and equity, remeasurement on a rate change, the recognition
//! limit, offset per authority and asset tax bases; effective tax rate reconciliation.
//!
//! Sample company: company currency INR, group currency USD at 85 INR from 10 Dec 2026 (all
//! postings of the module are dated after that, so group = company amount / 85). Fiscal year
//! 2026 runs April 2026 to March 2027. Authority "IT": 25 % (and 20 % from 1 Mar 2027 where
//! the test says so).

use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::AssetRequest;
use ledger_kernel::income_tax::*;
use ledger_kernel::sample::dec;
use ledger_kernel::{check, Account, AccountKind, Config, Date, Document, Journal, JournalLine, Kernel, Rejection, Request, State};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn s(x: &str) -> String {
    x.to_string()
}

fn accounts(advance: &str, dta: &str, dtl: &str) -> IncomeTaxAccounts {
    IncomeTaxAccounts {
        current_expense: s("890000"),
        prior_years: Some(s("890100")),
        provision: s("287000"),
        advance: s(advance),
        withheld: s("206400"),
        refund: Some(s("206800")),
        deferred_expense: s("970600"),
        rate_change: Some(s("891100")),
        deferred_oci: s("971200"),
        deferred_equity: s("971800"),
        deferred_asset: s(dta),
        deferred_liability: s(dtl),
    }
}

fn authority(rates: &[(Date, &str)], offset: bool, acc: IncomeTaxAccounts) -> Authority {
    Authority {
        name: s("Income tax"),
        rates: rates.iter().map(|(from, p)| RateFrom { from: *from, percent: dec(p) }).collect(),
        offset,
        accounts: acc,
    }
}

/// Add the tax accounts (all open for manual journals) and authority "IT".
fn with_tax(mut c: Config, rates: &[(Date, &str)]) -> Config {
    for (n, name) in [
        ("206000", "Advance income tax"),
        ("206400", "Tax withheld by customers"),
        ("206800", "Income tax refund due"),
        ("156000", "Deferred tax asset"),
        ("156100", "Deferred tax asset (regional)"),
        ("286000", "Deferred tax liability"),
        ("286100", "Deferred tax liability (regional)"),
        ("286500", "Provision for warranties"),
        ("287000", "Provision for income tax"),
        ("890000", "Current tax expense"),
        ("890100", "Current tax of prior years"),
        ("970600", "Deferred tax expense"),
        ("891100", "Deferred tax: change in rate"),
        ("971200", "Deferred tax in other comprehensive income"),
        ("971800", "Deferred tax in equity"),
    ] {
        c.accounts.insert(s(n), Account::new(name, AccountKind::Gl, false));
    }
    let mut auth = BTreeMap::new();
    auth.insert(s("IT"), authority(rates, true, accounts("206000", "156000", "286000")));
    c.income_tax = Some(IncomeTaxConfig { doc_type: s("JE"), authorities: auth });
    c
}

fn kernel(rates: &[(Date, &str)]) -> Kernel {
    Kernel::new(with_tax(ledger_kernel::sample::config(), rates))
}

fn flat() -> Vec<(Date, &'static str)> {
    vec![(d(2020, 4, 1), "25")]
}

fn exec(k: &mut Kernel, r: &Request) -> Document {
    let doc = match k.execute(r) {
        Ok(d) => d,
        Err(e) => panic!("refused: {e:?}"),
    };
    if let Err(e) = check::audit(&k.config, &k.state) {
        panic!("audit failed: {e}");
    }
    doc
}

fn jl(account: &str, amount: &str, key: Option<&str>) -> JournalLine {
    JournalLine { account: s(account), amount: dec(amount), assignment: key.map(s), ..JournalLine::default() }
}

fn journal(k: &Kernel, date: Date, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: s("JE"),
        date,
        currency: k.config.local_currency.clone(),
        text: s("setup"),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Lines as (account, assignment, document amount, company amount, group amount), sorted.
fn got(doc: &Document) -> Vec<(String, String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.assignment.clone().unwrap_or_default(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

/// Expected lines (account, assignment, company amount = document amount, group amount).
fn want(x: &[(&str, &str, &str, &str)]) -> Vec<(String, String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = x.iter().map(|(a, k, l, g)| (s(a), s(k), dec(l), dec(l), dec(g))).collect();
    v.sort();
    v
}

fn bal(k: &Kernel, acc: &str) -> Decimal {
    k.state.balance(acc).local
}

/// Plan with the kernel's configuration and state, then post the plan.
fn plan(k: &mut Kernel, f: impl FnOnce(&Config, &State) -> R) -> Document {
    let r = f(&k.config, &k.state).unwrap_or_else(|e| panic!("plan refused: {e:?}"));
    exec(k, &r)
}

type R = Result<Request, Rejection>;

/// Opening balances of fiscal year 2025 moved in on 1 Apr 2026 (provision 17,00,000 charged
/// against retained earnings, advance tax 18,70,000), advance tax of 2026 (4,25,000 and
/// 16,15,000 = 20,40,000, with the year's key) and tax withheld by a customer (1,70,000,
/// no assignment, document of fiscal year 2026).
fn current_setup(k: &mut Kernel) {
    let r = journal(
        k,
        d(2026, 4, 1),
        vec![
            jl("473310", "1700000", Some("CT:IT:2025")),
            jl("287000", "-1700000", Some("CT:IT:2025")),
            jl("206000", "1870000", Some("CT:IT:2025")),
            jl("473310", "-1870000", None),
        ],
    );
    exec(k, &r);
    let r = journal(k, d(2026, 6, 15), vec![jl("206000", "425000", Some("CT:IT:2026")), jl("111400", "-425000", None)]);
    exec(k, &r);
    let r = journal(k, d(2026, 12, 15), vec![jl("206000", "1615000", Some("CT:IT:2026")), jl("111400", "-1615000", None)]);
    exec(k, &r);
    let r = journal(k, d(2026, 9, 30), vec![jl("206400", "170000", None), jl("860500", "-170000", None)]);
    exec(k, &r);
}

fn ct(authority: &str, fy: i32, date: Date, amount: TaxAmount) -> CurrentTax {
    CurrentTax { authority: s(authority), fiscal_year: fy, date, amount }
}

/// Current tax of a year and of the prior year.
/// * Interim provision 31 Dec 2026: income 68,00,000 x 25 % = 17,00,000 (USD 20,000).
/// * True-up of 2025 to the assessed 17,85,000: charged 17,00,000, so 85,000 (USD 1,000) to
///   prior years.
/// * Set-off 2025: provision 17,85,000, withheld nil, advance 18,70,000: 17,85,000 set off
///   (USD 21,000), excess 85,000 (USD 1,000) to refund due.
/// * Year-end provision 31 Mar 2027: income 1,02,00,000 x 25 % = 25,50,000, less 17,00,000
///   charged = 8,50,000 (USD 10,000).
/// * Set-off 2026: provision 25,50,000; withheld 1,70,000 (USD 2,000) first, then advance
///   20,40,000 (USD 24,000); 3,40,000 stays payable.
///
/// Rows: ITX-001, ITX-002, ITX-003, ITX-004.
#[test]
fn itx_current_tax_provision_true_up_and_set_off() {
    let mut k = kernel(&flat());
    current_setup(&mut k);

    let doc = plan(&mut k, |c, st| provision(c, st, &ct("IT", 2026, d(2026, 12, 31), TaxAmount::Income(dec("6800000")))));
    assert_eq!((doc.currency.as_str(), doc.doc_type.as_str()), ("INR", "JE"));
    assert_eq!(got(&doc), want(&[("890000", "CT:IT:2026", "1700000", "20000"), ("287000", "CT:IT:2026", "-1700000", "-20000")]));

    let doc = plan(&mut k, |c, st| true_up(c, st, &ct("IT", 2025, d(2026, 12, 31), TaxAmount::Tax(dec("1785000")))));
    assert_eq!(got(&doc), want(&[("890100", "CT:IT:2025", "85000", "1000"), ("287000", "CT:IT:2025", "-85000", "-1000")]));

    let so = SetOff { authority: s("IT"), fiscal_year: 2025, date: d(2026, 12, 31) };
    let doc = plan(&mut k, |c, st| set_off(c, st, &so));
    assert_eq!(
        got(&doc),
        want(&[
            ("287000", "CT:IT:2025", "1785000", "21000"),
            ("206000", "CT:IT:2025", "-1785000", "-21000"),
            ("206800", "CT:IT:2025", "85000", "1000"),
            ("206000", "CT:IT:2025", "-85000", "-1000"),
        ])
    );

    let doc = plan(&mut k, |c, st| provision(c, st, &ct("IT", 2026, d(2027, 3, 31), TaxAmount::Income(dec("10200000")))));
    assert_eq!(got(&doc), want(&[("890000", "CT:IT:2026", "850000", "10000"), ("287000", "CT:IT:2026", "-850000", "-10000")]));

    let so = SetOff { authority: s("IT"), fiscal_year: 2026, date: d(2027, 3, 31) };
    let doc = plan(&mut k, |c, st| set_off(c, st, &so));
    assert_eq!(
        got(&doc),
        want(&[
            ("287000", "CT:IT:2026", "2210000", "26000"),
            ("206400", "CT:IT:2026", "-170000", "-2000"),
            ("206000", "CT:IT:2026", "-2040000", "-24000"),
        ])
    );
    // Provision left = 2026 tax payable; prepayments used up; 2025 refund due.
    assert_eq!(bal(&k, "287000"), dec("-340000"));
    assert_eq!(bal(&k, "206000"), Decimal::ZERO);
    assert_eq!(bal(&k, "206400"), Decimal::ZERO);
    assert_eq!(bal(&k, "206800"), dec("85000"));
    assert_eq!(bal(&k, "890000"), dec("2550000"));

    // Nothing changes: refused. A second set-off has nothing left.
    let again = provision(&k.config, &k.state, &ct("IT", 2026, d(2027, 3, 31), TaxAmount::Income(dec("10200000"))));
    assert!(matches!(again, Err(Rejection::NothingToPost)));
    assert!(matches!(set_off(&k.config, &k.state, &so), Err(Rejection::NothingToPost)));
}

/// Refusals: wrong year for a provision or a true-up, unknown authority, too many decimals,
/// and a company without income tax configured (unchanged behaviour: nothing is planned).
/// Rows: ITX-001, ITX-003, ITX-030.
#[test]
fn itx_current_tax_refusals_and_not_configured() {
    let k = kernel(&flat());
    let p = |fy, a: &str| provision(&k.config, &k.state, &ct(a, fy, d(2026, 12, 31), TaxAmount::Tax(dec("100"))));
    assert!(matches!(p(2025, "IT"), Err(Rejection::GlInvalid(_))));
    assert!(matches!(p(2026, "XX"), Err(Rejection::UnknownId(_))));
    assert!(matches!(p(2026, "I:T"), Err(Rejection::GlInvalid(_))));
    let t = true_up(&k.config, &k.state, &ct("IT", 2026, d(2026, 12, 31), TaxAmount::Tax(dec("100"))));
    assert!(matches!(t, Err(Rejection::GlInvalid(_))));
    let t = provision(&k.config, &k.state, &ct("IT", 2026, d(2026, 12, 31), TaxAmount::Tax(dec("100.001"))));
    assert!(matches!(t, Err(Rejection::TooManyDecimals { .. })));

    let plain = Kernel::new(ledger_kernel::sample::config());
    assert!(plain.config.income_tax.is_none());
    let r = provision(&plain.config, &plain.state, &ct("IT", 2026, d(2026, 12, 31), TaxAmount::Tax(dec("100"))));
    assert!(matches!(r, Err(Rejection::GlInvalid(_))));
    let run = DeferredRun { authority: s("IT"), date: d(2026, 12, 31), items: vec![], assets: None, probable_profit: None };
    assert!(matches!(deferred(&plain.config, &plain.state, &run), Err(Rejection::GlInvalid(_))));
}

fn diff(key: &str, carrying: Carrying, base: &str, channel: Channel) -> TempItem {
    TempItem { key: s(key), basis: Basis::Difference { carrying, tax_base: dec(base) }, channel }
}

fn run(k: &mut Kernel, r: &DeferredRun) -> (DeferredResult, Document) {
    let res = deferred(&k.config, &k.state, r).unwrap_or_else(|e| panic!("run refused: {e:?}"));
    let req = res.request.clone().unwrap_or_else(|| panic!("nothing to post"));
    let doc = exec(k, &req);
    (res, doc)
}

/// Deferred tax with P&L, OCI and equity items, a rate change and the recognition limit.
///
/// Run 1, 31 Dec 2026, 25 %; deferred tax = (tax base - carrying amount) x rate:
/// * WARRANTY: provision account 286500 balance -3,40,000, tax base nil: +85,000 asset (P&L).
/// * FVOCI: investment 10,00,000, tax base 6,60,000: -85,000 liability (OCI).
/// * CONV: equity component, carrying -13,60,000, base -17,00,000: -85,000 (equity).
/// * LOSS-2025: tax loss 6,80,000: +1,70,000 asset (P&L).
///
/// Net +85,000: offset, everything on the asset account 156000. Group /85.
///
/// Run 2, 31 Mar 2027, rate enacted at 20 % from 1 Mar 2027; opening measured at 25 %:
/// * WARRANTY: balance -4,25,000 -> 85,000; rate change 85,000 x 20/25 - 85,000 = -17,000
///   (891100 Dr 17,000), movement 85,000 - 85,000 + 17,000 = 17,000 (970600 Cr 17,000).
/// * FVOCI: 11,70,000 vs 6,60,000 -> -1,02,000; rate change -68,000 + 85,000 = +17,000 (OCI
///   Cr 17,000); movement -1,02,000 + 85,000 - 17,000 = -34,000 (OCI Dr 34,000).
/// * CONV: not in the run, reversed through equity: rate change +17,000, movement 68,000.
/// * LOSS-2025: 6,80,000 x 20 % = 1,36,000: rate change -34,000 (891100 Dr), movement nil.
/// * Limit: assets 85,000 + 1,36,000 = 2,21,000; recognisable = liabilities 1,02,000 +
///   probable profit 85,000 x 20 % = 1,19,000; not recognised 1,02,000 (970600 Dr).
///
/// Net 85,000 - 1,02,000 + 1,36,000 - 1,02,000 = 17,000 on 156000.
///
/// Rows: ITX-010, ITX-011, ITX-012, ITX-013, ITX-014, ITX-015, ITX-020.
#[test]
fn itx_deferred_channels_rate_change_and_limit() {
    let mut k = kernel(&[(d(2020, 4, 1), "25"), (d(2027, 3, 1), "20")]);
    let r = journal(&k, d(2026, 11, 30), vec![jl("600500", "340000", None), jl("286500", "-340000", None)]);
    exec(&mut k, &r);

    let r1 = DeferredRun {
        authority: s("IT"),
        date: d(2026, 12, 31),
        items: vec![
            diff("WARRANTY", Carrying::Account(s("286500")), "0", Channel::ProfitOrLoss),
            diff("FVOCI", Carrying::Amount(dec("1000000")), "660000", Channel::Oci),
            diff("CONV", Carrying::Amount(dec("-1360000")), "-1700000", Channel::Equity),
            diff("LOSS-2025", Carrying::Amount(Decimal::ZERO), "680000", Channel::ProfitOrLoss),
        ],
        assets: None,
        probable_profit: None,
    };
    let (res, doc) = run(&mut k, &r1);
    assert_eq!(
        (res.rate, res.gross_asset, res.gross_liability, res.unrecognised, res.net),
        (dec("25"), dec("255000"), dec("170000"), Decimal::ZERO, dec("85000"))
    );
    assert_eq!(
        got(&doc),
        want(&[
            ("156000", "DT:IT:WARRANTY", "85000", "1000"),
            ("970600", "DT:IT:WARRANTY", "-85000", "-1000"),
            ("156000", "DT:IT:FVOCI", "-85000", "-1000"),
            ("971200", "DT:IT:FVOCI", "85000", "1000"),
            ("156000", "DT:IT:CONV", "-85000", "-1000"),
            ("971800", "DT:IT:CONV", "85000", "1000"),
            ("156000", "DT:IT:LOSS-2025", "170000", "2000"),
            ("970600", "DT:IT:LOSS-2025", "-170000", "-2000"),
        ])
    );
    // Running again unchanged plans nothing.
    assert!(deferred(&k.config, &k.state, &r1).map(|x| x.request).ok().flatten().is_none());

    let r = journal(&k, d(2027, 2, 28), vec![jl("600500", "85000", None), jl("286500", "-85000", None)]);
    exec(&mut k, &r);
    let r2 = DeferredRun {
        authority: s("IT"),
        date: d(2027, 3, 31),
        items: vec![
            diff("WARRANTY", Carrying::Account(s("286500")), "0", Channel::ProfitOrLoss),
            diff("FVOCI", Carrying::Amount(dec("1170000")), "660000", Channel::Oci),
            diff("LOSS-2025", Carrying::Amount(Decimal::ZERO), "680000", Channel::ProfitOrLoss),
        ],
        assets: None,
        probable_profit: Some(dec("85000")),
    };
    let (res, doc) = run(&mut k, &r2);
    assert_eq!(
        (res.rate, res.gross_asset, res.gross_liability, res.unrecognised, res.net),
        (dec("20"), dec("221000"), dec("102000"), dec("102000"), dec("17000"))
    );
    let conv = res.items.iter().find(|i| i.key == "CONV").unwrap();
    assert_eq!(
        (conv.opening, conv.closing, conv.rate_change, conv.movement, conv.channel),
        (dec("-85000"), Decimal::ZERO, dec("17000"), dec("68000"), Channel::Equity)
    );
    assert_eq!(
        got(&doc),
        want(&[
            ("970600", "DT:IT:WARRANTY", "-17000", "-200"),
            ("891100", "DT:IT:WARRANTY", "17000", "200"),
            ("156000", "DT:IT:FVOCI", "-17000", "-200"),
            ("971200", "DT:IT:FVOCI", "34000", "400"),
            ("971200", "DT:IT:FVOCI", "-17000", "-200"),
            ("156000", "DT:IT:CONV", "85000", "1000"),
            ("971800", "DT:IT:CONV", "-68000", "-800"),
            ("971800", "DT:IT:CONV", "-17000", "-200"),
            ("156000", "DT:IT:LOSS-2025", "-34000", "-400"),
            ("891100", "DT:IT:LOSS-2025", "34000", "400"),
            ("156000", "DT:IT:~limit", "-102000", "-1200"),
            ("970600", "DT:IT:~limit", "102000", "1200"),
        ])
    );
    assert_eq!(bal(&k, "156000"), dec("17000"));
    assert_eq!(bal(&k, "286000"), Decimal::ZERO);

    // Reconciliation of 2026 at 20 % with a profit before tax of 10,00,000 and no current tax:
    // deferred in P&L run 1 -2,55,000, run 2 -17,000 + 17,000 + 34,000 + 1,02,000 = 1,36,000:
    // -1,19,000. Rate change 17,000 + 34,000 = 51,000; limit 1,02,000; expected 2,00,000;
    // other -1,19,000 - 2,00,000 - 51,000 - 1,02,000 = -4,72,000; rate -11.90 %.
    let e = reconciliation(
        &k.config,
        &k.state,
        &EtrRequest { authority: s("IT"), fiscal_year: 2026, date: d(2027, 3, 31), profit_before_tax: dec("1000000"), permanent: vec![] },
    )
    .unwrap();
    assert_eq!(
        (e.expected, e.current, e.prior_years, e.deferred, e.total),
        (dec("200000"), Decimal::ZERO, Decimal::ZERO, dec("-119000"), dec("-119000"))
    );
    let lines: Vec<(String, Decimal)> = e.lines.iter().map(|l| (l.text.clone(), l.tax)).collect();
    assert_eq!(
        lines,
        vec![
            (s("Current tax of prior years"), Decimal::ZERO),
            (s("Change in tax rate"), dec("51000")),
            (s("Deferred tax assets not recognised"), dec("102000")),
            (s("Other differences"), dec("-472000")),
        ]
    );
    assert_eq!(e.effective_rate, Some(dec("-11.90")));
}

/// Offset per authority. Authority "RG" (10 %, no right of set-off) presents gross: X
/// (liability provision 85,000) +8,500 and a tax credit Z 5,100 on 156100, Y (asset 1,70,000
/// over a nil base) -17,000 on 286100. Authority "IT" (offset) first holds A +85,000 on the
/// asset account; when B (-1,70,000) arrives the net is -85,000 and A moves to the liability
/// account: 156000 Cr 85,000, 286000 Dr 85,000 (A) and Cr 1,70,000 (B).
/// Rows: ITX-010, ITX-013, ITX-016.
#[test]
fn itx_deferred_offset_per_authority() {
    let mut k = kernel(&flat());
    let rg = authority(&[(d(2020, 4, 1), "10")], false, accounts("206000", "156100", "286100"));
    k.config.income_tax.as_mut().unwrap().authorities.insert(s("RG"), rg);

    let r = DeferredRun {
        authority: s("RG"),
        date: d(2026, 12, 31),
        items: vec![
            diff("X", Carrying::Amount(dec("-85000")), "0", Channel::ProfitOrLoss),
            diff("Y", Carrying::Amount(dec("170000")), "0", Channel::ProfitOrLoss),
            TempItem { key: s("Z"), basis: Basis::Credit(dec("5100")), channel: Channel::ProfitOrLoss },
        ],
        assets: None,
        probable_profit: None,
    };
    let (res, doc) = run(&mut k, &r);
    assert_eq!(res.net, dec("-3400"));
    assert_eq!(
        got(&doc),
        want(&[
            ("156100", "DT:RG:X", "8500", "100"),
            ("970600", "DT:RG:X", "-8500", "-100"),
            ("286100", "DT:RG:Y", "-17000", "-200"),
            ("970600", "DT:RG:Y", "17000", "200"),
            ("156100", "DT:RG:Z", "5100", "60"),
            ("970600", "DT:RG:Z", "-5100", "-60"),
        ])
    );

    let a = diff("A", Carrying::Amount(dec("-340000")), "0", Channel::ProfitOrLoss);
    let r = DeferredRun { authority: s("IT"), date: d(2026, 12, 31), items: vec![a.clone()], assets: None, probable_profit: None };
    let (_, doc) = run(&mut k, &r);
    assert_eq!(got(&doc), want(&[("156000", "DT:IT:A", "85000", "1000"), ("970600", "DT:IT:A", "-85000", "-1000")]));

    let b = diff("B", Carrying::Amount(dec("680000")), "0", Channel::ProfitOrLoss);
    let r = DeferredRun { authority: s("IT"), date: d(2027, 1, 31), items: vec![a, b], assets: None, probable_profit: None };
    let (res, doc) = run(&mut k, &r);
    assert_eq!(res.net, dec("-85000"));
    assert_eq!(
        got(&doc),
        want(&[
            ("156000", "DT:IT:A", "-85000", "-1000"),
            ("286000", "DT:IT:A", "85000", "1000"),
            ("286000", "DT:IT:B", "-170000", "-2000"),
            ("970600", "DT:IT:B", "170000", "2000"),
        ])
    );
    assert_eq!((bal(&k, "156000"), bal(&k, "286000")), (Decimal::ZERO, dec("-85000")));
    // Regional balances untouched by the other authority's run.
    assert_eq!((bal(&k, "156100"), bal(&k, "286100")), (dec("13600"), dec("-17000")));

    // Refusals: reserved or repeated keys, negative probable profit.
    let bad = |items: Vec<TempItem>, p: Option<&str>| {
        deferred(&k.config, &k.state, &DeferredRun { authority: s("IT"), date: d(2027, 1, 31), items, assets: None, probable_profit: p.map(dec) })
    };
    let x = || diff("X", Carrying::Amount(dec("1")), "0", Channel::ProfitOrLoss);
    assert!(matches!(bad(vec![diff("~limit", Carrying::Amount(dec("1")), "0", Channel::Oci)], None), Err(Rejection::GlInvalid(_))));
    assert!(matches!(bad(vec![x(), x()], None), Err(Rejection::GlInvalid(_))));
    assert!(matches!(bad(vec![x()], Some("-1")), Err(Rejection::NotPositive(_))));
}

/// Asset tax bases from the asset module: machine of 12,00,000 acquired 15 Aug 2026; at
/// 31 Mar 2027 book value 11,24,000, tax written-down value 10,20,000 (the asset spec AST-113):
/// difference 1,04,000 x 25 % = 26,000 liability (USD 26,000 / 85 = 305.88).
/// Rows: ITX-011.
#[test]
fn itx_deferred_asset_tax_bases() {
    let mut c = with_tax(ax::config(), &flat());
    c.assets.assets.insert(s("A1"), ax::machine("M1"));
    let mut k = Kernel::new(c);
    exec(&mut k, &Request::Asset(AssetRequest::Acquisition(ax::acquisition("A1", d(2026, 8, 15), "1200000"))));
    let r = DeferredRun {
        authority: s("IT"),
        date: d(2027, 3, 31),
        items: vec![],
        assets: Some(AssetBases { book_area: s("01"), tax_area: s("15"), channel: Channel::ProfitOrLoss }),
        probable_profit: None,
    };
    let (res, doc) = run(&mut k, &r);
    let a = &res.items[0];
    assert_eq!((a.key.as_str(), a.carrying, a.tax_base, a.closing), ("asset:A1", dec("1124000"), dec("1020000"), dec("-26000")));
    assert_eq!(got(&doc), want(&[("286000", "DT:IT:asset:A1", "-26000", "-305.88"), ("970600", "DT:IT:asset:A1", "26000", "305.88")]));
}

/// Effective tax rate reconciliation of 2026 at 25 %: provision 25,50,000 (income
/// 1,02,00,000), true-up of 2025 85,000, deferred tax income 85,000 (warranty provision
/// 3,40,000). Total 25,50,000. Profit before tax 96,90,000: expected 24,22,500; expenses not
/// deductible 1,70,000 x 25 % = 42,500; prior years 85,000; other nil. Rate 25,50,000 /
/// 96,90,000 = 26.32 %.
/// Rows: ITX-020.
#[test]
fn itx_effective_tax_rate_reconciliation() {
    let mut k = kernel(&flat());
    let r = journal(&k, d(2026, 4, 1), vec![jl("473310", "1700000", Some("CT:IT:2025")), jl("287000", "-1700000", Some("CT:IT:2025"))]);
    exec(&mut k, &r);
    let r = journal(&k, d(2026, 11, 30), vec![jl("600500", "340000", None), jl("286500", "-340000", None)]);
    exec(&mut k, &r);
    plan(&mut k, |c, st| provision(c, st, &ct("IT", 2026, d(2027, 3, 31), TaxAmount::Income(dec("10200000")))));
    plan(&mut k, |c, st| true_up(c, st, &ct("IT", 2026 - 1, d(2027, 3, 31), TaxAmount::Tax(dec("1785000")))));
    let dr = DeferredRun {
        authority: s("IT"),
        date: d(2027, 3, 31),
        items: vec![diff("WARRANTY", Carrying::Account(s("286500")), "0", Channel::ProfitOrLoss)],
        assets: None,
        probable_profit: None,
    };
    run(&mut k, &dr);
    let e = reconciliation(
        &k.config,
        &k.state,
        &EtrRequest {
            authority: s("IT"),
            fiscal_year: 2026,
            date: d(2027, 3, 31),
            profit_before_tax: dec("9690000"),
            permanent: vec![Permanent { text: s("Expenses not deductible"), amount: dec("170000") }],
        },
    )
    .unwrap();
    assert_eq!((e.rate, e.expected), (dec("25"), dec("2422500")));
    assert_eq!((e.current, e.prior_years, e.deferred, e.total), (dec("2550000"), dec("85000"), dec("-85000"), dec("2550000")));
    let lines: Vec<(String, Decimal)> = e.lines.iter().map(|l| (l.text.clone(), l.tax)).collect();
    assert_eq!(
        lines,
        vec![
            (s("Expenses not deductible"), dec("42500")),
            (s("Current tax of prior years"), dec("85000")),
            (s("Change in tax rate"), Decimal::ZERO),
            (s("Deferred tax assets not recognised"), Decimal::ZERO),
            (s("Other differences"), Decimal::ZERO),
        ]
    );
    assert_eq!(e.effective_rate, Some(dec("26.32")));
}

/// Any country: a company keeping its books in EUR with authority "FED" at 30 %; group USD at
/// 1.085. Provision: income 40,000 x 30 % = 12,000 EUR = 13,020 USD. Deferred: asset carried
/// at 2,500 over a nil tax base: 750 EUR liability = 813.75 USD.
/// Rows: ITX-001, ITX-010, ITX-030.
#[test]
fn itx_other_currency_company() {
    let mut c = with_tax(ledger_kernel::sample::config(), &flat());
    c.local_currency = s("EUR");
    let it = c.income_tax.as_mut().unwrap();
    let fed = authority(&[(d(2020, 1, 1), "30")], true, accounts("206000", "156000", "286000"));
    it.authorities.clear();
    it.authorities.insert(s("FED"), fed);
    let mut k = Kernel::new(c);
    let doc = plan(&mut k, |c, st| provision(c, st, &ct("FED", 2026, d(2027, 3, 31), TaxAmount::Income(dec("40000")))));
    assert_eq!(doc.currency, "EUR");
    assert_eq!(got(&doc), want(&[("890000", "CT:FED:2026", "12000", "13020"), ("287000", "CT:FED:2026", "-12000", "-13020")]));
    let r = DeferredRun {
        authority: s("FED"),
        date: d(2027, 3, 31),
        items: vec![diff("PLANT", Carrying::Amount(dec("2500")), "0", Channel::ProfitOrLoss)],
        assets: None,
        probable_profit: None,
    };
    let (_, doc) = run(&mut k, &r);
    assert_eq!(got(&doc), want(&[("286000", "DT:FED:PLANT", "-750", "-813.75"), ("970600", "DT:FED:PLANT", "750", "813.75")]));
}
