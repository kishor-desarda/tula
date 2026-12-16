//! Employee benefits and share-based payment, the benefits spec (BEN-001 to
//! BEN-024).

mod payroll_common;

use ledger_kernel::benefits::*;
use ledger_kernel::payroll::{EmployeeResult, PayrollRequest, PayrollResult, WageAmount};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use payroll_common::*;
use rust_decimal::Decimal;

fn b(r: BenefitsRequest) -> Request {
    Request::Benefits(Box::new(r))
}

fn accrue(plan: &str, date: Date, balance: &str, key: Option<&str>) -> Request {
    b(BenefitsRequest::Accrue(Accrual {
        plan: s(plan),
        date,
        balance: dec(balance),
        key: key.map(s),
        cost: vec![share(Some("CC-100"), None, "100")],
    }))
}

fn cost(plan: &str, date: Date, f: impl FnOnce(&mut PlanCost)) -> Request {
    let mut c = PlanCost { plan: s(plan), date, ..PlanCost::default() };
    f(&mut c);
    b(BenefitsRequest::Cost(c))
}

fn valuation(plan: &str, date: Date, obligation: &str, assets: &str, ceiling: &str) -> Request {
    b(BenefitsRequest::Remeasure(Valuation { plan: s(plan), date, obligation: dec(obligation), assets: dec(assets), ceiling: dec(ceiling) }))
}

fn grant(id: &str, plan: &str, tranches: &[(Date, &str, &str)], price: &str) -> Request {
    b(BenefitsRequest::Grant(Box::new(Grant {
        id: s(id),
        plan: s(plan),
        date: d(2026, 4, 1),
        tranches: tranches.iter().map(|(v, n, fv)| Tranche { vest: *v, instruments: dec(n), fair_value: dec(fv) }).collect(),
        exercise_price: dec(price),
        employee: Some(s("E-1")),
        cost: vec![share(Some("CC-100"), None, "100")],
    })))
}

fn run(id: &str, date: Date, expected: &[&str], fair_value: &[&str]) -> Request {
    b(BenefitsRequest::Run(ShareRun {
        grant: s(id),
        date,
        expected: expected.iter().map(|x| dec(x)).collect(),
        fair_value: fair_value.iter().map(|x| dec(x)).collect(),
    }))
}

/// BEN-001, BEN-002, BEN-003: the bonus provision of the plan year is brought to the measured
/// balance each month (30 Nov 1,20,000; 31 Dec 2,00,000: +80,000), the bonus of 1,50,000 is
/// paid through payroll in January against the provision (tax 15,000, net 1,35,000), and at the
/// year end the unused 50,000 is written back. Expense for the year 1,20,000 + 80,000 - 50,000
/// = 1,50,000, the amount paid. Leave encashment is accrued per employee (30,000).
#[test]
fn ben_001_short_term_bonus_and_leave() {
    let mut k = kernel();
    let a1 = ok(&mut k, &accrue("BONUS-27", d(2026, 11, 30), "120000", None));
    assert_eq!(by_object(&a1), want_obj(&[("553500", "CC-100", "120000"), ("423600", "", "-120000")]));
    assert!(a1.lines.iter().all(|l| l.assignment.as_deref() == Some("BONUS-27")));
    let a2 = ok(&mut k, &accrue("BONUS-27", d(2026, 12, 31), "200000", None));
    assert_eq!(net(&a2), want(&[("553500", "80000"), ("423600", "-80000")]));
    let w = |t: &str, a: &str| WageAmount { wage_type: s(t), amount: dec(a), cost: vec![], payee: None, item: None };
    let p = ok(
        &mut k,
        &Request::Payroll(Box::new(PayrollRequest::Post(Box::new(PayrollResult {
            run: s("R-2027-01"),
            period: s("2027-01"),
            period_end: d(2027, 1, 31),
            date: d(2027, 1, 31),
            pay_date: d(2027, 2, 1),
            currency: s("INR"),
            retro: false,
            employees: vec![EmployeeResult {
                employee: s("E-1"),
                partner: None,
                group: None,
                cost: vec![share(Some("CC-100"), None, "100")],
                wages: vec![w("BONUS", "150000"), w("TAX", "15000")],
            }],
            text: None,
        })))),
    );
    assert_eq!(net(&p), want(&[("423600", "150000"), ("228100", "-15000"), ("227200", "-135000")]));
    assert!(p.lines.iter().filter(|l| l.account == "423600").all(|l| l.assignment.as_deref() == Some("BONUS-27")));
    let a3 = ok(&mut k, &accrue("BONUS-27", d(2027, 3, 31), "0", None));
    assert_eq!(net(&a3), want(&[("553500", "-50000"), ("423600", "50000")]));
    assert_eq!((bal(&k, "423600"), bal(&k, "553500")), (Decimal::ZERO, dec("150000")));
    let l = ok(&mut k, &accrue("LEAVE", d(2027, 3, 31), "30000", Some("LEAVE-E-1")));
    assert_eq!(net(&l), want(&[("554200", "30000"), ("424800", "-30000")]));
    assert!(l.lines.iter().all(|l| l.assignment.as_deref() == Some("LEAVE-E-1")));
    // A short-term request on a defined benefit plan is refused.
    let e = refuse(&mut k, &accrue("GRAT", d(2027, 3, 31), "1", None));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "{e:?}");
}

/// BEN-004, BEN-005: a defined contribution plan of a foreign branch (USD): the month's
/// contribution of 1,000 USD is expense on CC-100 and an item of the fund due 15 Dec; company
/// currency 1,000 x 83 = 83,000 INR, group currency 1,000 USD.
#[test]
fn ben_004_defined_contribution() {
    let mut k = kernel();
    let c = ok(
        &mut k,
        &b(BenefitsRequest::Contribute(Contribution {
            plan: s("PENSION-US"),
            date: d(2026, 11, 30),
            amount: dec("1000"),
            due: Some(d(2026, 12, 15)),
            cost: vec![share(Some("CC-100"), None, "100")],
        })),
    );
    assert_eq!(c.currency, "USD");
    assert_eq!(by_object(&c), want_obj(&[("552800", "CC-100", "1000"), ("228100", "", "-1000")]));
    assert_eq!(partner_line(&c, "228100", "FUND-SS"), (dec("-1000"), dec("-83000"), dec("-1000"), Some(d(2026, 12, 15))));
    let l = c.lines.iter().find(|l| l.account == "552800").expect("expense");
    assert_eq!((l.local, l.group), (dec("83000"), dec("1000")));
}

/// BEN-006 to BEN-012: a funded defined benefit plan from the actuary's figures. Take-on on 1 Apr
/// 2026: obligation 10,00,000, plan assets 8,00,000. Contribution 1,50,000 to the trust (30 Sep);
/// benefits 90,000 paid from the plan (31 Dec) and 10,000 by the company (15 Jan). Year cost:
/// current service 1,20,000 (CC-100), interest 8 % x 10,00,000 = 80,000, interest on assets
/// 8 % x 8,00,000 = 64,000. Valuation 31 Mar 2027: obligation 11,50,000, assets 9,00,000.
/// Ledger obligation 10,00,000 + 2,00,000 - 90,000 - 10,000 = 11,00,000: actuarial loss 50,000
/// to other comprehensive income; assets 8,00,000 + 1,50,000 - 90,000 + 64,000 = 9,24,000:
/// return below interest 24,000 to other comprehensive income. Settlement on 30 Jun 2027 of
/// an obligation of 50,000 for 45,000 paid: gain 5,000.
#[test]
fn ben_006_defined_benefit_plan() {
    let mut k = kernel();
    ok(
        &mut k,
        &journal_assigned(d(2026, 4, 1), &[("363200", "800000", Some("GRAT")), ("473310", "200000", None), ("361600", "-1000000", Some("GRAT"))]),
    );
    let f = ok(&mut k, &b(BenefitsRequest::Fund(PlanAmount { plan: s("GRAT"), date: d(2026, 9, 30), amount: dec("150000") })));
    assert_eq!(net(&f), want(&[("363200", "150000"), ("228100", "-150000")]));
    assert_eq!(partner_line(&f, "228100", "TRUST").0, dec("-150000"));
    let p1 = ok(
        &mut k,
        &b(BenefitsRequest::Pay(BenefitPaid { plan: s("GRAT"), date: d(2026, 12, 31), amount: dec("90000"), from_assets: true, partner: None })),
    );
    assert_eq!(net(&p1), want(&[("361600", "90000"), ("363200", "-90000")]));
    let p2 = ok(
        &mut k,
        &b(BenefitsRequest::Pay(BenefitPaid {
            plan: s("GRAT"),
            date: d(2027, 1, 15),
            amount: dec("10000"),
            from_assets: false,
            partner: Some(s("E-2")),
        })),
    );
    assert_eq!(net(&p2), want(&[("361600", "10000"), ("227200", "-10000")]));
    let c = ok(
        &mut k,
        &cost("GRAT", d(2027, 3, 31), |c| {
            c.current_service_cost = dec("120000");
            c.interest_cost = dec("80000");
            c.interest_income = dec("64000");
            c.cost = vec![share(Some("CC-100"), None, "100")];
        }),
    );
    assert_eq!(net(&c), want(&[("554900", "120000"), ("807600", "80000"), ("361600", "-200000"), ("363200", "64000"), ("828000", "-64000")]));
    assert_eq!(c.lines.iter().find(|l| l.account == "554900").and_then(|l| l.cost_center.as_deref()), Some("CC-100"));
    let v = ok(&mut k, &valuation("GRAT", d(2027, 3, 31), "1150000", "900000", "0"));
    assert_eq!(net(&v), want(&[("361600", "-50000"), ("492700", "50000"), ("363200", "-24000"), ("493600", "24000")]));
    assert_eq!((bal(&k, "361600"), bal(&k, "363200")), (dec("-1150000"), dec("900000")));
    // An earlier event of the plan is not reversed while a later one exists.
    let e = refuse(&mut k, &sample::reverse(d(2027, 3, 31), &c.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    let st = ok(
        &mut k,
        &b(BenefitsRequest::Settle(Settlement {
            plan: s("GRAT"),
            date: d(2027, 6, 30),
            obligation: dec("50000"),
            assets: Decimal::ZERO,
            paid: dec("45000"),
            partner: Some(s("E-1")),
        })),
    );
    assert_eq!(net(&st), want(&[("361600", "50000"), ("227200", "-45000"), ("556300", "-5000")]));
    ok(&mut k, &sample::reverse(d(2027, 6, 30), &st.number));
    assert_eq!(bal(&k, "556300"), Decimal::ZERO);
}

/// BEN-013, BEN-014: an over-funded plan (obligation 4,00,000, assets 5,00,000) whose surplus
/// is capped: the asset-ceiling effect of 60,000 goes to other comprehensive income; the next
/// period's interest on it (4,800) is finance cost with interest 8 % on the obligation (32,000)
/// and on the assets (40,000); a plan amendment adds past service cost of 10,000 (BEN-008).
#[test]
fn ben_013_asset_ceiling() {
    let mut k = kernel();
    ok(
        &mut k,
        &journal_assigned(d(2026, 4, 1), &[("363200", "500000", Some("GRAT")), ("361600", "-400000", Some("GRAT")), ("473310", "-100000", None)]),
    );
    let v = ok(&mut k, &valuation("GRAT", d(2027, 3, 31), "400000", "500000", "60000"));
    assert_eq!(net(&v), want(&[("364800", "-60000"), ("492700", "60000")]));
    let c = ok(
        &mut k,
        &cost("GRAT", d(2027, 4, 30), |c| {
            c.interest_cost = dec("32000");
            c.interest_income = dec("40000");
            c.ceiling_interest = dec("4800");
            c.past_service_cost = dec("10000");
        }),
    );
    assert_eq!(
        net(&c),
        want(&[("807600", "36800"), ("555600", "10000"), ("361600", "-42000"), ("363200", "40000"), ("828000", "-40000"), ("364800", "-4800")])
    );
}

/// BEN-015, BEN-016: other long-term benefits (long-service awards): service cost 40,000, then
/// the valuation of 46,000 remeasures the obligation through profit or loss (6,000 to the
/// service cost account), never through other comprehensive income; 5,000 paid by the company.
#[test]
fn ben_015_other_long_term_benefits() {
    let mut k = kernel();
    let c = ok(&mut k, &cost("LSA", d(2027, 3, 31), |c| c.current_service_cost = dec("40000")));
    assert_eq!(net(&c), want(&[("557000", "40000"), ("366400", "-40000")]));
    let v = ok(&mut k, &valuation("LSA", d(2027, 3, 31), "46000", "0", "0"));
    assert_eq!(net(&v), want(&[("366400", "-6000"), ("557000", "6000")]));
    let p = ok(
        &mut k,
        &b(BenefitsRequest::Pay(BenefitPaid {
            plan: s("LSA"),
            date: d(2027, 4, 30),
            amount: dec("5000"),
            from_assets: false,
            partner: Some(s("E-1")),
        })),
    );
    assert_eq!(net(&p), want(&[("366400", "5000"), ("227200", "-5000")]));
    assert_eq!(bal(&k, "366400"), dec("-41000"));
}

/// BEN-017 to BEN-021: equity-settled options granted 1 Apr 2026 in two tranches: 1,000
/// vesting 1 Apr 2027 (fair value 120) and 1,000 vesting 1 Apr 2028 (fair value 130); exercise
/// price 100, nominal 10.
/// 30 Sep 2026 (182 days; 365 and 731 days of vesting), 950 expected in each: 120 x 950 x
/// 182/365 = 56,843.84; 130 x 950 x 182/731 = 30,748.29; expense 87,592.13.
/// 31 Mar 2027 (364 days), 900 expected: 1,07,704.11 + 58,259.92 = 1,65,964.03; true-up
/// 78,371.90.
/// 1 Apr 2027, 880 vested in tranche 1: 1,05,600.00 + 57,121.75 = 1,62,721.75; true-up
/// -3,242.28 (forfeitures).
/// Exercise of 300 (30 Jun 2027): cash 30,000, reserve 1,05,600 x 300/880 = 36,000, capital
/// 3,000, premium 63,000. Lapse of 80 vested (30 Sep 2027): reserve 69,600 x 80/580 = 9,600
/// moved to retained earnings.
#[test]
fn ben_017_equity_settled_options() {
    let mut k = kernel();
    let g = ok(&mut k, &grant("G-1", "ESOP", &[(d(2027, 4, 1), "1000", "120"), (d(2028, 4, 1), "1000", "130")], "100"));
    assert!(g.lines.is_empty());
    let r1 = ok(&mut k, &run("G-1", d(2026, 9, 30), &["950", "950"], &[]));
    assert_eq!(by_object(&r1), want_obj(&[("557700", "CC-100", "87592.13"), ("494500", "", "-87592.13")]));
    let r2 = ok(&mut k, &run("G-1", d(2027, 3, 31), &["900", "900"], &[]));
    assert_eq!(net(&r2), want(&[("557700", "78371.90"), ("494500", "-78371.90")]));
    let r3 = ok(&mut k, &run("G-1", d(2027, 4, 1), &["880", "880"], &[]));
    assert_eq!(net(&r3), want(&[("557700", "-3242.28"), ("494500", "3242.28")]));
    let e = refuse(&mut k, &run("G-1", d(2027, 4, 1), &["880", "880"], &[]));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "{e:?}");
    let ex = |tranche: usize, n: &str, date: Date| {
        b(BenefitsRequest::Exercise(Exercise { grant: s("G-1"), date, tranche, instruments: dec(n), amount: Decimal::ZERO }))
    };
    let e = refuse(&mut k, &ex(1, "100", d(2027, 6, 30)));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "tranche 2 has not vested: {e:?}");
    let x = ok(&mut k, &ex(0, "300", d(2027, 6, 30)));
    assert_eq!(net(&x), want(&[("111400", "30000"), ("494500", "36000"), ("452400", "-3000"), ("454800", "-63000")]));
    let e = refuse(&mut k, &ex(0, "600", d(2027, 7, 1)));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "only 580 outstanding: {e:?}");
    let lapse = b(BenefitsRequest::Lapse(Lapse { grant: s("G-1"), date: d(2027, 9, 30), tranche: 0, instruments: dec("80") }));
    let l = ok(&mut k, &lapse);
    assert_eq!(net(&l), want(&[("494500", "9600"), ("473310", "-9600")]));
    // Reserve 60,000 (tranche 1) + 57,121.75 (tranche 2).
    assert_eq!(bal(&k, "494500"), dec("-117121.75"));
    let t = &k.state.benefits.grants["G-1"].tranches;
    assert_eq!((t[0].exercised, t[0].lapsed, t[0].outstanding()), (dec("300"), dec("80"), dec("500")));
    // Latest event first: the first run is not reversed, the lapse is.
    let e = refuse(&mut k, &sample::reverse(d(2027, 9, 30), &r1.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &sample::reverse(d(2027, 9, 30), &l.number));
    assert_eq!(k.state.benefits.grants["G-1"].tranches[0].lapsed, Decimal::ZERO);
    assert_eq!(bal(&k, "494500"), dec("-126721.75"));
}

/// BEN-022 to BEN-024: cash-settled appreciation rights, 500 units vesting 1 Apr 2027, for
/// employee one. 30 Sep 2026, fair value 60, 500 expected: 60 x 500 x 182/365 = 14,958.90.
/// 1 Apr 2027, fair value 70, 480 vested: 33,600; +18,641.10. Settlement of 200 at 75 =
/// 15,000 (31 May): liability 33,600 x 200/480 = 14,000 released, 1,000 expense. 30 Jun 2027,
/// fair value 80 for the 280 outstanding: 22,400 against 19,600 held: +2,800. The 280 lapse
/// (31 Jul): 22,400 written back. Total expense 15,000 = cash paid.
#[test]
fn ben_022_cash_settled_rights() {
    let mut k = kernel();
    ok(&mut k, &grant("S-1", "SAR", &[(d(2027, 4, 1), "500", "50")], "0"));
    let e = refuse(&mut k, &run("S-1", d(2026, 9, 30), &["500"], &[]));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "a cash-settled run needs the fair value: {e:?}");
    let r1 = ok(&mut k, &run("S-1", d(2026, 9, 30), &["500"], &["60"]));
    assert_eq!(by_object(&r1), want_obj(&[("558400", "CC-100", "14958.90"), ("368010", "", "-14958.90")]));
    let r2 = ok(&mut k, &run("S-1", d(2027, 4, 1), &["480"], &["70"]));
    assert_eq!(net(&r2), want(&[("558400", "18641.10"), ("368010", "-18641.10")]));
    let x = ok(
        &mut k,
        &b(BenefitsRequest::Exercise(Exercise { grant: s("S-1"), date: d(2027, 5, 31), tranche: 0, instruments: dec("200"), amount: dec("15000") })),
    );
    assert_eq!(net(&x), want(&[("368010", "14000"), ("558400", "1000"), ("227200", "-15000")]));
    assert_eq!(partner_line(&x, "227200", "E-1").0, dec("-15000"));
    let r3 = ok(&mut k, &run("S-1", d(2027, 6, 30), &["480"], &["80"]));
    assert_eq!(net(&r3), want(&[("558400", "2800"), ("368010", "-2800")]));
    let l = ok(&mut k, &b(BenefitsRequest::Lapse(Lapse { grant: s("S-1"), date: d(2027, 7, 31), tranche: 0, instruments: dec("280") })));
    assert_eq!(net(&l), want(&[("368010", "22400"), ("558400", "-22400")]));
    assert_eq!((bal(&k, "368010"), bal(&k, "558400")), (Decimal::ZERO, dec("15000")));
}

/// Without a benefits configuration every request is refused.
#[test]
fn ben_000_not_configured() {
    let mut k = Kernel::new(ledger_kernel::sample::config());
    let e = refuse(&mut k, &accrue("BONUS-27", d(2026, 11, 30), "1", None));
    assert!(matches!(e, Rejection::BenefitsInvalid(_)), "{e:?}");
}
