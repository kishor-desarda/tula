//! Real-estate (the property spec): lettings of rental units (part A), service
//! charges (part B), investment property (part C) and assets held for sale (part D). Every
//! amount is worked out in the test's comment.

mod prp_common;

use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{report, AssetRequest};
use ledger_kernel::lease::LeaseContract;
use ledger_kernel::property::{self, *};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use prp_common::*;
use rust_decimal::Decimal;

fn bill(id: &str, date: Date) -> Request {
    pr(PropertyRequest::Bill(at(id, date)))
}

fn run(id: &str, date: Date) -> Request {
    pr(PropertyRequest::Run(at(id, date)))
}

fn asset(r: AssetRequest) -> Request {
    Request::Asset(r)
}

/// PRP-001 to PRP-007: office T-101 let to C-1 for 24 months from 1 Apr 2026: three months
/// rent-free, then 1,00,000 a month to March 2027 and 1,10,000 a month (escalated) from April
/// 2027, 18 % output tax on each rent; a deposit of 3,00,000 carried at its amount; a cash
/// incentive of 48,000 paid from the bank.
///
/// Income is straight-line over the 731 days of the term: (9 x 1,00,000 + 12 x 1,10,000) =
/// 22,20,000; to 1 May (30 days) 22,20,000 x 30 / 731 = 91,108.07; to 1 Jul (91 days)
/// 2,76,361.15, so 1,85,253.08 more. The incentive reduces income the same way: 48,000 x 30 /
/// 731 = 1,969.90, to 1 Jul 5,975.38 (4,005.48 more). The first rent is billed on 1 Jul:
/// customer 1,18,000 = rent 1,00,000 (off the accrued rent) + tax 18,000. Group currency: the
/// deposit 3,00,000 / 83 = USD 3,614.46.
#[test]
fn prp_001_letting_rent_free_escalation_tax_deposit_incentive() {
    let mut k = kernel();
    let mut lease = rent("L-1", "C-1", "INR", "0", 24);
    lease.payments = (3..12).map(|m| (month(m), dec("100000"))).chain((12..24).map(|m| (month(m), dec("110000")))).collect();
    lease.payment_tax = taxed();
    let l = Letting {
        deposit: Some(DepositReceived { amount: dec("300000"), rate: None, refund: None }),
        incentive: Some(Incentive { amount: dec("48000"), offset_account: Some(s("111400")), partner: None }),
        ..let_of(lease, "T-101")
    };
    let c = ok(&mut k, &pr(PropertyRequest::Let(Box::new(l.clone()))));
    assert_eq!(net(&c), want(&[("180300", "300000.00"), ("282000", "-300000.00"), ("141500", "48000.00"), ("111400", "-48000.00")]));
    assert_eq!(net_group(&c).get("282000"), Some(&dec("-3614.46")));
    assert_eq!(c.lines.iter().find(|x| x.account == "180300").and_then(|x| x.partner.as_deref()), Some("C-1"));
    // The unit cannot be let twice for an overlapping term.
    let twice = Letting { lease: LeaseContract { id: s("L-1B"), ..l.lease.clone() }, ..let_of(l.lease.clone(), "T-101") };
    assert!(matches!(refuse(&mut k, &pr(PropertyRequest::Let(Box::new(twice)))), Rejection::PropertyInvalid(_)));

    let r = ok(&mut k, &run("L-1", month(1)));
    assert_eq!(net(&r), want(&[("427200", "91108.07"), ("862500", "-89138.17"), ("141500", "-1969.90")]));
    // Rent-free: nothing to bill before 1 July.
    assert!(matches!(refuse(&mut k, &bill("L-1", month(1))), Rejection::LeaseInvalid(_)));
    let b = ok(&mut k, &bill("L-1", month(3)));
    assert_eq!(
        net(&b),
        want(&[("180300", "118000.00"), ("427200", "85253.08"), ("275500", "-18000.00"), ("862500", "-181247.60"), ("141500", "-4005.48")])
    );
    assert_eq!(b.tax_items.len(), 1);
    // Disclosure: rental income of TOWER from 1 Apr to 1 Jul = 89,138.17 + 1,81,247.60.
    let x = property::disclosure(&k.config, &k.state, APR1, month(3)).unwrap();
    let tower = x.iter().find(|p| p.property == "TOWER").unwrap();
    assert_eq!(tower.rental_income, dec("270385.77"));
}

/// PRP-008 to PRP-012: T-102 let to C-2 for 12 months at 50,000 a month in advance with a
/// deposit of 1,20,000 measured at amortised cost at 12 % (1 % a month) to the refund on 1 Apr
/// 2027: fair value 1,20,000 / 1.01^12 = 1,06,493.91; the 13,506.09 above it is rent received
/// in advance (deferred rent), released straight-line over the 365 days.
///
/// Run to 1 May: income 6,00,000 x 30 / 365 = 49,315.07; deposit interest 1,06,493.91 x 1 % =
/// 1,064.94; deferred rent 13,506.09 x 30 / 365 = 1,110.09.
///
/// Modification on 1 Oct (rents to October billed, 3,50,000): the term runs to 1 Apr 2028 at
/// 55,000 a month from 1 Nov 2026 (17 payments, 9,35,000). Income to 1 Oct was 6,00,000 x 183
/// / 365 = 3,00,821.92, so 49,178.08 was billed in advance; the new lease spreads 9,35,000 +
/// 49,178.08 = 9,84,178.08 over the 548 days to 1 Apr 2028. Run to 1 Nov: 9,84,178.08 x 31 /
/// 548 = 55,674.31; interest 1,06,493.91 x (1.01^7 - 1.01^6) = 1,130.46; deferred rent 1,147.09.
///
/// Termination on 1 Dec (rents to December billed): accrued rent -49,178.08 + 1,09,552.67
/// (61 days of the new lease) - 1,10,000 = -49,625.41 is income now; deferred rent left
/// 13,506.09 - 9,028.73 = 4,477.36 too; fee 25,000; the deposit (book 1,06,493.91 + 8 months'
/// interest 8,823.73 = 1,15,317.64) is refunded less 10,000 retained, the 4,682.36 to its
/// amount is interest.
#[test]
fn prp_008_deposit_at_amortised_cost_modification_and_termination() {
    let mut k = kernel();
    let l = Letting {
        deposit: Some(DepositReceived { amount: dec("120000"), rate: Some(dec("12")), refund: None }),
        ..let_of(rent("L-2", "C-2", "INR", "50000", 12), "T-102")
    };
    let c = ok(&mut k, &pr(PropertyRequest::Let(Box::new(l))));
    assert_eq!(net(&c), want(&[("180300", "120000.00"), ("282000", "-106493.91"), ("282100", "-13506.09")]));
    let b = ok(&mut k, &bill("L-2", month(0)));
    assert_eq!(net(&b), want(&[("180300", "50000.00"), ("427200", "-50000.00")]));
    let r = ok(&mut k, &run("L-2", month(1)));
    assert_eq!(
        net(&r),
        want(&[("427200", "49315.07"), ("862500", "-50425.16"), ("765000", "1064.94"), ("282000", "-1064.94"), ("282100", "1110.09")])
    );
    for m in 1..=6 {
        ok(&mut k, &bill("L-2", month(m)));
    }
    let payments: Vec<(Date, Decimal)> = (7..24).map(|m| (month(m), dec("55000"))).collect();
    let modify = |date: Date| pr(PropertyRequest::Modify(Modify { id: s("L-2"), date, payments: payments.clone(), end: month(24) }));
    // Every rent due by 1 Oct is billed: the modification posts nothing by itself.
    let mo = ok(&mut k, &modify(month(6)));
    assert!(mo.lines.is_empty());
    let seg = &k.state.lease.items["L-2"].segment;
    assert_eq!((seg.straight_line, seg.dep_end), (Some(dec("984178.08")), month(24)));
    let r = ok(&mut k, &run("L-2", month(7)));
    assert_eq!(
        net(&r),
        want(&[("427200", "55674.31"), ("862500", "-56821.40"), ("765000", "1130.46"), ("282000", "-1130.46"), ("282100", "1147.09")])
    );
    ok(&mut k, &bill("L-2", month(7)));
    let end = |date: Date| pr(PropertyRequest::Terminate(EndLetting { id: s("L-2"), date, penalty: dec("25000"), retained: dec("10000") }));
    assert!(matches!(refuse(&mut k, &end(month(8))), Rejection::PropertyInvalid(_)), "December's rent is due and not billed");
    ok(&mut k, &bill("L-2", month(8)));
    let t = ok(&mut k, &end(month(8)));
    assert_eq!(
        net(&t),
        want(&[
            ("427200", "49625.41"),
            ("862500", "-54102.77"),
            ("282100", "4477.36"),
            ("180300", "-85000.00"),
            ("801700", "-35000.00"),
            ("282000", "115317.64"),
            ("765000", "4682.36"),
        ])
    );
    for a in ["427200", "282000", "282100"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a} cleared");
    }
    assert!(k.state.lease.items["L-2"].closed.is_some());
    assert!(matches!(refuse(&mut k, &bill("L-2", month(9))), Rejection::PropertyInvalid(_)));
}

/// PRP-013 to PRP-015: service charges of TOWER for 1 Apr 2026 to 31 Mar 2027. Costs 1,20,000
/// (30 Jun) + 1,00,000 (31 Dec) = 2,20,000 by area (600 + 400 + 1,000 = 2,000). S-1 lets T-101
/// all year with an advance of 5,000 a month taxed at 18 %: share 2,20,000 x 600 / 2,000 =
/// 66,000, advances 60,000, balance 6,000 + tax 1,080 = 7,080 invoiced. S-2 lets T-102 from
/// 1 Oct (182 of 365 days) with an advance of 2,000 without tax: share 44,000 x 182 / 365 =
/// 21,939.73, advances 12,000, balance 9,939.73. T-103 is vacant: the owner bears 2,20,000 -
/// 66,000 - 21,939.73 = 1,32,060.27.
#[test]
fn prp_013_service_charge_settlement() {
    let mut k = kernel();
    let sc = |advance: &str, tax: Option<&str>| Some(ServiceCharge { advance: dec(advance), tax_code: tax.map(s) });
    let s1 = Letting { service_charge: sc("5000", Some("RS")), ..let_of(rent("S-1", "C-1", "INR", "40000", 12), "T-101") };
    let s2 =
        Letting { service_charge: sc("2000", None), ..let_of(LeaseContract { start: month(6), ..rent("S-2", "C-2", "INR", "30000", 12) }, "T-102") };
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(s1))));
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(s2))));
    let b = ok(&mut k, &bill("S-1", month(0)));
    assert_eq!(net(&b), want(&[("180300", "45900.00"), ("427200", "-40000.00"), ("283000", "-5000.00"), ("275500", "-900.00")]));
    for m in 1..12 {
        ok(&mut k, &bill("S-1", month(m)));
    }
    for m in 6..12 {
        ok(&mut k, &bill("S-2", month(m)));
    }
    for (date, amount) in [(d(2026, 6, 30), "120000"), (d(2026, 12, 31), "100000")] {
        let mut j = sample::journal("JE", date, "INR", &[("474600", None, amount), ("111400", None, &format!("-{amount}"))]);
        if let Request::Journal(x) = &mut j {
            x.lines[0].assignment = Some(s("TOWER"));
        }
        ok(&mut k, &j);
    }
    let settle =
        pr(PropertyRequest::Settle(ServiceSettlement { property: s("TOWER"), from: APR1, to: d(2027, 3, 31), date: d(2027, 4, 15), key: Key::Area }));
    let st = ok(&mut k, &settle);
    assert_eq!(
        net(&st),
        want(&[("283000", "72000.00"), ("474600", "-220000.00"), ("180300", "17019.73"), ("275500", "-1080.00"), ("474700", "132060.27")])
    );
    assert_eq!(st.tax_items.len(), 1);
    assert_eq!(bal(&k, "474600"), Decimal::ZERO);
    assert_eq!(bal(&k, "283000"), Decimal::ZERO);
    // A period is settled once.
    assert!(matches!(refuse(&mut k, &settle), Rejection::PropertyInvalid(_)));
}

/// PRP-016 and PRP-017: a letting in a foreign currency: T-103 let for USD 1,000 a month (12 months from
/// 1 Apr 2026) with a deposit of USD 2,000. At 83: deposit 1,66,000; first rent 83,000; run to
/// 1 May USD 12,000 x 30 / 365 = 986.30 = 81,862.90. The deposit is refunded on 10 Dec at 85:
/// the tenant is credited USD 2,000 = 1,70,000; the liability goes at its book value 1,66,000;
/// the 4,000 is an exchange loss (group currency USD: no difference).
#[test]
fn prp_016_letting_in_a_foreign_currency() {
    let mut k = kernel();
    let l = Letting {
        deposit: Some(DepositReceived { amount: dec("2000"), rate: None, refund: None }),
        ..let_of(rent("U-1", "C-3", "USD", "1000", 12), "T-103")
    };
    let c = ok(&mut k, &pr(PropertyRequest::Let(Box::new(l))));
    assert_eq!(net(&c), want(&[("180300", "2000.00"), ("282000", "-2000.00")]));
    assert_eq!(net_local(&c), want(&[("180300", "166000.00"), ("282000", "-166000.00")]));
    assert_eq!(net_group(&c), want(&[("180300", "2000.00"), ("282000", "-2000.00")]));
    let b = ok(&mut k, &bill("U-1", month(0)));
    assert_eq!(net_local(&b), want(&[("180300", "83000.00"), ("427200", "-83000.00")]));
    let r = ok(&mut k, &run("U-1", month(1)));
    assert_eq!(net(&r), want(&[("427200", "986.30"), ("862500", "-986.30")]));
    assert_eq!(net_local(&r), want(&[("427200", "81862.90"), ("862500", "-81862.90")]));
    let f = ok(&mut k, &pr(PropertyRequest::RefundDeposit(DepositRefund { id: s("U-1"), date: d(2026, 12, 10), retained: Decimal::ZERO })));
    assert_eq!(net(&f), want(&[("282000", "2000.00"), ("180300", "-2000.00")]));
    assert_eq!(net_local(&f), want(&[("282000", "166000.00"), ("180300", "-170000.00"), ("330600", "4000.00")]));
    assert_eq!(net_group(&f), want(&[("282000", "2000.00"), ("180300", "-2000.00")]));
    assert!(matches!(
        refuse(&mut k, &pr(PropertyRequest::RefundDeposit(DepositRefund { id: s("U-1"), date: d(2026, 12, 10), retained: Decimal::ZERO }))),
        Rejection::PropertyInvalid(_)
    ));
}

/// PRP-018: sales-based rent of 2 % on the tenant's sales of 10,00,000 for April: 20,000 lease
/// income when it arises, billed with the letting's 18 % tax: customer 23,600.
#[test]
fn prp_018_sales_based_rent() {
    let mut k = kernel();
    let mut lease = rent("VR-1", "C-1", "INR", "100000", 12);
    lease.payment_tax = taxed();
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(let_of(lease, "T-101")))));
    let v = pr(PropertyRequest::Variable(VariableRent { id: s("VR-1"), date: d(2026, 4, 30), amount: dec("20000") }));
    assert_eq!(net(&ok(&mut k, &v)), want(&[("180300", "23600.00"), ("862500", "-20000.00"), ("275500", "-3600.00")]));
    let zero = pr(PropertyRequest::Variable(VariableRent { id: s("VR-1"), date: d(2026, 4, 30), amount: Decimal::ZERO }));
    assert!(matches!(refuse(&mut k, &zero), Rejection::PropertyInvalid(_)));
}

/// PRP-019 to PRP-023, cost model: IP-1 (TOWER) bought on 1 Apr 2026 for 36,00,000 is
/// depreciated by the asset run, 30 years straight line = 10,000 a month on the investment
/// property accounts. B-1, owner-occupied, bought for 18,00,000 (5,000 a month), is let out from
/// 30 Jun: it moves to IP-2 (ANNEX) at its carrying amount (cost 18,00,000, depreciation
/// 15,000). TOWER becomes inventory on 30 Jun (development for sale): 36,00,000 - 30,000 =
/// 35,70,000 to inventory, no result. Inventory of 5,00,000 is let out (STORE, IP-3). ANNEX goes
/// back to owner-occupied B-2 on 31 Jul after July's depreciation (20,000 in all). A fair value
/// of 45,00,000 (level 3) is recorded for TOWER on 30 Jun for the disclosure, with no posting.
#[test]
fn prp_019_cost_model_depreciation_transfers_and_fair_value_disclosure() {
    let mut k = kernel();
    ok(&mut k, &asset(AssetRequest::Acquisition(ax::acquisition("IP-1", APR1, "3600000"))));
    ok(&mut k, &asset(AssetRequest::Acquisition(ax::acquisition("B-1", APR1, "1800000"))));
    let r1 = ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, 1))));
    assert_eq!(net(&r1), want(&[("641600", "15000.00"), ("115900", "-10000.00"), ("122400", "-5000.00")]));
    for p in 2..=3 {
        ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    let jun30 = d(2026, 6, 30);
    let fv = ok(&mut k, &pr(PropertyRequest::FairValue(FairValue { property: s("TOWER"), date: jun30, fair_value: dec("4500000"), level: Some(3) })));
    assert!(fv.lines.is_empty());
    let x = property::disclosure(&k.config, &k.state, APR1, jun30).unwrap();
    let tower = x.iter().find(|p| p.property == "TOWER").unwrap();
    assert_eq!((tower.carrying, tower.fair_value), (dec("3570000"), Some((jun30, dec("4500000"), Some(3)))));

    let transfer = |property: &str, date: Date, kind: TransferKind| pr(PropertyRequest::Transfer(Transfer { property: s(property), date, kind }));
    let t1 = ok(&mut k, &transfer("ANNEX", jun30, TransferKind::FromOwnerOccupied { asset: s("B-1"), fair_value: None }));
    assert_eq!(net(&t1), want(&[("121200", "-1800000.00"), ("122400", "15000.00"), ("115000", "1800000.00"), ("115900", "-15000.00")]));
    let t2 = ok(&mut k, &transfer("TOWER", jun30, TransferKind::ToInventory { account: s("146000"), fair_value: None }));
    assert_eq!(net(&t2), want(&[("115000", "-3600000.00"), ("115900", "30000.00"), ("146000", "3570000.00")]));
    let t3 = ok(&mut k, &transfer("STORE", jun30, TransferKind::FromInventory { account: s("146000"), carrying: dec("500000"), fair_value: None }));
    assert_eq!(net(&t3), want(&[("115000", "500000.00"), ("146000", "-500000.00")]));
    // Under the cost model a transfer is at carrying amount.
    let e = refuse(&mut k, &transfer("ANNEX", jun30, TransferKind::ToOwnerOccupied { asset: s("B-2"), fair_value: Some(dec("1")) }));
    assert!(matches!(e, Rejection::PropertyInvalid(_)));
    ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, 4))));
    let t4 = ok(&mut k, &transfer("ANNEX", d(2026, 7, 31), TransferKind::ToOwnerOccupied { asset: s("B-2"), fair_value: None }));
    assert_eq!(net(&t4), want(&[("115000", "-1800000.00"), ("115900", "20000.00"), ("121200", "1800000.00"), ("122400", "-20000.00")]));
    let x = property::disclosure(&k.config, &k.state, APR1, d(2026, 7, 31)).unwrap();
    let annex = x.iter().find(|p| p.property == "ANNEX").unwrap();
    assert_eq!(annex.transfers, vec![(jun30, s("from owner-occupied")), (d(2026, 7, 31), s("to owner-occupied"))]);
}

/// PRP-024 to PRP-028, fair value model (company option, no depreciation): PARK bought for
/// 50,00,000 on 1 Apr 2026; fair value 55,00,000 on 30 Sep (gain 5,00,000), 52,00,000 on 31 Mar
/// 2027 (loss 3,00,000); sold for 54,00,000 on 15 Apr 2027 (gain 2,00,000). B-3 (36,00,000,
/// 10,000 a month) is let out on 30 Sep at a fair value of 40,00,000: carrying 35,40,000, the
/// 4,60,000 increase is a revaluation surplus; PARK2 goes back to owner-occupied B-4 on 31 Dec
/// at 41,00,000 (gain 1,00,000; deemed cost of B-4). PARK3 comes from inventory of 20,00,000 at
/// 25,00,000 (gain 5,00,000) and goes back at 26,00,000 (gain 1,00,000).
#[test]
fn prp_024_fair_value_model() {
    let mut k = kernel();
    let acq = ok(
        &mut k,
        &pr(PropertyRequest::Acquire(Acquire {
            property: s("PARK"),
            date: APR1,
            amount: dec("5000000"),
            offset: PartnerOffset { account: s("220900"), partner: Some(s("V-1")) },
        })),
    );
    assert_eq!(net(&acq), want(&[("116000", "5000000.00"), ("220900", "-5000000.00")]));
    let fv = |property: &str, date: Date, v: &str| {
        pr(PropertyRequest::FairValue(FairValue { property: s(property), date, fair_value: dec(v), level: Some(2) }))
    };
    assert_eq!(net(&ok(&mut k, &fv("PARK", d(2026, 9, 30), "5500000"))), want(&[("116000", "500000.00"), ("802100", "-500000.00")]));
    assert_eq!(net(&ok(&mut k, &fv("PARK", d(2027, 3, 31), "5200000"))), want(&[("116000", "-300000.00"), ("802100", "300000.00")]));
    let sale = pr(PropertyRequest::Dispose(Dispose {
        property: s("PARK"),
        date: d(2027, 4, 15),
        proceeds: dec("5400000"),
        offset: PartnerOffset { account: s("180300"), partner: Some(s("C-1")) },
    }));
    assert_eq!(net(&ok(&mut k, &sale)), want(&[("180300", "5400000.00"), ("116000", "-5200000.00"), ("893500", "-200000.00")]));
    assert!(matches!(refuse(&mut k, &fv("PARK", d(2027, 4, 30), "1")), Rejection::PropertyInvalid(_)));

    ok(&mut k, &asset(AssetRequest::Acquisition(ax::acquisition("B-3", APR1, "3600000"))));
    for p in 1..=6 {
        ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    let transfer = |property: &str, date: Date, kind: TransferKind| pr(PropertyRequest::Transfer(Transfer { property: s(property), date, kind }));
    let sep30 = d(2026, 9, 30);
    let t1 = ok(&mut k, &transfer("PARK2", sep30, TransferKind::FromOwnerOccupied { asset: s("B-3"), fair_value: Some(dec("4000000")) }));
    assert_eq!(net(&t1), want(&[("121200", "-3600000.00"), ("122400", "60000.00"), ("116000", "4000000.00"), ("316000", "-460000.00")]));
    let t2 = ok(&mut k, &transfer("PARK2", d(2026, 12, 31), TransferKind::ToOwnerOccupied { asset: s("B-4"), fair_value: Some(dec("4100000")) }));
    assert_eq!(net(&t2), want(&[("116000", "-4000000.00"), ("802100", "-100000.00"), ("121200", "4100000.00")]));
    assert_eq!(report::register(&k.config, &k.state, "B-4", "01").unwrap().cost, dec("4100000"));

    let t3 = ok(
        &mut k,
        &transfer("PARK3", sep30, TransferKind::FromInventory { account: s("146000"), carrying: dec("2000000"), fair_value: Some(dec("2500000")) }),
    );
    assert_eq!(net(&t3), want(&[("116000", "2500000.00"), ("146000", "-2000000.00"), ("802100", "-500000.00")]));
    let t4 = ok(&mut k, &transfer("PARK3", d(2026, 12, 31), TransferKind::ToInventory { account: s("146000"), fair_value: Some(dec("2600000")) }));
    assert_eq!(net(&t4), want(&[("116000", "-2500000.00"), ("802100", "-100000.00"), ("146000", "2600000.00")]));
    assert_eq!(bal(&k, "116000"), Decimal::ZERO);
    // Fair value model: a transfer needs the fair value.
    let e = refuse(
        &mut k,
        &transfer("PARK3", d(2027, 1, 31), TransferKind::FromInventory { account: s("146000"), carrying: dec("1"), fair_value: None }),
    );
    assert!(matches!(e, Rejection::PropertyInvalid(_)));
}

/// PRP-029 to PRP-033: H-1 (36,00,000 on 1 Apr 2026, 10,000 a month) is held for sale from
/// 30 Sep 2026 after six months' depreciation: carrying 35,40,000 shown as held for sale; fair
/// value 34,00,000 less costs to sell 50,000 = 33,50,000: write-down 1,90,000. October's run
/// depreciates nothing. On 31 Oct the fair value less costs is 36,50,000: the write-down is
/// reversed in full (1,90,000) but not beyond it. On 15 Nov it is 34,50,000 again: write-down
/// 90,000. Sold on 30 Nov for 34,50,000: the register's loss 35,40,000 - 34,50,000 = 90,000 and
/// the allowance of 90,000 released into the result on disposal. H-2 is held from 30 Sep at a
/// fair value of 30,00,000 less costs of 50,000 (write-down 5,90,000) and no longer held on 31 Dec: presentation and
/// write-down reversed; depreciation resumes.
#[test]
fn prp_029_assets_held_for_sale() {
    let mut k = kernel();
    for a in ["H-1", "H-2"] {
        ok(&mut k, &asset(AssetRequest::Acquisition(ax::acquisition(a, APR1, "3600000"))));
    }
    for p in 1..=6 {
        ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    let sep30 = d(2026, 9, 30);
    let hold = |a: &str, date: Date, fv: &str| {
        pr(PropertyRequest::HoldForSale(HoldForSale { asset: s(a), date, fair_value: dec(fv), costs_to_sell: dec("50000") }))
    };
    // The asset master must carry the classification date first (depreciation stops).
    assert!(matches!(refuse(&mut k, &hold("H-1", sep30, "3400000")), Rejection::PropertyInvalid(_)));
    for a in ["H-1", "H-2"] {
        if let Some(m) = k.config.assets.assets.get_mut(a) {
            m.held_for_sale = Some(sep30);
        }
    }
    let h = ok(&mut k, &hold("H-1", sep30, "3400000"));
    assert_eq!(net(&h), want(&[("117000", "3540000.00"), ("117100", "-3540000.00"), ("491300", "190000.00"), ("117200", "-190000.00")]));
    ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, 7))));
    assert_eq!(report::register(&k.config, &k.state, "H-1", "01").unwrap().ordinary, dec("-60000"));
    let remeasure = |date: Date, fv: &str| {
        pr(PropertyRequest::RemeasureHeld(HoldForSale { asset: s("H-1"), date, fair_value: dec(fv), costs_to_sell: dec("50000") }))
    };
    assert_eq!(net(&ok(&mut k, &remeasure(d(2026, 10, 31), "3700000"))), want(&[("117200", "190000.00"), ("491300", "-190000.00")]));
    assert_eq!(net(&ok(&mut k, &remeasure(d(2026, 11, 15), "3500000"))), want(&[("491300", "90000.00"), ("117200", "-90000.00")]));
    let sold = ok(&mut k, &pr(PropertyRequest::SellHeld(Box::new(SellHeld { retirement: ax::sale("H-1", d(2026, 11, 30), "3450000") }))));
    assert_eq!(
        net(&sold),
        want(&[
            ("180300", "3450000.00"),
            ("121200", "-3600000.00"),
            ("122400", "60000.00"),
            ("841200", "90000.00"),
            ("117000", "-3540000.00"),
            ("117100", "3540000.00"),
            ("117200", "90000.00"),
            ("893500", "-90000.00"),
        ])
    );

    let h2 = ok(&mut k, &hold("H-2", sep30, "3000000"));
    assert_eq!(net(&h2).get("117200"), Some(&dec("-590000.00")));
    let unhold = pr(PropertyRequest::Unhold(Unhold { asset: s("H-2"), date: d(2026, 12, 31) }));
    // The held-for-sale date must be removed first (depreciation resumes).
    assert!(matches!(refuse(&mut k, &unhold), Rejection::PropertyInvalid(_)));
    if let Some(m) = k.config.assets.assets.get_mut("H-2") {
        m.held_for_sale = None;
    }
    let u = ok(&mut k, &unhold);
    assert_eq!(net(&u), want(&[("117000", "-3540000.00"), ("117100", "3540000.00"), ("117200", "590000.00"), ("491300", "-590000.00")]));
    for a in ["117000", "117100", "117200"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
}

/// PRP-034: a real-estate document is reversed only latest first; the reversal takes its
/// events out of the register.
#[test]
fn prp_034_reversal_latest_first() {
    let mut k = kernel();
    let c = ok(&mut k, &pr(PropertyRequest::Let(Box::new(let_of(rent("L-9", "C-1", "INR", "10000", 12), "T-103")))));
    let b = ok(&mut k, &bill("L-9", month(0)));
    let e = refuse(&mut k, &sample::reverse(month(0), &c.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &sample::reverse(month(0), &b.number));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    ok(&mut k, &bill("L-9", month(0)));
}

/// PRP-035: real estate is off unless configured.
#[test]
fn prp_035_off_unless_configured() {
    let mut k = Kernel::new(sample::config());
    let e = refuse(&mut k, &pr(PropertyRequest::Run(at("X", APR1))));
    assert!(matches!(e, Rejection::PropertyInvalid(_)), "{e:?}");
}

/// PRP-037 to PRP-043: two disposal groups held for sale from 30 Sep 2026.
///
/// Buildings G-1 (36,00,000) and G-2 (18,00,000), acquired 1 Apr 2026, 30 years straight line,
/// depreciated April to September: carrying amounts 35,40,000 and 17,70,000. DG-1 is a
/// discontinued operation (OP-1): G-1, G-2, goodwill 3,00,000, inventories 2,00,000 and trade
/// payables 4,00,000; carrying amount 35,40,000 + 17,70,000 + 3,00,000 + 2,00,000 - 4,00,000 =
/// 54,10,000. Fair value 49,00,000 less costs to sell 1,00,000 = 48,00,000: write-down 6,10,000,
/// goodwill first (3,00,000), the 3,10,000 left pro rata 35,40,000 : 17,70,000 = 2,06,666.67 and
/// 1,03,333.33; inventories take none. Group currency USD at 83 per line: 35,40,000 = 42,650.60,
/// 17,70,000 = 21,325.30, 3,00,000 = 3,614.46, 2,00,000 = 2,409.64 (assets 58,10,000 = 70,000.00);
/// 4,00,000 = 4,819.28; write-downs 3,00,000 = 3,614.46, 2,06,666.67 = 2,489.96 and 1,03,333.33 =
/// 1,244.98, so 7,349.40.
///
/// 31 Oct: fair value 50,50,000, so 49,50,000 and a write-down of 4,60,000: gain 1,50,000, not on
/// goodwill, pro rata on the assets' carrying amounts 33,33,333.33 : 16,66,666.67 = 1,00,000 and
/// 50,000 (USD 1,204.82 + 602.41). 15 Nov: fair value 60,00,000, so 59,00,000 is above the
/// carrying amount: the gain is capped at the write-downs on the assets left, 1,06,666.67 +
/// 53,333.33 = 1,60,000 (USD 1,285.14 + 642.57); goodwill stays written down by 3,00,000.
///
/// Sale on 30 Nov for 50,00,000: the register retires G-1 and G-2 (net book value 53,10,000, loss
/// 3,10,000); goodwill, inventories and payables leave against the result on disposal (net
/// 1,00,000 debit) and the goodwill write-down 3,00,000 is released into it: 893500 net
/// -2,00,000. Result of the operation: 6,10,000 - 1,50,000 - 1,60,000 + 3,10,000 - 2,00,000 =
/// 4,10,000 loss: the goodwill impairment 3,00,000 kept and 1,10,000 on the sale (carrying amount
/// after the write-down 51,10,000 less the proceeds 50,00,000).
///
/// DG-2: G-3 (18,00,000, carrying 17,70,000) with goodwill 1,00,000; fair value 17,50,000 less
/// 30,000 = 17,20,000 against 18,70,000: write-down 1,50,000 = goodwill 1,00,000 + G-3 50,000.
/// No longer held for sale on 31 Dec: presentation reversed, G-3's 50,000 written back, the
/// goodwill write-down kept and moved onto the goodwill account.
#[test]
fn prp_037_disposal_group_held_for_sale_and_discontinued_operation() {
    use ledger_kernel::assets::{RetireItem, Share};
    let mut k = kernel();
    for a in ["G-1", "G-2", "G-3"] {
        k.config.assets.assets.insert(s(a), building("BLD", a));
    }
    for (a, amount) in [("G-1", "3600000"), ("G-2", "1800000"), ("G-3", "1800000")] {
        ok(&mut k, &asset(AssetRequest::Acquisition(ax::acquisition(a, APR1, amount))));
    }
    for p in 1..=6 {
        ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    let sep30 = d(2026, 9, 30);
    let item =
        |id: &str, kind: MemberKind, account: &str, amount: &str| GroupAccountItem { id: s(id), kind, account: s(account), amount: dec(amount) };
    let dg1 = DisposalGroup {
        id: s("DG-1"),
        date: sep30,
        assets: vec![s("G-1"), s("G-2")],
        items: vec![
            item("GW", MemberKind::Goodwill, "118000", "300000"),
            item("INV", MemberKind::Other, "147000", "200000"),
            item("PAY", MemberKind::Liability, "287500", "400000"),
        ],
        fair_value: dec("4900000"),
        costs_to_sell: dec("100000"),
        discontinued: Some(s("OP-1")),
    };
    let hold1 = pr(PropertyRequest::HoldGroup(Box::new(dg1.clone())));
    // Depreciation must stop first: the masters carry the classification date.
    assert!(matches!(refuse(&mut k, &hold1), Rejection::PropertyInvalid(_)));
    for a in ["G-1", "G-2", "G-3"] {
        if let Some(m) = k.config.assets.assets.get_mut(a) {
            m.held_for_sale = Some(sep30);
        }
    }
    let h = ok(&mut k, &hold1);
    assert_eq!(
        net(&h),
        want(&[
            ("117000", "5810000.00"),
            ("117100", "-5810000.00"),
            ("287200", "-400000.00"),
            ("287100", "400000.00"),
            ("491300", "610000.00"),
            ("117200", "-610000.00"),
        ])
    );
    assert_eq!(net_local(&h), net(&h));
    assert_eq!(
        net_group(&h),
        want(&[
            ("117000", "70000.00"),
            ("117100", "-70000.00"),
            ("287200", "-4819.28"),
            ("287100", "4819.28"),
            ("491300", "7349.40"),
            ("117200", "-7349.40"),
        ])
    );
    let allowances = |k: &Kernel| -> Vec<(String, Decimal)> {
        held_group(&k.state, "DG-1").unwrap().terms.members.iter().map(|m| (m.id.clone(), m.allowance)).collect()
    };
    let al = |x: &[(&str, &str)]| -> Vec<(String, Decimal)> { x.iter().map(|(a, v)| (s(a), dec(v))).collect() };
    assert_eq!(allowances(&k), al(&[("G-1", "206666.67"), ("G-2", "103333.33"), ("GW", "300000"), ("INV", "0"), ("PAY", "0")]));
    assert!(h.lines.iter().all(|l| l.attrs.get(DISCONTINUED).map(String::as_str) == Some("OP-1")));
    // One classification at a time: the id is taken, an asset of a group is not held on its own.
    assert!(matches!(refuse(&mut k, &hold1), Rejection::PropertyInvalid(_)));
    let single = pr(PropertyRequest::HoldForSale(HoldForSale { asset: s("G-1"), date: sep30, fair_value: dec("1"), costs_to_sell: Decimal::ZERO }));
    assert!(matches!(refuse(&mut k, &single), Rejection::PropertyInvalid(_)));

    let measure = |date: Date, fv: &str| {
        pr(PropertyRequest::RemeasureGroup(GroupMeasure { id: s("DG-1"), date, fair_value: dec(fv), costs_to_sell: dec("100000") }))
    };
    let r1 = ok(&mut k, &measure(d(2026, 10, 31), "5050000"));
    assert_eq!(net(&r1), want(&[("117200", "150000.00"), ("491300", "-150000.00")]));
    assert_eq!(net_group(&r1), want(&[("117200", "1807.23"), ("491300", "-1807.23")]));
    assert_eq!(allowances(&k), al(&[("G-1", "106666.67"), ("G-2", "53333.33"), ("GW", "300000"), ("INV", "0"), ("PAY", "0")]));
    let r2 = ok(&mut k, &measure(d(2026, 11, 15), "6000000"));
    assert_eq!(net(&r2), want(&[("117200", "160000.00"), ("491300", "-160000.00")]));
    assert_eq!(net_group(&r2), want(&[("117200", "1927.71"), ("491300", "-1927.71")]));
    assert_eq!(allowances(&k), al(&[("G-1", "0"), ("G-2", "0"), ("GW", "300000"), ("INV", "0"), ("PAY", "0")]));

    // DG-2, then a group with an asset of another group is refused.
    let dg2 = DisposalGroup {
        id: s("DG-2"),
        date: sep30,
        assets: vec![s("G-3")],
        items: vec![item("GW2", MemberKind::Goodwill, "118000", "100000")],
        fair_value: dec("1750000"),
        costs_to_sell: dec("30000"),
        discontinued: None,
    };
    let h2 = ok(&mut k, &pr(PropertyRequest::HoldGroup(Box::new(dg2.clone()))));
    assert_eq!(net(&h2), want(&[("117000", "1870000.00"), ("117100", "-1870000.00"), ("491300", "150000.00"), ("117200", "-150000.00")]));
    let dg3 = DisposalGroup { id: s("DG-3"), ..dg2 };
    assert!(matches!(refuse(&mut k, &pr(PropertyRequest::HoldGroup(Box::new(dg3)))), Rejection::PropertyInvalid(_)));

    // Sale of DG-1: the sale must retire every asset of the group.
    let only_g1 = pr(PropertyRequest::SellGroup(Box::new(SellGroup { id: s("DG-1"), retirement: ax::sale("G-1", d(2026, 11, 30), "5000000") })));
    assert!(matches!(refuse(&mut k, &only_g1), Rejection::PropertyInvalid(_)));
    let mut r = ax::sale("G-1", d(2026, 11, 30), "5000000");
    r.items.push(RetireItem { asset: s("G-2"), share: Share::Full });
    let sold = ok(&mut k, &pr(PropertyRequest::SellGroup(Box::new(SellGroup { id: s("DG-1"), retirement: r }))));
    assert_eq!(
        net(&sold),
        want(&[
            ("180300", "5000000.00"),
            ("121200", "-5400000.00"),
            ("122400", "90000.00"),
            ("841200", "310000.00"),
            ("117000", "-5810000.00"),
            ("117100", "5810000.00"),
            ("287200", "400000.00"),
            ("287100", "-400000.00"),
            ("118000", "-300000.00"),
            ("147000", "-200000.00"),
            ("287500", "400000.00"),
            ("893500", "-200000.00"),
            ("117200", "300000.00"),
        ])
    );
    let g = net_group(&sold);
    for (a, v) in [("117000", "-70000.00"), ("117100", "70000.00"), ("287200", "4819.28"), ("117200", "3614.46")] {
        assert_eq!(g.get(a), Some(&dec(v)), "{a}");
    }
    assert!(sold.lines.iter().all(|l| l.attrs.get(DISCONTINUED).map(String::as_str) == Some("OP-1")));
    assert_eq!(sold.attrs.get(DISCONTINUED).map(String::as_str), Some("OP-1"));
    // The discontinued operation's result, shown separately.
    if let Some(a) = k.config.accounts.get_mut("841200") {
        a.pl_type = Some(s("X"));
    }
    let op = property::discontinued(&k.config, &k.state, "OP-1", APR1, d(2027, 3, 31));
    assert_eq!(op.result, dec("410000"));
    assert_eq!(op.accounts.get("491300"), Some(&dec("300000")));
    assert_eq!(op.accounts.get("893500"), Some(&dec("-200000")));
    for a in ["117000", "117100", "117200", "287200", "287100"] {
        assert_eq!(op.accounts.get(a), None, "{a}");
    }

    // DG-2 no longer held for sale: the date must go first (depreciation resumes).
    let unhold = pr(PropertyRequest::UnholdGroup(at("DG-2", d(2026, 12, 31))));
    assert!(matches!(refuse(&mut k, &unhold), Rejection::PropertyInvalid(_)));
    if let Some(m) = k.config.assets.assets.get_mut("G-3") {
        m.held_for_sale = None;
    }
    let u = ok(&mut k, &unhold);
    assert_eq!(
        net(&u),
        want(&[("117000", "-1870000.00"), ("117100", "1870000.00"), ("117200", "150000.00"), ("491300", "-50000.00"), ("118000", "-100000.00")])
    );
    for a in ["117000", "117100", "117200", "287200", "287100"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
}

fn sales_terms() -> SalesRent {
    SalesRent {
        tiers: vec![
            SalesTier { breakpoint: dec("1000000"), rate: dec("5"), minimum: None },
            SalesTier { breakpoint: dec("2000000"), rate: dec("8"), minimum: Some(dec("10000")) },
        ],
        minimum: Some(dec("20000")),
        maximum: Some(dec("120000")),
        advance: dec("5000"),
        // Quarterly terms, each quarter settled on its own date.
        period: Some(SalesPeriod { months: 3, first_month: None }),
        ..SalesRent::default()
    }
}

fn sales_report(id: &str, from: Date, to: Date, sales: &str) -> Request {
    pr(PropertyRequest::ReportSales(SalesReport { id: s(id), from, to, sales: dec(sales) }))
}

fn settle_sales(id: &str, from: Date, to: Date, date: Date) -> Request {
    pr(PropertyRequest::SettleSalesRent(SalesSettlement { id: s(id), from, to, date }))
}

/// PRP-044 to PRP-048: T-102 let to C-2 at 1,00,000 a month with 18 % tax and sales-based rent
/// per quarter: 5 % on the sales above 10,00,000, 8 % above 20,00,000 (at least 10,000 once
/// reached), at least 20,000, at most
/// 1,20,000, advance 5,000 with each rent.
///
/// Bill of 1 Apr: rent 1,00,000 + tax 18,000 and advance 5,000 + tax 900: customer 1,23,900.
/// USD at 83 per line: 1,18,000 = 1,421.69, 1,00,000 = 1,204.82, 18,000 = 216.87, 5,900 =
/// 71.08, 5,000 = 60.24, 900 = 10.84.
///
/// Q1 sales 8,00,000 + 9,00,000 + 7,00,000 = 24,00,000: 5 % x 10,00,000 + 8 % x 4,00,000 =
/// 82,000; three advances 15,000 (USD 180.72) cleared, balance 67,000 + tax 12,060 = 79,060
/// (USD 807.23 + 145.30 = 952.53; income 987.95). Q2 sales 30,00,000: 50,000 + 80,000 =
/// 1,30,000, capped at 1,20,000 (+ tax 21,600). Q3 sales 3,00,000: nothing above the breakpoint,
/// the minimum 20,000 (+ tax 3,600).
///
/// T-103 let to C-3 for USD 1,000 a month, 10 % of all sales, advance USD 100 (no tax): billed
/// on 1 Apr at 83 (advance 8,300); April sales USD 5,000 settled on 10 Dec at 85: rent 500 =
/// 42,500, the advance cleared at its book value 8,300, the tenant charged USD 400 = 34,000;
/// the 200 left is an exchange difference.
#[test]
fn prp_044_sales_based_rent_from_reported_sales() {
    let mut k = kernel();
    let mut lease = rent("SR-1", "C-2", "INR", "100000", 12);
    lease.payment_tax = taxed();
    let bad = SalesRent { tiers: sales_terms().tiers.into_iter().rev().collect(), ..sales_terms() };
    let refused = Letting { sales_rent: Some(bad), ..let_of(lease.clone(), "T-102") };
    assert!(matches!(refuse(&mut k, &pr(PropertyRequest::Let(Box::new(refused)))), Rejection::PropertyInvalid(_)));
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(Letting { sales_rent: Some(sales_terms()), ..let_of(lease, "T-102") }))));
    let b = ok(&mut k, &bill("SR-1", month(0)));
    assert_eq!(net(&b), want(&[("180300", "123900.00"), ("427200", "-100000.00"), ("283100", "-5000.00"), ("275500", "-18900.00")]));
    assert_eq!(net_local(&b), net(&b));
    assert_eq!(net_group(&b), want(&[("180300", "1492.77"), ("427200", "-1204.82"), ("283100", "-60.24"), ("275500", "-227.71")]));
    ok(&mut k, &bill("SR-1", month(1)));
    ok(&mut k, &bill("SR-1", month(2)));

    ok(&mut k, &sales_report("SR-1", d(2026, 4, 1), d(2026, 4, 30), "800000"));
    assert!(matches!(refuse(&mut k, &sales_report("SR-1", d(2026, 4, 15), d(2026, 5, 15), "1")), Rejection::PropertyInvalid(_)));
    ok(&mut k, &sales_report("SR-1", d(2026, 5, 1), d(2026, 5, 31), "900000"));
    ok(&mut k, &sales_report("SR-1", d(2026, 6, 1), d(2026, 6, 30), "700000"));
    assert_eq!(property::sales_rent(&sales_terms(), dec("2400000"), 2).unwrap(), dec("82000"));
    // The second tier's minimum once its breakpoint is reached: 50,000 + max(8 % x 50,000, 10,000).
    assert_eq!(property::sales_rent(&sales_terms(), dec("2050000"), 2).unwrap(), dec("60000"));

    let q1 = ok(&mut k, &settle_sales("SR-1", d(2026, 4, 1), d(2026, 6, 30), month(3)));
    assert_eq!(net(&q1), want(&[("283100", "15000.00"), ("801650", "-82000.00"), ("180300", "79060.00"), ("275500", "-12060.00")]));
    assert_eq!(net_local(&q1), net(&q1));
    assert_eq!(net_group(&q1), want(&[("283100", "180.72"), ("801650", "-987.95"), ("180300", "952.53"), ("275500", "-145.30")]));
    assert_eq!(bal(&k, "283100"), Decimal::ZERO);
    // Settled periods take no more reports and no second settlement.
    assert!(matches!(refuse(&mut k, &sales_report("SR-1", d(2026, 6, 15), d(2026, 6, 20), "1")), Rejection::PropertyInvalid(_)));
    assert!(matches!(refuse(&mut k, &settle_sales("SR-1", d(2026, 6, 1), d(2026, 9, 30), month(6))), Rejection::PropertyInvalid(_)));

    ok(&mut k, &sales_report("SR-1", d(2026, 7, 1), d(2026, 9, 30), "3000000"));
    let q2 = ok(&mut k, &settle_sales("SR-1", d(2026, 7, 1), d(2026, 9, 30), month(6)));
    assert_eq!(net(&q2), want(&[("801650", "-120000.00"), ("180300", "141600.00"), ("275500", "-21600.00")]));

    ok(&mut k, &sales_report("SR-1", d(2026, 10, 15), d(2026, 11, 15), "300000"));
    // A report that crosses the settlement period, and a period without reports.
    assert!(matches!(refuse(&mut k, &settle_sales("SR-1", d(2026, 10, 1), d(2026, 10, 31), month(7))), Rejection::PropertyInvalid(_)));
    assert!(matches!(refuse(&mut k, &settle_sales("SR-1", d(2027, 1, 1), d(2027, 1, 31), month(10))), Rejection::PropertyInvalid(_)));
    let q3 = ok(&mut k, &settle_sales("SR-1", d(2026, 10, 1), d(2026, 12, 31), month(9)));
    assert_eq!(net(&q3), want(&[("801650", "-20000.00"), ("180300", "23600.00"), ("275500", "-3600.00")]));

    // Foreign currency: advances cleared at their book values.
    let usd = SalesRent {
        tiers: vec![SalesTier { breakpoint: Decimal::ZERO, rate: dec("10"), minimum: None }],
        minimum: None,
        maximum: None,
        advance: dec("100"),
        ..SalesRent::default()
    };
    let l2 = Letting { sales_rent: Some(usd), ..let_of(rent("SR-2", "C-3", "USD", "1000", 12), "T-103") };
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(l2))));
    let b2 = ok(&mut k, &bill("SR-2", month(0)));
    assert_eq!(net(&b2), want(&[("180300", "1100.00"), ("427200", "-1000.00"), ("283100", "-100.00")]));
    assert_eq!(net_local(&b2), want(&[("180300", "91300.00"), ("427200", "-83000.00"), ("283100", "-8300.00")]));
    ok(&mut k, &sales_report("SR-2", d(2026, 4, 1), d(2026, 4, 30), "5000"));
    let s2 = ok(&mut k, &settle_sales("SR-2", d(2026, 4, 1), d(2026, 4, 30), d(2026, 12, 10)));
    assert_eq!(net(&s2), want(&[("283100", "100.00"), ("801650", "-500.00"), ("180300", "400.00")]));
    assert_eq!(net_local(&s2), want(&[("283100", "8300.00"), ("801650", "-42500.00"), ("180300", "34000.00"), ("330600", "200.00")]));
    assert_eq!(net_group(&s2), want(&[("283100", "100.00"), ("801650", "-500.00"), ("180300", "400.00")]));
}

/// Annual terms of PRP-049 and PRP-050: 5 % on the sales above 30,00,000, 10 % above 60,00,000,
/// at least 1,00,000 a year; settlement period the financial year from 1 April; income accrued
/// on the reported sales (the option).
fn annual_terms() -> SalesRent {
    SalesRent {
        tiers: vec![
            SalesTier { breakpoint: dec("3000000"), rate: dec("5"), minimum: None },
            SalesTier { breakpoint: dec("6000000"), rate: dec("10"), minimum: None },
        ],
        minimum: Some(dec("100000")),
        period: Some(SalesPeriod { months: 12, first_month: Some(4) }),
        recognition: SalesRecognition::OnReport,
        ..SalesRent::default()
    }
}

/// PRP-049 and PRP-052: cumulative settlement (default) of annual terms over two settlements,
/// rent recognised as the sales are reported (option). T-102 let to C-2 from 1 Apr 2026 for 12 months with 18
/// % tax; quarterly reports, settled for April to September and for October to March. USD per
/// line at 83 to 30 Nov, 85 from 10 Dec.
///
/// Reports: Q1 20,00,000 (cumulative 20,00,000, below the breakpoint: nothing accrued, no
/// lines). Q2 26,60,000 on 30 Sep: cumulative 46,60,000 earns 5 % x 16,60,000 = 83,000 (no
/// minimum before the period closes), accrued 83,000 (USD 1,000.00).
/// Interim settlement 1 Apr to 30 Sep on 1 Oct: cumulative rent 83,000 less nothing settled
/// before = 83,000; the accrual 83,000 cleared (USD 1,000.00), no further income; C-2 charged
/// 83,000 + tax 14,940 = 97,940 (USD 1,000.00 + 180.00 = 1,180.00).
/// Q3 23,70,000 on 31 Dec: cumulative 70,30,000 earns 5 % x 30,00,000 + 10 % x 10,30,000 =
/// 2,53,000; recognised 83,000 (settled): accrued 1,70,000 (USD 2,000.00 at 85). Q4 5,10,000 on
/// 31 Mar: cumulative 75,40,000 earns 1,50,000 + 1,54,000 = 3,04,000; recognised 83,000 +
/// 1,70,000: accrued 51,000 (USD 600.00).
/// Closing settlement 1 Oct to 31 Mar on 31 Mar: 3,04,000 (above the minimum 1,00,000) less
/// 83,000 settled = 2,21,000; accruals 2,21,000 cleared at book (USD 2,600.00); C-2 charged
/// 2,21,000 + tax 39,780 = 2,60,780 (USD 2,600.00 + 468.00 = 3,068.00).
///
/// Options on T-101 (SR-4, same sales): each settlement on its own with income at the
/// settlement. April to September: 46,60,000 earns 83,000, below the minimum: 1,00,000 + tax
/// 18,000 (USD 1,204.82 + 216.87 = 1,421.69 at 83). October to March: 28,80,000 earns nothing:
/// the minimum 1,00,000 + 18,000 (USD 1,176.47 + 211.76 = 1,388.23 at 85). Reports post nothing.
#[test]
fn prp_049_cumulative_sales_rent_accrued_on_reported_sales() {
    let mut k = kernel();
    let mut lease = rent("SR-3", "C-2", "INR", "100000", 12);
    lease.payment_tax = taxed();
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(Letting { sales_rent: Some(annual_terms()), ..let_of(lease, "T-102") }))));
    assert_eq!(property::sales_period(&annual_terms(), d(2026, 6, 15)), (APR1, d(2027, 3, 31)));
    let q1 = ok(&mut k, &sales_report("SR-3", APR1, d(2026, 6, 30), "2000000"));
    assert!(q1.lines.is_empty());
    let q2 = ok(&mut k, &sales_report("SR-3", d(2026, 7, 1), d(2026, 9, 30), "2660000"));
    assert_eq!(net(&q2), want(&[("291650", "83000.00"), ("801650", "-83000.00")]));
    assert_eq!(net_local(&q2), net(&q2));
    assert_eq!(net_group(&q2), want(&[("291650", "1000.00"), ("801650", "-1000.00")]));
    // A cumulative settlement starts where the last one ended (here the letting's start).
    assert!(matches!(refuse(&mut k, &settle_sales("SR-3", d(2026, 7, 1), d(2026, 9, 30), month(6))), Rejection::PropertyInvalid(_)));
    let s1 = ok(&mut k, &settle_sales("SR-3", APR1, d(2026, 9, 30), month(6)));
    assert_eq!(net(&s1), want(&[("291650", "-83000.00"), ("180300", "97940.00"), ("275500", "-14940.00")]));
    assert_eq!(net_local(&s1), net(&s1));
    assert_eq!(net_group(&s1), want(&[("291650", "-1000.00"), ("180300", "1180.00"), ("275500", "-180.00")]));
    assert_eq!(bal(&k, "291650"), Decimal::ZERO);
    // A report lies within one settlement period.
    assert!(matches!(refuse(&mut k, &sales_report("SR-3", d(2027, 3, 1), d(2027, 4, 30), "1")), Rejection::PropertyInvalid(_)));
    let q3 = ok(&mut k, &sales_report("SR-3", d(2026, 10, 1), d(2026, 12, 31), "2370000"));
    assert_eq!(net(&q3), want(&[("291650", "170000.00"), ("801650", "-170000.00")]));
    assert_eq!(net_group(&q3), want(&[("291650", "2000.00"), ("801650", "-2000.00")]));
    let q4 = ok(&mut k, &sales_report("SR-3", d(2027, 1, 1), d(2027, 3, 31), "510000"));
    assert_eq!(net(&q4), want(&[("291650", "51000.00"), ("801650", "-51000.00")]));
    assert_eq!(net_group(&q4), want(&[("291650", "600.00"), ("801650", "-600.00")]));
    let s2 = ok(&mut k, &settle_sales("SR-3", d(2026, 10, 1), d(2027, 3, 31), d(2027, 3, 31)));
    assert_eq!(net(&s2), want(&[("291650", "-221000.00"), ("180300", "260780.00"), ("275500", "-39780.00")]));
    assert_eq!(net_local(&s2), net(&s2));
    assert_eq!(net_group(&s2), want(&[("291650", "-2600.00"), ("180300", "3068.00"), ("275500", "-468.00")]));
    assert_eq!(bal(&k, "291650"), Decimal::ZERO);
    assert_eq!(bal(&k, "801650"), dec("-304000"));

    // Each settlement on its own (option), income at the settlement (default, set here to
    // override the accrual of the annual terms).
    let opt = SalesRent { settlement: SalesSettlementMode::PerSettlement, recognition: SalesRecognition::AtSettlement, ..annual_terms() };
    let mut l4 = rent("SR-4", "C-3", "INR", "100000", 12);
    l4.payment_tax = taxed();
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(Letting { sales_rent: Some(opt), ..let_of(l4, "T-101") }))));
    for (from, to, sales) in [
        (APR1, d(2026, 6, 30), "2000000"),
        (d(2026, 7, 1), d(2026, 9, 30), "2660000"),
        (d(2026, 10, 1), d(2026, 12, 31), "2370000"),
        (d(2027, 1, 1), d(2027, 3, 31), "510000"),
    ] {
        assert!(ok(&mut k, &sales_report("SR-4", from, to, sales)).lines.is_empty());
    }
    let o1 = ok(&mut k, &settle_sales("SR-4", APR1, d(2026, 9, 30), month(6)));
    assert_eq!(net(&o1), want(&[("801650", "-100000.00"), ("180300", "118000.00"), ("275500", "-18000.00")]));
    assert_eq!(net_group(&o1), want(&[("801650", "-1204.82"), ("180300", "1421.69"), ("275500", "-216.87")]));
    let o2 = ok(&mut k, &settle_sales("SR-4", d(2026, 10, 1), d(2027, 3, 31), d(2027, 3, 31)));
    assert_eq!(net(&o2), want(&[("801650", "-100000.00"), ("180300", "118000.00"), ("275500", "-18000.00")]));
    assert_eq!(net_group(&o2), want(&[("801650", "-1176.47"), ("180300", "1388.23"), ("275500", "-211.76")]));
}

/// PRP-050: breakpoints, minimum and maximum prorated for a letting that starts and ends within
/// the settlement period (the financial year from 1 April, annual terms of PRP-049, no tax).
///
/// T-103 let to C-3 from 1 Jun to 30 Nov 2026 (6 months). Full months (default): 6 of 12, so
/// breakpoints 15,00,000 and 30,00,000 and the minimum 50,000. Sales 1 Jun to 30 Nov 18,32,000:
/// 5 % x 3,32,000 = 16,600 accrued on 30 Nov (USD 200.00 at 83). Settlement 1 Jun to 30 Nov
/// closes the letting's part of the period: the minimum 50,000 applies; the accrual 16,600 is
/// cleared (USD 200.00), income 33,400 (USD 402.41), C-3 charged 50,000 (USD 602.41).
///
/// Days instead (T-101, SR-6, same dates): 183 of 365 days. Breakpoint 30,00,000 x 183 / 365 =
/// 15,04,109.59, minimum 1,00,000 x 183 / 365 = 50,136.99. Sales 18,32,000: 5 % x 3,27,890.41 =
/// 16,394.52 accrued (USD 197.52); the settlement charges 50,136.99 (USD 604.06): accrual cleared
/// 16,394.52 (USD 197.52), income 33,742.47 (USD 406.54).
#[test]
fn prp_050_prorated_breakpoints_for_a_short_letting() {
    let mut k = kernel();
    let short = |id: &str| LeaseContract { start: d(2026, 6, 1), ..rent(id, "C-3", "INR", "50000", 6) };
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(Letting { sales_rent: Some(annual_terms()), ..let_of(short("SR-5"), "T-103") }))));
    let half = property::prorated(&annual_terms(), dec("0.5"), 2).unwrap();
    assert_eq!(half.tiers.iter().map(|t| t.breakpoint).collect::<Vec<_>>(), vec![dec("1500000"), dec("3000000")]);
    assert_eq!(half.minimum, Some(dec("50000")));
    let r = ok(&mut k, &sales_report("SR-5", d(2026, 6, 1), d(2026, 11, 30), "1832000"));
    assert_eq!(net(&r), want(&[("291650", "16600.00"), ("801650", "-16600.00")]));
    assert_eq!(net_group(&r), want(&[("291650", "200.00"), ("801650", "-200.00")]));
    let st = ok(&mut k, &settle_sales("SR-5", d(2026, 6, 1), d(2026, 11, 30), d(2026, 11, 30)));
    assert_eq!(net(&st), want(&[("291650", "-16600.00"), ("801650", "-33400.00"), ("180300", "50000.00")]));
    assert_eq!(net_local(&st), net(&st));
    assert_eq!(net_group(&st), want(&[("291650", "-200.00"), ("801650", "-402.41"), ("180300", "602.41")]));

    let days = SalesRent { proration_basis: ProrationBasis::Days, ..annual_terms() };
    ok(&mut k, &pr(PropertyRequest::Let(Box::new(Letting { sales_rent: Some(days), ..let_of(short("SR-6"), "T-101") }))));
    let r = ok(&mut k, &sales_report("SR-6", d(2026, 6, 1), d(2026, 11, 30), "1832000"));
    assert_eq!(net(&r), want(&[("291650", "16394.52"), ("801650", "-16394.52")]));
    assert_eq!(net_group(&r), want(&[("291650", "197.52"), ("801650", "-197.52")]));
    let st = ok(&mut k, &settle_sales("SR-6", d(2026, 6, 1), d(2026, 11, 30), d(2026, 11, 30)));
    assert_eq!(net(&st), want(&[("291650", "-16394.52"), ("801650", "-33742.47"), ("180300", "50136.99")]));
    assert_eq!(net_group(&st), want(&[("291650", "-197.52"), ("801650", "-406.54"), ("180300", "604.06")]));
    assert_eq!(bal(&k, "291650"), Decimal::ZERO);
}

/// Two buildings of 36,00,000 and 18,00,000 acquired 1 Apr 2026, 30 years straight line,
/// depreciated April to September (carrying amounts 35,40,000 and 17,70,000), with their
/// held-for-sale date 30 Sep.
fn two_buildings(k: &mut Kernel, a: &str, b: &str) {
    for x in [a, b] {
        k.config.assets.assets.insert(s(x), building("BLD", x));
    }
    for (x, amount) in [(a, "3600000"), (b, "1800000")] {
        ok(k, &asset(AssetRequest::Acquisition(ax::acquisition(x, APR1, amount))));
    }
    for p in 1..=6 {
        ok(k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    for x in [a, b] {
        if let Some(m) = k.config.assets.assets.get_mut(x) {
            m.held_for_sale = Some(d(2026, 9, 30));
        }
    }
}

/// PRP-051: one asset taken out of a disposal group that stays held for sale (IFRS 5.29).
///
/// DG-5 (discontinued operation OP-5): G-1 (35,40,000) and G-2 (17,70,000) on 30 Sep, fair value
/// 48,10,000 less costs 1,00,000 = 47,10,000 against 53,10,000: write-down 6,00,000 pro rata
/// 2 : 1 = 4,00,000 and 2,00,000 (USD 4,819.28 and 2,409.64 at 83).
///
/// 31 Dec: G-2 leaves the group (its held-for-sale date removed first). Its presentation
/// 17,70,000 is reversed and its write-down 2,00,000 written back in continuing operations (no
/// operation attribute). It is measured at the lower of its carrying amount with the
/// depreciation it would have had, 17,70,000 - 3 x 5,000 = 17,55,000, and its recoverable amount
/// 16,00,000: impairment 1,55,000 entered in the register (the runs post the 15,000 catch-up and
/// the 1,55,000). The remaining group G-1: 35,40,000 against fair value 34,00,000 less 1,00,000 =
/// 33,00,000: write-down 2,40,000, so 1,60,000 of the 4,00,000 written back. USD at 85:
/// 17,70,000 = 20,823.53, 2,00,000 = 2,352.94, 1,60,000 = 1,882.35.
/// The operation's result: 6,00,000 - 1,60,000 = 4,40,000.
#[test]
fn prp_051_asset_taken_out_of_a_disposal_group() {
    let mut k = kernel();
    two_buildings(&mut k, "G-1", "G-2");
    let dg = DisposalGroup {
        id: s("DG-5"),
        date: d(2026, 9, 30),
        assets: vec![s("G-1"), s("G-2")],
        items: vec![],
        fair_value: dec("4810000"),
        costs_to_sell: dec("100000"),
        discontinued: Some(s("OP-5")),
    };
    let h = ok(&mut k, &pr(PropertyRequest::HoldGroup(Box::new(dg))));
    assert_eq!(net(&h), want(&[("117000", "5310000.00"), ("117100", "-5310000.00"), ("491300", "600000.00"), ("117200", "-600000.00")]));
    assert_eq!(net_group(&h), want(&[("117000", "63975.90"), ("117100", "-63975.90"), ("491300", "7228.92"), ("117200", "-7228.92")]));
    let dec31 = d(2026, 12, 31);
    let removal = |asset: &str| {
        pr(PropertyRequest::RemoveFromGroup(Box::new(GroupRemoval {
            id: s("DG-5"),
            asset: s(asset),
            date: dec31,
            recoverable: Some(dec("1600000")),
            fair_value: dec("3400000"),
            costs_to_sell: dec("100000"),
        })))
    };
    // Depreciation must resume first.
    assert!(matches!(refuse(&mut k, &removal("G-2")), Rejection::PropertyInvalid(_)));
    if let Some(m) = k.config.assets.assets.get_mut("G-2") {
        m.held_for_sale = None;
    }
    let r = ok(&mut k, &removal("G-2"));
    assert_eq!(net(&r), want(&[("117000", "-1770000.00"), ("117100", "1770000.00"), ("117200", "360000.00"), ("491300", "-360000.00")]));
    assert_eq!(net_local(&r), net(&r));
    assert_eq!(net_group(&r), want(&[("117000", "-20823.53"), ("117100", "20823.53"), ("117200", "4235.29"), ("491300", "-4235.29")]));
    // The removed asset's lines are continuing operations; the group's carry the operation.
    let tagged: Decimal = r.lines.iter().filter(|l| l.attrs.contains_key(DISCONTINUED)).map(|l| l.local).filter(|v| *v < Decimal::ZERO).sum();
    assert_eq!(tagged, dec("-160000"));
    let g = held_group(&k.state, "DG-5").unwrap();
    assert_eq!(g.terms.members.iter().map(|m| (m.id.clone(), m.allowance)).collect::<Vec<_>>(), vec![(s("G-1"), dec("240000"))]);
    assert_eq!(group_of_asset(&k.state, "G-2"), None);
    // The last asset of the register cannot leave: end the classification instead.
    if let Some(m) = k.config.assets.assets.get_mut("G-1") {
        m.held_for_sale = None;
    }
    assert!(matches!(refuse(&mut k, &removal("G-1")), Rejection::PropertyInvalid(_)));
    if let Some(m) = k.config.assets.assets.get_mut("G-1") {
        m.held_for_sale = Some(d(2026, 9, 30));
    }
    // The register catches up the depreciation and posts the impairment: G-2 at 16,00,000.
    for p in 7..=9 {
        ok(&mut k, &asset(AssetRequest::Run(ax::run(2026, p))));
    }
    let lead = k.config.assets.leading_area.clone();
    assert_eq!(ledger_kernel::assets::post::totals(&k.state, "G-2", &lead, &[]).nbv(), dec("1600000"));
    assert_eq!(ledger_kernel::assets::post::totals(&k.state, "G-1", &lead, &[]).nbv(), dec("3540000"));
    let op = property::discontinued(&k.config, &k.state, "OP-5", APR1, d(2027, 3, 31));
    assert_eq!(op.result, dec("440000"));
}

/// PRP-053: a write-down beyond what the group's goodwill and register assets can take is not
/// recognised (IAS 36.105, 108; IFRS 5.23), and the sale of that group in every currency.
///
/// DG-6 on 30 Sep: G-4 (17,70,000), goodwill 2,00,000 and inventories 10,00,000 (measured under
/// their own rules, never written down here): carrying amount 29,70,000 against fair value
/// 8,50,000 less 50,000 = 8,00,000: write-down 21,70,000; goodwill 2,00,000 and G-4 17,70,000
/// take 19,70,000, the 2,00,000 left is not recognised. USD at 83 per member: 21,325.30 +
/// 2,409.64 + 12,048.19 = 35,783.13 presented; write-downs 2,409.64 + 21,325.30 = 23,734.94.
/// 31 Oct: fair value 9,50,000, so 9,00,000: the gain 1,00,000 reverses the part not recognised
/// first, nothing is posted (1,00,000 left unallocated).
/// Sale on 30 Nov for 8,00,000: the register retires G-4 (cost 18,00,000, depreciation 30,000,
/// loss 9,70,000); goodwill 2,00,000 and inventories 10,00,000 leave against the result on
/// disposal, the write-downs 19,70,000 are released into it: 893500 2,00,000 + 10,00,000 -
/// 19,70,000 = -7,70,000. USD at 83 per line: 8,00,000 = 9,638.55, 18,00,000 = 21,686.75, 30,000
/// = 361.45, 9,70,000 = 11,686.75; 893500 2,409.64 + 12,048.19 - 21,325.30 - 2,409.64 =
/// -9,277.11; 117200 23,734.94.
#[test]
fn prp_053_write_down_beyond_the_group_and_its_sale() {
    let mut k = kernel();
    two_buildings(&mut k, "G-3", "G-4");
    let item =
        |id: &str, kind: MemberKind, account: &str, amount: &str| GroupAccountItem { id: s(id), kind, account: s(account), amount: dec(amount) };
    let dg = DisposalGroup {
        id: s("DG-6"),
        date: d(2026, 9, 30),
        assets: vec![s("G-4")],
        items: vec![item("GW6", MemberKind::Goodwill, "118000", "200000"), item("INV6", MemberKind::Other, "147000", "1000000")],
        fair_value: dec("850000"),
        costs_to_sell: dec("50000"),
        discontinued: None,
    };
    let h = ok(&mut k, &pr(PropertyRequest::HoldGroup(Box::new(dg))));
    assert_eq!(net(&h), want(&[("117000", "2970000.00"), ("117100", "-2970000.00"), ("491300", "1970000.00"), ("117200", "-1970000.00")]));
    assert_eq!(net_group(&h), want(&[("117000", "35783.13"), ("117100", "-35783.13"), ("491300", "23734.94"), ("117200", "-23734.94")]));
    assert_eq!(held_group(&k.state, "DG-6").unwrap().terms.unallocated, dec("200000"));
    let m = ok(
        &mut k,
        &pr(PropertyRequest::RemeasureGroup(GroupMeasure {
            id: s("DG-6"),
            date: d(2026, 10, 31),
            fair_value: dec("950000"),
            costs_to_sell: dec("50000"),
        })),
    );
    assert!(m.lines.is_empty());
    assert_eq!(held_group(&k.state, "DG-6").unwrap().terms.unallocated, dec("100000"));
    let sold =
        ok(&mut k, &pr(PropertyRequest::SellGroup(Box::new(SellGroup { id: s("DG-6"), retirement: ax::sale("G-4", d(2026, 11, 30), "800000") }))));
    assert_eq!(
        net(&sold),
        want(&[
            ("180300", "800000.00"),
            ("121200", "-1800000.00"),
            ("122400", "30000.00"),
            ("841200", "970000.00"),
            ("117000", "-2970000.00"),
            ("117100", "2970000.00"),
            ("118000", "-200000.00"),
            ("147000", "-1000000.00"),
            ("893500", "-770000.00"),
            ("117200", "1970000.00"),
        ])
    );
    assert_eq!(net_local(&sold), net(&sold));
    assert_eq!(
        net_group(&sold),
        want(&[
            ("180300", "9638.55"),
            ("121200", "-21686.75"),
            ("122400", "361.45"),
            ("841200", "11686.75"),
            ("117000", "-35783.13"),
            ("117100", "35783.13"),
            ("118000", "-2409.64"),
            ("147000", "-12048.19"),
            ("893500", "-9277.11"),
            ("117200", "23734.94"),
        ])
    );
    for a in ["117000", "117100", "117200"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
}
