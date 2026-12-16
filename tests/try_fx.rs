//! Treasury, package TP3: foreign-exchange forwards, options and cash-flow hedges,
//! the treasury spec TRY-046 to TRY-061.

mod try_common;

use ledger_kernel::sample::dec;
use ledger_kernel::treasury::fx::*;
use ledger_kernel::treasury::{self, TreasuryRequest as T};
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

const NOV15: Date = Date::new(2026, 11, 15);
const NOV30: Date = Date::new(2026, 11, 30);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC20: Date = Date::new(2026, 12, 20);

fn deal(id: &str, kind: DealKind, side: Side, notional: &str, rate: &str, premium: &str, hedge: bool) -> Request {
    tr(T::ForwardCreate(ForwardDeal {
        id: s(id),
        product: s("FWD"),
        kind,
        side,
        currency: s("USD"),
        notional: dec(notional),
        rate: dec(rate),
        deal_date: NOV15,
        maturity: DEC20,
        premium: dec(premium),
        bank: Some(s("112800")),
        partner: None,
        hedge: hedge.then(|| Hedge {
            category: HedgeCategory::default(),
            item: s("Export sales December"),
            ratio_pct: Some(dec("100")),
            excluded: None,
        }),
    }))
}

fn value(id: &str, market: Option<&str>, fair: Option<&str>, hedged: Option<&str>) -> Request {
    tr(T::ForwardValue(ForwardValue {
        id: s(id),
        date: NOV30,
        market_rate: market.map(dec),
        fair_value: fair.map(dec),
        hedged_change: hedged.map(dec),
        spot_rate: None,
        excluded_value: None,
    }))
}

fn settle(id: &str, date: Date, spot: &str, amount: Option<&str>) -> Request {
    tr(T::ForwardSettle(ForwardSettle {
        id: s(id),
        date,
        spot: dec(spot),
        amount: amount.map(dec),
        local_account: s("112800"),
        foreign_account: s("117010"),
    }))
}

fn close(id: &str, market: Option<&str>) -> Request {
    tr(T::ForwardClose(ForwardClose { id: s(id), date: DEC20, market_rate: market.map(dec), bank: s("112800"), amount: None, charges: vec![] }))
}

/// Local amounts per account of a document (debit positive).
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

/// TRY-046, TRY-047, TRY-048, TRY-060: a forward sale is a register record; at the key date it
/// is valued at the market forward rate (liability 70,000 to P&L) and reversed the next day;
/// delivery at spot 85.00 realises a loss of 50,000 against the contracted 84.50.
#[test]
fn try_046_forward_sale_valued_and_delivered() {
    let mut k = kernel();
    let c = ok(&mut k, &deal("FX-1", DealKind::Forward, Side::Sell, "100000", "84.50", "0", false));
    assert!(c.lines.is_empty());
    let x = treasury::fx::fx_exposure(&k.config, &k.state, NOV30);
    assert_eq!((x[0].currency.as_str(), x[0].sold_forward, x[0].net_open), ("USD", dec("100000"), dec("-100000")));
    let v = ok(&mut k, &value("FX-1", Some("85.20"), None, None));
    assert_eq!(local(&v), pairs(&[("344200", "-70000.00"), ("332100", "70000.00")]));
    assert_eq!(v.reverse_on, Some(DEC1));
    // A valuation still pending blocks settlement.
    let e = refuse(&mut k, &settle("FX-1", DEC20, "85.00", None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    ok(&mut k, &reverse(DEC1, &v.number));
    let st = ok(&mut k, &settle("FX-1", DEC20, "85.00", None));
    assert_eq!(local(&st), pairs(&[("117010", "-8500000.00"), ("112800", "8450000.00"), ("332100", "50000.00")]));
    let usd: Decimal = st.lines.iter().filter(|l| l.account == "117010").map(|l| l.doc).sum();
    assert_eq!(usd, dec("-100000"));
    assert!(k.state.treasury.get("FX-1").unwrap().closed.is_some());
    assert_eq!((bal(&k, "344200"), bal(&k, "332100")), (Decimal::ZERO, dec("50000")));
}

/// TRY-049: part deliveries; TRY-061: a spot deal settled on its date at its rate has no result.
#[test]
fn try_049_part_delivery_and_spot_deal() {
    let mut k = kernel();
    ok(&mut k, &deal("FX-2", DealKind::Forward, Side::Buy, "100000", "84.00", "0", false));
    let a = ok(&mut k, &settle("FX-2", DEC1, "84.50", Some("40000")));
    assert_eq!(local(&a), pairs(&[("117010", "3380000.00"), ("112800", "-3360000.00"), ("331800", "-20000.00")]));
    let e = refuse(&mut k, &settle("FX-2", DEC20, "85", Some("60001")));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let b = ok(&mut k, &settle("FX-2", DEC20, "83.50", None));
    assert_eq!(local(&b), pairs(&[("117010", "5010000.00"), ("112800", "-5040000.00"), ("332100", "30000.00")]));
    assert!(k.state.treasury.get("FX-2").unwrap().closed.is_some());

    let spot = ForwardDeal {
        id: s("SPOT-1"),
        product: s("FWD"),
        kind: DealKind::Forward,
        side: Side::Sell,
        currency: s("USD"),
        notional: dec("10000"),
        rate: dec("85"),
        deal_date: DEC20,
        maturity: DEC20,
        premium: Decimal::ZERO,
        bank: None,
        partner: None,
        hedge: None,
    };
    ok(&mut k, &tr(T::ForwardCreate(spot)));
    let x = ok(&mut k, &settle("SPOT-1", DEC20, "85", None));
    assert_eq!(local(&x), pairs(&[("117010", "-850000.00"), ("112800", "850000.00")]));
}

/// TRY-050, TRY-051: cancellation before maturity settles the rate difference in cash; a
/// rollover is a cancellation plus a new deal.
#[test]
fn try_050_cancellation_and_rollover() {
    let mut k = kernel();
    ok(&mut k, &deal("FX-3", DealKind::Forward, Side::Sell, "100000", "84.50", "0", false));
    let c = ok(&mut k, &close("FX-3", Some("85.30")));
    assert_eq!(local(&c), pairs(&[("112800", "-80000.00"), ("332100", "80000.00")]));
    assert!(k.state.treasury.get("FX-3").unwrap().closed.is_some());
    let e = refuse(&mut k, &settle("FX-3", DEC20, "85", None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let roll = ForwardDeal {
        id: s("FX-3R"),
        product: s("FWD"),
        kind: DealKind::Forward,
        side: Side::Sell,
        currency: s("USD"),
        notional: dec("100000"),
        rate: dec("85.60"),
        deal_date: DEC20,
        maturity: Date::new(2027, 1, 20),
        premium: Decimal::ZERO,
        bank: None,
        partner: None,
        hedge: None,
    };
    assert!(ok(&mut k, &tr(T::ForwardCreate(roll))).lines.is_empty());
}

/// TRY-052: a call bought: premium paid, fair value at the key date, exercise in the money with
/// the premium expensed; a put that lapses writes the premium off.
#[test]
fn try_052_currency_options() {
    let mut k = kernel();
    let p = ok(&mut k, &deal("OPT-1", DealKind::Call, Side::Buy, "50000", "84", "40000", false));
    assert_eq!(local(&p), pairs(&[("166010", "40000.00"), ("112800", "-40000.00")]));
    let v = ok(&mut k, &value("OPT-1", None, Some("55000"), None));
    assert_eq!(local(&v), pairs(&[("166010", "15000.00"), ("331800", "-15000.00")]));
    ok(&mut k, &reverse(DEC1, &v.number));
    let x = ok(&mut k, &settle("OPT-1", DEC20, "85", None));
    assert_eq!(
        local(&x),
        pairs(&[("117010", "4250000.00"), ("112800", "-4200000.00"), ("331800", "-50000.00"), ("166010", "-40000.00"), ("332100", "40000.00")])
    );
    assert_eq!(bal(&k, "166010"), Decimal::ZERO);

    ok(&mut k, &deal("OPT-2", DealKind::Put, Side::Sell, "50000", "83", "20000", false));
    let e = refuse(&mut k, &settle("OPT-2", DEC20, "85", None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "out of the money: {e:?}");
    let lapse = ok(&mut k, &close("OPT-2", None));
    assert_eq!(local(&lapse), pairs(&[("166010", "-20000.00"), ("332100", "20000.00")]));
}

/// TRY-054, TRY-055, TRY-056: a forward designated as a cash-flow hedge: the effective part
/// (lower of the cumulative changes) goes to the hedge reserve, the rest to P&L; the realised
/// result at delivery goes to the reserve and is reclassified to revenue when the sale is
/// recognised.
#[test]
fn try_054_cash_flow_hedge_reserve_and_reclassification() {
    let mut k = kernel();
    ok(&mut k, &deal("H-1", DealKind::Forward, Side::Sell, "100000", "84.50", "0", true));
    let v = ok(&mut k, &value("H-1", Some("85.20"), None, Some("65000")));
    assert_eq!(local(&v), pairs(&[("344200", "-70000.00"), ("491800", "65000.00"), ("332100", "5000.00")]));
    ok(&mut k, &reverse(DEC1, &v.number));
    let st = ok(&mut k, &settle("H-1", DEC20, "85.00", None));
    assert_eq!(local(&st), pairs(&[("117010", "-8500000.00"), ("112800", "8450000.00"), ("491800", "50000.00")]));
    let r = ok(&mut k, &tr(T::HedgeReclass(HedgeReclass { id: s("H-1"), date: Date::new(2026, 12, 31), amount: None, account: None })));
    assert_eq!(local(&r), pairs(&[("491800", "-50000.00"), ("861010", "50000.00")]));
    assert_eq!(bal(&k, "491800"), Decimal::ZERO);
    let e = refuse(&mut k, &tr(T::HedgeReclass(HedgeReclass { id: s("H-1"), date: Date::new(2026, 12, 31), amount: None, account: None })));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-057: de-designation while the forecast is still expected freezes the reserve (later
/// results go to P&L); when the forecast is no longer expected the reserve goes to P&L at once.
#[test]
fn try_057_dedesignation() {
    let mut k = kernel();
    ok(&mut k, &deal("H-2", DealKind::Forward, Side::Sell, "100000", "84.50", "0", true));
    let dd = Dedesignate { id: s("H-2"), date: DEC1, expected: true, reserve: Some(dec("-40000")) };
    assert!(ok(&mut k, &tr(T::Dedesignate(dd))).lines.is_empty());
    let st = ok(&mut k, &settle("H-2", DEC20, "85.00", None));
    assert_eq!(local(&st), pairs(&[("117010", "-8500000.00"), ("112800", "8450000.00"), ("491800", "40000.00"), ("332100", "10000.00")]));

    ok(&mut k, &deal("H-3", DealKind::Forward, Side::Sell, "100000", "84.50", "0", true));
    ok(&mut k, &settle("H-3", DEC20, "85.00", None));
    let end = ok(&mut k, &tr(T::Dedesignate(Dedesignate { id: s("H-3"), date: DEC20, expected: false, reserve: None })));
    assert_eq!(local(&end), pairs(&[("491800", "-50000.00"), ("861010", "50000.00")]));
}

/// TRY-058: a forward purchase of USD 1,00,000 at 84.00 hedges the firm commitment to buy a
/// machine (fair-value hedge). At the key date (market forward 84.60) the derivative's 60,000
/// gain and the commitment's 60,000 loss both hit P&L (reversed next day). At delivery at spot
/// 85.00 the realised 1,00,000 gain is mirrored on the commitment, which then reduces the
/// machine's cost from 85,00,000 to the hedged 84,00,000.
#[test]
fn try_058_fair_value_hedge_of_a_firm_commitment() {
    let mut k = kernel();
    let deal = ForwardDeal {
        id: s("FVH-1"),
        product: s("FWD"),
        kind: DealKind::Forward,
        side: Side::Buy,
        currency: s("USD"),
        notional: dec("100000"),
        rate: dec("84.00"),
        deal_date: NOV15,
        maturity: DEC20,
        premium: Decimal::ZERO,
        bank: None,
        partner: None,
        hedge: Some(Hedge { category: HedgeCategory::FairValue, item: s("Machine order PO-77"), ratio_pct: None, excluded: None }),
    };
    ok(&mut k, &tr(T::ForwardCreate(deal)));
    let v = ok(&mut k, &value("FVH-1", Some("84.60"), None, None));
    assert_eq!(local(&v), pairs(&[("166010", "60000.00"), ("331800", "-60000.00"), ("167200", "-60000.00"), ("332100", "60000.00")]));
    ok(&mut k, &reverse(DEC1, &v.number));
    let st = ok(&mut k, &settle("FVH-1", DEC20, "85.00", None));
    assert_eq!(
        local(&st),
        pairs(&[("117010", "8500000.00"), ("112800", "-8400000.00"), ("331800", "-100000.00"), ("167200", "-100000.00"), ("332100", "100000.00")])
    );
    let into = tr(T::HedgeReclass(HedgeReclass { id: s("FVH-1"), date: DEC20, amount: None, account: Some(s("140710")) }));
    let r = ok(&mut k, &into);
    assert_eq!(local(&r), pairs(&[("167200", "100000.00"), ("140710", "-100000.00")]));
    assert_eq!((bal(&k, "167200"), bal(&k, "331800") + bal(&k, "332100")), (Decimal::ZERO, Decimal::ZERO));
    // The basis adjustment needs the account of the recognised item.
    let e = refuse(&mut k, &tr(T::HedgeReclass(HedgeReclass { id: s("FVH-1"), date: DEC20, amount: Some(dec("1")), account: None })));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

/// TRY-062: pay-fixed swap on 1,00,00,000 at 8 % against floating 7.5 % then 8.4 %, quarterly,
/// actual/365, hedging a floating-rate loan (cash-flow hedge). Accrual to 30 April: 1,00,00,000
/// x -0.5 % x 29 / 365 = -3,972.60; first settlement 1 July (91 days) -12,465.75 paid; key-date
/// fair value 25,000 to the hedge reserve (reversed next day); last settlement 1 October (92
/// days at +0.4 %) 10,082.19 received; the swap closes with nothing accrued.
#[test]
fn try_062_interest_rate_swap() {
    use ledger_kernel::treasury::swap::*;
    let mut k = kernel();
    let apr1 = Date::new(2026, 4, 1);
    let deal = SwapDeal {
        id: s("IRS-1"),
        product: s("IRS"),
        currency: s("INR"),
        notional: dec("10000000"),
        fixed_rate: dec("8"),
        pay_fixed: true,
        start: apr1,
        maturity: Date::new(2026, 10, 1),
        frequency_months: 3,
        floating_rate: dec("7.5"),
        hedge: Some(Hedge { category: HedgeCategory::CashFlow, item: s("Interest on TL-9"), ratio_pct: None, excluded: None }),
    };
    assert!(ok(&mut k, &tr(T::SwapCreate(deal))).lines.is_empty());
    let a = ok(&mut k, &tr(T::Accrue(treasury::Accrue { id: s("IRS-1"), date: Date::new(2026, 4, 30) })));
    assert_eq!(net(&a), want(&[("166600", "-3972.60"), ("801910", "3972.60")]));
    let settle1 =
        |date: Date, next: Option<&str>| tr(T::SwapSettle(SwapSettle { id: s("IRS-1"), date, bank: s("112800"), next_rate: next.map(dec) }));
    let e = refuse(&mut k, &settle1(Date::new(2026, 7, 1), None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "the next period's rate is needed: {e:?}");
    let s1 = ok(&mut k, &settle1(Date::new(2026, 7, 1), Some("8.4")));
    assert_eq!(net(&s1), want(&[("801910", "8493.15"), ("112800", "-12465.75"), ("166600", "3972.60")]));
    let v = ok(&mut k, &tr(T::SwapValue(SwapValue { id: s("IRS-1"), date: Date::new(2026, 9, 30), fair_value: dec("25000"), hedged_change: None })));
    assert_eq!(net(&v), want(&[("166010", "25000.00"), ("491800", "-25000.00")]));
    let e = refuse(&mut k, &settle1(Date::new(2026, 10, 1), None));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "a pending valuation blocks: {e:?}");
    ok(&mut k, &reverse(Date::new(2026, 10, 1), &v.number));
    let s2 = ok(&mut k, &settle1(Date::new(2026, 10, 1), None));
    assert_eq!(net(&s2), want(&[("801910", "-10082.19"), ("112800", "10082.19")]));
    assert!(k.state.treasury.get("IRS-1").unwrap().closed.is_some());
    assert_eq!((bal(&k, "166600"), bal(&k, "801910")), (Decimal::ZERO, dec("2383.56")));
}
