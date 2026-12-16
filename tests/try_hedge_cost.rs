//! Treasury: cost of hedging (TRY-084), the treasury spec. A forward sale of USD
//! designated as a cash-flow hedge with its forward element excluded: the spot element is the
//! hedging instrument, the forward element goes to the cost-of-hedging reserve (OCI) and its
//! value at designation is amortised to profit or loss.

mod try_common;

use ledger_kernel::sample::dec;
use ledger_kernel::treasury::fx::*;
use ledger_kernel::treasury::hedge_cost::{ExcludedElement, ExcludedKind};
use ledger_kernel::treasury::{self, Role, TreasuryRequest as T};
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

const NOV15: Date = Date::new(2026, 11, 15);
const NOV30: Date = Date::new(2026, 11, 30);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC20: Date = Date::new(2026, 12, 20);

fn kernel2() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("395300"), Account::new("Cost-of-hedging reserve (OCI)", AccountKind::Gl, false));
    c.accounts.insert(s("800200"), Account { pl_type: Some(s("X")), ..Account::new("Cost of hedging in revenue", AccountKind::Gl, false) });
    let mut p = c.treasury.products["FWD"].clone();
    p.accounts.insert(Role::CostReserve, s("395300"));
    p.accounts.insert(Role::HedgeCost, s("800200"));
    c.treasury.products.insert(s("FWD-C"), p);
    Kernel::new(c)
}

/// USD 1,00,000 sold forward at 84.50 on 15 Nov for 20 Dec (35 days); spot at designation
/// 84.00: forward element 1,00,000 x 0.50 = 50,000 (a gain, amortised).
fn deal(id: &str) -> Request {
    tr(T::ForwardCreate(ForwardDeal {
        id: s(id),
        product: s("FWD-C"),
        kind: DealKind::Forward,
        side: Side::Sell,
        currency: s("USD"),
        notional: dec("100000"),
        rate: dec("84.50"),
        deal_date: NOV15,
        maturity: DEC20,
        premium: Decimal::ZERO,
        bank: None,
        partner: None,
        hedge: Some(Hedge {
            category: HedgeCategory::CashFlow,
            item: s("Export sales December"),
            ratio_pct: None,
            excluded: Some(ExcludedElement { spot_rate: Some(dec("84.00")), ..ExcludedElement::default() }),
        }),
    }))
}

fn accrue(id: &str, date: Date) -> Request {
    tr(T::Accrue(treasury::Accrue { id: s(id), date }))
}

fn settle(id: &str, amount: Option<&str>) -> Request {
    tr(T::ForwardSettle(ForwardSettle {
        id: s(id),
        date: DEC20,
        spot: dec("85.00"),
        amount: amount.map(dec),
        local_account: s("112800"),
        foreign_account: s("117010"),
    }))
}

fn local(doc: &Document) -> std::collections::BTreeMap<String, Decimal> {
    let mut m = std::collections::BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

/// TRY-084: amortisation to 30 Nov: 50,000 x 15 / 35 days = 21,428.57 from the reserve to
/// revenue. Valuation on 30 Nov (market forward 85.20, spot 84.90): fair value -70,000; the
/// forward element is -30,000 against -50,000 at designation, a change of +20,000 to the
/// cost-of-hedging reserve; the spot element changed by -90,000 (84.00 to 84.90); the hedged
/// item moved 88,000, so 88,000 is effective (hedge reserve) and 2,000 goes to profit or loss;
/// reversed on 1 Dec. Delivery on 20 Dec at 85.00: realised -50,000 = spot
/// element -1,00,000 (hedge reserve) + forward element 50,000 (cost-of-hedging reserve); the
/// amortisation completes with 28,571.43, which leaves the cost-of-hedging reserve at zero. The
/// hedge reserve is reclassified to revenue when the sale is recognised: revenue carries the
/// spot result -1,00,000 and the forward points +50,000.
#[test]
fn try_084_cost_of_hedging_forward_element_excluded() {
    let mut k = kernel2();
    ok(&mut k, &deal("CH-1"));
    let a = ok(&mut k, &accrue("CH-1", NOV30));
    assert_eq!(local(&a), want(&[("395300", "21428.57"), ("800200", "-21428.57")]));
    assert!(treasury::due_runs(&k.state, NOV30).is_empty());
    // The valuation of a deal with an excluded element needs the spot rate (or the value).
    let bare = ForwardValue {
        id: s("CH-1"),
        date: NOV30,
        market_rate: Some(dec("85.20")),
        fair_value: None,
        hedged_change: Some(dec("88000")),
        spot_rate: None,
        excluded_value: None,
    };
    let e = refuse(&mut k, &tr(T::ForwardValue(bare.clone())));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let v = ok(&mut k, &tr(T::ForwardValue(ForwardValue { spot_rate: Some(dec("84.90")), ..bare })));
    assert_eq!(local(&v), want(&[("344200", "-70000.00"), ("395300", "-20000.00"), ("491800", "88000.00"), ("332100", "2000.00")]));
    ok(&mut k, &reverse(DEC1, &v.number));
    let st = ok(&mut k, &settle("CH-1", None));
    assert_eq!(
        local(&st),
        want(&[("117010", "-8500000.00"), ("112800", "8450000.00"), ("395300", "-21428.57"), ("800200", "-28571.43"), ("491800", "100000.00")])
    );
    assert_eq!((bal(&k, "395300"), bal(&k, "800200"), bal(&k, "344200")), (Decimal::ZERO, dec("-50000"), Decimal::ZERO));
    let r = ok(&mut k, &tr(T::HedgeReclass(HedgeReclass { id: s("CH-1"), date: Date::new(2026, 12, 31), amount: None, account: None })));
    assert_eq!(local(&r), want(&[("491800", "-100000.00"), ("861010", "100000.00")]));
    assert_eq!(bal(&k, "861010") + bal(&k, "800200"), dec("50000"));
}

/// TRY-084: when the hedge is discontinued (forecast no longer expected) the cost-of-hedging
/// reserve (21,428.57 amortised to 30 Nov) goes to profit or loss and the amortisation stops;
/// the delivery then takes the whole realised -50,000 to profit or loss. A deal without an
/// excluded element still has nothing to accrue (existing behaviour).
#[test]
fn try_084_discontinued_hedge_releases_the_reserve() {
    let mut k = kernel2();
    ok(&mut k, &deal("CH-2"));
    ok(&mut k, &accrue("CH-2", NOV30));
    let dd = ok(&mut k, &tr(T::Dedesignate(Dedesignate { id: s("CH-2"), date: DEC1, expected: false, reserve: None })));
    assert_eq!(local(&dd), want(&[("395300", "-21428.57"), ("800200", "21428.57")]));
    let e = refuse(&mut k, &accrue("CH-2", Date::new(2026, 12, 10)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    let st = ok(&mut k, &settle("CH-2", None));
    assert_eq!(local(&st), want(&[("117010", "-8500000.00"), ("112800", "8450000.00"), ("332100", "50000.00")]));
    assert_eq!((bal(&k, "395300"), bal(&k, "800200")), (Decimal::ZERO, Decimal::ZERO));

    let mut plain = ForwardDeal {
        id: s("PL-1"),
        product: s("FWD"),
        kind: DealKind::Forward,
        side: Side::Sell,
        currency: s("USD"),
        notional: dec("1000"),
        rate: dec("84"),
        deal_date: NOV15,
        maturity: DEC20,
        premium: Decimal::ZERO,
        bank: None,
        partner: None,
        hedge: None,
    };
    ok(&mut k, &tr(T::ForwardCreate(plain.clone())));
    let e = refuse(&mut k, &accrue("PL-1", NOV30));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    // A forward has no time value to exclude.
    plain.id = s("PL-2");
    plain.hedge = Some(Hedge {
        category: HedgeCategory::FairValue,
        item: s("Firm order"),
        ratio_pct: None,
        excluded: Some(ExcludedElement { kind: ExcludedKind::TimeValue, spot_rate: Some(dec("83")), amount: None }),
    });
    let e = refuse(&mut k, &tr(T::ForwardCreate(plain)));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
}

fn settle_on(id: &str, date: Date, spot: &str, amount: Option<&str>) -> Request {
    tr(T::ForwardSettle(ForwardSettle {
        id: s(id),
        date,
        spot: dec(spot),
        amount: amount.map(dec),
        local_account: s("112800"),
        foreign_account: s("117010"),
    }))
}

fn valuation(id: &str, date: Date, market: Option<&str>, fair: Option<&str>, spot: &str) -> Request {
    tr(T::ForwardValue(ForwardValue {
        id: s(id),
        date,
        market_rate: market.map(dec),
        fair_value: fair.map(dec),
        hedged_change: None,
        spot_rate: Some(dec(spot)),
        excluded_value: None,
    }))
}

/// TRY-087: part delivery of the forward of `try_084_cost_of_hedging_forward_element_excluded`
/// (USD 1,00,000 sold at 84.50, forward element 50,000 over 35 days). 30 Nov: 21,428.57
/// amortised. 1 Dec: USD 40,000 delivered at 84.80 (realised -12,000): the delivered part's
/// 20,000 (40 %) is amortised in full and the open 30,000 to 16 of 35 days (13,714.29):
/// +12,285.72; the delivered part's forward element 20,000 is realised into the cost-of-hedging
/// reserve and its spot element -32,000 (40,000 x (84.00 - 84.80)) goes to the hedge reserve.
/// 10 Dec: amortisation to 25 days (+7,714.28); valuation of the open USD 60,000 at forward 85.10
/// and spot 85.00: fair value -36,000, forward element -6,000 against -30,000 at designation
/// (+24,000 to the cost-of-hedging reserve), spot element -60,000 to the hedge reserve;
/// reversed. 20 Dec: the rest delivered at 85.00 (realised -30,000): amortisation completed
/// (+8,571.43), forward element 30,000 realised, spot element -60,000 to the hedge reserve. In
/// all 50,000 amortised, the cost-of-hedging reserve back at zero, the hedge reserve -92,000.
#[test]
fn try_087_part_delivery_with_an_excluded_element() {
    let mut k = kernel2();
    ok(&mut k, &deal("CH-3"));
    ok(&mut k, &accrue("CH-3", NOV30));
    let p1 = ok(&mut k, &settle_on("CH-3", DEC1, "84.80", Some("40000")));
    assert_eq!(
        local(&p1),
        want(&[("117010", "-3392000.00"), ("112800", "3380000.00"), ("395300", "-7714.28"), ("800200", "-12285.72"), ("491800", "32000.00")])
    );
    assert_eq!(p1.lines.iter().find(|l| l.account == "117010").unwrap().doc, dec("-40000"));
    assert!(k.state.treasury.get("CH-3").unwrap().closed.is_none());
    let dec10 = Date::new(2026, 12, 10);
    let a = ok(&mut k, &accrue("CH-3", dec10));
    assert_eq!(local(&a), want(&[("395300", "7714.28"), ("800200", "-7714.28")]));
    let v = ok(&mut k, &valuation("CH-3", dec10, Some("85.10"), None, "85.00"));
    assert_eq!(local(&v), want(&[("344200", "-36000.00"), ("395300", "-24000.00"), ("491800", "60000.00")]));
    ok(&mut k, &reverse(Date::new(2026, 12, 11), &v.number));
    let p2 = ok(&mut k, &settle_on("CH-3", DEC20, "85.00", None));
    assert_eq!(
        local(&p2),
        want(&[("117010", "-5100000.00"), ("112800", "5070000.00"), ("395300", "-21428.57"), ("800200", "-8571.43"), ("491800", "60000.00")])
    );
    assert!(k.state.treasury.get("CH-3").unwrap().closed.is_some());
    assert_eq!(
        (bal(&k, "395300"), bal(&k, "800200"), bal(&k, "491800"), bal(&k, "344200")),
        (Decimal::ZERO, dec("-50000"), dec("92000"), Decimal::ZERO)
    );
    assert_eq!((bal_doc(&k, "117010"), bal(&k, "117010")), (dec("-100000"), dec("-8492000")));
}

/// TRY-086, fair-value hedge with the forward element excluded: USD 1,00,000 bought forward at
/// 84.00 on 15 Nov for 20 Dec to hedge a firm order; spot at designation 83.60: forward points
/// -40,000 (a cost) amortised, 17,142.86 to 30 Nov. Valuation on 30 Nov (forward 84.60, spot
/// 84.30): fair value 60,000; forward element 30,000 against 40,000 at designation: the
/// change, 30,000 - 40,000 = -10,000, to the cost-of-hedging reserve; the spot element +70,000
/// (83.60 to 84.30) to profit or loss against the hedged item (-70,000); reversed. Delivery at
/// 85.00 (realised 1,00,000): amortisation completed (-22,857.14), forward element -40,000
/// realised into the reserve, spot element 1,40,000 to profit or loss and the hedged item
/// -1,40,000, which then adjusts the machine bought. Profit or loss carries the cost of
/// hedging (40,000) only.
#[test]
fn try_086_fair_value_hedge_with_cost_of_hedging() {
    let mut k = kernel2();
    let fwd = ForwardDeal {
        id: s("FVC-1"),
        product: s("FWD-C"),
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
        hedge: Some(Hedge {
            category: HedgeCategory::FairValue,
            item: s("Machine order"),
            ratio_pct: None,
            excluded: Some(ExcludedElement { spot_rate: Some(dec("83.60")), ..ExcludedElement::default() }),
        }),
    };
    ok(&mut k, &tr(T::ForwardCreate(fwd)));
    let a = ok(&mut k, &accrue("FVC-1", NOV30));
    assert_eq!(local(&a), want(&[("395300", "-17142.86"), ("800200", "17142.86")]));
    let v = ok(&mut k, &valuation("FVC-1", NOV30, Some("84.60"), None, "84.30"));
    assert_eq!(
        local(&v),
        want(&[("166010", "60000.00"), ("395300", "10000.00"), ("331800", "-70000.00"), ("167200", "-70000.00"), ("332100", "70000.00")])
    );
    ok(&mut k, &reverse(DEC1, &v.number));
    let st = ok(&mut k, &settle_on("FVC-1", DEC20, "85.00", None));
    assert_eq!(
        local(&st),
        want(&[
            ("117010", "8500000.00"),
            ("112800", "-8400000.00"),
            ("395300", "17142.86"),
            ("800200", "22857.14"),
            ("331800", "-140000.00"),
            ("167200", "-140000.00"),
            ("332100", "140000.00"),
        ])
    );
    assert_eq!((bal(&k, "395300"), bal(&k, "800200"), bal(&k, "167200")), (Decimal::ZERO, dec("40000"), dec("-140000")));
    let r = ok(&mut k, &tr(T::HedgeReclass(HedgeReclass { id: s("FVC-1"), date: DEC20, amount: None, account: Some(s("140710")) })));
    assert_eq!(local(&r), want(&[("167200", "140000.00"), ("140710", "-140000.00")]));
    assert_eq!(bal(&k, "331800") + bal(&k, "332100"), Decimal::ZERO);
}

/// TRY-086, a call on USD 50,000 at 84 bought for a premium of 40,000 and designated as a
/// cash-flow hedge of an import payment with its time value excluded; spot at designation
/// 83.80: no intrinsic value, time value 40,000 (a cost) amortised, 17,142.86 to 30 Nov.
/// Valuation on 30 Nov (fair value 55,000, spot 84.50): the option asset +15,000; intrinsic
/// value 25,000 to the hedge reserve; time value 30,000 against 40,000 at designation, -10,000
/// to the cost-of-hedging reserve; reversed. Exercise on 20 Dec at 85.00 (realised 50,000):
/// amortisation completed (-22,857.14), the time value realised into its reserve, the premium
/// derecognised and the intrinsic value 50,000 kept in the hedge reserve for the hedged
/// payment. Profit or loss carries the time value (40,000) only.
#[test]
fn try_086_option_time_value_excluded() {
    let mut k = kernel2();
    let mut call = ForwardDeal {
        id: s("OPC-1"),
        product: s("FWD-C"),
        kind: DealKind::Call,
        side: Side::Buy,
        currency: s("USD"),
        notional: dec("50000"),
        rate: dec("84"),
        deal_date: NOV15,
        maturity: DEC20,
        premium: dec("40000"),
        bank: Some(s("112800")),
        partner: None,
        hedge: Some(Hedge { category: HedgeCategory::CashFlow, item: s("Import payment December"), ratio_pct: None, excluded: None }),
    };
    // An option is designated only with its time value excluded.
    let e = refuse(&mut k, &tr(T::ForwardCreate(call.clone())));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    call.hedge.as_mut().unwrap().excluded = Some(ExcludedElement { kind: ExcludedKind::ForwardElement, spot_rate: Some(dec("83.80")), amount: None });
    let e = refuse(&mut k, &tr(T::ForwardCreate(call.clone())));
    assert!(matches!(e, Rejection::TreasuryInvalid(_)), "{e:?}");
    call.hedge.as_mut().unwrap().excluded = Some(ExcludedElement { kind: ExcludedKind::TimeValue, spot_rate: Some(dec("83.80")), amount: None });
    let p = ok(&mut k, &tr(T::ForwardCreate(call)));
    assert_eq!(local(&p), want(&[("166010", "40000.00"), ("112800", "-40000.00")]));
    let a = ok(&mut k, &accrue("OPC-1", NOV30));
    assert_eq!(local(&a), want(&[("395300", "-17142.86"), ("800200", "17142.86")]));
    let v = ok(&mut k, &valuation("OPC-1", NOV30, None, Some("55000"), "84.50"));
    assert_eq!(local(&v), want(&[("166010", "15000.00"), ("395300", "10000.00"), ("491800", "-25000.00")]));
    ok(&mut k, &reverse(DEC1, &v.number));
    let x = ok(&mut k, &settle_on("OPC-1", DEC20, "85.00", None));
    assert_eq!(
        local(&x),
        want(&[
            ("117010", "4250000.00"),
            ("112800", "-4200000.00"),
            ("395300", "17142.86"),
            ("800200", "22857.14"),
            ("491800", "-50000.00"),
            ("166010", "-40000.00")
        ])
    );
    assert_eq!(
        (bal(&k, "395300"), bal(&k, "800200"), bal(&k, "166010"), bal(&k, "491800")),
        (Decimal::ZERO, dec("40000"), Decimal::ZERO, dec("-50000"))
    );
    let fx = x.lines.iter().find(|l| l.account == "117010").unwrap();
    assert_eq!((fx.doc, fx.group), (dec("50000"), dec("50000")));
}
