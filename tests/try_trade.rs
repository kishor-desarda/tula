//! Treasury, package TP4: letters of credit and bank guarantees, the treasury spec
//! TRY-063 to TRY-080.

mod try_common;

use ledger_kernel::sample::{self, dec};
use ledger_kernel::treasury::trade::*;
use ledger_kernel::treasury::{Accrue, Charge, TreasuryRequest as T};
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

const NOV1: Date = Date::new(2026, 11, 1);
const NOV5: Date = Date::new(2026, 11, 5);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC15: Date = Date::new(2026, 12, 15);

fn local(doc: &Document) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    v.sort();
    v
}

fn pairs(x: &[(&str, &str)]) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = x.iter().map(|(a, b)| (s(a), dec(b))).collect();
    v.sort();
    v
}

fn charge(amount: &str) -> Vec<Charge> {
    vec![Charge { amount: dec(amount), account: None, text: Some(s("LC commission")) }]
}

fn lc(id: &str, kind: LcKind, partner: &str, amount: &str, usance: u32, margin: &str, charges: Vec<Charge>) -> Request {
    tr(T::LcOpen(LcOpen {
        id: s(id),
        product: s("LC"),
        kind,
        partner: s(partner),
        currency: s("USD"),
        amount: dec(amount),
        date: NOV1,
        expiry: Date::new(2027, 2, 28),
        usance_days: usance,
        margin: dec(margin),
        charges,
        bank: Some(s("112800")),
    }))
}

/// A supplier's invoice of USD 50,000 on 5 Nov (rate 83): returns the vendor item.
fn vendor_invoice(k: &mut Kernel) -> ItemRef {
    let d = ok(k, &sample::journal("JE", NOV5, "USD", &[("600500", None, "50000"), ("220900", Some("V-1"), "-50000")]));
    let line = d.lines.iter().find(|l| l.account == "220900").map(|l| l.no).unwrap();
    ItemRef { document: d.number, line }
}

fn customer_invoice(k: &mut Kernel, amount: &str) -> ItemRef {
    let neg = format!("-{amount}");
    let d = ok(k, &sample::journal("JE", NOV5, "USD", &[("180300", Some("C-1"), amount), ("860500", None, &neg)]));
    let line = d.lines.iter().find(|l| l.account == "180300").map(|l| l.no).unwrap();
    ItemRef { document: d.number, line }
}

/// TRY-063, TRY-064, TRY-065, TRY-068, TRY-072, TRY-080: import LC opened with margin 10 % and
/// commission; amended; the bank pays the supplier's documents at sight (the vendor item is
/// cleared, the exchange difference realised); the LC is closed and the margin returned; the
/// contingent register shows the unused amount until then.
#[test]
fn try_063_import_lc_sight() {
    let mut k = kernel();
    let o = ok(&mut k, &lc("LC-1", LcKind::Import, "V-1", "50000", 0, "415000", charge("20750")));
    assert_eq!(local(&o), pairs(&[("167800", "415000.00"), ("112800", "-415000.00"), ("621100", "20750.00"), ("112800", "-20750.00")]));
    let reg = contingent_liabilities(&k.config, &k.state, NOV1);
    assert_eq!((reg[0].amount, reg[0].margin, reg[0].currency.as_str()), (dec("50000"), dec("415000"), "USD"));
    let am = LcAmend {
        id: s("LC-1"),
        date: NOV5,
        amount_change: dec("10000"),
        expiry: Some(Date::new(2027, 3, 31)),
        margin_change: dec("83000"),
        charges: charge("1000"),
        bank: None,
    };
    let a = ok(&mut k, &tr(T::LcAmend(am)));
    assert_eq!(local(&a), pairs(&[("167800", "83000.00"), ("112800", "-83000.00"), ("621100", "1000.00"), ("112800", "-1000.00")]));
    let item = vendor_invoice(&mut k);
    let r = LcRetire {
        id: s("LC-1"),
        date: DEC1,
        vendor_account: s("220900"),
        items: vec![item],
        amount: dec("50000"),
        bank: s("117010"),
        acceptance: false,
        charges: vec![],
    };
    let p = ok(&mut k, &tr(T::LcRetire(r)));
    assert_eq!(local(&p), pairs(&[("117010", "-4200000.00"), ("220900", "4150000.00"), ("330600", "50000.00")]));
    assert!(k.state.open.is_empty(), "the supplier's item is cleared");
    let reg = contingent_liabilities(&k.config, &k.state, DEC1);
    assert_eq!((reg[0].amount, reg[0].margin), (dec("10000"), dec("498000")));
    let c = ok(&mut k, &tr(T::LcClose(LcClose { id: s("LC-1"), date: DEC15, bank: None })));
    assert_eq!(local(&c), pairs(&[("167800", "-498000.00"), ("112800", "498000.00")]));
    assert!(contingent_liabilities(&k.config, &k.state, DEC15).is_empty());
}

/// TRY-066, TRY-067: usance LC: acceptance moves the supplier's debt to the bank acceptance
/// liability; at maturity the acceptance is paid at the day's rate with usance interest as
/// finance cost.
#[test]
fn try_066_usance_lc_acceptance_and_payment() {
    let mut k = kernel();
    let o = ok(&mut k, &lc("LC-2", LcKind::Import, "V-1", "50000", 90, "0", vec![]));
    assert!(o.lines.is_empty());
    let item = vendor_invoice(&mut k);
    let r = LcRetire {
        id: s("LC-2"),
        date: DEC1,
        vendor_account: s("220900"),
        items: vec![item],
        amount: dec("50000"),
        bank: s("117010"),
        acceptance: true,
        charges: vec![],
    };
    let acc = ok(&mut k, &tr(T::LcRetire(r)));
    assert_eq!(local(&acc), pairs(&[("220900", "4150000.00"), ("330600", "50000.00"), ("344900", "-4200000.00")]));
    let e = refuse(&mut k, &tr(T::LcClose(LcClose { id: s("LC-2"), date: DEC1, bank: None })));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let pay = LcPay { id: s("LC-2"), date: DEC15, amount: dec("50000"), bank: s("117010"), interest: dec("5000"), charges: vec![] };
    let p = ok(&mut k, &tr(T::LcPay(pay)));
    assert_eq!(
        local(&p),
        pairs(&[("117010", "-4250000.00"), ("117010", "-5000.00"), ("330600", "50000.00"), ("344900", "4200000.00"), ("801910", "5000.00")])
    );
    assert_eq!((bal(&k, "344900"), bal_doc(&k, "344900")), (Decimal::ZERO, Decimal::ZERO));
}

/// TRY-069, TRY-070, TRY-071: export LC in our favour (register only); documents negotiated
/// with recourse: the bank's advance is a liability and the customer item stays open until the
/// buyer pays; without recourse the customer is cleared at once.
#[test]
fn try_070_export_bills_with_and_without_recourse() {
    let mut k = kernel();
    assert!(ok(&mut k, &lc("EXLC-1", LcKind::Export, "C-1", "30000", 0, "0", vec![])).lines.is_empty());
    let item = customer_invoice(&mut k, "30000");
    let n = ExportNegotiate {
        id: s("EXLC-1"),
        date: DEC1,
        customer_account: s("180300"),
        items: vec![item.clone()],
        amount: dec("30000"),
        bank: s("117010"),
        recourse: true,
        discount: dec("10000"),
        charges: vec![],
    };
    let neg = ok(&mut k, &tr(T::ExportNegotiate(n)));
    assert_eq!(local(&neg), pairs(&[("117010", "-10000.00"), ("117010", "2520000.00"), ("346300", "-2520000.00"), ("801910", "10000.00")]));
    assert!(k.state.open.contains(&item), "with recourse the customer item stays open");
    let reg = contingent_liabilities(&k.config, &k.state, DEC1);
    assert_eq!((reg[0].what.as_str(), reg[0].amount), ("Export bills negotiated with recourse", dec("30000")));
    let real = ok(&mut k, &tr(T::ExportRealise(ExportRealise { id: s("EXLC-1"), date: DEC15, customer_account: s("180300"), amount: dec("30000") })));
    assert_eq!(
        local(&real),
        pairs(&[("180300", "-2490000.00"), ("330600", "30000.00"), ("330900", "-60000.00"), ("346300", "-30000.00"), ("346300", "2550000.00")])
    );
    assert!(!k.state.open.contains(&item));
    assert_eq!((bal(&k, "346300"), bal_doc(&k, "346300")), (Decimal::ZERO, Decimal::ZERO));

    assert!(ok(&mut k, &lc("EXLC-2", LcKind::Export, "C-1", "20000", 0, "0", vec![])).lines.is_empty());
    let item2 = customer_invoice(&mut k, "20000");
    let n2 = ExportNegotiate {
        id: s("EXLC-2"),
        date: DEC1,
        customer_account: s("180300"),
        items: vec![item2.clone()],
        amount: dec("20000"),
        bank: s("117010"),
        recourse: false,
        discount: Decimal::ZERO,
        charges: vec![],
    };
    let x = ok(&mut k, &tr(T::ExportNegotiate(n2)));
    assert_eq!(local(&x), pairs(&[("117010", "1680000.00"), ("180300", "-1660000.00"), ("330900", "-20000.00")]));
    assert!(!k.state.open.contains(&item2));
}

fn guarantee(id: &str, start: Date, expiry: Date, amount: &str, margin: &str, commission: &str) -> Guarantee {
    Guarantee {
        id: s(id),
        product: s("BG"),
        received: false,
        kind: GuaranteeKind::AdvancePayment,
        partner: s("C-1"),
        currency: s("INR"),
        amount: dec(amount),
        date: start,
        expiry,
        claim_until: None,
        margin: dec(margin),
        commission: dec(commission),
        charges: vec![],
        bank: Some(s("112800")),
    }
}

/// TRY-073, TRY-074, TRY-076, TRY-077, TRY-079: guarantee of 20,00,000 for a year with 10 %
/// margin and 24,000 commission paid in advance and expensed by days; invocation of 5,00,000
/// uses the margin first; release expenses the unamortised commission.
#[test]
fn try_073_guarantee_issued_amortised_invoked_released() {
    let mut k = kernel();
    let apr1 = Date::new(2026, 4, 1);
    let i = ok(&mut k, &tr(T::GuaranteeIssue(guarantee("BG-1", apr1, Date::new(2027, 4, 1), "2000000", "200000", "24000"))));
    assert_eq!(local(&i), pairs(&[("168400", "200000.00"), ("112800", "-200000.00"), ("169010", "24000.00"), ("112800", "-24000.00")]));
    let a = ok(&mut k, &tr(T::Accrue(Accrue { id: s("BG-1"), date: Date::new(2026, 5, 1) })));
    // 30 of 365 days.
    assert_eq!(local(&a), pairs(&[("625500", "1972.60"), ("169010", "-1972.60")]));
    let a2 = ok(&mut k, &tr(T::Accrue(Accrue { id: s("BG-1"), date: Date::new(2026, 6, 1) })));
    // Cumulative 61 days: 4,010.96.
    assert_eq!(local(&a2), pairs(&[("625500", "2038.36"), ("169010", "-2038.36")]));
    let reg = contingent_liabilities(&k.config, &k.state, DEC1);
    assert_eq!((reg[0].amount, reg[0].margin), (dec("2000000"), dec("200000")));
    let inv = ok(&mut k, &tr(T::GuaranteeInvoke(GuaranteeInvoke { id: s("BG-1"), date: DEC1, amount: dec("500000"), bank: None, account: None })));
    assert_eq!(local(&inv), pairs(&[("624400", "500000.00"), ("168400", "-200000.00"), ("112800", "-300000.00")]));
    assert_eq!(contingent_liabilities(&k.config, &k.state, DEC1)[0].amount, dec("1500000"));
    let c = ok(&mut k, &tr(T::GuaranteeClose(GuaranteeClose { id: s("BG-1"), date: DEC15, bank: None })));
    assert_eq!(local(&c), pairs(&[("625500", "19989.04"), ("169010", "-19989.04")]));
    assert_eq!((bal(&k, "169010"), bal(&k, "625500"), bal(&k, "168400")), (Decimal::ZERO, dec("24000"), Decimal::ZERO));
    assert!(contingent_liabilities(&k.config, &k.state, DEC15).is_empty());
}

/// TRY-075: an extension with further commission: the commission left plus the new one is
/// spread over the new period. TRY-078: a guarantee received from a supplier's bank is a
/// register entry; calling it credits the supplier's account.
#[test]
fn try_075_guarantee_extension_and_received() {
    let mut k = kernel();
    let apr1 = Date::new(2026, 4, 1);
    ok(&mut k, &tr(T::GuaranteeIssue(guarantee("BG-2", apr1, Date::new(2026, 10, 1), "1000000", "0", "6000"))));
    let am = GuaranteeAmend {
        id: s("BG-2"),
        date: Date::new(2026, 7, 1),
        amount: None,
        expiry: Some(Date::new(2027, 1, 1)),
        commission: dec("3000"),
        margin_change: Decimal::ZERO,
        bank: None,
    };
    let a = ok(&mut k, &tr(T::GuaranteeAmend(am)));
    // Catch-up to 1 Jul: 6,000 x 91 / 183 = 2,983.61; new commission paid 3,000.
    assert_eq!(local(&a), pairs(&[("625500", "2983.61"), ("169010", "-2983.61"), ("169010", "3000.00"), ("112800", "-3000.00")]));
    let x = ok(&mut k, &tr(T::Accrue(Accrue { id: s("BG-2"), date: Date::new(2026, 10, 1) })));
    // (6,000 - 2,983.61 + 3,000) x 92 / 184.
    assert_eq!(local(&x), pairs(&[("625500", "3008.20"), ("169010", "-3008.20")]));

    let rcv = Guarantee {
        received: true,
        partner: s("V-1"),
        margin: Decimal::ZERO,
        commission: Decimal::ZERO,
        bank: None,
        ..guarantee("RBG-1", apr1, Date::new(2027, 3, 31), "800000", "0", "0")
    };
    assert!(ok(&mut k, &tr(T::GuaranteeIssue(rcv))).lines.is_empty());
    let call = GuaranteeInvoke { id: s("RBG-1"), date: DEC1, amount: dec("100000"), bank: Some(s("112800")), account: Some(s("220900")) };
    let inv = ok(&mut k, &tr(T::GuaranteeInvoke(call)));
    assert_eq!(local(&inv), pairs(&[("112800", "100000.00"), ("220900", "-100000.00")]));
    assert_eq!(inv.lines[1].partner.as_deref(), Some("V-1"));
}
