//! Grants management, the grants spec (GM-001 to GM-020): awards received under
//! IAS 20 (costs charged to the award, allowable and unallowable costs, indirect-cost rates,
//! income matched to the costs, billing and advance funding, asset-related grants, repayment,
//! cost sharing, close-out) and grants given.
//!
//! The test company is the sample company with asset accounting (INR, group currency USD; USD
//! -> INR 83 from 1 Apr 2026), a sponsor (customer SPONSOR on 180300) and a grantee (vendor
//! GRANTEE on 220900). Every award charges its costs to cost centre CC-100; indirect costs are
//! recovered on the overhead pool CC-900.

use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{AssetRequest, GrantMethod};
use ledger_kernel::grants::*;
use ledger_kernel::payroll::CostShare;
use ledger_kernel::sample::{self, chart, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn partner(name: &str, kind: AccountKind, account: &str) -> Partner {
    Partner {
        name: s(name),
        kind,
        account: Some(s(account)),
        tolerance_group: None,
        payment_terms: None,
        bank_account: None,
        credit: None,
        interest: None,
    }
}

fn cfg() -> Config {
    let mut c = ax::config();
    // Accounts from the standard chart; profit-and-loss accounts carry a P&L type.
    for no in ["203600", "404800"] {
        let a = chart::account(no).unwrap_or_else(|| panic!("{no}"));
        c.accounts.insert(s(no), a);
    }
    for no in ["533600", "534800", "536000", "537200", "538400", "626600", "627700", "996600"] {
        let a = chart::account(no).unwrap_or_else(|| panic!("{no}"));
        c.accounts.insert(s(no), Account { pl_type: Some(s("X")), ..a });
    }
    c.partners.insert(s("SPONSOR"), partner("Research funding agency", AccountKind::Customer, "180300"));
    c.partners.insert(s("GRANTEE"), partner("University laboratory", AccountKind::Vendor, "220900"));
    use GRole::*;
    let accounts: BTreeMap<GRole, String> = [
        (Receivable, "180300"),
        (Unbilled, "203600"),
        (Deferred, "404800"),
        (Income, "957200"),
        (IndirectExpense, "538400"),
        (IndirectRecovery, "996600"),
        (Unallowable, "537200"),
        (RepaymentLoss, "626600"),
        (GivenExpense, "627700"),
        (GivenPayable, "220900"),
    ]
    .into_iter()
    .map(|(r, a)| (r, s(a)))
    .collect();
    c.grants = Some(Box::new(GrantsConfig { doc_type: s("JE"), profiles: [(s("STD"), Profile { accounts })].into_iter().collect() }));
    c
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

fn g(r: GrantsRequest) -> Request {
    Request::Grants(Box::new(r))
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

fn cc(pct: &str, center: &str) -> CostShare {
    CostShare { cost_center: Some(s(center)), order: None, wbs: None, percent: dec(pct) }
}

/// Net document-currency amount per account (debit positive).
fn net(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in doc.lines.iter().filter(|l| l.role != LineRole::Rounding) {
        *m.entry(l.account.clone()).or_default() += l.doc;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

fn want(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

fn cc_of(doc: &Document, account: &str) -> Vec<Option<String>> {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.cost_center.clone()).collect()
}

fn award(id: &str, amount: &str, f: impl FnOnce(&mut Award)) -> Request {
    let mut a = Award {
        id: s(id),
        profile: s("STD"),
        sponsor: s("SPONSOR"),
        currency: s("INR"),
        date: d(2026, 4, 1),
        amount: dec(amount),
        start: d(2026, 4, 1),
        end: d(2027, 3, 31),
        sponsor_share: None,
        budget: BTreeMap::new(),
        control: BudgetControl::Block,
        indirect: None,
        unallowable: Vec::new(),
        cost: vec![cc("100", "CC-100")],
        commitment_categories: BTreeMap::new(),
    };
    f(&mut a);
    g(GrantsRequest::Award(Box::new(a)))
}

fn cline(category: &str, account: &str, amount: &str) -> ChargeLine {
    ChargeLine { category: s(category), account: s(account), amount: dec(amount), unallowable: false, cost: Vec::new(), text: None }
}

fn charge(id: &str, date: Date, lines: Vec<ChargeLine>, offset: &str, partner: Option<&str>) -> Request {
    g(GrantsRequest::Charge(Box::new(Charge {
        award: s(id),
        date,
        lines,
        offset: s(offset),
        partner: partner.map(s),
        due: None,
        offset_cost: Vec::new(),
    })))
}

fn at(id: &str, date: Date) -> AwardDate {
    AwardDate { award: s(id), date }
}

fn bill(id: &str, date: Date, amount: Option<&str>) -> Request {
    g(GrantsRequest::Bill(Bill { award: s(id), date, amount: amount.map(dec), due: None }))
}

fn budget(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(k, v)| (s(k), dec(v))).collect()
}

fn rates(x: &[(Date, &str)]) -> Vec<RateStep> {
    x.iter().map(|(from, p)| RateStep { from: *from, percent: dec(p) }).collect()
}

/// GM-001 to GM-007, GM-009, GM-016, GM-017: an award of 10,00,000 with a budget by category
/// (STAFF 5,00,000, MATERIALS 3,00,000, TRAVEL 50,000, INDIRECT 1,50,000; block on overrun),
/// an indirect rate of 20% on STAFF and MATERIALS, and ENTERTAINMENT not allowed.
///
/// * Award: a register event, no lines.
/// * Charge 31 May from vendor V-1: STAFF 2,00,000 (533600), MATERIALS 1,00,000 (534800),
///   TRAVEL 20,000 (536000), ENTERTAINMENT 5,000 (unallowable: to 537200); vendor 3,25,000.
/// * Indirect-cost run: (2,00,000 + 1,00,000) x 20% = 60,000: 538400 on CC-100, 996600 on
///   the pool CC-900. TRAVEL is not in the base; ENTERTAINMENT is never burdened.
/// * Income: allowable 3,20,000 + indirect 60,000 = 3,80,000 at 100%: unbilled 203600 /
///   grant income 957200.
/// * Billing (the unbilled income): sponsor 180300 3,80,000 / 203600.
/// * TRAVEL 40,000 more: 20,000 + 40,000 = 60,000 > 50,000: refused. A cost dated before the
///   period of performance is refused.
/// * The bill is reversed (it is the award's latest event): the register is as before; the
///   earlier charge cannot be reversed while later events exist.
#[test]
fn gm_001_award_charge_burden_recognise_bill() {
    let mut k = kernel();
    let a = ok(
        &mut k,
        &award("A-1", "1000000", |a| {
            a.start = d(2026, 5, 1);
            a.budget = budget(&[("STAFF", "500000"), ("MATERIALS", "300000"), ("TRAVEL", "50000"), ("INDIRECT", "150000")]);
            a.indirect = Some(Indirect {
                rates: rates(&[(d(2026, 4, 1), "20")]),
                base: vec![s("STAFF"), s("MATERIALS")],
                category: s("INDIRECT"),
                pool: Some(s("CC-900")),
            });
            a.unallowable = vec![s("ENTERTAINMENT")];
        }),
    );
    assert!(a.lines.is_empty());
    let e = refuse(&mut k, &charge("A-1", d(2026, 4, 30), vec![cline("STAFF", "533600", "100")], "220900", Some("V-1")));
    assert!(matches!(e, Rejection::GrantsInvalid(_)), "{e:?}");

    let c = ok(
        &mut k,
        &charge(
            "A-1",
            d(2026, 5, 31),
            vec![
                cline("STAFF", "533600", "200000"),
                cline("MATERIALS", "534800", "100000"),
                cline("TRAVEL", "536000", "20000"),
                cline("ENTERTAINMENT", "534800", "5000"),
            ],
            "220900",
            Some("V-1"),
        ),
    );
    assert_eq!(net(&c), want(&[("533600", "200000"), ("534800", "100000"), ("536000", "20000"), ("537200", "5000"), ("220900", "-325000")]));
    // The expense lines carry the award; the vendor's item keeps its own assignment.
    assert!(c.lines.iter().filter(|l| l.account != "220900").all(|l| l.assignment.as_deref() == Some("A-1")));
    assert_eq!(cc_of(&c, "533600"), vec![Some(s("CC-100"))]);
    assert_eq!(c.lines.iter().find(|l| l.account == "220900").and_then(|l| l.partner.as_deref()), Some("V-1"));

    let b = ok(&mut k, &g(GrantsRequest::Burden(at("A-1", d(2026, 5, 31)))));
    assert_eq!(net(&b), want(&[("538400", "60000"), ("996600", "-60000")]));
    assert_eq!(cc_of(&b, "538400"), vec![Some(s("CC-100"))]);
    assert_eq!(cc_of(&b, "996600"), vec![Some(s("CC-900"))]);
    // Nothing more to burden.
    refuse(&mut k, &g(GrantsRequest::Burden(at("A-1", d(2026, 5, 31)))));

    let r = ok(&mut k, &g(GrantsRequest::Recognize(at("A-1", d(2026, 5, 31)))));
    assert_eq!(net(&r), want(&[("203600", "380000"), ("957200", "-380000")]));
    assert_eq!(cc_of(&r, "957200"), vec![Some(s("CC-100"))]);

    let before_bill = k.state.grants.clone();
    let bl = ok(&mut k, &bill("A-1", d(2026, 6, 5), None));
    assert_eq!(net(&bl), want(&[("180300", "380000"), ("203600", "-380000")]));
    assert_eq!(bl.lines.iter().find(|l| l.account == "180300").and_then(|l| l.partner.as_deref()), Some("SPONSOR"));

    let e = refuse(&mut k, &charge("A-1", d(2026, 6, 30), vec![cline("TRAVEL", "536000", "40000")], "220900", Some("V-1")));
    assert!(matches!(e, Rejection::GrantsInvalid(_)), "{e:?}");

    let sm = summary(&k.config, &k.state, "A-1").expect("award");
    assert_eq!(
        (sm.allowable, sm.unallowable, sm.indirect, sm.recognized, sm.billed, sm.unbilled, sm.deferred),
        (dec("320000"), dec("5000"), dec("60000"), dec("380000"), dec("380000"), Decimal::ZERO, Decimal::ZERO)
    );
    assert_eq!(sm.used, budget(&[("STAFF", "200000"), ("MATERIALS", "100000"), ("TRAVEL", "20000"), ("INDIRECT", "60000")]));

    let e = refuse(&mut k, &sample::reverse(d(2026, 6, 5), &c.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    ok(&mut k, &sample::reverse(d(2026, 6, 5), &bl.number));
    assert_eq!(k.state.grants, before_bill);
}

/// GM-008, GM-010, GM-011, GM-012: cost sharing (the sponsor funds 80%), a provisional
/// indirect rate of 10% (from 1 Apr) and 12% (from 1 Oct) on all allowable direct cost,
/// replaced by a final rate of 11%, and an audit finding that disallows 10,000 of staff cost.
///
/// * Charges from the bank: STAFF 1,00,000 on 31 Jul, 50,000 on 31 Oct.
/// * Run on 31 Oct: 1,00,000 x 10% + 50,000 x 12% = 10,000 + 6,000 = 16,000.
/// * Income: (1,50,000 + 16,000) x 80% = 1,32,800.
/// * Final rate 11% (amendment), disallowance of 10,000 (533600 -> 537200 on CC-100).
/// * Run on 30 Nov: (1,50,000 - 10,000) x 11% = 15,400; 15,400 - 16,000 = -600 trued up.
/// * Income: (1,40,000 + 15,400) x 80% = 1,24,320; 1,24,320 - 1,32,800 = -8,480 out of the
///   unbilled income. Cost share = 1,55,400 - 1,24,320 = 31,080.
/// * Partial billing 1,00,000: unbilled left 24,320.
#[test]
fn gm_008_cost_sharing_rate_true_up_and_disallowance() {
    let mut k = kernel();
    ok(
        &mut k,
        &award("A-2", "200000", |a| {
            a.sponsor_share = Some(dec("80"));
            a.indirect = Some(Indirect {
                rates: rates(&[(d(2026, 4, 1), "10"), (d(2026, 10, 1), "12")]),
                base: Vec::new(),
                category: s("INDIRECT"),
                pool: Some(s("CC-900")),
            });
        }),
    );
    let c1 = ok(&mut k, &charge("A-2", d(2026, 7, 31), vec![cline("STAFF", "533600", "100000")], "111400", None));
    assert_eq!(net(&c1), want(&[("533600", "100000"), ("111400", "-100000")]));
    ok(&mut k, &charge("A-2", d(2026, 10, 31), vec![cline("STAFF", "533600", "50000")], "111400", None));
    let b1 = ok(&mut k, &g(GrantsRequest::Burden(at("A-2", d(2026, 10, 31)))));
    assert_eq!(net(&b1), want(&[("538400", "16000"), ("996600", "-16000")]));
    let r1 = ok(&mut k, &g(GrantsRequest::Recognize(at("A-2", d(2026, 10, 31)))));
    assert_eq!(net(&r1), want(&[("203600", "132800"), ("957200", "-132800")]));

    let am = ok(
        &mut k,
        &g(GrantsRequest::Amend(Box::new(Amendment {
            award: s("A-2"),
            date: d(2026, 11, 30),
            amount: None,
            end: None,
            budget: BTreeMap::new(),
            indirect: Some(Indirect { rates: rates(&[(d(2026, 4, 1), "11")]), base: Vec::new(), category: s("INDIRECT"), pool: Some(s("CC-900")) }),
        }))),
    );
    assert!(am.lines.is_empty());
    let dis = ok(
        &mut k,
        &g(GrantsRequest::Disallow(Disallow {
            award: s("A-2"),
            date: d(2026, 11, 30),
            category: s("STAFF"),
            account: s("533600"),
            amount: dec("10000"),
        })),
    );
    assert_eq!(net(&dis), want(&[("537200", "10000"), ("533600", "-10000")]));
    assert_eq!(cc_of(&dis, "537200"), vec![Some(s("CC-100"))]);
    // More than the allowable cost cannot be disallowed.
    refuse(
        &mut k,
        &g(GrantsRequest::Disallow(Disallow {
            award: s("A-2"),
            date: d(2026, 11, 30),
            category: s("STAFF"),
            account: s("533600"),
            amount: dec("140001"),
        })),
    );
    let b2 = ok(&mut k, &g(GrantsRequest::Burden(at("A-2", d(2026, 11, 30)))));
    assert_eq!(net(&b2), want(&[("538400", "-600"), ("996600", "600")]));
    let r2 = ok(&mut k, &g(GrantsRequest::Recognize(at("A-2", d(2026, 11, 30)))));
    assert_eq!(net(&r2), want(&[("203600", "-8480"), ("957200", "8480")]));
    let sm = summary(&k.config, &k.state, "A-2").expect("award");
    assert_eq!(
        (sm.allowable, sm.unallowable, sm.indirect, sm.funded, sm.cost_share),
        (dec("140000"), dec("10000"), dec("15400"), dec("124320"), dec("31080"))
    );

    let bl = ok(&mut k, &bill("A-2", d(2026, 12, 5), Some("100000")));
    assert_eq!(net(&bl), want(&[("180300", "100000"), ("203600", "-100000")]));
    assert_eq!(summary(&k.config, &k.state, "A-2").map(|x| x.unbilled), Some(dec("24320")));
}

/// GM-013, GM-014, GM-018, GM-019, GM-020 (warning): advance funding, budget warning,
/// repayment and close-out.
///
/// Award A-3 (1,00,000; MATERIALS budget 20,000 with a warning):
/// * Advance billed 60,000 before any cost: 180300 60,000 / deferred income 404800.
/// * MATERIALS 25,000 from V-1: posts with a budget warning (25,000 > 20,000).
/// * Income 25,000 uses the advance: 404800 25,000 / 957200.
/// * The condition fails: the sponsor reclaims 45,000 and the award ends. The unspent advance
///   (60,000 - 25,000 = 35,000) is released first, the other 10,000 is an expense (IAS 20.32);
///   the sponsor's account is credited 45,000. No further income; close-out (position 0).
///
/// Award A-4 (50,000): costs 30,000 recognised, 20,000 billed; terminated with 5,000 repaid:
/// the unbilled 10,000 is written off (957200 / 203600) and the 5,000 is expense (626600).
#[test]
fn gm_013_advance_funding_repayment_and_close_out() {
    let mut k = kernel();
    ok(
        &mut k,
        &award("A-3", "100000", |a| {
            a.budget = budget(&[("MATERIALS", "20000")]);
            a.control = BudgetControl::Warn;
        }),
    );
    let adv = ok(&mut k, &bill("A-3", d(2026, 6, 1), Some("60000")));
    assert_eq!(net(&adv), want(&[("180300", "60000"), ("404800", "-60000")]));
    assert!(adv.lines.iter().all(|l| l.assignment.as_deref() == Some("A-3")));
    let req = charge("A-3", d(2026, 6, 30), vec![cline("MATERIALS", "534800", "25000")], "220900", Some("V-1"));
    let p = engine::post(&k.config, &k.state, &req).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(p.messages.iter().any(|m| m.rule == "GRT-B"), "{:?}", p.messages);
    let c = ok(&mut k, &req);
    assert_eq!(net(&c), want(&[("534800", "25000"), ("220900", "-25000")]));
    let r = ok(&mut k, &g(GrantsRequest::Recognize(at("A-3", d(2026, 6, 30)))));
    assert_eq!(net(&r), want(&[("404800", "25000"), ("957200", "-25000")]));
    // Billing beyond the funded amount is refused (60,000 + 40,001 > 1,00,000).
    refuse(&mut k, &bill("A-3", d(2026, 7, 1), Some("40001")));
    // Close-out needs the advance used or repaid.
    refuse(&mut k, &g(GrantsRequest::Close(at("A-3", d(2026, 7, 1)))));

    let rp = ok(&mut k, &g(GrantsRequest::Repay(Repay { award: s("A-3"), date: d(2026, 9, 30), amount: dec("45000"), terminate: true, due: None })));
    assert_eq!(net(&rp), want(&[("404800", "35000"), ("626600", "10000"), ("180300", "-45000")]));
    assert_eq!(rp.lines.iter().find(|l| l.account == "180300").and_then(|l| l.partner.as_deref()), Some("SPONSOR"));
    assert_eq!(k.state.grants.awards.get("A-3").map(|a| a.status), Some(AwardStatus::Terminated));
    refuse(&mut k, &g(GrantsRequest::Recognize(at("A-3", d(2026, 9, 30)))));
    refuse(&mut k, &charge("A-3", d(2026, 9, 30), vec![cline("MATERIALS", "534800", "1")], "220900", Some("V-1")));
    let cl = ok(&mut k, &g(GrantsRequest::Close(at("A-3", d(2026, 10, 31)))));
    assert!(cl.lines.is_empty());
    assert_eq!(k.state.grants.awards.get("A-3").map(|a| a.status), Some(AwardStatus::Closed));

    ok(&mut k, &award("A-4", "50000", |_| {}));
    ok(&mut k, &charge("A-4", d(2026, 6, 30), vec![cline("STAFF", "533600", "30000")], "111400", None));
    ok(&mut k, &g(GrantsRequest::Recognize(at("A-4", d(2026, 6, 30)))));
    ok(&mut k, &bill("A-4", d(2026, 7, 5), Some("20000")));
    let t = ok(&mut k, &g(GrantsRequest::Repay(Repay { award: s("A-4"), date: d(2026, 9, 30), amount: dec("5000"), terminate: true, due: None })));
    assert_eq!(net(&t), want(&[("957200", "10000"), ("203600", "-10000"), ("626600", "5000"), ("180300", "-5000")]));
    // Repayment beyond the funding billed (20,000 - 5,000 = 15,000) is refused.
    refuse(&mut k, &g(GrantsRequest::Repay(Repay { award: s("A-4"), date: d(2026, 9, 30), amount: dec("15001"), terminate: false, due: None })));
}

/// GM-015: a grant related to an asset. The sponsor pays 1,00,000 in advance (deferred income
/// 404800), the machine A1 (12,00,000) is bought and the funding moves to the asset through
/// the asset module's grant transaction: with the area's method "reduce cost" 404800 1,00,000
/// / 143500 (grants deducted); with "deferred income" 404800 1,00,000 / 403200 (deferred
/// government grants, released with the depreciation by the asset module).
#[test]
fn gm_015_asset_related_grant() {
    for method in [GrantMethod::ReduceCost, GrantMethod::DeferredIncome] {
        let mut c = cfg();
        c.assets.assets.insert(s("A1"), ax::machine("M1"));
        if let Some(area) = c.assets.areas.get_mut("01") {
            area.grant_method = method;
        }
        let mut k = Kernel::new(c);
        ok(&mut k, &Request::Asset(AssetRequest::Acquisition(ax::acquisition("A1", d(2026, 8, 15), "1200000"))));
        ok(&mut k, &award("A-5", "100000", |a| a.budget = budget(&[("EQUIPMENT", "100000")])));
        ok(&mut k, &bill("A-5", d(2026, 8, 1), Some("100000")));
        // More than the advance received cannot go to the asset.
        refuse(
            &mut k,
            &g(GrantsRequest::Capitalise(Capitalise {
                award: s("A-5"),
                asset: s("A1"),
                date: d(2026, 8, 20),
                amount: dec("100001"),
                category: None,
            })),
        );
        let cap = ok(
            &mut k,
            &g(GrantsRequest::Capitalise(Capitalise {
                award: s("A-5"),
                asset: s("A1"),
                date: d(2026, 8, 20),
                amount: dec("100000"),
                category: Some(s("EQUIPMENT")),
            })),
        );
        let other = if method == GrantMethod::ReduceCost { "143500" } else { "403200" };
        assert_eq!(net(&cap), want(&[("404800", "100000"), (other, "-100000")]), "{method:?}");
        let sm = summary(&k.config, &k.state, "A-5").expect("award");
        assert_eq!((sm.capitalised, sm.deferred, sm.unbilled), (dec("100000"), Decimal::ZERO, Decimal::ZERO));
        assert_eq!(sm.used.get("EQUIPMENT"), Some(&dec("100000")));
        ok(&mut k, &g(GrantsRequest::Close(at("A-5", d(2026, 9, 30)))));
    }
}

/// GM-006 (foreign currency): an award in USD. STAFF 1,000 USD on 30 Jun at 83: 83,000 INR,
/// group 1,000 USD; income 1,000 USD unbilled (83,000 INR).
#[test]
fn gm_006_award_in_foreign_currency() {
    let mut k = kernel();
    ok(&mut k, &award("A-6", "10000", |a| a.currency = s("USD")));
    let c = ok(&mut k, &charge("A-6", d(2026, 6, 30), vec![cline("STAFF", "533600", "1000")], "111400", None));
    let l = c.lines.iter().find(|l| l.account == "533600").expect("line");
    assert_eq!((l.doc, l.local, l.group), (dec("1000"), dec("83000"), dec("1000")));
    let r = ok(&mut k, &g(GrantsRequest::Recognize(at("A-6", d(2026, 6, 30)))));
    let l = r.lines.iter().find(|l| l.account == "203600").expect("line");
    assert_eq!((l.doc, l.local, l.group), (dec("1000"), dec("83000"), dec("1000")));
}

/// GM-021, GM-022: grants given. G-1 (unconditional, 50,000) is expense and a payable to the
/// grantee when committed: 627700 50,000 on CC-100 / 220900 (GRANTEE). G-2 (conditional,
/// 80,000) is a commitment only; 30,000 of conditions met: 627700 30,000 / 220900; more than
/// the open 50,000 is refused; close-out ends the remaining commitment.
#[test]
fn gm_021_grants_given() {
    let mut k = kernel();
    let given = |id: &str, amount: &str, conditional: bool| {
        g(GrantsRequest::Give(Box::new(GivenAward {
            id: s(id),
            profile: s("STD"),
            grantee: s("GRANTEE"),
            currency: s("INR"),
            date: d(2026, 7, 1),
            amount: dec(amount),
            conditional,
            due: None,
            cost: vec![cc("100", "CC-100")],
        })))
    };
    let g1 = ok(&mut k, &given("G-1", "50000", false));
    assert_eq!(net(&g1), want(&[("627700", "50000"), ("220900", "-50000")]));
    assert_eq!(cc_of(&g1, "627700"), vec![Some(s("CC-100"))]);
    assert_eq!(g1.lines.iter().find(|l| l.account == "220900").and_then(|l| l.partner.as_deref()), Some("GRANTEE"));
    assert_eq!(k.state.grants.given.get("G-1").map(|x| x.open()), Some(Decimal::ZERO));

    let g2 = ok(&mut k, &given("G-2", "80000", true));
    assert!(g2.lines.is_empty());
    let rel = |amount: &str| g(GrantsRequest::Release(Release { award: s("G-2"), date: d(2026, 9, 30), amount: dec(amount), due: None }));
    let r = ok(&mut k, &rel("30000"));
    assert_eq!(net(&r), want(&[("627700", "30000"), ("220900", "-30000")]));
    refuse(&mut k, &rel("50001"));
    ok(&mut k, &g(GrantsRequest::Close(at("G-2", d(2026, 10, 31)))));
    assert_eq!(k.state.grants.given.get("G-2").map(|x| x.open()), Some(Decimal::ZERO));
    refuse(&mut k, &rel("1"));
}

/// Requests are refused without the configuration, for an unknown sponsor and for a
/// duplicate award.
#[test]
fn gm_refusals() {
    let mut k = Kernel::new(ax::config());
    let e = refuse(&mut k, &award("A-1", "100", |_| {}));
    assert!(matches!(e, Rejection::GrantsInvalid(_)), "{e:?}");
    let mut k = kernel();
    refuse(&mut k, &award("A-1", "100", |a| a.sponsor = s("V-1")));
    ok(&mut k, &award("A-1", "100", |_| {}));
    refuse(&mut k, &award("A-1", "100", |_| {}));
    refuse(&mut k, &award("A-2", "100", |a| a.sponsor_share = Some(dec("101"))));
}
