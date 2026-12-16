//! Treasury, package TP1: term loans and loans given at amortised cost (Ind AS 109),
//! the treasury spec TRY-012 to TRY-029.

mod try_common;

use ledger_kernel::sample::dec;
use ledger_kernel::treasury::loan::*;
use ledger_kernel::treasury::{self, math, Accrue, TreasuryRequest as T};
use ledger_kernel::*;
use try_common::*;
use rust_decimal::Decimal;

#[allow(clippy::too_many_arguments)]
fn contract(id: &str, product: &str, cur: &str, amount: &str, rate: &str, start: Date, n: u32, repayment: Repayment) -> LoanContract {
    LoanContract {
        id: s(id),
        product: s(product),
        direction: Direction::Borrow,
        partner: Some(s("V-1")),
        currency: s(cur),
        amount: dec(amount),
        rate: dec(rate),
        basis: Basis::Monthly,
        start,
        frequency_months: 1,
        instalments: n,
        moratorium: 0,
        capitalise_moratorium: false,
        repayment,
        withholding_pct: None,
    }
}

fn draw(id: &str, date: Date, amount: &str, fee: &str, bank: &str) -> Request {
    tr(T::LoanDraw(LoanDraw { id: s(id), date, amount: dec(amount), bank: s(bank), fee: dec(fee), charges: vec![], fair_value: None }))
}

fn accrue(id: &str, date: Date) -> Request {
    tr(T::Accrue(Accrue { id: s(id), date }))
}

fn pay(id: &str, date: Date, kind: PayKind) -> Request {
    tr(T::LoanPay(LoanPay { id: s(id), date, bank: s("112800"), kind, penal_rate: None }))
}

const MAY15: Date = Date::new(2026, 5, 15);

/// The worked example of TP1: 1,00,00,000 at 9 % over 12 monthly equal instalments with a
/// processing fee of 1,00,000 kept in the amortised cost.
fn emi_loan() -> Kernel {
    let mut k = kernel();
    let c = ok(&mut k, &tr(T::LoanCreate(contract("TL-1", "TL", "INR", "10000000", "9", MAY15, 12, Repayment::Emi))));
    assert!(c.lines.is_empty(), "the contract is a register record without posting");
    k
}

/// TRY-012, TRY-013, TRY-014, TRY-015, TRY-016, TRY-017, TRY-018: drawdown net of the fee,
/// effective rate from the net proceeds, monthly accrual at the effective rate split into
/// contractual interest and fee amortisation, instalments clearing accrued interest; after the
/// last instalment principal and accrued interest are zero and the interest expense equals the
/// contractual interest plus the fee.
#[test]
fn try_012_emi_loan_at_amortised_cost() {
    let mut k = emi_loan();
    let dr = ok(&mut k, &draw("TL-1", MAY15, "10000000", "100000", "112800"));
    assert_eq!(
        lines(&dr),
        vec![
            (s("112800"), dec("9900000.00"), dec("9900000.00")),
            (s("340700"), dec("-10000000.00"), dec("-10000000.00")),
            (s("340700"), dec("100000.00"), dec("100000.00")),
        ]
    );
    // TRY-018: schedule with equal instalments of 8,74,514.77 and the effective rate per month.
    let (eir, rows) = treasury::loan::loan_schedule(&k.state, "TL-1").unwrap();
    assert_eq!(rows.len(), 12);
    assert_eq!((rows[0].date, rows[0].interest, rows[0].principal), (d(2026, 6, 15), dec("75000.00"), dec("799514.77")));
    assert!(rows[..11].iter().all(|r| r.interest + r.principal == dec("874514.77")));
    assert_eq!((rows[11].interest, rows[11].principal), (dec("6510.04"), dec("868004.70")));
    assert_eq!(eir.round_dp(10), dec("0.0090829845"));

    // TRY-082: the accrual planner lists the loan.
    let jun15 = d(2026, 6, 15);
    assert_eq!(treasury::due_runs(&k.state, jun15), vec![accrue("TL-1", jun15)]);
    let a1 = ok(&mut k, &accrue("TL-1", jun15));
    assert_eq!(net(&a1), want(&[("801910", "89921.55"), ("342800", "-75000.00"), ("340700", "-14921.55")]));
    assert!(treasury::due_runs(&k.state, jun15).is_empty());
    let p1 = ok(&mut k, &pay("TL-1", jun15, PayKind::Instalment));
    assert_eq!(net(&p1), want(&[("342800", "75000.00"), ("340700", "799514.77"), ("112800", "-874514.77")]));
    // Second month: the accrual is the difference to the cumulative effective interest.
    let jul15 = d(2026, 7, 15);
    let a2 = ok(&mut k, &accrue("TL-1", jul15));
    assert_eq!(net(&a2), want(&[("801910", "82795.10"), ("342800", "-69003.64"), ("340700", "-13791.46")]));
    // An instalment before its date is refused.
    let e = refuse(&mut k, &pay("TL-1", d(2026, 7, 14), PayKind::Instalment));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    ok(&mut k, &pay("TL-1", jul15, PayKind::Instalment));
    for m in 2..12 {
        let date = MAY15.add_months(m + 1, Some(15));
        ok(&mut k, &accrue("TL-1", date));
        ok(&mut k, &pay("TL-1", date, PayKind::Instalment));
    }
    assert_eq!(bal(&k, "340700"), Decimal::ZERO);
    assert_eq!(bal(&k, "342800"), Decimal::ZERO);
    assert_eq!(bal(&k, "801910"), dec("494177.21") + dec("100000"));
    assert_eq!(bal(&k, "112800"), dec("9900000") - dec("874514.77") * Decimal::from(11) - dec("874514.74"));
    let e = refuse(&mut k, &pay("TL-1", d(2027, 6, 15), PayKind::Instalment));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-019 (full), TRY-028: repayment in full one month in: the accrual is caught up, principal
/// and accrued interest are paid with a prepayment charge, the unamortised fee goes to interest
/// expense and the loan is closed.
#[test]
fn try_019_full_repayment_writes_off_the_fee() {
    let mut k = emi_loan();
    ok(&mut k, &draw("TL-1", MAY15, "10000000", "100000", "112800"));
    ok(&mut k, &accrue("TL-1", d(2026, 6, 15)));
    ok(&mut k, &pay("TL-1", d(2026, 6, 15), PayKind::Instalment));
    let full = ok(&mut k, &pay("TL-1", d(2026, 7, 15), PayKind::Full { penalty: dec("100000") }));
    assert_eq!(
        net(&full),
        want(&[
            // accrual 82,795.10 + charge 1,00,000 + fee written off 71,286.99
            ("801910", "254082.09"),
            // principal 92,00,485.23 repaid; fee 13,791.46 amortised and 71,286.99 written off
            ("340700", "9115406.78"),
            ("112800", "-9369488.87"),
        ])
    );
    let fee_off: Decimal = full
        .lines
        .iter()
        .filter(|l| l.text.as_deref() == Some("Unamortised transaction costs written off") && l.account == "801910")
        .map(|l| l.doc)
        .sum();
    assert_eq!(fee_off, dec("71286.99"));
    assert_eq!((bal(&k, "340700"), bal(&k, "342800")), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(k.state.treasury.get("TL-1").unwrap().closed, Some(d(2026, 7, 15)));
    let e = refuse(&mut k, &accrue("TL-1", d(2026, 8, 15)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-019 (part): a part prepayment keeps the original effective rate; the carrying amount is
/// set to the present value of the revised flows at that rate and the difference (catch-up) goes
/// to interest. TRY-020: a floating-rate reset solves a new effective rate without posting.
#[test]
fn try_019_part_prepayment_catch_up_and_rate_reset() {
    let mut k = emi_loan();
    ok(&mut k, &draw("TL-1", MAY15, "10000000", "100000", "112800"));
    ok(&mut k, &accrue("TL-1", d(2026, 6, 15)));
    ok(&mut k, &pay("TL-1", d(2026, 6, 15), PayKind::Instalment));
    let (eir0, _) = treasury::loan::loan_schedule(&k.state, "TL-1").unwrap();
    let jul15 = d(2026, 7, 15);
    ok(&mut k, &accrue("TL-1", jul15));
    ok(&mut k, &pay("TL-1", jul15, PayKind::Instalment));
    let before = bal(&k, "340700") + bal(&k, "342800");
    let pre = ok(&mut k, &pay("TL-1", jul15, PayKind::Prepayment { amount: dec("2000000"), penalty: dec("40000") }));
    let (eir1, rows) = treasury::loan::loan_schedule(&k.state, "TL-1").unwrap();
    assert_eq!(eir1, eir0, "B5.4.6: the original effective rate is kept");
    assert_eq!(rows.len(), 10);
    let flows: Vec<(Date, Decimal)> = rows.iter().map(|r| (r.date, r.interest + r.principal)).collect();
    let pv = math::present_value(MAY15, jul15, 1, eir0, &flows).unwrap().round_dp(2);
    // Book carrying amount after the prepayment and before the catch-up.
    let book = -(before + dec("2000000"));
    let adj = pv - book;
    assert!(!adj.is_zero());
    let catch: Vec<(String, Decimal)> = pre
        .lines
        .iter()
        .filter(|l| l.text.as_deref() == Some("Catch-up adjustment (revised cash flows)"))
        .map(|l| (l.account.clone(), l.doc))
        .collect();
    assert_eq!(catch, vec![(s("340700"), -adj), (s("801910"), adj)]);
    assert_eq!(
        lines(&pre)[..4],
        [
            (s("340700"), dec("2000000.00"), dec("2000000.00")),
            (s("112800"), dec("-2000000.00"), dec("-2000000.00")),
            (s("801910"), dec("40000.00"), dec("40000.00")),
            (s("112800"), dec("-40000.00"), dec("-40000.00")),
        ]
    );
    assert_eq!(-(bal(&k, "340700") + bal(&k, "342800")), pv);

    // TRY-020: rate reset to 10 % from 15 Aug: new instalments, new effective rate, no posting
    // beyond the catch-up accrual of the day.
    let aug15 = d(2026, 8, 15);
    ok(&mut k, &accrue("TL-1", aug15));
    ok(&mut k, &pay("TL-1", aug15, PayKind::Instalment));
    let reset = ok(&mut k, &tr(T::LoanRate(LoanRate { id: s("TL-1"), date: aug15, rate: dec("10") })));
    assert!(reset.lines.is_empty());
    let (eir2, rows) = treasury::loan::loan_schedule(&k.state, "TL-1").unwrap();
    assert!(eir2 > eir0);
    let out = -bal(&k, "340700") - dec("100000") + dec("14921.55");
    assert!(out > Decimal::ZERO);
    assert_eq!(rows.len(), 9);
    // First interest of the new rate: outstanding principal x 10 % / 12.
    let principal_out: Decimal = rows.iter().map(|r| r.principal).sum();
    assert_eq!(rows[0].interest, (principal_out * dec("10") / dec("1200")).round_dp(2));
    // After the last instalment everything is zero.
    for m in 4..=12 {
        let date = MAY15.add_months(m, Some(15));
        ok(&mut k, &accrue("TL-1", date));
        ok(&mut k, &pay("TL-1", date, PayKind::Instalment));
    }
    assert_eq!((bal(&k, "340700"), bal(&k, "342800")), (Decimal::ZERO, Decimal::ZERO));
}

/// TRY-022: principal due within twelve months moves to current maturities at the key date and
/// back the next day.
#[test]
fn try_022_current_maturities_reclass() {
    let mut k = kernel();
    let start = d(2027, 3, 15);
    ok(&mut k, &tr(T::LoanCreate(contract("TL-2", "TL", "INR", "3600000", "9", start, 36, Repayment::EqualPrincipal))));
    ok(&mut k, &draw("TL-2", start, "3600000", "0", "112800"));
    let key = d(2027, 3, 31);
    let r = ok(&mut k, &tr(T::LoanReclass(LoanReclass { date: key, ids: vec![] })));
    assert_eq!(net(&r), want(&[("340700", "1200000.00"), ("341400", "-1200000.00")]));
    assert_eq!(r.reverse_on, Some(d(2027, 4, 1)));
    ok(&mut k, &reverse(d(2027, 4, 1), &r.number));
    assert_eq!((bal(&k, "340700"), bal(&k, "341400")), (dec("-3600000"), Decimal::ZERO));
}

/// TRY-021: interest of a moratorium instalment is capitalised into the principal; the
/// repayment rows are computed from the increased principal.
#[test]
fn try_021_moratorium_interest_capitalised() {
    let mut k = kernel();
    let start = d(2026, 6, 15);
    let c = LoanContract {
        moratorium: 1,
        capitalise_moratorium: true,
        ..contract("TL-3", "TL", "INR", "1200000", "12", start, 3, Repayment::EqualPrincipal)
    };
    ok(&mut k, &tr(T::LoanCreate(c)));
    ok(&mut k, &draw("TL-3", start, "1200000", "0", "112800"));
    let (_, rows) = treasury::loan::loan_schedule(&k.state, "TL-3").unwrap();
    let got: Vec<(Decimal, Decimal, bool)> = rows.iter().map(|r| (r.interest, r.principal, r.capitalised)).collect();
    assert_eq!(
        got,
        vec![(dec("12000.00"), Decimal::ZERO, true), (dec("12120.00"), dec("606000.00"), false), (dec("6060.00"), dec("606000.00"), false)]
    );
    let jul15 = d(2026, 7, 15);
    ok(&mut k, &accrue("TL-3", jul15));
    let p = ok(&mut k, &pay("TL-3", jul15, PayKind::Instalment));
    assert_eq!(net(&p), want(&[("342800", "12000.00"), ("340700", "-12000.00")]));
    assert_eq!(bal(&k, "340700"), dec("-1212000"));
}

/// TRY-024, TRY-025: a loan given earns interest income; the borrower deducts withholding tax,
/// recorded as a receivable.
#[test]
fn try_024_loan_given_with_withholding() {
    let mut k = kernel();
    let start = d(2026, 6, 15);
    let c = LoanContract {
        direction: Direction::Lend,
        withholding_pct: Some(dec("10")),
        ..contract("ICD-1", "ICD", "INR", "1000000", "12", start, 6, Repayment::Bullet)
    };
    ok(&mut k, &tr(T::LoanCreate(c)));
    let g = ok(&mut k, &draw("ICD-1", start, "1000000", "0", "112800"));
    assert_eq!(net(&g), want(&[("160610", "1000000.00"), ("112800", "-1000000.00")]));
    let p = ok(&mut k, &pay("ICD-1", d(2026, 7, 15), PayKind::Instalment));
    // Accrual and receipt in one document: interest 10,000, tax 1,000, cash 9,000.
    assert_eq!(net(&p), want(&[("824800", "-10000.00"), ("161800", "1000.00"), ("112800", "9000.00")]));
    assert_eq!(bal(&k, "161200"), Decimal::ZERO);
}

/// TRY-023: a foreign-currency loan is drawn and repaid at the day's rates; principal is
/// relieved at its historical value and the difference is a realised exchange loss.
#[test]
fn try_023_foreign_currency_loan_realised_difference() {
    let mut k = kernel();
    let start = d(2026, 11, 15);
    ok(&mut k, &tr(T::LoanCreate(contract("ECB-1", "TL", "USD", "100000", "6", start, 1, Repayment::Bullet))));
    let dr = ok(&mut k, &draw("ECB-1", start, "100000", "0", "117010"));
    assert_eq!(lines(&dr), vec![(s("117010"), dec("100000.00"), dec("8300000.00")), (s("340700"), dec("-100000.00"), dec("-8300000.00"))]);
    let p = ok(
        &mut k,
        &tr(T::LoanPay(LoanPay { id: s("ECB-1"), date: d(2026, 12, 15), bank: s("117010"), kind: PayKind::Instalment, penal_rate: None })),
    );
    let mut local: Vec<(String, Decimal)> = p.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    local.sort();
    assert_eq!(
        local,
        vec![
            (s("117010"), dec("-8542500.00")),
            (s("330600"), dec("200000.00")),
            (s("340700"), dec("8300000.00")),
            (s("342800"), dec("-42500.00")),
            (s("342800"), dec("42500.00")),
            (s("801910"), dec("42500.00")),
        ]
    );
    assert_eq!((bal(&k, "340700"), bal_doc(&k, "340700")), (Decimal::ZERO, Decimal::ZERO));
}

/// TRY-029: loan events are reversed latest first; TRY-013: drawdowns cannot exceed the
/// sanctioned amount.
#[test]
fn try_029_reversal_latest_first_and_limits() {
    let mut k = emi_loan();
    let e = refuse(&mut k, &draw("TL-1", MAY15, "10000001", "0", "112800"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    ok(&mut k, &draw("TL-1", MAY15, "10000000", "100000", "112800"));
    let jun15 = d(2026, 6, 15);
    let a = ok(&mut k, &accrue("TL-1", jun15));
    let p = ok(&mut k, &pay("TL-1", jun15, PayKind::Instalment));
    let e = refuse(&mut k, &reverse(jun15, &a.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &reverse(jun15, &p.number));
    ok(&mut k, &reverse(jun15, &a.number));
    assert_eq!(bal(&k, "342800"), Decimal::ZERO);
    // The accrual can be posted again after the reversal.
    let again = ok(&mut k, &accrue("TL-1", jun15));
    assert_eq!(net(&again), net(&a));
}

/// TRY-023: month-end valuation of a foreign-currency loan. USD 1,00,000 at 6 % drawn on 15 Nov
/// at 83; half a month's interest USD 250 accrued on 30 Nov at 83 (20,750); valued on 1 Dec at
/// 84: principal 1,00,000 and accrued 250 lose 1 each (1,00,250 unrealised loss). The
/// instalment on 15 Dec at 85 relieves the liability at the valued 84 and realises 1 per
/// dollar again (1,00,250); interest expense 20,750 + 21,250.
#[test]
fn try_023_foreign_currency_loan_month_end_valuation() {
    let mut k = kernel();
    let start = d(2026, 11, 15);
    ok(&mut k, &tr(T::LoanCreate(contract("ECB-2", "TL", "USD", "100000", "6", start, 1, Repayment::Bullet))));
    ok(&mut k, &draw("ECB-2", start, "100000", "0", "117010"));
    let a = ok(&mut k, &accrue("ECB-2", d(2026, 11, 30)));
    assert_eq!(lines(&a), vec![(s("801910"), dec("250.00"), dec("20750.00")), (s("342800"), dec("-250.00"), dec("-20750.00"))]);
    let v = ok(&mut k, &tr(T::Revalue(treasury::Revalue { id: s("ECB-2"), date: d(2026, 12, 1) })));
    let mut got: Vec<(String, Decimal, Decimal)> = lines(&v);
    got.sort();
    assert_eq!(
        got,
        vec![
            (s("330600"), Decimal::ZERO, dec("100250.00")),
            (s("340700"), Decimal::ZERO, dec("-100000.00")),
            (s("342800"), Decimal::ZERO, dec("-250.00")),
        ]
    );
    assert_eq!((bal(&k, "340700"), bal(&k, "342800")), (dec("-8400000"), dec("-21000")));
    // Valuing again on the same date is refused; the valuation is reversed only latest first.
    let e = refuse(&mut k, &tr(T::Revalue(treasury::Revalue { id: s("ECB-2"), date: d(2026, 12, 1) })));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let p = ok(
        &mut k,
        &tr(T::LoanPay(LoanPay { id: s("ECB-2"), date: d(2026, 12, 15), bank: s("117010"), kind: PayKind::Instalment, penal_rate: None })),
    );
    let e = refuse(&mut k, &reverse(d(2026, 12, 15), &v.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    let loss: Decimal = p.lines.iter().filter(|l| l.account == "330600").map(|l| l.local).sum();
    assert_eq!(loss, dec("100250.00"));
    assert_eq!((bal(&k, "340700"), bal(&k, "342800"), bal(&k, "117010")), (Decimal::ZERO, Decimal::ZERO, dec("-242500")));
    assert_eq!((bal(&k, "801910"), bal(&k, "330600")), (dec("42000"), dec("200500")));
}

/// TRY-026: an interest-free loan of 10,00,000 for twelve months is measured at its fair value
/// at 9 % (0.75 % a month): 10,00,000 / 1.0075^12 = 9,14,238.15; the difference 85,761.85 goes
/// to the deferred grant and unwinds as interest: 6,856.79 in the first month, 85,761.85 in
/// total; the repayment of 10,00,000 leaves nothing on the loan.
#[test]
fn try_026_interest_free_loan_at_fair_value() {
    let mut k = kernel();
    ok(&mut k, &tr(T::LoanCreate(contract("SFL-1", "TL", "INR", "1000000", "0", MAY15, 12, Repayment::Bullet))));
    let fair = tr(T::LoanDraw(LoanDraw {
        id: s("SFL-1"),
        date: MAY15,
        amount: dec("1000000"),
        bank: s("112800"),
        fee: Decimal::ZERO,
        charges: vec![],
        fair_value: Some(dec("914238.15")),
    }));
    let g = ok(&mut k, &fair);
    assert_eq!(net(&g), want(&[("112800", "1000000.00"), ("340700", "-914238.15"), ("496300", "-85761.85")]));
    let a = ok(&mut k, &accrue("SFL-1", d(2026, 6, 15)));
    assert_eq!(net(&a), want(&[("801910", "6856.79"), ("340700", "-6856.79")]));
    for m in 1..12u32 {
        ok(&mut k, &pay("SFL-1", MAY15.add_months(m, Some(15)), PayKind::Instalment));
    }
    let last = ok(&mut k, &pay("SFL-1", d(2027, 5, 15), PayKind::Instalment));
    assert_eq!(net(&last).get("112800"), Some(&dec("-1000000.00")));
    assert_eq!((bal(&k, "340700"), bal(&k, "801910")), (Decimal::ZERO, dec("85761.85")));
    // A fair value above the amount is refused.
    ok(&mut k, &tr(T::LoanCreate(contract("SFL-2", "TL", "INR", "1000000", "0", MAY15, 12, Repayment::Bullet))));
    let bad = tr(T::LoanDraw(LoanDraw {
        id: s("SFL-2"),
        date: MAY15,
        amount: dec("1000000"),
        bank: s("112800"),
        fee: Decimal::ZERO,
        charges: vec![],
        fair_value: Some(dec("1000001")),
    }));
    let e = refuse(&mut k, &bad);
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-027: the first instalment of 8,74,514.77 paid ten days late at a penal rate of 2 %:
/// 8,74,514.77 x 2 % x 10 / 365 = 479.19, charged with the instalment (8,74,993.96 paid).
#[test]
fn try_027_penal_interest_on_overdue_instalment() {
    let mut k = emi_loan();
    ok(&mut k, &draw("TL-1", MAY15, "10000000", "100000", "112800"));
    let late =
        tr(T::LoanPay(LoanPay { id: s("TL-1"), date: d(2026, 6, 25), bank: s("112800"), kind: PayKind::Instalment, penal_rate: Some(dec("2")) }));
    let p = ok(&mut k, &late);
    let penal: Vec<(String, Decimal)> =
        p.lines.iter().filter(|l| l.text.as_deref() == Some("Penal interest on overdue instalment")).map(|l| (l.account.clone(), l.doc)).collect();
    assert_eq!(penal, vec![(s("801910"), dec("479.19")), (s("112800"), dec("-479.19"))]);
    let paid: Decimal = p.lines.iter().filter(|l| l.account == "112800").map(|l| l.doc).sum();
    assert_eq!(paid, dec("-874993.96"));
}

/// TRY-035: packing credit 20,00,000 at 8 % for three months drawn against an export order and
/// liquidated from the export proceeds in one bullet: interest 40,000, payment 20,40,000.
#[test]
fn try_035_packing_credit_liquidated_from_export_proceeds() {
    let mut k = kernel();
    let jun1 = d(2026, 6, 1);
    let c = LoanContract { frequency_months: 3, ..contract("PC-1", "TL", "INR", "2000000", "8", jun1, 1, Repayment::Bullet) };
    ok(&mut k, &tr(T::LoanCreate(c)));
    ok(&mut k, &draw("PC-1", jun1, "2000000", "0", "112800"));
    // Export proceeds credited to the bank liquidate the packing credit.
    ok(&mut k, &ledger_kernel::sample::journal("JE", d(2026, 9, 1), "INR", &[("112800", None, "2500000"), ("860500", None, "-2500000")]));
    let p = ok(&mut k, &pay("PC-1", d(2026, 9, 1), PayKind::Instalment));
    assert_eq!(net(&p), want(&[("340700", "2000000.00"), ("801910", "40000.00"), ("112800", "-2040000.00")]));
    assert!(k.state.treasury.get("PC-1").unwrap().loan.as_ref().unwrap().remaining().is_empty());
    assert_eq!(bal(&k, "340700"), Decimal::ZERO);
}

/// Robustness (pre-merge review): instalments and frequency are capped at 1,200 (u32::MAX
/// instalments used to be accepted and the drawdown then built 4.3 x 10^9 dates); loan amounts
/// beyond 10^18 and rates above 1,000 % a year are refused.
#[test]
fn try_robust_loan_terms_amounts_and_rates_refused() {
    let mut k = kernel();
    let base = contract("TL-X", "TL", "INR", "1000000", "9", MAY15, 12, Repayment::Emi);
    for c in [
        LoanContract { instalments: u32::MAX, ..base.clone() },
        LoanContract { instalments: 1201, ..base.clone() },
        LoanContract { frequency_months: u32::MAX, ..base.clone() },
        LoanContract { amount: dec("60000000000000000000000000000"), ..base.clone() },
        LoanContract { rate: dec("1000.01"), ..base.clone() },
        LoanContract { repayment: Repayment::Custom(vec![dec("60000000000000000000000000000")]), ..base.clone() },
    ] {
        let e = refuse(&mut k, &tr(T::LoanCreate(c)));
        assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    }
    // The cap itself is accepted and drawn: the effective rate of a 100-year schedule is
    // solved inside the decimal range.
    ok(&mut k, &tr(T::LoanCreate(LoanContract { instalments: 1200, ..base })));
    ok(&mut k, &draw("TL-X", MAY15, "1000000", "0", "112800"));
}
