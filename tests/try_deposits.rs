//! Treasury, package TP2: fixed and call deposits, cash-credit interest and limits,
//! the treasury spec TRY-030 to TRY-043 and TRY-011.

mod try_common;

use ledger_kernel::sample::{self, dec};
use ledger_kernel::treasury::cash::{self, OdInterest};
use ledger_kernel::treasury::deposit::*;
use ledger_kernel::treasury::{self, Accrue, CreditLimit, TreasuryRequest as T};
use ledger_kernel::*;
use try_common::*;
use rust_decimal::Decimal;

const APR1: Date = Date::new(2026, 4, 1);

fn fd(id: &str, principal: &str, rate: &str, maturity: Option<Date>, compounding: u32) -> DepositContract {
    DepositContract {
        id: s(id),
        product: s("FD"),
        currency: s("INR"),
        bank: s("112800"),
        principal: dec(principal),
        rate: dec(rate),
        start: APR1,
        maturity,
        compounding_months: compounding,
        withholding_pct: Some(dec("10")),
        lien: None,
        face: None,
        payout_months: 0,
    }
}

fn payout(id: &str, date: Date) -> Request {
    tr(T::DepositInterest(DepositPayout { id: s(id), date }))
}

fn accrue(id: &str, date: Date) -> Request {
    tr(T::Accrue(Accrue { id: s(id), date }))
}

fn close(id: &str, date: Date, premature_rate: Option<&str>, renew: Option<Renewal>) -> Request {
    tr(T::DepositClose(DepositClose { id: s(id), date, bank: s("112800"), premature_rate: premature_rate.map(dec), renew, sale_price: None }))
}

/// TRY-037, TRY-038, TRY-039: placement, quarterly compounding accruals (17,500, 17,806.25 ...),
/// maturity with tax deducted at source recorded as a receivable. The closure on 1 Apr 2027
/// crosses 31 Mar 2027: the tax on that year's interest (7,165.42) and on the last day's
/// (20.48) are booked together (decision 4).
#[test]
fn try_037_fixed_deposit_quarterly_compounding_to_maturity() {
    let mut k = kernel();
    let p = ok(&mut k, &tr(T::DepositCreate(fd("FD-1", "1000000", "7", Some(d(2027, 4, 1)), 3))));
    assert_eq!(net(&p), want(&[("162400", "1000000.00"), ("112800", "-1000000.00")]));
    let q1 = ok(&mut k, &accrue("FD-1", d(2026, 7, 1)));
    assert_eq!(net(&q1), want(&[("163010", "17500.00"), ("825600", "-17500.00")]));
    let q2 = ok(&mut k, &accrue("FD-1", d(2026, 10, 1)));
    assert_eq!(net(&q2), want(&[("163010", "17806.25"), ("825600", "-17806.25")]));
    // TRY-082: the planner lists the deposit for the next key date.
    assert_eq!(treasury::due_runs(&k.state, d(2027, 1, 1)), vec![accrue("FD-1", d(2027, 1, 1))]);
    let q3 = ok(&mut k, &accrue("FD-1", d(2027, 1, 1)));
    assert_eq!(net(&q3), want(&[("163010", "18117.86"), ("825600", "-18117.86")]));
    let m = ok(&mut k, &close("FD-1", d(2027, 4, 1), None, None));
    assert_eq!(
        net(&m),
        want(&[("162400", "-1000000.00"), ("163010", "-53424.11"), ("165400", "7185.90"), ("825600", "-18434.92"), ("112800", "1064673.13")])
    );
    assert_eq!((bal(&k, "162400"), bal(&k, "163010"), bal(&k, "825600")), (Decimal::ZERO, Decimal::ZERO, dec("-71859.03")));
    assert_eq!(bal(&k, "165400"), dec("7185.90"));
    assert!(k.state.treasury.get("FD-1").unwrap().closed.is_some());
}

/// TRY-039 with periodic payouts: 10,00,000 at 7.3 % simple (200 a day), interest paid
/// quarterly, tax deducted at source 10 %. The month-end accruals carry the gross interest and
/// no tax; each payout on its due date books the tax on that quarter's interest and the bank
/// receives the rest; the closure pays the last quarter, its tax split between 31 Mar 2027
/// (1,780) and the last day (20) (decision 4).
#[test]
fn try_039_quarterly_interest_payout_with_tds() {
    let mut k = kernel();
    let c = DepositContract { payout_months: 3, ..fd("FD-Q", "1000000", "7.3", Some(d(2027, 4, 1)), 0) };
    ok(&mut k, &tr(T::DepositCreate(c)));
    // 29, 60, 90 days.
    let a1 = ok(&mut k, &accrue("FD-Q", d(2026, 4, 30)));
    assert_eq!(net(&a1), want(&[("163010", "5800.00"), ("825600", "-5800.00")]));
    let a2 = ok(&mut k, &accrue("FD-Q", d(2026, 5, 31)));
    assert_eq!(net(&a2), want(&[("163010", "6200.00"), ("825600", "-6200.00")]));
    let a3 = ok(&mut k, &accrue("FD-Q", d(2026, 6, 30)));
    assert_eq!(net(&a3), want(&[("163010", "6000.00"), ("825600", "-6000.00")]));
    // Not due yet.
    let e = refuse(&mut k, &payout("FD-Q", d(2026, 6, 30)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    // 1 Jul: 91 days = 18,200 (200 accrued now); tax 1,820; bank 16,380.
    let p1 = ok(&mut k, &payout("FD-Q", d(2026, 7, 1)));
    assert_eq!(net(&p1), want(&[("163010", "-18000.00"), ("165400", "1820.00"), ("825600", "-200.00"), ("112800", "16380.00")]));
    assert_eq!(bal(&k, "163010"), Decimal::ZERO);
    // 31 Jul: 121 days = 24,200; no tax on the accrual.
    let a4 = ok(&mut k, &accrue("FD-Q", d(2026, 7, 31)));
    assert_eq!(net(&a4), want(&[("163010", "6000.00"), ("825600", "-6000.00")]));
    // The planner posts the payout due 1 Oct before the month-end accrual of 31 Oct.
    assert_eq!(treasury::due_runs(&k.state, d(2026, 10, 31)), vec![payout("FD-Q", d(2026, 10, 1)), accrue("FD-Q", d(2026, 10, 31))]);
    // 1 Oct: 183 days = 36,600; quarter 18,400; tax 1,840; bank 16,560.
    let p2 = ok(&mut k, &payout("FD-Q", d(2026, 10, 1)));
    assert_eq!(net(&p2), want(&[("163010", "-6000.00"), ("165400", "1840.00"), ("825600", "-12400.00"), ("112800", "16560.00")]));
    // 1 Jan: 275 days = 55,000; quarter 18,400.
    let p3 = ok(&mut k, &payout("FD-Q", d(2027, 1, 1)));
    assert_eq!(net(&p3), want(&[("165400", "1840.00"), ("825600", "-18400.00"), ("112800", "16560.00")]));
    // The interest due on 1 Apr is paid with the closure.
    let e = refuse(&mut k, &payout("FD-Q", d(2027, 4, 1)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    // 1 Apr: 365 days = 73,000; last quarter 18,000; tax 1,800; bank 10,16,200.
    let m = ok(&mut k, &close("FD-Q", d(2027, 4, 1), None, None));
    assert_eq!(net(&m), want(&[("162400", "-1000000.00"), ("165400", "1800.00"), ("825600", "-18000.00"), ("112800", "1016200.00")]));
    assert_eq!((bal(&k, "163010"), bal(&k, "825600"), bal(&k, "165400")), (Decimal::ZERO, dec("-73000"), dec("7300")));
    assert_eq!(bal(&k, "112800"), dec("-1000000") + dec("16380") + dec("16560") * dec("2") + dec("1016200"));
    // Payouts need simple interest.
    let bad = DepositContract { payout_months: 3, ..fd("FD-B", "1000000", "7", Some(d(2027, 4, 1)), 3) };
    let e = refuse(&mut k, &tr(T::DepositCreate(bad)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-039, tax at source by financial year (s.194A, interest credited or paid, whichever is
/// earlier): a cumulative deposit of 10,00,000 at 7.3 % simple (200 a day) from 1 Oct 2026 to
/// 1 Oct 2027, tax 10 %. The run on 31 Mar 2027 books the tax on that year's interest (181
/// days = 36,200, tax 3,620); the April run carries no tax; maturity taxes the rest (36,800,
/// tax 3,680) and the bank pays 10,00,000 + 73,000 - 7,300.
#[test]
fn try_039_tds_on_interest_credited_each_financial_year() {
    let mut k = kernel();
    let start = d(2026, 10, 1);
    let c = DepositContract { start, ..fd("FD-Y", "1000000", "7.3", Some(d(2027, 10, 1)), 0) };
    ok(&mut k, &tr(T::DepositCreate(c)));
    let feb = ok(&mut k, &accrue("FD-Y", d(2027, 2, 28)));
    assert_eq!(net(&feb), want(&[("163010", "30000.00"), ("825600", "-30000.00")]));
    let mar = ok(&mut k, &accrue("FD-Y", d(2027, 3, 31)));
    assert_eq!(net(&mar), want(&[("163010", "2580.00"), ("165400", "3620.00"), ("825600", "-6200.00")]));
    let apr = ok(&mut k, &accrue("FD-Y", d(2027, 4, 30)));
    assert_eq!(net(&apr), want(&[("163010", "6000.00"), ("825600", "-6000.00")]));
    let m = ok(&mut k, &close("FD-Y", d(2027, 10, 1), None, None));
    assert_eq!(
        net(&m),
        want(&[("162400", "-1000000.00"), ("163010", "-38580.00"), ("165400", "3680.00"), ("825600", "-30800.00"), ("112800", "1065700.00")])
    );
    assert_eq!((bal(&k, "163010"), bal(&k, "165400"), bal(&k, "825600")), (Decimal::ZERO, dec("7300"), dec("-73000")));
}

/// TRY-040: premature withdrawal at a reduced rate reverses the excess interest accrued.
#[test]
fn try_040_premature_withdrawal_reverses_excess_interest() {
    let mut k = kernel();
    ok(&mut k, &tr(T::DepositCreate(fd("FD-2", "1000000", "7", Some(d(2027, 4, 1)), 3))));
    ok(&mut k, &accrue("FD-2", d(2026, 7, 1)));
    ok(&mut k, &accrue("FD-2", d(2026, 10, 1)));
    let c = ok(&mut k, &close("FD-2", d(2026, 10, 1), Some("6"), None));
    // 6 % compounded quarterly for two quarters: 30,225; accrued 35,306.25.
    assert_eq!(
        net(&c),
        want(&[("825600", "5081.25"), ("162400", "-1000000.00"), ("163010", "-35306.25"), ("165400", "3022.50"), ("112800", "1027202.50")])
    );
    assert_eq!((bal(&k, "825600"), bal(&k, "165400"), bal(&k, "163010")), (dec("-30225"), dec("3022.50"), Decimal::ZERO));
    // A reduced rate at maturity is refused.
    let mut k2 = kernel();
    ok(&mut k2, &tr(T::DepositCreate(fd("FD-2", "1000000", "7", Some(d(2027, 4, 1)), 3))));
    let e = refuse(&mut k2, &close("FD-2", d(2027, 4, 1), Some("6"), None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-041, TRY-036: renewal of principal and interest (net of tax) into a new deposit without
/// cash moving.
#[test]
fn try_041_renewal_into_a_new_deposit() {
    let mut k = kernel();
    ok(&mut k, &tr(T::DepositCreate(fd("FD-1", "1000000", "7", Some(d(2027, 4, 1)), 3))));
    let r = ok(&mut k, &close("FD-1", d(2027, 4, 1), None, Some(Renewal { id: s("FD-3"), rate: dec("7.5"), maturity: Some(d(2028, 4, 1)) })));
    assert_eq!(
        net(&r),
        want(&[("162400", "64673.13"), ("163010", "0"), ("165400", "7185.90"), ("825600", "-71859.03")])
            .into_iter()
            .filter(|(_, v)| !v.is_zero())
            .collect()
    );
    let new = k.state.treasury.get("FD-3").unwrap().deposit.clone().unwrap();
    assert_eq!((new.contract.principal, new.contract.rate, new.contract.start), (dec("1064673.13"), dec("7.5"), d(2027, 4, 1)));
    assert_eq!(bal(&k, "112800"), dec("-1000000"));
}

/// TRY-043: a call deposit earns simple interest (actual/365) until it is closed. TRY-042: a
/// deposit under lien counts as margin of the guarantee in the contingent register.
#[test]
fn try_043_call_deposit_and_lien() {
    let mut k = kernel();
    let c = DepositContract { withholding_pct: None, lien: Some(s("BG-9")), ..fd("CALL-1", "500000", "4", None, 0) };
    ok(&mut k, &tr(T::DepositCreate(c)));
    let x = ok(&mut k, &close("CALL-1", d(2026, 6, 30), None, None));
    assert_eq!(net(&x), want(&[("162400", "-500000.00"), ("825600", "-4931.51"), ("112800", "504931.51")]));

    // Lien: a guarantee with a deposit under lien shows the deposit as margin.
    use ledger_kernel::treasury::trade::{Guarantee, GuaranteeKind};
    let g = Guarantee {
        id: s("BG-9"),
        product: s("BG"),
        received: false,
        kind: GuaranteeKind::Performance,
        partner: s("C-1"),
        currency: s("INR"),
        amount: dec("2000000"),
        date: APR1,
        expiry: d(2027, 3, 31),
        claim_until: None,
        margin: Decimal::ZERO,
        commission: Decimal::ZERO,
        charges: vec![],
        bank: None,
    };
    ok(&mut k, &tr(T::GuaranteeIssue(g)));
    ok(&mut k, &tr(T::DepositCreate(DepositContract { lien: Some(s("BG-9")), ..fd("FD-L", "200000", "7", Some(d(2027, 4, 1)), 3) })));
    let reg = treasury::trade::contingent_liabilities(&k.config, &k.state, d(2026, 7, 1));
    assert_eq!(reg.len(), 1);
    assert_eq!((reg[0].id.as_str(), reg[0].amount, reg[0].margin), ("BG-9", dec("2000000"), dec("200000")));
}

fn limits(k: &mut Kernel) {
    k.config.treasury.limits.insert(
        s("114200"),
        CreditLimit {
            bank: s("SBI"),
            limit: dec("1000000"),
            drawing_power: Some(dec("800000")),
            rate: dec("10"),
            penal_rate: Some(dec("2")),
            commitment_rate: Some(dec("0.5")),
            interest_account: s("805700"),
            charges_account: Some(s("621100")),
            valid_to: Some(d(2027, 3, 31)),
        },
    );
}

fn od(from: Date, to: Date) -> Request {
    tr(T::OdInterest(OdInterest { account: s("114200"), from, to, date: to }))
}

/// TRY-030, TRY-031, TRY-032, TRY-033, TRY-034, TRY-011: interest on daily debit balances of a
/// cash-credit account, penal interest above drawing power, commitment charge on the unused
/// limit; a period is never charged twice; utilisation report.
#[test]
fn try_031_cash_credit_interest_from_daily_balances() {
    let mut k = kernel();
    limits(&mut k);
    ok(&mut k, &sample::journal("JE", d(2026, 6, 1), "INR", &[("600500", None, "900000"), ("114200", None, "-900000")]));
    ok(&mut k, &sample::journal("JE", d(2026, 6, 16), "INR", &[("114200", None, "500000"), ("860500", None, "-500000")]));
    let u = cash::limit_utilisation(&k.config, &k.state, d(2026, 6, 15));
    assert_eq!((u[0].utilised, u[0].available, u[0].excess, u[0].expired), (dec("900000"), Decimal::ZERO, dec("100000"), false));
    // 15 days at 9,00,000 (1,00,000 above drawing power), 15 days at 4,00,000:
    // (9,00,000 x 10 % x 15 + 4,00,000 x 10 % x 15 + 1,00,000 x 2 % x 15) / 365 = 5,424.66;
    // commitment (1,00,000 x 15 + 6,00,000 x 15) x 0.5 % / 365 = 143.84.
    let x = ok(&mut k, &od(d(2026, 6, 1), d(2026, 6, 30)));
    assert_eq!(net(&x), want(&[("805700", "5424.66"), ("621100", "143.84"), ("114200", "-5568.50")]));
    let e = refuse(&mut k, &od(d(2026, 6, 30), d(2026, 7, 31)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    // The next month includes the charged interest in the balance; reversing out of order is
    // refused.
    let y = ok(&mut k, &od(d(2026, 7, 1), d(2026, 7, 31)));
    let e = refuse(&mut k, &reverse(d(2026, 7, 31), &x.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &reverse(d(2026, 7, 31), &y.number));
}

fn cp(id: &str) -> DepositContract {
    DepositContract { product: s("CP"), withholding_pct: None, face: Some(dec("1000000")), ..fd(id, "980000", "0", Some(d(2026, 7, 1)), 0) }
}

/// TRY-044: commercial paper of face 10,00,000 bought for 9,80,000 for three months; the
/// discount is accreted at the effective rate e = (10,00,000 / 9,80,000)^(1/3) - 1 =
/// 0.6757 % a month: 6,621.82 to 1 May, 20,000 in total at maturity. A second paper sold on 1
/// June for 9,95,000 against its amortised cost 9,93,288.39 gains 1,711.61.
#[test]
fn try_044_commercial_paper_discount_accreted() {
    let mut k = kernel();
    let p = ok(&mut k, &tr(T::DepositCreate(cp("CP-1"))));
    assert_eq!(net(&p), want(&[("163600", "980000.00"), ("112800", "-980000.00")]));
    let a = ok(&mut k, &accrue("CP-1", d(2026, 5, 1)));
    assert_eq!(net(&a), want(&[("163010", "6621.82"), ("825600", "-6621.82")]));
    let m = ok(&mut k, &close("CP-1", d(2026, 7, 1), None, None));
    assert_eq!(net(&m), want(&[("163600", "-980000.00"), ("163010", "-6621.82"), ("825600", "-13378.18"), ("112800", "1000000.00")]));
    assert_eq!(bal(&k, "825600"), dec("-20000"));

    ok(&mut k, &tr(T::DepositCreate(cp("CP-2"))));
    let sale = tr(T::DepositClose(DepositClose {
        id: s("CP-2"),
        date: d(2026, 6, 1),
        bank: s("112800"),
        premature_rate: None,
        renew: None,
        sale_price: Some(dec("995000")),
    }));
    let x = ok(&mut k, &sale);
    assert_eq!(net(&x), want(&[("163600", "-980000.00"), ("825600", "-13288.39"), ("332400", "-1711.61"), ("112800", "995000.00")]));
    // Before maturity a discount instrument needs a sale price; a deposit has none.
    ok(&mut k, &tr(T::DepositCreate(cp("CP-3"))));
    let e = refuse(&mut k, &close("CP-3", d(2026, 6, 1), None, None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let bad = DepositContract { face: Some(dec("900000")), ..cp("CP-4") };
    let e = refuse(&mut k, &tr(T::DepositCreate(bad)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

fn fund(units: &str, amount: &str, date: Date) -> treasury::fund::FundTrade {
    treasury::fund::FundTrade { id: s("MF-LIQ"), product: s("MF"), date, units: dec(units), amount: dec(amount), bank: s("112800"), charges: vec![] }
}

/// TRY-045: liquid fund units bought 1,000 at 3,000 and 500 at 3,060 (cost 45,30,000); valued at
/// NAV 3,100 (46,50,000: gain 1,20,000 through P&L); 600 units redeemed for 18,72,000 take
/// 40 % of cost (18,12,000) and of the adjustment (48,000): gain 12,000; the last 900 units
/// for 28,17,000 gain 27,000 and close the folio.
#[test]
fn try_045_liquid_fund_units_fvtpl() {
    let mut k = kernel();
    ok(&mut k, &tr(T::FundBuy(fund("1000", "3000000", APR1))));
    let b = ok(&mut k, &tr(T::FundBuy(fund("500", "1530000", d(2026, 5, 1)))));
    assert_eq!(net(&b), want(&[("164200", "1530000.00"), ("112800", "-1530000.00")]));
    let v = ok(&mut k, &tr(T::FundValue(treasury::fund::FundValue { id: s("MF-LIQ"), date: d(2026, 6, 30), nav: dec("3100") })));
    assert_eq!(net(&v), want(&[("164800", "120000.00"), ("332400", "-120000.00")]));
    let r1 = ok(&mut k, &tr(T::FundRedeem(fund("600", "1872000", d(2026, 7, 15)))));
    assert_eq!(net(&r1), want(&[("112800", "1872000.00"), ("164200", "-1812000.00"), ("164800", "-48000.00"), ("332400", "-12000.00")]));
    let e = refuse(&mut k, &tr(T::FundRedeem(fund("901", "2817000", d(2026, 7, 31)))));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let r2 = ok(&mut k, &tr(T::FundRedeem(fund("900", "2817000", d(2026, 7, 31)))));
    assert_eq!(net(&r2), want(&[("112800", "2817000.00"), ("164200", "-2718000.00"), ("164800", "-72000.00"), ("332400", "-27000.00")]));
    assert!(k.state.treasury.get("MF-LIQ").unwrap().closed.is_some());
    assert_eq!((bal(&k, "164200"), bal(&k, "164800"), bal(&k, "332400")), (Decimal::ZERO, Decimal::ZERO, dec("-159000")));
}
