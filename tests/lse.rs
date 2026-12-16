//! Lease (Ind AS 116), the lease spec: LP1 contract, commencement, runs, payments
//! and exemptions; LP2 remeasurement, modification, termination, impairment; LP3 disclosures
//! and lessor accounting.

mod try_common;

use ledger_kernel::lease::{self, *};
use ledger_kernel::sample::dec;
use ledger_kernel::treasury::math;
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

const APR1: Date = Date::new(2026, 4, 1);

/// The worked example of LP1: office 36 months from 1 Apr 2026, 1,00,000 a month in advance,
/// 5 % escalation every 12 months, incremental borrowing rate 9 % (0.75 % a month).
fn office() -> LeaseContract {
    LeaseContract {
        id: s("OFF-1"),
        role: LeaseRole::Lessee,
        partner: s("V-1"),
        partner_account: s("220900"),
        class: s("OFFICE"),
        currency: s("INR"),
        start: APR1,
        months: 36,
        payment: dec("100000"),
        frequency_months: 1,
        in_arrears: false,
        escalation_pct: dec("5"),
        escalation_every_months: 12,
        payments: vec![],
        rate: dec("9"),
        prepaid: Decimal::ZERO,
        direct_costs: Decimal::ZERO,
        incentives: Decimal::ZERO,
        restoration: Decimal::ZERO,
        offset_account: None,
        useful_life_months: None,
        exemption: None,
        asset_value: None,
        asset_carrying: None,
        security_deposit: None,
        head_lease: None,
        sale_leaseback: None,
        payment_tax: None,
    }
}

fn create(c: LeaseContract) -> Request {
    ls(LeaseRequest::Create(Box::new(c)))
}

fn run(id: &str, date: Date) -> Request {
    ls(LeaseRequest::Run(LeaseDate { id: s(id), date }))
}

fn pay(id: &str, date: Date) -> Request {
    ls(LeaseRequest::Pay(LeaseDate { id: s(id), date }))
}

fn month(k: u32) -> Date {
    APR1.add_months(k, Some(1))
}

/// LSE-001, LSE-002, LSE-003, LSE-004, LSE-013, LSE-014, LSE-015, LSE-018, LSE-020: the
/// commencement recognises the liability at the present value of the 35 later payments
/// (32,19,629.58) and the right-of-use asset including the first payment; each month the
/// liability unwinds at 0.75 % and the asset is depreciated straight-line by days; each payment
/// becomes a vendor item; after the term the liability is zero, the asset fully depreciated and
/// the contract closed.
#[test]
fn lse_001_office_lease_full_life() {
    let mut k = kernel();
    let c = ok(&mut k, &create(office()));
    assert_eq!(net(&c), want(&[("146300", "3319629.58"), ("347000", "-3219629.58"), ("220900", "-100000.00")]));
    assert_eq!(c.lines.iter().find(|l| l.account == "220900").and_then(|l| l.partner.as_deref()), Some("V-1"));
    let schedule = office().schedule(2).unwrap();
    assert_eq!((schedule[11].1, schedule[12].1, schedule[35].1), (dec("100000.00"), dec("105000.00"), dec("110250.00")));

    // LSE-020: the planner lists the contract.
    assert_eq!(lease::due_runs(&k.state, month(1)), vec![run("OFF-1", month(1))]);
    let r1 = ok(&mut k, &run("OFF-1", month(1)));
    // Interest 32,19,629.58 x 0.75 %; depreciation 33,19,629.58 x 30 / 1,096 days.
    assert_eq!(net(&r1), want(&[("347000", "-24147.22"), ("803800", "24147.22"), ("641600", "90865.77"), ("147010", "-90865.77")]));
    let p1 = ok(&mut k, &pay("OFF-1", month(1)));
    assert_eq!(net(&p1), want(&[("347000", "100000.00"), ("220900", "-100000.00")]));
    let e = refuse(&mut k, &pay("OFF-1", month(1)));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "next payment is due a month later: {e:?}");

    // LSE-018: the schedule ends at zero.
    let sched = lease::schedule(&k.config, &k.state, "OFF-1").unwrap();
    assert_eq!(sched.last().map(|x| (x.0, x.1)), Some((month(36), Decimal::ZERO)));
    assert_eq!(sched.last().map(|x| x.3), Some(dec("3319629.58")));

    for m in 2..36 {
        ok(&mut k, &pay("OFF-1", month(m)));
    }
    ok(&mut k, &run("OFF-1", month(36)));
    assert_eq!(bal(&k, "347000"), Decimal::ZERO);
    assert_eq!(bal(&k, "146300") + bal(&k, "147010"), Decimal::ZERO);
    assert_eq!(bal(&k, "803800"), dec("463370.42"));
    assert_eq!(bal(&k, "641600"), dec("3319629.58"));
    assert_eq!(bal(&k, "220900"), -(dec("100000") * Decimal::from(12) + dec("105000") * Decimal::from(12) + dec("110250") * Decimal::from(12)));
    assert!(k.state.lease.items["OFF-1"].closed.is_some());
    assert!(lease::due_runs(&k.state, month(37)).is_empty());
}

/// LSE-005, LSE-006, LSE-007, LSE-009, LSE-015: the asset includes a prepayment, initial direct
/// costs and the restoration provision, less an incentive; a purchase option payment at the end
/// is part of the liability; ownership expected: depreciation over the useful life.
#[test]
fn lse_005_initial_measurement_components() {
    let mut k = kernel();
    let c = LeaseContract {
        id: s("WH-1"),
        months: 12,
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        payments: (0..12).map(|m| (month(m), dec("50000"))).chain([(month(12), dec("100000"))]).collect(),
        prepaid: dec("20000"),
        direct_costs: dec("15000"),
        incentives: dec("10000"),
        restoration: dec("80000"),
        offset_account: Some(s("428400")),
        useful_life_months: Some(120),
        ..office()
    };
    let flows: Vec<(Date, Decimal)> = c.payments.iter().filter(|f| f.0 > APR1).copied().collect();
    let pv = math::present_value(APR1, APR1, 1, dec("0.0075"), &flows).unwrap().round_dp(2);
    let doc = ok(&mut k, &create(c));
    let rou = pv + dec("50000") + dec("20000") + dec("15000") - dec("10000") + dec("80000");
    assert_eq!(
        lines(&doc),
        vec![
            (s("146300"), rou, rou),
            (s("347000"), -pv, -pv),
            (s("220900"), dec("-50000.00"), dec("-50000.00")),
            (s("428400"), dec("-25000.00"), dec("-25000.00")),
            (s("348400"), dec("-80000.00"), dec("-80000.00")),
        ]
    );
    let r = ok(&mut k, &run("WH-1", month(1)));
    // 30 days of the 3,653 days of ten years.
    let dep = (rou * Decimal::from(30) / Decimal::from(3653)).round_dp(2);
    assert_eq!(net(&r).get("641600"), Some(&dep));
}

/// LSE-011, LSE-012, LSE-016: a short-term lease is expensed straight-line with no asset; a
/// low-value lease above the threshold is refused; variable payments are expensed as incurred.
#[test]
fn lse_011_exemptions_and_variable_payments() {
    let mut k = kernel();
    let st = LeaseContract {
        id: s("CAR-1"),
        months: 12,
        payment: dec("36500"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        exemption: Some(Exemption::ShortTerm),
        ..office()
    };
    assert!(ok(&mut k, &create(st.clone())).lines.is_empty());
    let r = ok(&mut k, &run("CAR-1", month(1)));
    // 4,38,000 over 365 days: 30 days = 36,000.
    assert_eq!(net(&r), want(&[("603500", "36000.00"), ("427200", "-36000.00")]));
    let p = ok(&mut k, &pay("CAR-1", month(1)));
    assert_eq!(net(&p), want(&[("427200", "36500.00"), ("220900", "-36500.00")]));
    let long = LeaseContract { id: s("CAR-2"), months: 13, ..st.clone() };
    assert!(matches!(refuse(&mut k, &create(long)), Rejection::LeaseInvalid(_)));
    let lv = LeaseContract { id: s("PC-1"), exemption: Some(Exemption::LowValue), asset_value: Some(dec("400001")), ..st.clone() };
    assert!(matches!(refuse(&mut k, &create(lv)), Rejection::LeaseInvalid(_)));
    let lv = LeaseContract { id: s("PC-1"), exemption: Some(Exemption::LowValue), asset_value: Some(dec("80000")), ..st };
    ok(&mut k, &create(lv));
    let r = ok(&mut k, &run("PC-1", month(1)));
    assert_eq!(net(&r), want(&[("604000", "36000.00"), ("427200", "-36000.00")]));

    ok(&mut k, &create(office()));
    let v = ok(&mut k, &ls(LeaseRequest::Variable(LeaseAmount { id: s("OFF-1"), date: month(1), amount: dec("12000") })));
    assert_eq!(net(&v), want(&[("604500", "12000.00"), ("220900", "-12000.00")]));
}

/// LSE-019: the part of the liability falling due within twelve months moves to current at the
/// key date (reversed the next day).
#[test]
fn lse_019_current_portion() {
    let mut k = kernel();
    ok(&mut k, &create(office()));
    let key = d(2026, 4, 30);
    ok(&mut k, &run("OFF-1", key));
    let r = ok(&mut k, &ls(LeaseRequest::Reclass(LeaseReclass { date: key, ids: vec![] })));
    let liability = -bal(&k, "347000") - bal(&k, "347700");
    let item = &k.state.lease.items["OFF-1"];
    let later = math::present_value(APR1, key.add_months(12, None), 1, dec("0.0075"), &item.segment.flows).unwrap().round_dp(2);
    let current = liability - later;
    assert_eq!(net(&r), [(s("347000"), current), (s("347700"), -current)].into_iter().collect());
    assert_eq!(r.reverse_on, Some(d(2026, 5, 1)));
    ok(&mut k, &reverse(d(2026, 5, 1), &r.number));
    assert_eq!(bal(&k, "347700"), Decimal::ZERO);
}

/// After the first year of the office lease (12 payments, run to 1 Apr 2027).
fn after_one_year() -> Kernel {
    let mut k = kernel();
    ok(&mut k, &create(office()));
    for m in 1..12 {
        ok(&mut k, &pay("OFF-1", month(m)));
    }
    ok(&mut k, &run("OFF-1", month(12)));
    k
}

fn carrying(k: &Kernel) -> Decimal {
    bal(k, "146300") + bal(k, "147010")
}

/// LSE-022, LSE-008: an index change (CPI) of the remaining payments remeasures the liability at
/// the unchanged rate; the difference adjusts the asset, whose new carrying amount is
/// depreciated over the rest of the term.
#[test]
fn lse_022_index_remeasurement() {
    let mut k = after_one_year();
    ok(&mut k, &pay("OFF-1", month(12)));
    let rou_before = carrying(&k);
    let flows: Vec<(Date, Decimal)> = (13..36).map(|m| (month(m), if m < 24 { dec("108000") } else { dec("113400") })).collect();
    let x = Remeasure { id: s("OFF-1"), date: month(12).add_days(1), kind: RemeasureKind::Index, payments: flows.clone(), end: None, rate: None };
    let e = refuse(&mut k, &ls(LeaseRequest::Remeasure(Remeasure { rate: Some(dec("10")), ..x.clone() })));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "an index change keeps the rate: {e:?}");
    let doc = ok(&mut k, &ls(LeaseRequest::Remeasure(x)));
    let after = -bal(&k, "347000");
    let pv = math::present_value(APR1, month(12).add_days(1), 1, dec("0.0075"), &flows).unwrap().round_dp(2);
    assert_eq!(after, pv);
    let delta: Decimal = doc.lines.iter().filter(|l| l.account == "146300").map(|l| l.doc).sum();
    assert_eq!(carrying(&k), rou_before + delta - net(&doc).get("641600").copied().unwrap_or_default());
    assert!(delta > Decimal::ZERO);
    let liab_line: Decimal =
        doc.lines.iter().filter(|l| l.account == "347000" && l.text.as_deref() == Some("Remeasurement of the lease liability")).map(|l| l.doc).sum();
    assert_eq!(liab_line, -delta);
    // The contract still ends with zero liability and a fully depreciated asset.
    for m in 13..36 {
        ok(&mut k, &pay("OFF-1", month(m)));
    }
    ok(&mut k, &run("OFF-1", month(36)));
    assert_eq!((bal(&k, "347000"), carrying(&k)), (Decimal::ZERO, Decimal::ZERO));
}

/// LSE-023, LSE-028, LSE-026: a term reassessment shortening the lease at a revised rate reduces
/// the liability and the asset; a cut larger than the asset's carrying amount goes to P&L.
#[test]
fn lse_023_term_reassessment_and_cap() {
    let mut k = after_one_year();
    ok(&mut k, &pay("OFF-1", month(12)));
    let date = month(12).add_days(1);
    let flows: Vec<(Date, Decimal)> = (13..18).map(|m| (month(m), dec("105000"))).collect();
    let x = Remeasure { id: s("OFF-1"), date, kind: RemeasureKind::Term, payments: flows.clone(), end: Some(month(18)), rate: Some(dec("10")) };
    let doc = ok(&mut k, &ls(LeaseRequest::Remeasure(x)));
    let pv = math::present_value(APR1, date, 1, dec("10") / dec("1200"), &flows).unwrap().round_dp(2);
    assert_eq!(-bal(&k, "347000"), pv);
    assert!(!doc.lines.iter().any(|l| l.account == "628800"), "the asset absorbs the cut");
    assert_eq!(k.state.lease.items["OFF-1"].segment.dep_end, month(18));

    // A further cut to a single small payment exceeds the remaining asset: the excess is a gain.
    let mut k = after_one_year();
    ok(&mut k, &pay("OFF-1", month(12)));
    ok(&mut k, &ls(LeaseRequest::Impair(LeaseAmount { id: s("OFF-1"), date, amount: dec("2000000") })));
    let rou_left = carrying(&k);
    let y = Remeasure {
        id: s("OFF-1"),
        date: date.add_days(1),
        kind: RemeasureKind::Modification,
        payments: vec![(month(13), dec("1000"))],
        end: Some(month(14)),
        rate: Some(dec("9")),
    };
    let doc = ok(&mut k, &ls(LeaseRequest::Remeasure(y)));
    assert_eq!(carrying(&k), Decimal::ZERO);
    let gain: Decimal = doc.lines.iter().filter(|l| l.account == "628800").map(|l| l.doc).sum();
    assert!(gain < Decimal::ZERO);
    let rou_line: Decimal = doc.lines.iter().filter(|l| l.account == "146300").map(|l| l.doc).sum();
    let dep: Decimal = net(&doc).get("641600").copied().unwrap_or_default();
    assert_eq!(rou_line, -(rou_left - dep));
}

/// LSE-017: impairment reduces the carrying amount; later depreciation is on the reduced amount.
#[test]
fn lse_017_impairment() {
    let mut k = after_one_year();
    // Remeasuring events need every payment due by their date posted.
    let e = refuse(&mut k, &ls(LeaseRequest::Impair(LeaseAmount { id: s("OFF-1"), date: month(12), amount: dec("500000") })));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    ok(&mut k, &pay("OFF-1", month(12)));
    let before = carrying(&k);
    let imp = ok(&mut k, &ls(LeaseRequest::Impair(LeaseAmount { id: s("OFF-1"), date: month(12), amount: dec("500000") })));
    assert_eq!(net(&imp), want(&[("641600", "500000.00"), ("147010", "-500000.00")]));
    assert_eq!(carrying(&k), before - dec("500000"));
    let left = carrying(&k);
    let r = ok(&mut k, &run("OFF-1", month(13)));
    let days = Decimal::from(month(12).days_until(month(13)));
    let total = Decimal::from(month(12).days_until(month(36)));
    assert_eq!(net(&r).get("641600"), Some(&(left * days / total).round_dp(2)));
    let e = refuse(&mut k, &ls(LeaseRequest::Impair(LeaseAmount { id: s("OFF-1"), date: month(13), amount: dec("99999999") })));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
}

/// LSE-029: a decrease in scope derecognises the part given up with a gain or loss, then
/// remeasures the rest. LSE-030: early termination derecognises everything with the payment.
#[test]
fn lse_029_scope_decrease_and_termination() {
    let mut k = after_one_year();
    ok(&mut k, &pay("OFF-1", month(12)));
    let date = month(12).add_days(1);
    let liab = -bal(&k, "347000");
    let cost = bal(&k, "146300");
    let acc = bal(&k, "147010");
    let flows: Vec<(Date, Decimal)> = (13..36).map(|m| (month(m), if m < 24 { dec("63000") } else { dec("66150") })).collect();
    let doc = ok(&mut k, &ls(LeaseRequest::Reduce(Reduce { id: s("OFF-1"), date, fraction: dec("0.4"), payments: flows, rate: dec("9.5") })));
    let part: Vec<(String, Decimal)> =
        doc.lines.iter().filter(|l| l.text.as_deref() == Some("Part of the right of use given up")).map(|l| (l.account.clone(), l.doc)).collect();
    // The run of the extra day is in the same document; the part is 40 % of the balances after it.
    let day_interest: Decimal = doc.lines.iter().filter(|l| l.account == "803800").map(|l| l.doc).sum();
    let day_dep: Decimal = doc.lines.iter().filter(|l| l.account == "641600").map(|l| l.doc).sum();
    assert_eq!(
        part,
        vec![
            (s("347000"), ((liab + day_interest) * dec("0.4")).round_dp(2)),
            (s("146300"), -(cost * dec("0.4")).round_dp(2)),
            (s("147010"), -((acc - day_dep) * dec("0.4")).round_dp(2)),
        ]
    );
    assert!(doc.lines.iter().any(|l| l.account == "628800"));

    ok(&mut k, &pay("OFF-1", month(13)));
    ok(&mut k, &pay("OFF-1", month(14)));
    let t = ok(&mut k, &ls(LeaseRequest::Terminate(Terminate { id: s("OFF-1"), date: month(14), penalty: dec("150000") })));
    assert_eq!((bal(&k, "347000"), bal(&k, "146300"), bal(&k, "147010")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(net(&t).get("220900"), Some(&dec("-150000.00")));
    assert!(k.state.lease.items["OFF-1"].closed.is_some());
    assert!(matches!(refuse(&mut k, &run("OFF-1", month(15))), Rejection::LeaseInvalid(_)));
}

/// LSE-032: lease events are reversed latest first.
#[test]
fn lse_032_reversal_latest_first() {
    let mut k = kernel();
    ok(&mut k, &create(office()));
    let r = ok(&mut k, &run("OFF-1", d(2026, 4, 15)));
    let p = ok(&mut k, &pay("OFF-1", month(1)));
    let e = refuse(&mut k, &reverse(month(1), &r.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &reverse(month(1), &p.number));
    ok(&mut k, &reverse(month(1), &r.number));
    assert_eq!(k.state.lease.items["OFF-1"].ran_to, APR1);
    assert_eq!(bal(&k, "803800"), Decimal::ZERO);
}

/// LSE-033, LSE-034: maturity analysis of undiscounted payments and the movement of the asset
/// and liability for a period.
#[test]
fn lse_033_disclosures() {
    let mut k = kernel();
    ok(&mut k, &create(office()));
    for m in 1..12 {
        ok(&mut k, &pay("OFF-1", month(m)));
    }
    ok(&mut k, &run("OFF-1", d(2027, 3, 31)));
    ok(&mut k, &ls(LeaseRequest::Variable(LeaseAmount { id: s("OFF-1"), date: d(2027, 3, 31), amount: dec("5000") })));
    let x = lease::disclosure(&k.config, &k.state, APR1, d(2027, 3, 31)).unwrap();
    assert_eq!(x.maturity, [dec("105000") * Decimal::from(12), dec("110250") * Decimal::from(12), Decimal::ZERO]);
    assert_eq!(x.rou_additions, dec("3319629.58"));
    assert_eq!(x.depreciation, bal(&k, "641600"));
    assert_eq!(x.interest, bal(&k, "803800"));
    assert_eq!(x.variable_expense, dec("5000"));
    assert_eq!(x.cash_outflow, dec("1200000") + dec("5000"));
    assert_eq!(x.liability_closing, -bal(&k, "347000"));
    assert_eq!(x.rou_closing, carrying(&k));
}

/// LSE-036: operating lease as lessor: escalating rents are recognised straight-line (accrued
/// lease income); LSE-037, LSE-038: finance lease as lessor: net investment at the present value,
/// the underlying asset derecognised with a selling result, finance income at the rate.
#[test]
fn lse_036_lessor_operating_and_finance() {
    let mut k = kernel();
    let op =
        LeaseContract { id: s("LET-1"), role: LeaseRole::LessorOperating, partner: s("C-1"), partner_account: s("180300"), months: 24, ..office() };
    assert!(ok(&mut k, &create(op)).lines.is_empty());
    let r = ok(&mut k, &run("LET-1", month(1)));
    // (12 x 1,00,000 + 12 x 1,05,000) over 731 days: 30 days = 1,00,957.59.
    assert_eq!(net(&r), want(&[("427200", "100957.59"), ("862500", "-100957.59")]));
    let p = ok(&mut k, &pay("LET-1", month(1)));
    assert_eq!(net(&p), want(&[("180300", "100000.00"), ("427200", "-100000.00")]));
    assert_eq!(p.lines.iter().find(|l| l.account == "180300").and_then(|l| l.partner.as_deref()), Some("C-1"));

    let fin = LeaseContract {
        id: s("LET-2"),
        role: LeaseRole::LessorFinance,
        partner: s("C-1"),
        partner_account: s("180300"),
        months: 12,
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        in_arrears: true,
        asset_carrying: Some(dec("1000000")),
        rate: dec("12"),
        ..office()
    };
    let flows = fin.schedule(2).unwrap();
    let pv = math::present_value(APR1, APR1, 1, dec("0.01"), &flows).unwrap().round_dp(2);
    let c = ok(&mut k, &create(fin));
    assert_eq!(
        net(&c),
        [(s("184800"), pv), (s("140710"), dec("-1000000")), (s("628800"), dec("1000000") - pv)].into_iter().filter(|(_, v)| !v.is_zero()).collect()
    );
    let r = ok(&mut k, &run("LET-2", month(1)));
    let income = (pv * dec("0.01")).round_dp(2);
    assert_eq!(net(&r), [(s("184800"), income), (s("827200"), -income)].into_iter().collect());
    let p = ok(&mut k, &pay("LET-2", month(1)));
    assert_eq!(net(&p), want(&[("180300", "100000.00"), ("184800", "-100000.00")]));
}

/// The office lease paid and run to month 12 (liability 22,65,894.41 by the schedule).
fn office_at_month_12(k: &mut Kernel) {
    ok(k, &create(office()));
    for m in 1..=12 {
        ok(k, &pay("OFF-1", month(m)));
    }
    assert_eq!(bal(k, "347000"), dec("-2265894.41"));
}

fn remeasure(kind: RemeasureKind, payments: Vec<(Date, Decimal)>, rate: Option<&str>) -> Request {
    ls(LeaseRequest::Remeasure(Remeasure { id: s("OFF-1"), date: month(12), kind, payments, end: None, rate: rate.map(dec) }))
}

/// The office lease's remaining payments after month 12 (24 of them).
fn remaining_after_12() -> Vec<(Date, Decimal)> {
    office().schedule(2).unwrap().into_iter().filter(|f| f.0 > month(12)).collect()
}

/// LSE-010: non-lease components are separated (the lease spec decision 3): the contract carries the
/// lease payments only (liability 32,19,629.58); combining maintenance of 20 % into the
/// payments (practical expedient) gives 38,63,555.50.
#[test]
fn lse_010_non_lease_components_separated_or_combined() {
    let mut k = kernel();
    let c = ok(&mut k, &create(office()));
    assert_eq!(net(&c).get("347000"), Some(&dec("-3219629.58")));
    let combined = LeaseContract { id: s("OFF-C"), payment: dec("120000"), ..office() };
    let c = ok(&mut k, &create(combined));
    assert_eq!(net(&c).get("347000"), Some(&dec("-3863555.50")));
}

/// LSE-024: at month 12 a purchase option of 5,00,000 at the end becomes reasonably certain;
/// remeasured at the revised rate 10 %: liability 26,53,612.81, an increase of 3,87,718.40
/// added to the right-of-use asset.
#[test]
fn lse_024_purchase_option_reassessed_at_revised_rate() {
    let mut k = kernel();
    office_at_month_12(&mut k);
    let mut flows = remaining_after_12();
    flows.push((month(36), dec("500000")));
    let r = ok(&mut k, &remeasure(RemeasureKind::Term, flows, Some("10")));
    assert_eq!(net(&r), want(&[("146300", "387718.40"), ("347000", "-387718.40")]));
    assert_eq!(bal(&k, "347000"), dec("-2653612.81"));
}

/// LSE-025: a residual value guarantee of 2,00,000 now expected to be paid at the end: same
/// rate (0.75 % a month): liability 24,33,060.69, increase 1,67,166.28.
#[test]
fn lse_025_residual_value_guarantee_unchanged_rate() {
    let mut k = kernel();
    office_at_month_12(&mut k);
    let mut flows = remaining_after_12();
    flows.push((month(36), dec("200000")));
    let e = refuse(&mut k, &remeasure(RemeasureKind::Index, flows.clone(), Some("10")));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "an index change keeps the rate: {e:?}");
    let r = ok(&mut k, &remeasure(RemeasureKind::Index, flows, None));
    assert_eq!(net(&r), want(&[("146300", "167166.28"), ("347000", "-167166.28")]));
}

/// LSE-031: rent concession at month 12: the payments of months 13 to 15 are waived and the
/// rate is revised to 9.5 % (modification): liability 19,44,786.15, the decrease of 3,21,108.26
/// reduces the right-of-use asset.
#[test]
fn lse_031_rent_concession_as_modification() {
    let mut k = kernel();
    office_at_month_12(&mut k);
    let flows: Vec<(Date, Decimal)> = remaining_after_12().into_iter().filter(|f| f.0 > month(15)).collect();
    let r = ok(&mut k, &remeasure(RemeasureKind::Modification, flows, Some("9.5")));
    assert_eq!(net(&r), want(&[("146300", "-321108.26"), ("347000", "321108.26")]));
    assert_eq!(k.state.lease.items["OFF-1"].next_payment().map(|p| p.0), Some(month(16)));
}

/// LSE-027: more space at a commensurate price is a separate lease: its own contract and
/// liability; the original contract is untouched.
#[test]
fn lse_027_added_right_of_use_is_a_separate_lease() {
    let mut k = kernel();
    office_at_month_12(&mut k);
    let before = k.state.lease.items["OFF-1"].clone();
    let extra = LeaseContract {
        id: s("OFF-2"),
        start: month(12),
        months: 24,
        payment: dec("30000"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        ..office()
    };
    let c = ok(&mut k, &create(extra));
    let flows: Vec<(Date, Decimal)> = (1..24).map(|m| (month(12 + m), dec("30000"))).collect();
    let pv = math::present_value(month(12), month(12), 1, dec("0.0075"), &flows).unwrap().round_dp(2);
    assert_eq!(net(&c).get("347000"), Some(&-pv));
    assert_eq!(k.state.lease.items["OFF-1"], before);
    assert_eq!(bal(&k, "347000"), dec("-2265894.41") - pv);
}

/// LSE-035: a refundable deposit of 3,00,000 for a 24-month lease (50,000 a month in advance,
/// 12 %): fair value 3,00,000 / 1.01^24 = 2,36,269.84; the difference 63,730.16 is a prepaid lease
/// payment in the right-of-use asset (10,22,791.06 + 50,000 + 63,730.16 = 11,36,521.22); the
/// deposit unwinds at 1 % a month (2,362.70 in month one) to 3,00,000 and is refunded at the end.
#[test]
fn lse_035_security_deposit_at_fair_value() {
    let mut k = kernel();
    let c = LeaseContract {
        id: s("WH-D"),
        months: 24,
        payment: dec("50000"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        rate: dec("12"),
        security_deposit: Some(SecurityDeposit { amount: dec("300000"), fair_value: None, refund: None }),
        ..office()
    };
    let doc = ok(&mut k, &create(c));
    assert_eq!(net(&doc), want(&[("146300", "1136521.22"), ("347000", "-1022791.06"), ("185400", "236269.84"), ("220900", "-350000.00")]));
    let r = ok(&mut k, &run("WH-D", month(1)));
    assert_eq!(net(&r).get("826400"), Some(&dec("-2362.70")));
    for m in 1..24 {
        ok(&mut k, &pay("WH-D", month(m)));
    }
    ok(&mut k, &run("WH-D", month(24)));
    assert!(k.state.lease.items["WH-D"].closed.is_none(), "open until the deposit is back");
    assert_eq!((bal(&k, "185400"), bal(&k, "826400")), (dec("300000"), dec("-63730.16")));
    let f = ok(&mut k, &ls(LeaseRequest::Refund(LeaseDate { id: s("WH-D"), date: month(24) })));
    assert_eq!(net(&f), want(&[("220900", "300000.00"), ("185400", "-300000.00")]));
    assert!(k.state.lease.items["WH-D"].closed.is_some());
}

/// LSE-021: a lease in USD (1,000 a month in advance for 12 months, rate 0) commencing on 1
/// April at 83: right-of-use asset USD 12,000 = 9,96,000. Depreciation stays at 83 (eight
/// months: 12,000 x 244 / 365 = USD 8,021.92 = 6,65,819.36); the liability is relieved at its
/// book rate and the 1 December payment at 84 realises 1,000; the valuation on 1 December
/// brings the remaining USD 3,000 from 83 to 84 (loss 3,000). After the last payment the
/// liability is zero in both currencies.
#[test]
fn lse_021_foreign_currency_lease() {
    let mut k = kernel();
    let c = LeaseContract {
        id: s("SRV-USD"),
        currency: s("USD"),
        months: 12,
        payment: dec("1000"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        rate: Decimal::ZERO,
        ..office()
    };
    let doc = ok(&mut k, &create(c));
    assert_eq!(lines(&doc).first(), Some(&(s("146300"), dec("12000.00"), dec("996000.00"))));
    for m in 1..=8 {
        ok(&mut k, &pay("SRV-USD", month(m)));
    }
    assert_eq!((bal_doc(&k, "147010"), bal(&k, "147010")), (dec("-8021.92"), dec("-665819.36")));
    assert_eq!(bal(&k, "330600"), dec("1000"));
    assert_eq!((bal_doc(&k, "347000"), bal(&k, "347000")), (dec("-3000"), dec("-249000")));
    let v = ok(&mut k, &ls(LeaseRequest::Revalue(LeaseDate { id: s("SRV-USD"), date: month(8) })));
    let mut got: Vec<(String, Decimal)> = v.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    got.sort();
    assert_eq!(got, vec![(s("330600"), dec("3000.00")), (s("347000"), dec("-3000.00"))]);
    for m in 9..12 {
        ok(&mut k, &pay("SRV-USD", month(m)));
    }
    ok(&mut k, &run("SRV-USD", month(12)));
    assert_eq!((bal_doc(&k, "347000"), bal(&k, "347000")), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(bal(&k, "146300") + bal(&k, "147010"), Decimal::ZERO);
    assert!(k.state.lease.items["SRV-USD"].closed.is_some());
    // A lessor's finance lease in a foreign currency is still refused (operating leases are
    // allowed since the real-estate build, the property spec).
    let let_usd = LeaseContract {
        id: s("LET-USD"),
        role: LeaseRole::LessorFinance,
        partner: s("C-1"),
        partner_account: s("180300"),
        currency: s("USD"),
        ..office()
    };
    let e = refuse(&mut k, &create(let_usd));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
}

/// LSE-039: the office (head lease) is sublet from month 12 for its remaining 24 months at
/// 1,10,000 a month in advance: by reference to the right-of-use asset (731 of 731 remaining
/// days) a finance sublease. The head lease's asset (33,19,629.58 less 11,05,533.57
/// depreciation) is derecognised against the net investment 23,15,864.62 plus the first
/// payment: gain 2,11,768.61. The head lease keeps its liability; a 6-month sublease is
/// operating.
#[test]
fn lse_039_sublease_classified_by_the_right_of_use_asset() {
    let mut k = kernel();
    office_at_month_12(&mut k);
    assert_eq!(lease::sublease_classification(&k.state, "OFF-1", month(12), 6).unwrap(), LeaseRole::LessorOperating);
    let sub = |id: &str, months: u32, role: LeaseRole| LeaseContract {
        id: s(id),
        role,
        partner: s("C-1"),
        partner_account: s("180300"),
        start: month(12),
        months,
        payment: dec("110000"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        head_lease: Some(s("OFF-1")),
        ..office()
    };
    let e = refuse(&mut k, &create(sub("SUB-0", 6, LeaseRole::LessorFinance)));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    let c = ok(&mut k, &create(sub("SUB-1", 24, LeaseRole::LessorFinance)));
    assert_eq!(
        net(&c),
        want(&[("184800", "2315864.62"), ("180300", "110000.00"), ("146300", "-3319629.58"), ("147010", "1105533.57"), ("628800", "-211768.61"),])
    );
    let head = &k.state.lease.items["OFF-1"];
    assert_eq!((head.segment.rou, head.closed), (Decimal::ZERO, None));
    assert_eq!(bal(&k, "347000"), dec("-2265894.41"));
    // The head lease runs on with interest only.
    let r = ok(&mut k, &pay("OFF-1", month(13)));
    assert_eq!(net(&r).get("641600"), None);
}

/// LSE-040: a building carried at 60,00,000 is sold for its fair value 1,00,00,000 and leased
/// back for 36 months at 1,00,000 a month in advance (9 %): lease payments' present value
/// 31,68,265.63; right of use retained 60,00,000 x 31,68,265.63 / 1,00,00,000 = 19,00,959.38;
/// gain on the rights transferred 27,32,693.75.
#[test]
fn lse_040_sale_and_leaseback() {
    let mut k = kernel();
    let c = LeaseContract {
        id: s("SLB-1"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        sale_leaseback: Some(SaleLeaseback { sale_price: dec("10000000"), fair_value: dec("10000000"), carrying: dec("6000000") }),
        ..office()
    };
    let doc = ok(&mut k, &create(c));
    assert_eq!(
        net(&doc),
        want(&[("146300", "1900959.38"), ("347000", "-3068265.63"), ("220900", "9900000.00"), ("140710", "-6000000.00"), ("628800", "-2732693.75"),])
    );
}

/// Robustness (pre-merge review of the lease build): amounts beyond 10^18 are refused before
/// they are summed (two payments of 6 x 10^28 used to panic with an addition overflow, exempt
/// or not, and in a remeasurement); terms are capped at 1,200 months and rates at 1,000 %.
#[test]
fn lse_robust_amounts_terms_and_rates_refused() {
    let mut k = kernel();
    let huge = dec("60000000000000000000000000000");
    let two = vec![(APR1, huge), (month(1), huge)];
    let exempt = LeaseContract { id: s("ST-X"), months: 2, payments: two.clone(), exemption: Some(Exemption::ShortTerm), ..office() };
    let e = refuse(&mut k, &create(exempt));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &create(LeaseContract { id: s("BIG-X"), payments: two.clone(), ..office() }));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    for c in [
        LeaseContract { payment: huge, ..office() },
        LeaseContract { prepaid: huge, ..office() },
        LeaseContract { direct_costs: huge, ..office() },
        LeaseContract { incentives: huge, ..office() },
        LeaseContract { restoration: huge, ..office() },
        LeaseContract { asset_carrying: Some(huge), ..office() },
        LeaseContract { months: u32::MAX, ..office() },
        LeaseContract { months: 1201, ..office() },
        LeaseContract { frequency_months: u32::MAX, ..office() },
        LeaseContract { useful_life_months: Some(u32::MAX), ..office() },
        LeaseContract { rate: dec("1000.01"), ..office() },
        // 5 % a month compounded over 1,200 months: the escalated payment leaves the range.
        LeaseContract { months: 1200, escalation_pct: dec("1000"), escalation_every_months: 1, ..office() },
    ] {
        let e = refuse(&mut k, &create(c));
        assert!(matches!(e, Rejection::LeaseInvalid(_) | Rejection::Overflow), "{e:?}");
    }
    // A 1,200-month lease (the cap) is accepted.
    ok(&mut k, &create(LeaseContract { id: s("LONG"), months: 1200, escalation_pct: Decimal::ZERO, ..office() }));
    // Remeasurement and scope decrease with payments beyond 10^18.
    ok(&mut k, &create(office()));
    let later = vec![(month(2), huge), (month(3), huge)];
    let x = Remeasure { id: s("OFF-1"), date: APR1.add_days(1), kind: RemeasureKind::Index, payments: later.clone(), end: None, rate: None };
    let e = refuse(&mut k, &ls(LeaseRequest::Remeasure(x)));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    let x = Reduce { id: s("OFF-1"), date: APR1.add_days(1), fraction: dec("0.5"), payments: later, rate: dec("9") };
    let e = refuse(&mut k, &ls(LeaseRequest::Reduce(x)));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    let e = refuse(&mut k, &ls(LeaseRequest::Variable(LeaseAmount { id: s("OFF-1"), date: APR1, amount: huge })));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
}
