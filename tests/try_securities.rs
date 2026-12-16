//! Treasury: securities held as investments (TRY-083), the treasury spec.
//!
//! Debt at amortised cost (effective interest), at FVOCI (recycled) and at FVTPL; equity at
//! FVOCI (reserve to retained earnings) and at FVTPL; purchases with accrued interest and
//! costs, interest runs, coupons, dividends, valuations with expected credit losses, sales, in
//! company currency and in USD (the group currency). The sample company: INR, group currency
//! USD, USD -> INR 83 until 30 Nov 2026, 84 from 1 Dec, 85 from 10 Dec 2026.

mod try_common;

use ledger_kernel::sample::dec;
use ledger_kernel::treasury::security::*;
use ledger_kernel::treasury::{self, Kind, Product, Role, TreasuryRequest as T};
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

fn product(roles: &[(Role, &str)]) -> Product {
    Product { kind: Kind::Security, accounts: roles.iter().map(|(r, a)| (*r, s(a))).collect() }
}

fn kernel3() -> Kernel {
    let mut c = cfg();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, name) in [
        ("136400", "Investments in debt securities"),
        ("136410", "Interest accrued on investments"),
        ("136420", "Investments: fair-value adjustment"),
        ("136430", "Loss allowance on investments at amortised cost"),
        ("136600", "Investments in equity securities"),
        ("136610", "Equity investments: fair-value adjustment"),
        ("395100", "Fair-value reserve (OCI)"),
        ("395200", "Loss allowance on investments at FVOCI (OCI)"),
        ("473310", "Retained earnings"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    for (no, name) in [
        ("762400", "Interest income on investments"),
        ("914900", "Dividend income"),
        ("484000", "Impairment loss on investments"),
        ("230740", "Fair-value reserve recycled"),
        ("230750", "Exchange differences on investments"),
    ] {
        c.accounts.insert(s(no), pl(name));
    }
    use Role::*;
    let common = [(Interest, "762400"), (Gain, "332400"), (Loss, "332700"), (Exchange, "230750"), (Withholding, "165400"), (Charges, "621100")];
    let with = |extra: &[(Role, &str)]| -> Product {
        let mut v: Vec<(Role, &str)> = common.to_vec();
        v.extend_from_slice(extra);
        product(&v)
    };
    let p = &mut c.treasury.products;
    p.insert(s("BOND-AC"), with(&[(Principal, "136400"), (Accrued, "136410"), (Allowance, "136430"), (Impairment, "484000")]));
    p.insert(
        s("BOND-OCI"),
        with(&[
            (Principal, "136400"),
            (Accrued, "136410"),
            (Asset, "136420"),
            (Reserve, "395100"),
            (Allowance, "395200"),
            (Impairment, "484000"),
            (Reclass, "230740"),
        ]),
    );
    p.insert(s("BOND-PL"), with(&[(Principal, "136400"), (Accrued, "136410"), (Asset, "136420")]));
    p.insert(s("EQ-OCI"), with(&[(Principal, "136600"), (Asset, "136610"), (Reserve, "395100"), (Retained, "473310"), (Dividend, "914900")]));
    p.insert(s("EQ-PL"), with(&[(Principal, "136600"), (Asset, "136610"), (Dividend, "914900")]));
    Kernel::new(c)
}

fn terms(coupon: &str, months: u32, maturity: Date) -> DebtTerms {
    DebtTerms { coupon_pct: dec(coupon), coupon_months: months, coupon_anchor: d(2026, 3, 31), maturity }
}

#[allow(clippy::too_many_arguments)]
fn buy(
    id: &str,
    product: &str,
    cur: &str,
    class: SecurityClass,
    m: Measurement,
    debt: Option<DebtTerms>,
    date: Date,
    qty: &str,
    price: &str,
    costs: &str,
    bank: &str,
) -> Request {
    tr(T::SecurityBuy(SecurityBuy {
        id: s(id),
        product: s(product),
        currency: s(cur),
        class,
        measurement: m,
        debt,
        date,
        quantity: dec(qty),
        price: dec(price),
        accrued: None,
        bank: s(bank),
        costs: dec(costs),
    }))
}

fn value(id: &str, date: Date, price: Option<&str>, allowance: Option<&str>) -> Request {
    tr(T::SecurityValue(SecurityValue { id: s(id), date, price: price.map(dec), allowance: allowance.map(dec), stage: None, credit: None }))
}

fn sell(id: &str, date: Date, qty: &str, price: &str, bank: &str, charges: &str) -> Request {
    tr(T::SecuritySell(SecuritySell { id: s(id), date, quantity: dec(qty), price: dec(price), accrued: None, bank: s(bank), charges: dec(charges) }))
}

fn coupon(id: &str, date: Date, withheld: &str) -> Request {
    tr(T::SecurityCoupon(SecurityCoupon { id: s(id), date, bank: s("112800"), withheld: dec(withheld) }))
}

fn accrue(id: &str, date: Date) -> Request {
    tr(T::Accrue(treasury::Accrue { id: s(id), date }))
}

/// (account, document, company, group currency) per line, sorted.
fn lines3(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<(String, Decimal, Decimal, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn rows(x: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<(String, Decimal, Decimal, Decimal)> = x.iter().map(|(a, b, c, g)| (s(a), dec(b), dec(c), dec(g))).collect();
    v.sort();
    v
}

/// Company-currency net per account of a document, accounts sorted.
fn net_local(doc: &Document) -> std::collections::BTreeMap<String, Decimal> {
    let mut m = std::collections::BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

/// TRY-083, debt at amortised cost in company currency. Face 10,00,000, coupon 8 % paid half
/// yearly (40,000 on 30 Sep and 31 Mar; coupon anchor 31 Mar 2026), maturity 31 Mar 2029.
/// Bought on 30 Apr 2026 at 98.50 (9,85,000) plus costs 1,000 and the accrued interest of 30 of
/// 183 days (40,000 x 30 / 183 = 6,557.38): paid 9,92,557.38. The effective rate that discounts
/// the 6 coupons and the redemption to 9,92,557.38 is 0.70031 % a month (8.40 % a year).
/// - 31 May: amortised cost 9,99,508.36 (present value of the flows at the effective rate)
///   = clean 9,86,175.03 + accrued 13,333.33 (61 / 183 days): discount amortised 175.03,
///   coupon accrued 6,775.95, interest income 6,950.98.
/// - 30 Sep: clean 9,87,802.50 (+1,627.47), coupon 40,000 due (+26,666.67): income 28,294.14;
///   the coupon is received net of 4,000 tax deducted (receivable).
/// - 31 Mar 2027: clean 9,90,042.09 (+2,239.59), coupon 40,000 due: income 42,239.59; expected
///   credit loss 5,000 (allowance, impairment loss).
/// - 5 Apr 2027: the coupon of 31 Mar received; 5 days accrued again (1,092.90), clean +55.96:
///   income 1,148.86.
/// - 30 Jun 2027: clean 9,91,097.49 (+999.44), accrued 19,890.71 (91 / 183 days, +18,797.81):
///   income 19,797.25. All sold at 99.00 with the accrued interest: proceeds 9,90,000 +
///   19,890.71; carrying 9,91,097.49 + 19,890.71 - allowance 5,000: gain 3,902.51.
///
/// Over the life the profit (interest 98,430.82 - impairment 5,000 + gain 3,902.51 =
/// 97,333.33) equals the cash received less the cash paid.
#[test]
fn try_083_debt_at_amortised_cost() {
    let mut k = kernel3();
    let t = terms("8", 6, d(2029, 3, 31));
    let apr30 = d(2026, 4, 30);
    let b = ok(
        &mut k,
        &buy("NCD-1", "BOND-AC", "INR", SecurityClass::Debt, Measurement::AmortisedCost, Some(t), apr30, "1000000", "98.50", "1000", "112800"),
    );
    // Group currency USD at 1 / 83 of the company-currency amount.
    assert_eq!(
        lines3(&b),
        rows(&[
            ("136400", "986000.00", "986000.00", "11879.52"),
            ("136410", "6557.38", "6557.38", "79.00"),
            ("112800", "-992557.38", "-992557.38", "-11958.52")
        ])
    );
    let a = ok(&mut k, &accrue("NCD-1", d(2026, 5, 31)));
    assert_eq!(net(&a), want(&[("136400", "175.03"), ("136410", "6775.95"), ("762400", "-6950.98")]));
    let c = ok(&mut k, &coupon("NCD-1", d(2026, 9, 30), "4000"));
    assert_eq!(
        net(&c),
        want(&[("136400", "1627.47"), ("136410", "-13333.33"), ("762400", "-28294.14"), ("165400", "4000.00"), ("112800", "36000.00")])
    );
    // No further coupon is due before 31 Mar 2027.
    let e = refuse(&mut k, &coupon("NCD-1", d(2026, 10, 31), "0"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let v = ok(&mut k, &value("NCD-1", d(2027, 3, 31), None, Some("5000")));
    assert_eq!(
        net(&v),
        want(&[("136400", "2239.59"), ("136410", "40000.00"), ("762400", "-42239.59"), ("136430", "-5000.00"), ("484000", "5000.00")])
    );
    let c2 = ok(&mut k, &coupon("NCD-1", d(2027, 4, 5), "0"));
    assert_eq!(net(&c2), want(&[("136400", "55.96"), ("136410", "-38907.10"), ("762400", "-1148.86"), ("112800", "40000.00")]));
    // Events are not back-dated.
    let e = refuse(&mut k, &accrue("NCD-1", d(2027, 4, 1)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &sell("NCD-1", d(2027, 6, 30), "1000001", "99", "112800", "0"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let x = ok(&mut k, &sell("NCD-1", d(2027, 6, 30), "1000000", "99", "112800", "0"));
    assert_eq!(
        net(&x),
        want(&[
            ("136400", "-990098.05"),
            ("136410", "-1092.90"),
            ("762400", "-19797.25"),
            ("136430", "5000.00"),
            ("112800", "1009890.71"),
            ("332400", "-3902.51"),
        ])
    );
    assert!(k.state.treasury.get("NCD-1").unwrap().closed.is_some());
    for a in ["136400", "136410", "136430"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
    let profit = -(bal(&k, "762400") + bal(&k, "484000") + bal(&k, "332400"));
    assert_eq!(profit, dec("97333.33"));
    assert_eq!(bal(&k, "112800") + bal(&k, "165400"), profit);
}

/// TRY-083, debt at FVOCI in USD (all three currencies: INR company, USD group = document).
/// Face USD 1,00,000, coupon 6 % yearly on 31 Mar, maturity 31 Mar 2029. Bought 31 Aug 2026 at
/// 97.00 with 153 / 365 days accrued (6,000 x 153 / 365 = 2,515.07) at 83: 99,515.07 =
/// 82,59,750.81. Effective rate 0.58784 % a month.
/// - 30 Nov (83), price 98.00, allowance 500: clean 97,269.41 (+269.41 = 22,361.03), accrued
///   4,010.96 (+1,495.89 = 1,24,158.87), income 1,765.30 = 1,46,519.90; allowance 500 =
///   41,500 in OCI against the impairment loss; fair value 98,000 - 97,269.41 = 730.59 =
///   60,638.97 to the reserve.
/// - 31 Dec (85), price 96.50, allowance 800: clean +85.78 (7,291.30), accrued +509.59
///   (43,315.15), income 595.37 (50,606.45); amortised cost and accrued at 85: principal
///   97,355.19 x 85 = 82,75,191.15 against 80,80,652.33 (+1,94,538.82), accrued 4,520.55 x 85
///   = 3,84,246.75 against 3,76,224.83 (+8,021.92): exchange gain 2,02,560.74 in profit or loss;
///   allowance +300 (25,500); fair value 96,500 = 82,02,500 less amortised cost 82,75,191.15
///   less the adjustment 60,638.97: -1,33,330.12 (USD -1,585.78) to the reserve.
/// - 31 Jan 2027 (85), all sold at 97.25: clean +89.27 (7,587.95), accrued +509.59
///   (43,315.15), income 598.86 (50,903.10); fair value 97,250 brings the adjustment to
///   -194.46 (+660.73 = 56,162.05); proceeds 97,250 + accrued 5,030.14 = 1,02,280.14 =
///   86,93,811.90 equal the carrying amount (no result); the reserve (debit 16,529.10) and the
///   allowance in OCI (credit 67,000) are recycled to profit or loss.
///
/// Profit over the life (interest 2,48,029.45 - impairment 67,000 + exchange 2,02,560.74 +
/// recycled 50,470.90 = 4,34,061.09) equals the rupees received less the rupees paid.
#[test]
fn try_083_debt_at_fvoci_in_foreign_currency() {
    let mut k = kernel3();
    let t = terms("6", 12, d(2029, 3, 31));
    let b =
        ok(&mut k, &buy("UST-1", "BOND-OCI", "USD", SecurityClass::Debt, Measurement::Fvoci, Some(t), d(2026, 8, 31), "100000", "97", "0", "117010"));
    assert_eq!(
        lines3(&b),
        rows(&[
            ("136400", "97000.00", "8051000.00", "97000.00"),
            ("136410", "2515.07", "208750.81", "2515.07"),
            ("117010", "-99515.07", "-8259750.81", "-99515.07"),
        ])
    );
    let v1 = ok(&mut k, &value("UST-1", d(2026, 11, 30), Some("98"), Some("500")));
    assert_eq!(
        lines3(&v1),
        rows(&[
            ("136400", "269.41", "22361.03", "269.41"),
            ("136410", "1495.89", "124158.87", "1495.89"),
            ("762400", "-1765.30", "-146519.90", "-1765.30"),
            ("395200", "-500.00", "-41500.00", "-500.00"),
            ("484000", "500.00", "41500.00", "500.00"),
            ("136420", "730.59", "60638.97", "730.59"),
            ("395100", "-730.59", "-60638.97", "-730.59"),
        ])
    );
    let v2 = ok(&mut k, &value("UST-1", d(2026, 12, 31), Some("96.50"), Some("800")));
    assert_eq!(
        lines3(&v2),
        rows(&[
            ("136400", "85.78", "7291.30", "85.78"),
            ("136410", "509.59", "43315.15", "509.59"),
            ("762400", "-595.37", "-50606.45", "-595.37"),
            ("136400", "0.00", "194538.82", "0.00"),
            ("136410", "0.00", "8021.92", "0.00"),
            ("230750", "0.00", "-202560.74", "0.00"),
            ("395200", "-300.00", "-25500.00", "-300.00"),
            ("484000", "300.00", "25500.00", "300.00"),
            ("136420", "-1585.78", "-133330.12", "-1585.78"),
            ("395100", "1585.78", "133330.12", "1585.78"),
        ])
    );
    let x = ok(&mut k, &sell("UST-1", d(2027, 1, 31), "100000", "97.25", "117010", "0"));
    assert_eq!(
        lines3(&x),
        rows(&[
            ("136400", "89.27", "7587.95", "89.27"),
            ("136410", "509.59", "43315.15", "509.59"),
            ("762400", "-598.86", "-50903.10", "-598.86"),
            ("136420", "660.73", "56162.05", "660.73"),
            ("395100", "-660.73", "-56162.05", "-660.73"),
            ("136400", "-97444.46", "-8282779.10", "-97444.46"),
            ("136410", "-5030.14", "-427561.90", "-5030.14"),
            ("136420", "194.46", "16529.10", "194.46"),
            ("117010", "102280.14", "8693811.90", "102280.14"),
            ("395100", "-194.46", "-16529.10", "-194.46"),
            ("230740", "194.46", "16529.10", "194.46"),
            ("395200", "800.00", "67000.00", "800.00"),
            ("230740", "-800.00", "-67000.00", "-800.00"),
        ])
    );
    for a in ["136400", "136410", "136420", "395100", "395200"] {
        assert_eq!((bal(&k, a), bal_doc(&k, a)), (Decimal::ZERO, Decimal::ZERO), "{a}");
    }
    let profit = -(bal(&k, "762400") + bal(&k, "484000") + bal(&k, "230750") + bal(&k, "230740"));
    assert_eq!(profit, dec("434061.09"));
    assert_eq!(bal(&k, "117010"), profit);
}

/// TRY-083, debt at FVTPL: face 5,00,000, 7 % half yearly (17,500), maturity 31 Mar 2028;
/// bought 31 May 2026 at 101.00 (5,05,000) with 61 / 183 days accrued (5,833.33); costs 500
/// expensed. 30 Jun at 100.60: coupon accrued to 91 days (8,702.19, +2,868.86 income), fair
/// value 5,03,000: loss 2,000. 31 Jul: half sold at 100.80: coupon accrued to 122 days
/// (11,666.67, +2,964.48); fair value of the whole 5,04,000: gain 1,000; half the cost
/// (2,52,500), accrued (5,833.34) and adjustment (-500) leave for 2,52,000 + 5,833.34; no
/// further result.
#[test]
fn try_083_debt_at_fvtpl() {
    let mut k = kernel3();
    let t = terms("7", 6, d(2028, 3, 31));
    let b = ok(
        &mut k,
        &buy("CP-B", "BOND-PL", "INR", SecurityClass::Debt, Measurement::Fvtpl, Some(t), d(2026, 5, 31), "500000", "101", "500", "112800"),
    );
    assert_eq!(net(&b), want(&[("136400", "505000.00"), ("136410", "5833.33"), ("621100", "500.00"), ("112800", "-511333.33")]));
    let v = ok(&mut k, &value("CP-B", d(2026, 6, 30), Some("100.60"), None));
    assert_eq!(net(&v), want(&[("136410", "2868.86"), ("762400", "-2868.86"), ("136420", "-2000.00"), ("332700", "2000.00")]));
    // A loss allowance is for debt at amortised cost or FVOCI.
    let e = refuse(&mut k, &value("CP-B", d(2026, 6, 30), Some("100.60"), Some("10")));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let x = ok(&mut k, &sell("CP-B", d(2026, 7, 31), "250000", "100.80", "112800", "0"));
    assert_eq!(
        net(&x),
        want(&[
            ("136410", "-2868.86"),
            ("762400", "-2964.48"),
            ("136420", "1500.00"),
            ("332400", "-1000.00"),
            ("136400", "-252500.00"),
            ("112800", "257833.34")
        ])
    );
    assert_eq!((bal(&k, "136400"), bal(&k, "136410"), bal(&k, "136420")), (dec("252500"), dec("5833.33"), dec("-500")));
    assert!(k.state.treasury.get("CP-B").unwrap().closed.is_none());
    // The accrual planner lists the open debt holding.
    assert!(treasury::due_runs(&k.state, d(2026, 8, 31)).contains(&accrue("CP-B", d(2026, 8, 31))));
}

/// TRY-083, equity at FVOCI in USD. 1,000 shares bought 30 Sep 2026 at 50.00 + costs 100 at 83
/// (50,100 = 41,58,300). 30 Nov at 55.00 (83): fair value 55,000 = 45,65,000, adjustment
/// 4,900 = 4,06,700 to the reserve. 1 Dec: 500 more at 54.00 (84): 27,000 = 22,68,000 (moving
/// average). 5 Dec: dividend 750 less 75 tax deducted at 84 (63,000) to profit or loss. 15 Dec
/// (85): 600 shares sold at 60.00 (36,000 = 30,60,000): first all 1,500 shares at 90,000 =
/// 76,50,000 (cost 77,100 = 64,26,300, adjustment 4,900 = 4,06,700): +8,000 = 8,17,000 to the
/// reserve (price and rate); then 40 % of cost (30,840 = 25,70,520) and adjustment (5,160 =
/// 4,89,480) leave against the proceeds, no result; 40 % of the reserve (4,89,480) moves to
/// retained earnings, not to profit or loss; costs of sale 20 = 1,700 expensed.
#[test]
fn try_083_equity_at_fvoci_in_foreign_currency() {
    let mut k = kernel3();
    let eq = |date: Date, qty: &str, price: &str, costs: &str| {
        buy("EQ-1", "EQ-OCI", "USD", SecurityClass::Equity, Measurement::Fvoci, None, date, qty, price, costs, "117010")
    };
    let b = ok(&mut k, &eq(d(2026, 9, 30), "1000", "50", "100"));
    assert_eq!(lines3(&b), rows(&[("136600", "50100.00", "4158300.00", "50100.00"), ("117010", "-50100.00", "-4158300.00", "-50100.00")]));
    let v = ok(&mut k, &value("EQ-1", d(2026, 11, 30), Some("55"), None));
    assert_eq!(lines3(&v), rows(&[("136610", "4900.00", "406700.00", "4900.00"), ("395100", "-4900.00", "-406700.00", "-4900.00")]));
    let top = ok(&mut k, &eq(d(2026, 12, 1), "500", "54", "0"));
    assert_eq!(lines3(&top), rows(&[("136600", "27000.00", "2268000.00", "27000.00"), ("117010", "-27000.00", "-2268000.00", "-27000.00")]));
    let dv =
        tr(T::SecurityDividend(SecurityDividend { id: s("EQ-1"), date: d(2026, 12, 5), amount: dec("750"), bank: s("117010"), withheld: dec("75") }));
    let dv = ok(&mut k, &dv);
    assert_eq!(
        lines3(&dv),
        rows(&[("165400", "75.00", "6300.00", "75.00"), ("117010", "675.00", "56700.00", "675.00"), ("914900", "-750.00", "-63000.00", "-750.00")])
    );
    // Equity has no coupon and no interest run.
    let e = refuse(&mut k, &accrue("EQ-1", d(2026, 12, 6)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let x = ok(&mut k, &sell("EQ-1", d(2026, 12, 15), "600", "60", "117010", "20"));
    assert_eq!(
        lines3(&x),
        rows(&[
            ("136610", "8000.00", "817000.00", "8000.00"),
            ("395100", "-8000.00", "-817000.00", "-8000.00"),
            ("136600", "-30840.00", "-2570520.00", "-30840.00"),
            ("136610", "-5160.00", "-489480.00", "-5160.00"),
            ("117010", "36000.00", "3060000.00", "36000.00"),
            ("395100", "5160.00", "489480.00", "5160.00"),
            ("473310", "-5160.00", "-489480.00", "-5160.00"),
            ("621100", "20.00", "1700.00", "20.00"),
            ("117010", "-20.00", "-1700.00", "-20.00"),
        ])
    );
    assert_eq!((bal_doc(&k, "136600"), bal(&k, "136600")), (dec("46260"), dec("3855780")));
    assert_eq!((bal_doc(&k, "136610"), bal(&k, "136610")), (dec("7740"), dec("734220")));
    assert_eq!((bal_doc(&k, "395100"), bal(&k, "395100")), (dec("-7740"), dec("-734220")));
    // Nothing of the fair-value change reached profit or loss.
    assert_eq!((bal(&k, "332400"), bal(&k, "332700"), bal(&k, "230750")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    // Equity is never at amortised cost; a holding in another measurement is refused.
    let e = refuse(
        &mut k,
        &buy("EQ-2", "EQ-OCI", "USD", SecurityClass::Equity, Measurement::AmortisedCost, None, d(2026, 12, 15), "1", "1", "0", "117010"),
    );
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &buy("EQ-1", "EQ-OCI", "USD", SecurityClass::Equity, Measurement::Fvtpl, None, d(2026, 12, 15), "1", "1", "0", "117010"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-083, equity at FVTPL in company currency: 200 shares at 1,000 with costs 400 expensed;
/// valued at 1,100 (gain 20,000); dividend 2,000; all sold at 1,050: the fair value falls by
/// 10,000 (loss) and the holding leaves at 2,10,000 against the proceeds; the sale document
/// can be reversed (latest event) and posted again.
#[test]
fn try_083_equity_at_fvtpl() {
    let mut k = kernel3();
    let b = ok(&mut k, &buy("EQ-T", "EQ-PL", "INR", SecurityClass::Equity, Measurement::Fvtpl, None, d(2026, 6, 1), "200", "1000", "400", "112800"));
    assert_eq!(net(&b), want(&[("136600", "200000.00"), ("621100", "400.00"), ("112800", "-200400.00")]));
    let v = ok(&mut k, &value("EQ-T", d(2026, 6, 30), Some("1100"), None));
    assert_eq!(net(&v), want(&[("136610", "20000.00"), ("332400", "-20000.00")]));
    let dv = ok(
        &mut k,
        &tr(T::SecurityDividend(SecurityDividend {
            id: s("EQ-T"),
            date: d(2026, 7, 10),
            amount: dec("2000"),
            bank: s("112800"),
            withheld: Decimal::ZERO,
        })),
    );
    assert_eq!(net(&dv), want(&[("112800", "2000.00"), ("914900", "-2000.00")]));
    let x = ok(&mut k, &sell("EQ-T", d(2026, 7, 31), "200", "1050", "112800", "0"));
    assert_eq!(net_local(&x), want(&[("136610", "-20000.00"), ("332700", "10000.00"), ("136600", "-200000.00"), ("112800", "210000.00")]));
    assert!(k.state.treasury.get("EQ-T").unwrap().closed.is_some());
    ok(&mut k, &reverse(d(2026, 7, 31), &x.number));
    assert!(k.state.treasury.get("EQ-T").unwrap().closed.is_none());
    let again = ok(&mut k, &sell("EQ-T", d(2026, 7, 31), "200", "1050", "112800", "0"));
    assert_eq!(net(&again), net(&x));
    assert_eq!((bal(&k, "136600"), bal(&k, "136610")), (Decimal::ZERO, Decimal::ZERO));
}

fn credit(id: &str, date: Date, price: Option<&str>, stage: Option<CreditStage>, pd_12m: &str, pd_life: Option<&str>, lgd: &str) -> Request {
    tr(T::SecurityValue(SecurityValue {
        id: s(id),
        date,
        price: price.map(dec),
        allowance: None,
        stage,
        credit: Some(CreditRisk { pd_12m_pct: dec(pd_12m), pd_lifetime_pct: pd_life.map(dec), lgd_pct: dec(lgd), ead: None }),
    }))
}

fn stage_of(k: &Kernel, id: &str) -> CreditStage {
    k.state.treasury.get(id).unwrap().security.as_ref().unwrap().stage
}

/// TRY-085, calculated expected credit losses and interest on credit-impaired debt at amortised
/// cost (the bond of `try_083_debt_at_amortised_cost`: face 10,00,000, 8 % half yearly,
/// bought 30 Apr 2026 for 9,92,557.38). The allowance is exposure (the gross carrying amount)
/// x probability of default x loss given default:
/// - 31 May, stage 1: interest as before (6,950.98); gross 9,99,508.36 x 2 % x 45 % = 8,995.58.
/// - 30 Jun, to stage 2: interest 6,999.66 on the gross amount; 10,06,508.02 x 10 % (lifetime)
///   x 45 % = 45,292.86 (+36,297.28).
/// - 31 Jul, to stage 3: interest 7,048.68 still gross (stage 2 up to the date); 10,13,556.70 x
///   60 % x 45 % = 2,73,660.31 (+2,28,367.45).
/// - 31 Aug, stage 3: the gross amount accrues 7,098.04; the part on the allowance, 7,098.04 x
///   2,73,660.31 / 10,13,556.70 = 1,916.47, is not recognised: income 5,181.57, the allowance
///   grows by 1,916.47.
/// - 30 Sep: coupon 40,000 received; gross interest 7,147.76, not recognised 1,929.90 (on the
///   allowance of 2,75,576.78 and the gross 10,20,654.74).
/// - 31 Oct: interest to the date still stage 3 (6,917.68, not recognised 1,943.41); back to
///   stage 2 with an entered allowance of 1,50,000 (release 1,29,450.09).
/// - 30 Nov, stage 2: interest 6,966.13 on the gross amount again.
#[test]
fn try_085_credit_impaired_debt_at_amortised_cost() {
    let mut k = kernel3();
    let t = terms("8", 6, d(2029, 3, 31));
    ok(
        &mut k,
        &buy(
            "NCD-3",
            "BOND-AC",
            "INR",
            SecurityClass::Debt,
            Measurement::AmortisedCost,
            Some(t),
            d(2026, 4, 30),
            "1000000",
            "98.50",
            "1000",
            "112800",
        ),
    );
    let m = ok(&mut k, &credit("NCD-3", d(2026, 5, 31), None, None, "2", None, "45"));
    assert_eq!(net(&m), want(&[("136400", "175.03"), ("136410", "6775.95"), ("762400", "-6950.98"), ("136430", "-8995.58"), ("484000", "8995.58")]));
    assert_eq!(stage_of(&k, "NCD-3"), CreditStage::TwelveMonth);
    // Stage 2 needs the lifetime probability of default; an allowance is entered or calculated.
    let e = refuse(&mut k, &credit("NCD-3", d(2026, 6, 30), None, Some(CreditStage::Lifetime), "2", None, "45"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let both = SecurityValue {
        id: s("NCD-3"),
        date: d(2026, 6, 30),
        price: None,
        allowance: Some(dec("1")),
        stage: None,
        credit: Some(CreditRisk { pd_12m_pct: dec("1"), pd_lifetime_pct: None, lgd_pct: dec("1"), ead: None }),
    };
    let e = refuse(&mut k, &tr(T::SecurityValue(both)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let j = ok(&mut k, &credit("NCD-3", d(2026, 6, 30), None, Some(CreditStage::Lifetime), "2", Some("10"), "45"));
    assert_eq!(
        net(&j),
        want(&[("136400", "442.28"), ("136410", "6557.38"), ("762400", "-6999.66"), ("136430", "-36297.28"), ("484000", "36297.28")])
    );
    assert_eq!(stage_of(&k, "NCD-3"), CreditStage::Lifetime);
    let jl = ok(&mut k, &credit("NCD-3", d(2026, 7, 31), None, Some(CreditStage::CreditImpaired), "30", Some("60"), "45"));
    assert_eq!(
        net(&jl),
        want(&[("136400", "272.72"), ("136410", "6775.96"), ("762400", "-7048.68"), ("136430", "-228367.45"), ("484000", "228367.45")])
    );
    let a = ok(&mut k, &accrue("NCD-3", d(2026, 8, 31)));
    assert_eq!(net(&a), want(&[("136400", "322.09"), ("136410", "6775.95"), ("762400", "-5181.57"), ("136430", "-1916.47")]));
    let c = ok(&mut k, &coupon("NCD-3", d(2026, 9, 30), "0"));
    assert_eq!(
        net(&c),
        want(&[("136400", "590.38"), ("136410", "-33442.62"), ("762400", "-5217.86"), ("136430", "-1929.90"), ("112800", "40000.00")])
    );
    let cure = SecurityValue {
        id: s("NCD-3"),
        date: d(2026, 10, 31),
        price: None,
        allowance: Some(dec("150000")),
        stage: Some(CreditStage::Lifetime),
        credit: None,
    };
    let o = ok(&mut k, &tr(T::SecurityValue(cure)));
    assert_eq!(
        net(&o),
        want(&[("136400", "104.49"), ("136410", "6813.19"), ("762400", "-4974.27"), ("136430", "127506.68"), ("484000", "-129450.09")])
    );
    assert_eq!(stage_of(&k, "NCD-3"), CreditStage::Lifetime);
    let n = ok(&mut k, &accrue("NCD-3", d(2026, 11, 30)));
    assert_eq!(net(&n), want(&[("136400", "372.73"), ("136410", "6593.40"), ("762400", "-6966.13")]));
    assert_eq!(bal(&k, "136430"), dec("-150000"));
}

/// TRY-085, credit-impaired debt at FVOCI in USD (the bond of
/// `try_083_debt_at_fvoci_in_foreign_currency`, all three currencies). 30 Nov (83): straight
/// to stage 3; allowance 1,01,280.37 x 40 % x 50 % = 20,256.07 (16,81,253.81) in OCI against the
/// impairment loss. 31 Dec (85): of the gross interest 595.37, 595.37 x 20,256.07 / 1,01,280.37
/// = 119.07 (10,120.95) is not recognised and goes to the allowance in OCI; the exchange
/// difference and the fair-value reserve are as without the impairment. 31 Jan: sold; interest
/// 598.86, of which 119.77 (10,180.45) is not recognised; the allowance in OCI (20,494.91 =
/// 17,01,555.21) is recycled. The profit over the life is the same as without the impairment.
#[test]
fn try_085_credit_impaired_debt_at_fvoci_in_foreign_currency() {
    let mut k = kernel3();
    let t = terms("6", 12, d(2029, 3, 31));
    ok(&mut k, &buy("UST-3", "BOND-OCI", "USD", SecurityClass::Debt, Measurement::Fvoci, Some(t), d(2026, 8, 31), "100000", "97", "0", "117010"));
    let v1 = ok(&mut k, &credit("UST-3", d(2026, 11, 30), Some("98"), Some(CreditStage::CreditImpaired), "5", Some("40"), "50"));
    assert_eq!(
        lines3(&v1),
        rows(&[
            ("136400", "269.41", "22361.03", "269.41"),
            ("136410", "1495.89", "124158.87", "1495.89"),
            ("762400", "-1765.30", "-146519.90", "-1765.30"),
            ("395200", "-20256.07", "-1681253.81", "-20256.07"),
            ("484000", "20256.07", "1681253.81", "20256.07"),
            ("136420", "730.59", "60638.97", "730.59"),
            ("395100", "-730.59", "-60638.97", "-730.59"),
        ])
    );
    let v2 = ok(&mut k, &value("UST-3", d(2026, 12, 31), Some("96.50"), None));
    assert_eq!(
        lines3(&v2),
        rows(&[
            ("136400", "85.78", "7291.30", "85.78"),
            ("136410", "509.59", "43315.15", "509.59"),
            ("762400", "-595.37", "-50606.45", "-595.37"),
            ("395200", "-119.07", "-10120.95", "-119.07"),
            ("762400", "119.07", "10120.95", "119.07"),
            ("136400", "0.00", "194538.82", "0.00"),
            ("136410", "0.00", "8021.92", "0.00"),
            ("230750", "0.00", "-202560.74", "0.00"),
            ("136420", "-1585.78", "-133330.12", "-1585.78"),
            ("395100", "1585.78", "133330.12", "1585.78"),
        ])
    );
    let x = ok(&mut k, &sell("UST-3", d(2027, 1, 31), "100000", "97.25", "117010", "0"));
    assert_eq!(
        lines3(&x),
        rows(&[
            ("136400", "89.27", "7587.95", "89.27"),
            ("136410", "509.59", "43315.15", "509.59"),
            ("762400", "-598.86", "-50903.10", "-598.86"),
            ("395200", "-119.77", "-10180.45", "-119.77"),
            ("762400", "119.77", "10180.45", "119.77"),
            ("136420", "660.73", "56162.05", "660.73"),
            ("395100", "-660.73", "-56162.05", "-660.73"),
            ("136400", "-97444.46", "-8282779.10", "-97444.46"),
            ("136410", "-5030.14", "-427561.90", "-5030.14"),
            ("136420", "194.46", "16529.10", "194.46"),
            ("117010", "102280.14", "8693811.90", "102280.14"),
            ("395100", "-194.46", "-16529.10", "-194.46"),
            ("230740", "194.46", "16529.10", "194.46"),
            ("395200", "20494.91", "1701555.21", "20494.91"),
            ("230740", "-20494.91", "-1701555.21", "-20494.91"),
        ])
    );
    for a in ["136400", "136410", "136420", "395100", "395200"] {
        assert_eq!((bal(&k, a), bal_doc(&k, a)), (Decimal::ZERO, Decimal::ZERO), "{a}");
    }
    let profit = -(bal(&k, "762400") + bal(&k, "484000") + bal(&k, "230750") + bal(&k, "230740"));
    assert_eq!(profit, dec("434061.09"));
    assert_eq!(bal(&k, "117010"), profit);
    // Credit-risk stages are for debt at amortised cost or FVOCI.
    ok(&mut k, &buy("EQ-9", "EQ-PL", "INR", SecurityClass::Equity, Measurement::Fvtpl, None, d(2027, 1, 31), "10", "100", "0", "112800"));
    let e = refuse(&mut k, &credit("EQ-9", d(2027, 1, 31), Some("100"), Some(CreditStage::Lifetime), "1", Some("2"), "50"));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}
