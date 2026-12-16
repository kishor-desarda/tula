//! Shared set-up of the payroll and employee-benefits tests (tests/pay.rs,
//! tests/ben.rs, the payroll spec and the benefits spec).
//!
//! The sample company (INR, group currency USD; USD -> INR 83 from 1 Apr 2026, 84 from 1 Dec
//! 2026, 85 from 10 Dec 2026) with employees and payees as vendors, payroll accounts, wage types
//! and benefit plans; periods open from April 2026 to March 2029.
#![allow(dead_code)]

use ledger_kernel::benefits::{BRole, BenefitsConfig, Plan, PlanKind};
use ledger_kernel::payroll::{CostShare, PayrollConfig, WageKind, WageType};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn partner(name: &str, account: &str) -> Partner {
    Partner {
        name: s(name),
        kind: AccountKind::Vendor,
        account: Some(s(account)),
        tolerance_group: None,
        payment_terms: None,
        bank_account: Some(s("00011122233/BANK0000001")),
        credit: None,
        interest: None,
    }
}

fn wt(kind: WageKind, expense: Option<&str>, liability: Option<&str>, payee: Option<&str>, due_days: Option<u32>) -> WageType {
    WageType { kind, expense: expense.map(s), liability: liability.map(s), payee: payee.map(s), due_days, assignment: None, text: None }
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, name) in [
        ("186600", "Loans to employees"),
        ("314900", "Union dues payable"),
        ("361600", "Defined benefit obligation"),
        ("363200", "Plan assets"),
        ("364800", "Plan assets: asset-ceiling effect"),
        ("366400", "Long-service award obligation"),
        ("368010", "Share-based payment liability"),
        ("423600", "Bonus provision"),
        ("424800", "Leave encashment provision"),
        ("452400", "Share capital"),
        ("454800", "Securities premium"),
        ("492700", "Remeasurement of defined benefit plans (other comprehensive income)"),
        ("493600", "Return on plan assets excluding interest (other comprehensive income)"),
        ("494500", "Share-based payment reserve"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    c.accounts.insert(s("186900"), Account { open_items: true, ..gl("Advances to employees") });
    c.accounts.insert(s("227200"), Account::new("Employees (reconciliation)", AccountKind::Vendor, false));
    c.accounts.insert(s("228100"), Account::new("Statutory and third-party payables (reconciliation)", AccountKind::Vendor, false));
    for (no, name) in [
        ("550700", "Salaries"),
        ("551400", "Factory wages"),
        ("552100", "Employer social security contributions"),
        ("552800", "Contributions to defined contribution plans"),
        ("553500", "Bonus"),
        ("554200", "Leave encashment"),
        ("554900", "Current service cost"),
        ("555600", "Past service cost"),
        ("556300", "Gain or loss on settlement of benefit plans"),
        ("557000", "Long-service awards"),
        ("557700", "Share-based payment expense (equity-settled)"),
        ("558400", "Share-based payment expense (cash-settled)"),
        ("807600", "Interest on employee benefit obligations"),
        ("828000", "Interest on plan assets"),
    ] {
        c.accounts.insert(s(no), pl(name));
    }
    for (id, name, acct) in [
        ("E-1", "Employee one", "227200"),
        ("E-2", "Employee two", "227200"),
        ("AUTH-TAX", "Tax authority", "228100"),
        ("FUND-SS", "Social security fund", "228100"),
        ("TRUST", "Benefit plan trust", "228100"),
    ] {
        c.partners.insert(s(id), partner(name, acct));
    }
    for year in 2027..=2028 {
        for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
            c.periods.push(PeriodRule::new(kind, year, 1, 16));
        }
    }
    use WageKind::*;
    let mut wage_types: BTreeMap<String, WageType> = [
        ("BASIC", wt(Earning, Some("SAL"), None, None, None)),
        ("OT", wt(Earning, Some("SAL"), None, None, None)),
        ("TAX", wt(Deduction, None, Some("TAXP"), Some("AUTH-TAX"), Some(7))),
        ("SSEE", wt(Deduction, None, Some("SSP"), Some("FUND-SS"), Some(15))),
        ("SSER", wt(EmployerContribution, Some("SSEXP"), Some("SSP"), Some("FUND-SS"), Some(15))),
        ("UNION", wt(Deduction, None, Some("OTHP"), None, None)),
        ("LOAN", wt(Recovery, None, Some("LOANS"), None, None)),
        ("ADV", wt(Recovery, None, Some("ADV"), None, None)),
        ("NET", wt(NetPay, None, None, None, None)),
        ("DAYS", wt(Statistical, None, None, None, None)),
    ]
    .into_iter()
    .map(|(k, v)| (s(k), v))
    .collect();
    // A bonus paid through payroll uses up the bonus provision of the plan year.
    wage_types.insert(
        s("BONUS"),
        WageType { assignment: Some(s("BONUS-27")), text: Some(s("Bonus paid")), ..wt(Earning, Some("BONUSPROV"), None, None, None) },
    );
    let accounts: BTreeMap<String, String> = [
        ("SAL", "550700"),
        ("TAXP", "228100"),
        ("SSP", "228100"),
        ("SSEXP", "552100"),
        ("OTHP", "314900"),
        ("LOANS", "186600"),
        ("ADV", "186900"),
        ("NETP", "227200"),
        ("BONUSPROV", "423600"),
    ]
    .into_iter()
    .map(|(k, v)| (s(k), s(v)))
    .collect();
    let workers: BTreeMap<String, String> = [(s("SAL"), s("551400"))].into_iter().collect();
    c.payroll = Some(Box::new(PayrollConfig {
        doc_type: s("JE"),
        wage_types,
        accounts,
        group_accounts: [(s("WORKERS"), workers)].into_iter().collect(),
        net_pay: s("NETP"),
        summarise_net_pay: false,
    }));
    let plan = |kind: PlanKind, currency: &str, roles: &[(BRole, &str)], partner: Option<&str>| Plan {
        kind,
        currency: s(currency),
        accounts: roles.iter().map(|(r, a)| (*r, s(a))).collect(),
        partner: partner.map(s),
        nominal: Decimal::ZERO,
    };
    use BRole::*;
    let mut plans: BTreeMap<String, Plan> = BTreeMap::new();
    plans.insert(s("BONUS-27"), plan(PlanKind::ShortTerm, "INR", &[(Expense, "553500"), (Provision, "423600")], None));
    plans.insert(s("LEAVE"), plan(PlanKind::ShortTerm, "INR", &[(Expense, "554200"), (Provision, "424800")], None));
    plans.insert(
        s("PENSION-US"),
        plan(PlanKind::DefinedContribution, "USD", &[(Expense, "552800"), (ContributionPayable, "228100")], Some("FUND-SS")),
    );
    plans.insert(
        s("GRAT"),
        plan(
            PlanKind::DefinedBenefit,
            "INR",
            &[
                (Obligation, "361600"),
                (PlanAssets, "363200"),
                (AssetCeiling, "364800"),
                (CurrentServiceCost, "554900"),
                (PastServiceCost, "555600"),
                (SettlementGainLoss, "556300"),
                (InterestCost, "807600"),
                (InterestIncome, "828000"),
                (Remeasurement, "492700"),
                (AssetRemeasurement, "493600"),
                (Funding, "228100"),
                (BenefitPayable, "227200"),
            ],
            Some("TRUST"),
        ),
    );
    plans.insert(
        s("LSA"),
        plan(
            PlanKind::OtherLongTerm,
            "INR",
            &[(Obligation, "366400"), (CurrentServiceCost, "557000"), (InterestCost, "807600"), (BenefitPayable, "227200")],
            None,
        ),
    );
    plans.insert(
        s("ESOP"),
        Plan {
            nominal: dec("10"),
            ..plan(
                PlanKind::EquitySettled,
                "INR",
                &[
                    (Expense, "557700"),
                    (Reserve, "494500"),
                    (ExerciseReceipt, "111400"),
                    (ShareCapital, "452400"),
                    (SharePremium, "454800"),
                    (LapseTransfer, "473310"),
                ],
                None,
            )
        },
    );
    plans.insert(s("SAR"), plan(PlanKind::CashSettled, "INR", &[(Expense, "558400"), (Liability, "368010"), (Settlement, "227200")], None));
    c.benefits = Some(Box::new(BenefitsConfig { doc_type: s("JE"), plans }));
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

/// Post, apply and audit.
pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// A refusal: returns the rejection and checks that nothing changed.
pub fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

pub fn share(cc: Option<&str>, wbs: Option<&str>, pct: &str) -> CostShare {
    CostShare { cost_center: cc.map(s), order: None, wbs: wbs.map(s), percent: dec(pct) }
}

/// Net document-currency amount per account of a document (debit positive), accounts sorted.
pub fn net(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in doc.lines.iter().filter(|l| l.role != LineRole::Rounding) {
        *m.entry(l.account.clone()).or_default() += l.doc;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

/// Net document-currency amount per account and cost object (cost centre, else project element).
pub fn by_object(doc: &Document) -> BTreeMap<(String, String), Decimal> {
    let mut m: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for l in &doc.lines {
        let obj = l.cost_center.clone().or_else(|| l.controlling.as_ref().and_then(|c| c.wbs.clone())).unwrap_or_default();
        *m.entry((l.account.clone(), obj)).or_default() += l.doc;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

pub fn want(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

pub fn want_obj(x: &[(&str, &str, &str)]) -> BTreeMap<(String, String), Decimal> {
    x.iter().map(|(a, o, v)| ((s(a), s(o)), dec(v))).collect()
}

/// (document, local, group) amounts of the line on an account with a partner.
pub fn partner_line(doc: &Document, account: &str, partner: &str) -> (Decimal, Decimal, Decimal, Option<Date>) {
    let l = doc.lines.iter().find(|l| l.account == account && l.partner.as_deref() == Some(partner)).unwrap_or_else(|| panic!("{account}/{partner}"));
    (l.doc, l.local, l.group, l.baseline)
}

/// Company-currency balance of an account over all documents.
pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.documents.values().flat_map(|d| d.lines.iter()).filter(|l| l.account == account).map(|l| l.local).sum()
}

/// A journal whose lines carry an assignment (take-on balances of a plan).
pub fn journal_assigned(date: Date, lines: &[(&str, &str, Option<&str>)]) -> Request {
    let mut r = sample::journal("JE", date, "INR", &lines.iter().map(|(a, v, _)| (*a, None, *v)).collect::<Vec<_>>());
    if let Request::Journal(j) = &mut r {
        for (jl, (_, _, asg)) in j.lines.iter_mut().zip(lines) {
            jl.assignment = asg.map(s);
        }
    }
    r
}
