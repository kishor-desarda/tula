//! Controlling (the assets and controlling spec part B): cost-module calculations without a ledger
//! account of their own. Accrual calculation by surcharge and by target = actual, reconciled
//! with the ledger accrual on the accrual order (B24); imputed depreciation and interest from
//! the cost-accounting depreciation book of the asset register (B25); flows between functional
//! areas reaching the ledger (B50); cost centre target costs and variances (B58).
//!
//! Group currency USD at 83 INR per USD (sample rate from 1 April 2026), so every amount below
//! is chosen to translate exactly: group = company amount / 83.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::accrual::{AccrualMethod, AccrualRule, AccrualRun};
use ledger_kernel::controlling::imputed::{ImputedRun, ImputedSettings};
use ledger_kernel::controlling::target::{CostCenterPlan, PlanRow};
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn expense(k: &mut Kernel, account: &str, cc: &str, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &journal(date, vec![l(account, amount).cc(cc), l("111400", &neg)]));
}

/// Group-currency values of a cost object by element.
fn obj_group(k: &Kernel, o: &Obj) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = controlling::values(&k.state, o, None).into_iter().map(|(e, v)| (e, v.group)).collect();
    m.retain(|_, v| !v.is_zero());
    m
}

/// (account, company amount, group amount, profit centre, segment, functional area, cost
/// centre) of every line.
type Row = (String, Decimal, Decimal, Option<String>, Option<String>, Option<String>, Option<String>);

fn rows(doc: &Document) -> Vec<Row> {
    doc.lines
        .iter()
        .map(|x| (x.account.clone(), x.local, x.group, x.profit_center.clone(), x.segment.clone(), x.functional_area.clone(), x.cost_center.clone()))
        .collect()
}

fn row(account: &str, local: &str, group: &str, pc: &str, seg: &str, fa: Option<&str>, cc: Option<&str>) -> Row {
    (s(account), dec(local), dec(group), Some(s(pc)), Some(s(seg)), fa.map(s), cc.map(s))
}

// ---------------------------------------------------------------- B24

fn accrual_kernel() -> Kernel {
    let mut c = cfg();
    for (no, name) in [("944000", "Accrued bonus (cost accounting)"), ("945000", "Accrued leave (cost accounting)")] {
        c.controlling.cost_elements.insert(s(no), CostElement { name: s(name), category: ElementCategory::Accrual });
    }
    let mut acc = order_master("Bonus accrual", OrderKind::Accrual);
    acc.cost_center = Some(s("CC-OH"));
    acc.settlement_profile = None;
    c.controlling.orders.insert(s("IO-ACC"), acc);
    c.controlling.reconciliation_accounts.insert(ControllingKind::Accrual, s("972400"));
    c.controlling.accruals.insert(
        s("BONUS"),
        AccrualRule {
            method: AccrualMethod::Percentage { base: [s("600500")].into_iter().collect(), percent: dec("10") },
            element: s("944000"),
            credit: Obj::order("IO-ACC"),
            receivers: vec![s("CC-100"), s("CC-300")],
        },
    );
    c.controlling.accruals.insert(
        s("LEAVE"),
        AccrualRule {
            method: AccrualMethod::TargetActual { plan: [(s("CC-100"), dec("99600"))].into_iter().collect(), rate_key: Some(s("RATE")) },
            element: s("945000"),
            credit: Obj::cc("CC-OH"),
            receivers: vec![s("CC-100")],
        },
    );
    Kernel::new(c)
}

fn accrue(rule: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Accrual(AccrualRun { rule: s(rule), date }))
}

/// Percentage method: 10 % of office expenses (600500) of May. CC-100 83,000 -> 8,300
/// (USD 100); CC-300 41,500 -> 4,150 (USD 50); accrual order IO-ACC credited 12,450 (USD 150).
/// IO-ACC belongs to CC-OH (profit centre PC1, segment SEG1); CC-300 to PC2 / SEG2, so its
/// 4,150 reaches the ledger on the reconciliation account 972400: debit at PC2, credit at PC1.
/// The ledger books the bonus provision of 12,000 on IO-ACC (USD 144.58 = 12,000 / 83 rounded):
/// accrued 12,450 - booked 12,000 = 450 over-accrued (USD 150 - 144.58 = 5.42).
/// Target = actual: plan 99,600 a year for CC-100 = 8,300 a period, operating rate 50 % ->
/// 4,150 (USD 50) on 945000, credited to CC-OH (same profit centre: no ledger line).
#[test]
fn co_b24_accrual_by_surcharge_and_target_actual() {
    let mut k = accrual_kernel();
    release(&mut k, Obj::order("IO-ACC"), d(2026, 5, 1));
    expense(&mut k, "600500", "CC-100", "83000", d(2026, 5, 10));
    expense(&mut k, "600500", "CC-300", "41500", d(2026, 5, 10));
    let doc = ok(&mut k, &accrue("BONUS", d(2026, 5, 31)));
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("600500", "83000"), ("944000", "8300")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[("600500", "41500"), ("944000", "4150")]));
    assert_eq!(obj_values(&k, &Obj::order("IO-ACC")), amounts(&[("944000", "-12450")]));
    assert_eq!(obj_group(&k, &Obj::cc("CC-100"))["944000"], dec("100"));
    assert_eq!(obj_group(&k, &Obj::cc("CC-300"))["944000"], dec("50"));
    assert_eq!(obj_group(&k, &Obj::order("IO-ACC")), amounts(&[("944000", "-150")]));
    assert_eq!(rows(&doc), vec![row("972400", "4150", "50", "PC2", "SEG2", None, None), row("972400", "-4150", "-50", "PC1", "SEG1", None, None)]);
    assert_eq!(bal(&k, "972400"), Decimal::ZERO);
    // Once per period.
    assert!(matches!(controlling_refusal(refused(&mut k, &accrue("BONUS", d(2026, 5, 31)))), ControllingRejection::AlreadyRun { .. }));

    // The ledger accrual on the accrual order, and the reconciliation.
    ok(&mut k, &journal(d(2026, 5, 31), vec![l("600500", "12000").order("IO-ACC"), l("111400", "-12000")]));
    let r = accrual::reconcile(&k.config, &k.state, "BONUS", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((r.accrued.local, r.accrued.group), (dec("12450"), dec("150")));
    assert_eq!((r.booked.local, r.booked.group), (dec("12000"), dec("144.58")));
    assert_eq!((r.difference.local, r.difference.group), (dec("450"), dec("5.42")));
    assert_eq!(obj_bal(&k, &Obj::order("IO-ACC")), dec("-450"));

    // Target = actual needs the operating rate of the period.
    assert!(matches!(controlling_refusal(refused(&mut k, &accrue("LEAVE", d(2026, 5, 31)))), ControllingRejection::NoTracingFactor(_)));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::KeyFigure(KeyFigure { object: Obj::cc("CC-100"), key: s("RATE"), date: d(2026, 5, 31), value: dec("50") })),
    );
    let leave = ok(&mut k, &accrue("LEAVE", d(2026, 5, 31)));
    assert!(leave.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::cc("CC-100"))["945000"], dec("4150"));
    assert_eq!(obj_group(&k, &Obj::cc("CC-100"))["945000"], dec("50"));
    assert_eq!(obj_values(&k, &Obj::cc("CC-OH")), amounts(&[("945000", "-4150")]));

    // A reversal undoes the run and its ledger lines; the rule can run again.
    let rev = ok(&mut k, &reverse(&doc.number, d(2026, 5, 31)));
    assert_eq!(by_account(&rev), amounts(&[]));
    assert_eq!(obj_values(&k, &Obj::order("IO-ACC")), amounts(&[("600500", "12000")]));
    assert!(!obj_values(&k, &Obj::cc("CC-300")).contains_key("944000"));
    ok(&mut k, &accrue("BONUS", d(2026, 5, 31)));
    assert_eq!(obj_values(&k, &Obj::order("IO-ACC")), amounts(&[("600500", "12000"), ("944000", "-12450")]));

    // The accrual element is never a ledger account, and an unknown rule is refused.
    assert!(matches!(controlling_refusal(refused(&mut k, &accrue("NONE", d(2026, 5, 31)))), ControllingRejection::Unknown { .. }));
}

// ---------------------------------------------------------------- B25

fn imputed_kernel() -> Kernel {
    use ledger_kernel::assets::{sample as ax, Area, AreaPosting, AreaPurpose, Terms};
    let mut c = ax::config();
    c.series.insert(s("CO"), Series::new("CO", 8, false, None));
    c.assets.areas.insert(
        s("20"),
        Area {
            description: s("Cost accounting"),
            purpose: AreaPurpose::CostAccounting,
            posting: AreaPosting::None,
            rhythm: 1,
            values_from: Some(s("01")),
            values_identical: true,
            ..Area::default()
        },
    );
    for (id, cc) in [("A1", "CC-100"), ("A2", "CC-200")] {
        let mut m = ax::machine(id);
        m.terms.insert(s("20"), Terms { key: s("SL"), life_years: 8, ..Terms::default() });
        if let Some(a) = m.assignments.first_mut() {
            a.cost_center = Some(s(cc));
        }
        c.assets.assets.insert(s(id), m);
    }
    let mut x = ControllingConfig { doc_type: s("CO"), ..ControllingConfig::default() };
    for (no, name) in [("946000", "Imputed depreciation"), ("947000", "Imputed interest")] {
        x.cost_elements.insert(s(no), CostElement { name: s(name), category: ElementCategory::Accrual });
    }
    for cc in ["CC-100", "CC-200", "CC-OH"] {
        x.cost_centers.insert(s(cc), CostCenterLink { profit_center: Some(s("PC1")), segment: Some(s("SEG1")), lock_secondary: false });
    }
    x.imputed = Some(ImputedSettings {
        area: s("20"),
        depreciation_element: Some(s("946000")),
        interest_element: Some(s("947000")),
        interest_percent: dec("12"),
        credit: Obj::cc("CC-OH"),
    });
    c.controlling = x;
    Kernel::new(c)
}

/// Area 20 (cost accounting) takes the book values over and depreciates straight line over 8
/// years instead of the book's 10 (with scrap). Both machines acquired 1 April 2026:
/// - A1 (CC-100) 9,96,000: imputed depreciation 9,96,000 / 96 = 10,375 a period (USD 125);
///   net book value at the start of May 9,96,000 - 10,375 = 9,85,625, imputed interest
///   12 % / 12 = 9,856.25 (USD 118.75);
/// - A2 (CC-200) 7,96,800: 8,300 a period (USD 100); 7,88,500 x 1 % = 7,885 (USD 95).
///
/// CC-OH is credited 18,675 (USD 225) depreciation and 17,741.25 (USD 213.75) interest. All
/// cost centres in one profit centre: no ledger line; the ledger keeps only the book values.
#[test]
fn co_b25_imputed_depreciation_and_interest() {
    use ledger_kernel::assets::{sample as ax, AssetRequest};
    let mut k = imputed_kernel();
    for (id, amount) in [("A1", "996000"), ("A2", "796800")] {
        ok(&mut k, &Request::Asset(AssetRequest::Acquisition(ax::acquisition(id, d(2026, 4, 1), amount))));
    }
    let before: BTreeMap<String, Decimal> = k.state.balances.iter().map(|(a, b)| (a.clone(), b.local)).collect();
    let run = ctrl_req(ControllingRequest::Imputed(ImputedRun { date: d(2026, 5, 31) }));
    let doc = ok(&mut k, &run);
    assert!(doc.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("946000", "10375"), ("947000", "9856.25")]));
    assert_eq!(obj_group(&k, &Obj::cc("CC-100")), amounts(&[("946000", "125"), ("947000", "118.75")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-200")), amounts(&[("946000", "8300"), ("947000", "7885")]));
    assert_eq!(obj_group(&k, &Obj::cc("CC-200")), amounts(&[("946000", "100"), ("947000", "95")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-OH")), amounts(&[("946000", "-18675"), ("947000", "-17741.25")]));
    assert_eq!(obj_group(&k, &Obj::cc("CC-OH")), amounts(&[("946000", "-225"), ("947000", "-213.75")]));
    let after: BTreeMap<String, Decimal> = k.state.balances.iter().map(|(a, b)| (a.clone(), b.local)).collect();
    assert_eq!(before, after, "imputed costs never change a ledger balance");
    // Once per period; without settings the run is refused.
    assert!(matches!(controlling_refusal(refused(&mut k, &run)), ControllingRejection::AlreadyRun { .. }));
    k.config.controlling.imputed = None;
    assert_eq!(
        controlling_refusal(refused(&mut k, &ctrl_req(ControllingRequest::Imputed(ImputedRun { date: d(2026, 6, 30) })))),
        ControllingRejection::NotConfigured("imputed costs")
    );
}

// ---------------------------------------------------------------- B50

/// CC-200 and CC-100 are administration, CC-PROD production; all three in profit centre PC1
/// (segment SEG1). Reposting 4,150 (USD 50) of office expenses from CC-200 to CC-PROD stays
/// inside the profit centre, so without the option nothing reaches the ledger. With the option
/// the ledger gets the move on the original account 600500 by functional area: debit 4,150 at
/// CC-PROD / PROD, credit at CC-200 / ADMIN. A reposting between two administration cost
/// centres posts nothing. An assessment of CC-200's remaining 4,150 to CC-PROD crosses the
/// function too: reconciliation account 972400, debit PROD, credit ADMIN.
#[test]
fn co_b50_flows_across_functional_areas_reach_the_ledger() {
    let mut c = cfg();
    for (fa, text) in [("ADMIN", "Administration"), ("PROD", "Production")] {
        c.dims.functional_areas.insert(s(fa), s(text));
    }
    for (cc, fa) in [("CC-100", "ADMIN"), ("CC-200", "ADMIN"), ("CC-PROD", "PROD")] {
        let mut x = ledger_kernel::dims::CostCenter::new(d(2020, 1, 1), d(2099, 12, 31), Some("PC1"));
        if let Some(iv) = x.intervals.first_mut() {
            iv.functional_area = Some(s(fa));
        }
        c.dims.cost_centers.insert(s(cc), x);
    }
    c.controlling.cycles.insert(
        s("FA"),
        Cycle {
            kind: AllocKind::Assessment,
            segments: vec![Segment {
                name: s("Admin to production"),
                senders: vec![s("CC-200")],
                elements: Default::default(),
                percent: dec("100"),
                assessment_element: Some(s("942000")),
                receivers: vec![AllocReceiver { object: Obj::cc("CC-PROD") }],
                tracing: Tracing::Fixed(vec![dec("100")]),
            }],
        },
    );
    let mut k = Kernel::new(c);
    expense(&mut k, "600500", "CC-200", "12450", d(2026, 5, 10));
    let repost = |to: &str, amount: &str| {
        ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
            date: d(2026, 5, 15),
            from: Obj::cc("CC-200"),
            to: Obj::cc(to),
            element: s("600500"),
            amount: dec(amount),
        }))
    };
    // Option off (the default): same profit centre, no ledger line.
    let off = ok(&mut k, &repost("CC-PROD", "4150"));
    assert!(off.lines.is_empty());
    // Option on.
    k.config.controlling.reconcile_functional_area = true;
    let on = ok(&mut k, &repost("CC-PROD", "4150"));
    assert_eq!(
        rows(&on),
        vec![
            row("600500", "4150", "50", "PC1", "SEG1", Some("PROD"), Some("CC-PROD")),
            row("600500", "-4150", "-50", "PC1", "SEG1", Some("ADMIN"), Some("CC-200")),
        ]
    );
    assert_eq!(bal(&k, "600500"), dec("12450"));
    let same = ok(&mut k, &repost("CC-100", "0.01"));
    assert!(same.lines.is_empty());
    // CC-200 keeps 12,450 - 4,150 - 4,150 - 0.01 = 4,149.99 for the assessment.
    let a = ok(&mut k, &ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s("FA"), date: d(2026, 5, 31) })));
    assert_eq!(obj_values(&k, &Obj::cc("CC-PROD")), amounts(&[("600500", "8300"), ("942000", "4149.99")]));
    assert_eq!(
        rows(&a).into_iter().map(|r| (r.0, r.1, r.5)).collect::<Vec<_>>(),
        vec![(s("972400"), dec("4149.99"), Some(s("PROD"))), (s("972400"), dec("-4149.99"), Some(s("ADMIN")))]
    );
    // USD: 4,149.99 / 83 = 49.9998... -> 50.00 on both lines.
    assert_eq!(a.lines.iter().map(|x| x.group).collect::<Vec<_>>(), vec![dec("50"), dec("-50")]);
}

// ---------------------------------------------------------------- B58

/// Plan of CC-PROD for 2026: 1,200 machine hours (LAB); office expenses 600500 fixed 60,000;
/// selling costs 606010 variable 2,40,000 driven by LAB. Periods 1-2 (April-May) are 2/12 of
/// the year: plan 10,000 + 40,000 = 50,000, plan hours 200.
/// Actual: 150 hours allocated at 600 = 90,000 credited (operating rate 150 / 200 = 0.75);
/// costs 12,000 (600500) and 33,000 (606010).
/// Target: 10,000 + 40,000 x 0.75 = 30,000 -> 40,000. Input variances 2,000 and 3,000 =
/// 5,000; output variance 40,000 - 90,000 = -50,000; total -45,000 = CC-PROD's balance.
#[test]
fn co_b58_cost_centre_target_costs_and_variances() {
    let mut k = kernel();
    k.config.controlling.plans.push(CostCenterPlan {
        cost_center: s("CC-PROD"),
        fiscal_year: 2026,
        activities: [(s("LAB"), dec("1200"))].into_iter().collect(),
        rows: vec![
            PlanRow { element: s("600500"), activity: None, fixed: dec("60000"), variable: Decimal::ZERO },
            PlanRow { element: s("606010"), activity: Some(s("LAB")), fixed: Decimal::ZERO, variable: dec("240000") },
        ],
    });
    expense(&mut k, "600500", "CC-PROD", "12000", d(2026, 5, 10));
    expense(&mut k, "606010", "CC-PROD", "33000", d(2026, 5, 12));
    let alloc = ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
        date: d(2026, 5, 20),
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        receiver: Obj::cc("CC-100"),
        quantity: dec("150"),
    }));
    let doc = ok(&mut k, &alloc);
    assert!(doc.lines.is_empty());
    let v = target::cost_center_variance(&k.config, &k.state, "CC-PROD", 2026, 2).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<(String, Decimal, Decimal, Decimal, Decimal)> =
        v.rows.iter().map(|r| (r.element.clone(), r.plan, r.target, r.actual, r.variance)).collect();
    assert_eq!(
        got,
        vec![
            (s("600500"), dec("10000"), dec("10000"), dec("12000"), dec("2000")),
            (s("606010"), dec("40000"), dec("30000"), dec("33000"), dec("3000")),
        ]
    );
    assert_eq!(v.activities.len(), 1);
    let a = &v.activities[0];
    assert_eq!(
        (a.activity.as_str(), a.plan_quantity, a.actual_quantity, a.operating_rate, a.credit),
        ("LAB", dec("200"), dec("150"), Some(dec("0.75")), dec("90000"))
    );
    assert_eq!((v.plan, v.target, v.actual, v.credit), (dec("50000"), dec("40000"), dec("45000"), dec("90000")));
    assert_eq!((v.input_variance, v.output_variance, v.total_variance), (dec("5000"), dec("-50000"), dec("-45000")));
    assert_eq!(v.total_variance, obj_bal(&k, &Obj::cc("CC-PROD")));
    // A reversed allocation no longer counts: nothing credited, target = fixed plan only
    // (operating rate 0).
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 25)));
    let v = target::cost_center_variance(&k.config, &k.state, "CC-PROD", 2026, 2).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((v.target, v.actual, v.credit, v.total_variance), (dec("10000"), dec("45000"), Decimal::ZERO, dec("45000")));
    // Outside the year: refused.
    assert!(target::cost_center_variance(&k.config, &k.state, "CC-PROD", 2026, 13).is_err());
}
