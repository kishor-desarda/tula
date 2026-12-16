//! Payroll posting, the payroll spec (PAY-001 to PAY-016).

mod payroll_common;

use ledger_kernel::payments::{self, PaymentRun};
use ledger_kernel::payroll::{self, EmployeeResult, PayrollRequest, PayrollResult, WageAmount};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use payroll_common::*;
use rust_decimal::Decimal;

fn w(wage_type: &str, amount: &str) -> WageAmount {
    WageAmount { wage_type: s(wage_type), amount: dec(amount), cost: vec![], payee: None, item: None }
}

fn pay(r: PayrollResult) -> Request {
    Request::Payroll(Box::new(PayrollRequest::Post(Box::new(r))))
}

/// Employee one (staff): 60 % cost centre CC-100, 40 % CC-200. Basic 1,00,000, overtime 5,000,
/// tax withheld 12,000, social security 1,800 (employee) and 1,800 (employer), union dues 200,
/// loan instalment 3,000: net 1,05,000 - 12,000 - 1,800 - 200 - 3,000 = 88,000.
fn employee_one() -> EmployeeResult {
    EmployeeResult {
        employee: s("E-1"),
        partner: None,
        group: None,
        cost: vec![share(Some("CC-100"), None, "60"), share(Some("CC-200"), None, "40")],
        wages: vec![
            w("BASIC", "100000"),
            w("OT", "5000"),
            w("TAX", "12000"),
            w("SSEE", "1800"),
            w("SSER", "1800"),
            w("UNION", "200"),
            w("LOAN", "3000"),
            w("DAYS", "30"),
            w("NET", "88000"),
        ],
    }
}

/// Employee two (factory worker, own wage account): half on cost centre CC-300, half on WBS
/// element P-1.1. Basic 40,000, tax 2,000, social security 720 + 720, advance recovered 5,000:
/// net 40,000 - 2,000 - 720 - 5,000 = 32,280.
fn employee_two(advance: Option<ItemRef>) -> EmployeeResult {
    EmployeeResult {
        employee: s("E-2"),
        partner: None,
        group: Some(s("WORKERS")),
        cost: vec![share(Some("CC-300"), None, "50"), share(None, Some("P-1.1"), "50")],
        wages: vec![
            w("BASIC", "40000"),
            w("TAX", "2000"),
            w("SSEE", "720"),
            w("SSER", "720"),
            WageAmount { item: advance, ..w("ADV", "5000") },
            w("NET", "32280"),
        ],
    }
}

fn november(run: &str, employees: Vec<EmployeeResult>) -> PayrollResult {
    PayrollResult {
        run: s(run),
        period: s("2026-11"),
        period_end: d(2026, 11, 30),
        date: d(2026, 11, 30),
        pay_date: d(2026, 12, 1),
        currency: s("INR"),
        retro: false,
        employees,
        text: None,
    }
}

/// A 5,000 advance paid to employee two on 10 Nov: an open item on the advances account.
fn advance(k: &mut Kernel) -> ItemRef {
    let a = ok(k, &sample::journal("JE", d(2026, 11, 10), "INR", &[("186900", None, "5000"), ("111400", None, "-5000")]));
    ItemRef { document: a.number.clone(), line: 1 }
}

/// PAY-001 to PAY-005, PAY-007, PAY-008, PAY-009, PAY-014: the November result posts gross
/// expense by cost object (employee two's wages to the workers' account), the employer
/// contribution as expense and liability, deductions as items of the tax authority (due 7 Dec)
/// and the social security fund (due 15 Dec), union dues on a G/L payable, the loan recovery,
/// the advance recovery clearing the advance, and net pay as one item per employee due on the
/// pay date.
///
/// Expense 550700: basic 1,00,000 x 60/40 = 60,000 / 40,000, overtime 5,000 = 3,000 / 2,000.
/// 551400: 40,000 = 20,000 (CC-300) / 20,000 (P-1.1). 552100: 1,800 = 1,080 / 720; 720 = 360 /
/// 360. Tax 12,000 + 2,000 = 14,000; social security 1,800 + 720 + 1,800 + 720 = 5,040.
/// Debits 1,05,000 + 40,000 + 2,520 = 1,47,520 = credits 14,000 + 5,040 + 200 + 3,000 + 5,000 +
/// 88,000 + 32,280. Group currency (USD at 83): net pay 88,000 / 83 = 1,060.24.
#[test]
fn pay_001_post_payroll_result() {
    let mut k = kernel();
    let adv = advance(&mut k);
    let doc = ok(&mut k, &pay(november("R-2026-11", vec![employee_one(), employee_two(Some(adv.clone()))])));
    assert_eq!(
        net(&doc),
        want(&[
            ("550700", "105000"),
            ("551400", "40000"),
            ("552100", "2520"),
            ("228100", "-19040"),
            ("314900", "-200"),
            ("186600", "-3000"),
            ("186900", "-5000"),
            ("227200", "-120280"),
        ])
    );
    assert_eq!(
        by_object(&doc).into_iter().filter(|((a, _), _)| a.starts_with("55")).collect::<std::collections::BTreeMap<_, _>>(),
        want_obj(&[
            ("550700", "CC-100", "63000"),
            ("550700", "CC-200", "42000"),
            ("551400", "CC-300", "20000"),
            ("551400", "P-1.1", "20000"),
            ("552100", "CC-100", "1080"),
            ("552100", "CC-200", "720"),
            ("552100", "CC-300", "360"),
            ("552100", "P-1.1", "360"),
        ])
    );
    let i = |a, p| partner_line(&doc, a, p);
    assert_eq!(i("227200", "E-1"), (dec("-88000"), dec("-88000"), dec("-1060.24"), Some(d(2026, 12, 1))));
    assert_eq!(i("227200", "E-2"), (dec("-32280"), dec("-32280"), dec("-388.92"), Some(d(2026, 12, 1))));
    assert_eq!(i("228100", "AUTH-TAX"), (dec("-14000"), dec("-14000"), dec("-168.67"), Some(d(2026, 12, 7))));
    let ss: Decimal = doc.lines.iter().filter(|l| l.partner.as_deref() == Some("FUND-SS")).map(|l| l.doc).sum();
    assert_eq!(ss, dec("-5040"));
    assert!(doc.lines.iter().filter(|l| l.partner.as_deref() == Some("FUND-SS")).all(|l| l.baseline == Some(d(2026, 12, 15))));
    // The advance is cleared by the recovery.
    assert!(!k.state.open.contains(&adv));
    // PAY-007: the register gives the result's totals per employee and wage type.
    let t = payroll::period_totals(&k.state, "2026-11");
    assert_eq!(t.get(&(s("E-1"), Some(s("BASIC")))), Some(&dec("100000")));
    assert_eq!(t.get(&(s("E-1"), None)), Some(&dec("-88000")));
    assert_eq!(t.get(&(s("E-2"), Some(s("ADV")))), Some(&dec("-5000")));
    assert!(!t.contains_key(&(s("E-1"), Some(s("DAYS")))), "statistical wage types do not post");
}

/// PAY-006, PAY-011: net pay and the third parties' items are paid by the ordinary payment run.
/// Run on 1 Dec (next run 2 Dec): both employees are due (88,000 and 32,280); the tax authority
/// (due 7 Dec) and the fund (15 Dec) wait. Run on 7 Dec (next 16 Dec): tax 14,000 and the fund's
/// 5,040 are paid.
#[test]
fn pay_006_net_pay_and_payees_through_the_payment_run() {
    let mut k = kernel();
    ok(&mut k, &pay(november("R-2026-11", vec![employee_one(), employee_two(None)])));
    let run = |date: Date, next: Date| PaymentRun {
        date,
        next_date: next,
        methods: vec![s("NEFT")],
        doc_type: s("PY"),
        accounts: vec![],
        user_group: None,
    };
    let r1 = run(d(2026, 12, 1), d(2026, 12, 2));
    let p1 = payments::proposal(&k.config, &k.state, &r1).expect("proposal");
    let mut amounts: Vec<(Option<String>, Decimal)> = p1.payments.iter().map(|p| (p.partner.clone(), p.amount)).collect();
    amounts.sort();
    assert_eq!(amounts, vec![(Some(s("E-1")), dec("88000")), (Some(s("E-2")), dec("32280"))]);
    for r in payments::payment_requests(&k.config, &r1, &p1) {
        ok(&mut k, &r);
    }
    assert_eq!(bal(&k, "227200"), Decimal::ZERO);
    let r2 = run(d(2026, 12, 7), d(2026, 12, 16));
    let p2 = payments::proposal(&k.config, &k.state, &r2).expect("proposal");
    let mut amounts: Vec<(Option<String>, Decimal)> = p2.payments.iter().map(|p| (p.partner.clone(), p.amount)).collect();
    amounts.sort();
    assert_eq!(amounts, vec![(Some(s("AUTH-TAX")), dec("14000")), (Some(s("FUND-SS")), dec("5040"))]);
    for r in payments::payment_requests(&k.config, &r2, &p2) {
        ok(&mut k, &r);
    }
    assert_eq!(bal(&k, "228100"), Decimal::ZERO);
    assert_eq!(bal(&k, "111400"), dec("-139320"));
}

/// PAY-010, PAY-012, PAY-013: a recalculation of November posted on 15 Dec (a later posting
/// period) gives employee one 1,10,000 basic, all on CC-100, and 13,000 tax. Only the
/// difference posts: basic CC-100 1,10,000 - 60,000 = +50,000, CC-200 -40,000; overtime 5,000
/// now all on CC-100: +2,000 / -2,000; employer contribution +720 / -720; tax +1,000; net pay
/// 1,15,000 - 13,000 - 1,800 - 200 - 3,000 = 97,000, +9,000 to pay. Employee two is not in the
/// recalculation and keeps his amounts. A second normal run for November is refused.
#[test]
fn pay_010_recalculation_posts_the_difference_in_a_later_period() {
    let mut k = kernel();
    ok(&mut k, &pay(november("R-2026-11", vec![employee_one(), employee_two(None)])));
    let e = refuse(&mut k, &pay(november("R-2026-11B", vec![employee_one()])));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    let mut e1 = employee_one();
    e1.cost = vec![share(Some("CC-100"), None, "100")];
    for x in &mut e1.wages {
        match x.wage_type.as_str() {
            "BASIC" => x.amount = dec("110000"),
            "TAX" => x.amount = dec("13000"),
            "NET" => x.amount = dec("97000"),
            _ => {}
        }
    }
    let retro = PayrollResult { run: s("R-2026-11-RETRO"), date: d(2026, 12, 15), pay_date: d(2026, 12, 20), retro: true, ..november("", vec![e1]) };
    let doc = ok(&mut k, &pay(retro));
    assert_eq!(doc.period, 9);
    assert_eq!(net(&doc), want(&[("550700", "10000"), ("228100", "-1000"), ("227200", "-9000")]));
    assert_eq!(
        by_object(&doc),
        want_obj(&[
            ("550700", "CC-100", "52000"),
            ("550700", "CC-200", "-42000"),
            ("552100", "CC-100", "720"),
            ("552100", "CC-200", "-720"),
            ("228100", "", "-1000"),
            ("227200", "", "-9000"),
        ])
    );
    // Group currency at 85 from 10 Dec: 9,000 / 85 = 105.88.
    assert_eq!(partner_line(&doc, "227200", "E-1"), (dec("-9000"), dec("-9000"), dec("-105.88"), Some(d(2026, 12, 20))));
    let t = payroll::period_totals(&k.state, "2026-11");
    assert_eq!(t.get(&(s("E-1"), Some(s("BASIC")))), Some(&dec("110000")));
    assert_eq!(t.get(&(s("E-1"), None)), Some(&dec("-97000")));
    assert_eq!(t.get(&(s("E-2"), Some(s("BASIC")))), Some(&dec("40000")));
    // The same result again: nothing to post, recorded without value.
    let mut again = employee_one();
    again.cost = vec![share(Some("CC-100"), None, "100")];
    for x in &mut again.wages {
        match x.wage_type.as_str() {
            "BASIC" => x.amount = dec("110000"),
            "TAX" => x.amount = dec("13000"),
            "NET" => x.amount = dec("97000"),
            _ => {}
        }
    }
    let none = ok(&mut k, &pay(PayrollResult { run: s("R-2026-11-RETRO2"), date: d(2026, 12, 16), retro: true, ..november("", vec![again]) }));
    assert!(none.lines.is_empty());
}

/// PAY-015: a payroll run is reversed as one unit, latest run first; the reversal re-opens the
/// advance its recovery cleared and takes the run out of the register.
#[test]
fn pay_015_reversal_of_a_payroll_run() {
    let mut k = kernel();
    let adv = advance(&mut k);
    ok(&mut k, &pay(november("R-2026-11", vec![employee_one(), employee_two(Some(adv.clone()))])));
    let mut e1 = employee_one();
    for x in &mut e1.wages {
        match x.wage_type.as_str() {
            "OT" => x.amount = dec("6000"),
            "NET" => x.amount = dec("89000"),
            _ => {}
        }
    }
    let retro = ok(&mut k, &pay(PayrollResult { run: s("R-RETRO"), date: d(2026, 12, 15), retro: true, ..november("", vec![e1]) }));
    // Overtime +1,000 = 600 / 400; net pay +1,000.
    assert_eq!(net(&retro), want(&[("550700", "1000"), ("227200", "-1000")]));
    let first = payroll::reversal(&k.state, "R-2026-11", d(2026, 12, 20), "02").expect("run");
    let e = refuse(&mut k, &first);
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    let r = payroll::reversal(&k.state, "R-RETRO", d(2026, 12, 20), "02").expect("run");
    ok(&mut k, &r);
    let rev = ok(&mut k, &first);
    assert_eq!(rev.lines.len(), k.state.documents[rev.reverses.as_deref().unwrap_or_default()].lines.len());
    assert!(k.state.open.contains(&adv), "the advance is open again");
    assert!(payroll::period_totals(&k.state, "2026-11").is_empty());
    assert!(k.state.payroll.periods.is_empty());
    for a in ["550700", "551400", "552100", "228100", "227200", "186600"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
    // The period can be posted afresh.
    ok(&mut k, &pay(november("R-2026-11-NEW", vec![employee_one()])));
}

/// PAY-016 and the checks: a payroll in a foreign currency (USD, a branch paid in dollars)
/// translates each line at the posting date: basic 1,000 USD = 83,000 INR; tax 150 = 12,450;
/// net 850 = 70,550. Refused: a net pay that disagrees with the wage types, an unknown wage
/// type, cost shares not adding up to 100 %, an unknown payee, and a company without payroll.
#[test]
fn pay_016_foreign_currency_and_checks() {
    let mut k = kernel();
    let usd = |run: &str, wages: Vec<WageAmount>, cost| PayrollResult {
        run: s(run),
        period: s("US-2026-10"),
        period_end: d(2026, 10, 31),
        date: d(2026, 10, 31),
        pay_date: d(2026, 10, 31),
        currency: s("USD"),
        retro: false,
        employees: vec![EmployeeResult { employee: s("E-1"), partner: None, group: None, cost, wages }],
        text: None,
    };
    let cc = vec![share(Some("CC-100"), None, "100")];
    let doc = ok(&mut k, &pay(usd("US-1", vec![w("BASIC", "1000"), w("TAX", "150")], cc.clone())));
    let rows: Vec<(String, Decimal, Decimal, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    let find = |a: &str| rows.iter().find(|r| r.0 == a).map(|r| (r.1, r.2, r.3));
    assert_eq!(find("550700"), Some((dec("1000"), dec("83000"), dec("1000"))));
    assert_eq!(find("228100"), Some((dec("-150"), dec("-12450"), dec("-150"))));
    assert_eq!(find("227200"), Some((dec("-850"), dec("-70550"), dec("-850"))));

    let oct = |run: &str, wages, cost| PayrollResult { period: s("2026-10"), currency: s("INR"), ..usd(run, wages, cost) };
    let e = refuse(&mut k, &pay(oct("X1", vec![w("BASIC", "1000"), w("NET", "999")], cc.clone())));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &pay(oct("X2", vec![w("PERK", "1000")], cc.clone())));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &pay(oct("X3", vec![w("BASIC", "1000")], vec![share(Some("CC-100"), None, "60")])));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &pay(oct("X4", vec![w("BASIC", "1000"), WageAmount { payee: Some(s("NOBODY")), ..w("TAX", "100") }], cc.clone())));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    // The same period in another currency is refused.
    let e = refuse(&mut k, &pay(PayrollResult { currency: s("INR"), retro: true, ..usd("X5", vec![w("BASIC", "1")], cc.clone()) }));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
    let mut plain = Kernel::new(ledger_kernel::sample::config());
    let e = refuse(&mut plain, &pay(oct("X6", vec![w("BASIC", "1000")], cc)));
    assert!(matches!(e, Rejection::PayrollInvalid(_)), "{e:?}");
}
