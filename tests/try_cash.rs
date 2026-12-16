//! Treasury, package TP5: cash position, liquidity forecast, cash concentration,
//! the treasury spec TRY-001 to TRY-009.

mod try_common;

use ledger_kernel::sample::{self, dec};
use ledger_kernel::treasury::cash::{self, ForecastInput, Memo};
use ledger_kernel::treasury::loan::{Basis, Direction, LoanContract, LoanDraw, Repayment};
use ledger_kernel::treasury::{BankAccountInfo, TreasuryRequest as T};
use ledger_kernel::*;
use try_common::*;
use rust_decimal::Decimal;

const JUN1: Date = Date::new(2026, 6, 1);

fn banks(k: &mut Kernel) {
    k.config.accounts.get_mut("124800").unwrap().open_items = true;
    let info = |grouping: &str, parent: Option<&str>| BankAccountInfo {
        house_bank: s("ICICI"),
        grouping: s(grouping),
        parent: parent.map(s),
        currency: None,
        minimum: Some(dec("100000")),
        target: Some(dec("200000")),
        maximum: Some(dec("500000")),
        clearing_accounts: vec![s("124800")],
        ..Default::default()
    };
    k.config.treasury.bank_accounts.insert(s("112800"), info("INR-OPERATING", Some("111400")));
}

/// TRY-001, TRY-002: the cash position of a bank account is its ledger balance plus the open
/// items of its clearing accounts (a cheque issued and not yet cashed lowers it).
/// TRY-009: concentration moves the balance above the maximum down to the target.
#[test]
fn try_002_cash_position_and_concentration() {
    let mut k = kernel();
    banks(&mut k);
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("112800", None, "900000"), ("860500", None, "-900000")]));
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("600500", None, "10000"), ("124800", None, "-10000")]));
    let p = cash::cash_position(&k.config, &k.state, JUN1);
    assert_eq!((p[0].balance, p[0].expected, p[0].projected), (dec("900000"), dec("-10000"), dec("890000")));
    let moves = cash::concentration(&k.config, &k.state, JUN1).unwrap();
    assert_eq!(moves.len(), 1);
    let doc = ok(&mut k, &moves[0]);
    assert_eq!(net(&doc), want(&[("111400", "700000"), ("112800", "-700000")]));
    assert!(cash::concentration(&k.config, &k.state, JUN1).unwrap().is_empty());
}

/// TRY-009: every sub-account whose balance is at least its minimum transfer amount, or is
/// negative, is brought to its target balance and the head account takes the sum; there is no
/// band around the target any more. Transfers within the tolerance or below the minimum advice
/// amount are dropped; a balance left below the minimum balance is only a warning.
#[test]
fn try_009_concentration_to_target_with_tolerance_and_warnings() {
    let mut k = kernel();
    banks(&mut k);
    let sub = |target: &str, minimum: &str, min_transfer: &str| BankAccountInfo {
        parent: Some(s("111400")),
        target: Some(dec(target)),
        minimum: Some(dec(minimum)),
        min_transfer: Some(dec(min_transfer)),
        tolerance: Some(dec("1000")),
        min_advice: Some(dec("5000")),
        ..Default::default()
    };
    // 112800: 3,00,000 (inside the old 1,00,000-5,00,000 band): 1,00,000 goes to the head.
    k.config.treasury.bank_accounts.insert(s("112800"), sub("200000", "100000", "0"));
    // 114200: overdrawn by 40,000: the head funds it up to its target of zero, whatever the
    // minimum transfer amount.
    k.config.treasury.bank_accounts.insert(s("114200"), sub("0", "0", "100000"));
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("112800", None, "300000"), ("114200", None, "-40000"), ("860500", None, "-260000")]));
    let p = cash::concentration_proposal(&k.config, &k.state, JUN1).unwrap();
    assert_eq!(p.requests.len(), 2);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let mut moved = std::collections::BTreeMap::new();
    for r in &p.requests {
        for (a, v) in net(&ok(&mut k, r)) {
            *moved.entry(a).or_insert(Decimal::ZERO) += v;
        }
    }
    assert_eq!(moved, want(&[("111400", "60000"), ("112800", "-100000"), ("114200", "40000")]));
    // 112800 800 above target: within the tolerance of 1,000. 114200 at 3,000: below its
    // minimum transfer amount. Nothing moves.
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("112800", None, "800"), ("114200", None, "3000"), ("860500", None, "-3800")]));
    assert!(cash::concentration(&k.config, &k.state, JUN1).unwrap().is_empty());
    // Without the tolerance the 800 is still below the minimum advice amount of 5,000.
    k.config.treasury.bank_accounts.insert(s("112800"), BankAccountInfo { tolerance: None, ..sub("200000", "100000", "0") });
    assert!(cash::concentration(&k.config, &k.state, JUN1).unwrap().is_empty());
    // 114200 at 60,000 is below its minimum transfer of 1,00,000: not moved; with a minimum
    // balance of 75,000 it is reported, not funded.
    k.config.treasury.bank_accounts.insert(s("114200"), sub("0", "75000", "100000"));
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("114200", None, "57000"), ("860500", None, "-57000")]));
    let p = cash::concentration_proposal(&k.config, &k.state, JUN1).unwrap();
    assert!(p.requests.is_empty());
    assert_eq!(p.warnings.len(), 1);
    assert!(p.warnings[0].starts_with("114200"), "{:?}", p.warnings);
}

/// TRY-004, TRY-006, TRY-007, TRY-008: the forecast holds the opening balance, loan instalments
/// from the treasury schedule and memo records (expired ones left out), per currency and
/// translated in total.
#[test]
fn try_004_liquidity_forecast() {
    let mut k = kernel();
    banks(&mut k);
    ok(&mut k, &sample::journal("JE", JUN1, "INR", &[("112800", None, "900000"), ("860500", None, "-900000")]));
    let c = LoanContract {
        id: s("TL-9"),
        product: s("TL"),
        direction: Direction::Borrow,
        partner: None,
        currency: s("INR"),
        amount: dec("1200000"),
        rate: dec("12"),
        basis: Basis::Monthly,
        start: JUN1,
        frequency_months: 1,
        instalments: 3,
        moratorium: 0,
        capitalise_moratorium: false,
        repayment: Repayment::EqualPrincipal,
        withholding_pct: None,
    };
    ok(&mut k, &tr(T::LoanCreate(c)));
    ok(
        &mut k,
        &tr(T::LoanDraw(LoanDraw {
            id: s("TL-9"),
            date: JUN1,
            amount: dec("1200000"),
            bank: s("112800"),
            fee: Decimal::ZERO,
            charges: vec![],
            fair_value: None,
        })),
    );
    let memo = |amount: &str, date: Date, expiry: Option<Date>| Memo {
        level: s("Memo"),
        date,
        currency: s("INR"),
        amount: dec(amount),
        expiry,
        text: s("GST payment"),
    };
    let x = ForecastInput {
        from: d(2026, 6, 2),
        to: d(2026, 8, 31),
        bucket_days: 31,
        memos: vec![memo("-150000", d(2026, 6, 20), None), memo("-99", d(2026, 6, 20), Some(JUN1))],
    };
    let f = cash::liquidity_forecast(&k.config, &k.state, &x).unwrap();
    let row = |level: &str| f.rows.iter().find(|r| r.level == level).map(|r| r.buckets.clone()).unwrap();
    assert_eq!(row("Bank balances"), vec![dec("2100000"), Decimal::ZERO, Decimal::ZERO]);
    // 4,00,000 principal + 12,000, 8,000, 4,000 interest on 1 Jul, 1 Aug, 1 Sep (outside).
    assert_eq!(row("Loans"), vec![dec("-412000"), dec("-408000"), Decimal::ZERO]);
    assert_eq!(row("Memo"), vec![dec("-150000"), Decimal::ZERO, Decimal::ZERO]);
    assert_eq!(f.total_local, vec![dec("1538000"), dec("-408000"), Decimal::ZERO]);
}

fn tl9(k: &mut Kernel) {
    let c = LoanContract {
        id: s("TL-9"),
        product: s("TL"),
        direction: Direction::Borrow,
        partner: None,
        currency: s("INR"),
        amount: dec("1200000"),
        rate: dec("12"),
        basis: Basis::Monthly,
        start: JUN1,
        frequency_months: 1,
        instalments: 3,
        moratorium: 0,
        capitalise_moratorium: false,
        repayment: Repayment::EqualPrincipal,
        withholding_pct: None,
    };
    ok(k, &tr(T::LoanCreate(c)));
    let draw =
        LoanDraw { id: s("TL-9"), date: JUN1, amount: dec("1200000"), bank: s("112800"), fee: Decimal::ZERO, charges: vec![], fair_value: None };
    ok(k, &tr(T::LoanDraw(draw)));
}

/// TRY-081: the instalment of TL-9 (4,00,000 principal + 12,000 interest) and a new fixed
/// deposit of 5,00,000 on 1 July with the same bank are settled by one bank line of 9,12,000.
#[test]
fn try_081_netting_of_treasury_flows() {
    use ledger_kernel::treasury::deposit::DepositContract;
    use ledger_kernel::treasury::loan::{LoanPay, PayKind};
    use ledger_kernel::treasury::Netting;
    let mut k = kernel();
    tl9(&mut k);
    let jul1 = d(2026, 7, 1);
    let pay = T::LoanPay(LoanPay { id: s("TL-9"), date: jul1, bank: s("112800"), kind: PayKind::Instalment, penal_rate: None });
    let fd = T::DepositCreate(DepositContract {
        id: s("FD-N"),
        product: s("FD"),
        currency: s("INR"),
        bank: s("112800"),
        principal: dec("500000"),
        rate: dec("7"),
        start: jul1,
        maturity: Some(d(2027, 7, 1)),
        compounding_months: 0,
        withholding_pct: None,
        lien: None,
        face: None,
        payout_months: 0,
    });
    let twice = Netting { date: jul1, bank: s("112800"), requests: vec![pay.clone(), pay.clone()] };
    let e = refuse(&mut k, &tr(T::Net(twice)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "one flow per instrument: {e:?}");
    let n = ok(&mut k, &tr(T::Net(Netting { date: jul1, bank: s("112800"), requests: vec![pay, fd] })));
    let bank: Vec<Decimal> = n.lines.iter().filter(|l| l.account == "112800").map(|l| l.doc).collect();
    assert_eq!(bank, vec![dec("-912000.00")]);
    assert_eq!(net(&n), want(&[("340700", "400000.00"), ("801910", "12000.00"), ("162400", "500000.00"), ("112800", "-912000.00")]));
    assert!(k.state.treasury.get("FD-N").is_ok());
    assert_eq!(k.state.treasury.get("TL-9").unwrap().loan.as_ref().unwrap().paid, 1);
}

/// TRY-003: the position by value date in daily columns: opening balance on day one, the loan
/// instalment of 4,12,000 on 1 July (day 0 of a forecast from 1 July), a memo two days later.
#[test]
fn try_003_daily_value_date_buckets() {
    let mut k = kernel();
    banks(&mut k);
    tl9(&mut k);
    let jul1 = d(2026, 7, 1);
    let memo = Memo { level: s("Memo"), date: d(2026, 7, 3), currency: s("INR"), amount: dec("-50000"), expiry: None, text: s("Customs duty") };
    let f =
        cash::liquidity_forecast(&k.config, &k.state, &ForecastInput { from: jul1, to: d(2026, 7, 3), bucket_days: 1, memos: vec![memo] }).unwrap();
    assert_eq!(f.columns, vec![jul1, d(2026, 7, 2), d(2026, 7, 3)]);
    let row = |level: &str| f.rows.iter().find(|r| r.level == level).map(|r| r.buckets.clone()).unwrap();
    assert_eq!(row("Bank balances"), vec![dec("1200000"), Decimal::ZERO, Decimal::ZERO]);
    assert_eq!(row("Loans"), vec![dec("-412000"), Decimal::ZERO, Decimal::ZERO]);
    assert_eq!(f.total_local, vec![dec("788000"), Decimal::ZERO, dec("-50000")]);
}
