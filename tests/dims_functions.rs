//! Ledger dimensions, package 4: functional area on P&L lines (cost-of-sales P&L, GL-189),
//! its effect on the cost-module reconciliation (AST-B50), and field status of profit
//! centre, segment and functional area (GL-034).

mod dims_common;

use dims_common::*;
use ledger_kernel::dims::alloc::*;
use ledger_kernel::dims::*;
use ledger_kernel::rules::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

/// `cfg()` with functional areas: CC-100 belongs to administration until 30 Sep 2026 and to
/// sales from 1 Oct; CC-200 to production; depreciation (641600) always to production.
fn fa_kernel() -> Kernel {
    let mut c = cfg();
    let x = &mut c.dims;
    for (fa, text) in [("ADMIN", "Administration"), ("PROD", "Production"), ("SALES", "Sales and distribution")] {
        x.functional_areas.insert(s(fa), s(text));
    }
    let mut cc = CostCenter::new(FROM, d(2026, 9, 30), Some("PC-A"));
    cc.intervals[0].functional_area = Some(s("ADMIN"));
    cc.intervals.push(CostCenterInterval {
        from: d(2026, 10, 1),
        to: TO,
        profit_center: Some(s("PC-A")),
        functional_area: Some(s("SALES")),
        ..Default::default()
    });
    x.cost_centers.insert(s("CC-100"), cc);
    if let Some(c2) = x.cost_centers.get_mut("CC-200") {
        c2.intervals[0].functional_area = Some(s("PROD"));
    }
    x.account_functional_areas.insert(s("641600"), s("PROD"));
    Kernel::new(c)
}

/// (account, functional area, company-currency amount) of every line.
fn fa_of(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.functional_area.clone(), l.local)).collect()
}

fn fa(account: &str, area: Option<&str>, amount: &str) -> (String, Option<String>, Decimal) {
    (s(account), area.map(s), dec(amount))
}

fn with_fa(mut l: JournalLine, area: &str) -> JournalLine {
    l.functional_area = Some(s(area));
    l
}

#[test]
fn gl_189_functional_area_from_account_then_cost_centre() {
    let mut k = fa_kernel();
    // Office expense on CC-100 (administration), depreciation on CC-200 (the account's
    // production wins over the cost centre), rent without cost object (none), bank (balance
    // sheet: never a functional area).
    let doc = ok(
        &mut k,
        &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "600"), jcc("641600", "CC-100", "400"), jl("603000", "250"), jl("111400", "-1250")]),
    );
    assert_eq!(
        fa_of(&doc),
        vec![fa("600500", Some("ADMIN"), "600"), fa("641600", Some("PROD"), "400"), fa("603000", None, "250"), fa("111400", None, "-1250")]
    );
    // The cost centre moves to sales on 1 Oct 2026; September keeps administration.
    let oct = ok(&mut k, &j("JE", d(2026, 10, 1), vec![jcc("600500", "CC-100", "100"), jl("111400", "-100")]));
    assert_eq!(fa_of(&oct)[0], fa("600500", Some("SALES"), "100"));
    // A typed functional area stands; an unknown one is refused.
    let typed = ok(&mut k, &j("JE", d(2026, 6, 2), vec![with_fa(jcc("600500", "CC-200", "70"), "SALES"), jl("111400", "-70")]));
    assert_eq!(fa_of(&typed)[0], fa("600500", Some("SALES"), "70"));
    let e = refuse(&mut k, &j("JE", d(2026, 6, 2), vec![with_fa(jl("600500", "70"), "R&D"), jl("111400", "-70")]));
    assert!(e.contains("line 1: unknown functional area R&D"), "{e}");
    // The reversal mirrors the functional areas.
    let r = ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 1), document: doc.number.clone(), reason: s("01") }));
    assert_eq!(
        fa_of(&r),
        vec![fa("600500", Some("ADMIN"), "-600"), fa("641600", Some("PROD"), "-400"), fa("603000", None, "-250"), fa("111400", None, "1250")]
    );
    // P&L by function for April 2026 to March 2027: only what is left after the reversal.
    let rows = ledger_kernel::dims::reports::by_functional_area(&k.config, &k.state, d(2026, 4, 1), d(2027, 3, 31));
    let got: Vec<_> = rows.iter().map(|r| (r.functional_area.clone(), r.account.clone(), r.amount)).collect();
    assert_eq!(got, vec![(Some(s("SALES")), s("600500"), dec("170"))]);
}

#[test]
fn gl_189_nothing_configured_and_balance_sheet_lines() {
    // No functional-area master: nothing derived, nothing stored.
    let mut k = kernel();
    k.config.dims.account_functional_areas.insert(s("641600"), s("PROD"));
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jl("641600", "10"), jl("111400", "-10")]));
    assert!(doc.lines.iter().all(|l| l.functional_area.is_none()));
    assert!(!serde_json::to_string(&doc).unwrap_or_default().contains("functional_area"));
    // A company with only functional areas (no cost centres, no profit centres).
    let mut c = sample::config();
    c.dims.functional_areas.insert(s("PROD"), s("Production"));
    c.dims.account_functional_areas.insert(s("600500"), s("PROD"));
    c.dims.account_functional_areas.insert(s("111400"), s("PROD"));
    let mut k = Kernel::new(c);
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "FREE-TEXT", "10"), jl("111400", "-10")]));
    // The bank's table entry is ignored: balance-sheet lines get no functional area.
    assert_eq!(fa_of(&doc), vec![fa("600500", Some("PROD"), "10"), fa("111400", None, "-10")]);
}

#[test]
fn gl_189_derive_always_then_company_rule() {
    let mut k = fa_kernel();
    k.config.dims.functional_area_always = true;
    // Derive always: the typed SALES on depreciation becomes the account's PROD.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![with_fa(jl("641600", "30"), "SALES"), jl("111400", "-30")]));
    assert_eq!(fa_of(&doc)[0], fa("641600", Some("PROD"), "30"));
    // A typed value stays when nothing is derived.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![with_fa(jl("603000", "30"), "SALES"), jl("111400", "-30")]));
    assert_eq!(fa_of(&doc)[0], fa("603000", Some("SALES"), "30"));
    // A company rule runs after the derivation and wins; a validation sees the result.
    k.config.rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("CC-200-TO-SALES"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Cmp { field: Field::LineCostCenter, op: Op::Eq, value: s("CC-200") },
                set: vec![Assign { target: Target::LineFunctionalArea, value: Source::Const(s("SALES")) }],
            }],
        }],
        validations: vec![Validation {
            name: s("FA-ON-RENT"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("603000") },
                check: Cond::Cmp { field: Field::LineFunctionalArea, op: Op::Ne, value: String::new() },
                severity: Severity::Error,
                message: s("rent needs a functional area"),
            }],
        }],
    };
    assert!(rules::problems(&k.config).is_empty(), "{:?}", rules::problems(&k.config));
    // CC-200 derives production; the rule moves its lines to sales.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-200", "90"), jl("111400", "-90")]));
    assert_eq!(fa_of(&doc)[0], fa("600500", Some("SALES"), "90"));
    assert!(matches!(k.execute(&j("JE", d(2026, 6, 1), vec![jl("603000", "40"), jl("111400", "-40")])), Err(Rejection::Validation(_))));
}

#[test]
fn assets_b50_flow_across_functional_areas_adjusts_the_ledger() {
    let mut k = fa_kernel();
    // CC-110: same profit centre as CC-100 (PC-A), but production.
    let mut cc = CostCenter::new(FROM, TO, Some("PC-A"));
    cc.intervals[0].functional_area = Some(s("PROD"));
    k.config.dims.cost_centers.insert(s("CC-110"), cc);
    let flow = |account: &str| vec![CostFlow { account: s(account), sender: s("CC-100"), receiver: s("CC-110"), amount: dec("300") }];
    // Rent from administration to production: profit centre unchanged, function changes.
    let r = reconcile(&k.config, d(2026, 6, 30), "JE", &flow("603000")).unwrap_or_else(|e| panic!("{e:?}")).expect("crosses functions");
    let doc = ok(&mut k, &r);
    assert_eq!(fa_of(&doc), vec![fa("603000", Some("ADMIN"), "-300"), fa("603000", Some("PROD"), "300")]);
    assert_eq!(dims_of(&doc), vec![row("603000", Some("PC-A"), Some("SEG-1"), "-300"), row("603000", Some("PC-A"), Some("SEG-1"), "300")]);
    // Depreciation: the account fixes the function on both sides, nothing to adjust.
    let same = reconcile(&k.config, d(2026, 6, 30), "JE", &flow("641600")).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(same.is_none());
    // Without functional areas the same flow stays inside one profit centre: nothing.
    k.config.dims.functional_areas.clear();
    assert!(reconcile(&k.config, d(2026, 6, 30), "JE", &flow("603000")).unwrap_or_else(|e| panic!("{e:?}")).is_none());
}

fn group(fields: &[(LineField, FieldStatus)]) -> BTreeMap<LineField, FieldStatus> {
    fields.iter().copied().collect()
}

fn set_group(k: &mut Kernel, account: &str, name: &str) {
    if let Some(a) = k.config.accounts.get_mut(account) {
        a.field_status_group = Some(s(name));
    }
}

#[test]
fn gl_034_field_status_of_profit_centre_segment_and_functional_area() {
    let mut k = fa_kernel();
    k.config
        .field_status_groups
        .insert(s("PL-PC"), group(&[(LineField::ProfitCenter, FieldStatus::Required), (LineField::FunctionalArea, FieldStatus::Required)]));
    k.config
        .field_status_groups
        .insert(s("BANK"), group(&[(LineField::ProfitCenter, FieldStatus::Hidden), (LineField::Segment, FieldStatus::Hidden)]));
    set_group(&mut k, "603000", "PL-PC");
    set_group(&mut k, "111400", "BANK");
    // Required profit centre on rent: refused without one, accepted when the cost centre
    // derives it (and the functional area with it).
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jl("603000", "50"), jl("111400", "-50")]));
    assert_eq!(e, format!("{:?}", Rejection::FieldRequired { line: 1, field: LineField::ProfitCenter }));
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("603000", "PC-C", "50"), jl("111400", "-50")]));
    assert_eq!(e, format!("{:?}", Rejection::FieldRequired { line: 1, field: LineField::FunctionalArea }));
    // Hidden on the bank: the typed profit centre is dropped, the line posts without one.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("603000", "CC-100", "50"), jpc("111400", "PC-B", "-50")]));
    assert_eq!(dims_of(&doc), vec![row("603000", Some("PC-A"), Some("SEG-1"), "50"), row("111400", None, None, "-50")]);
    assert_eq!(fa_of(&doc)[0], fa("603000", Some("ADMIN"), "50"));
    // Required by the account group, hidden by the line role: a configuration conflict.
    k.config.role_field_status.insert(LineRole::Entered, group(&[(LineField::FunctionalArea, FieldStatus::Hidden)]));
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("603000", "CC-100", "50"), jl("111400", "-50")]));
    assert_eq!(e, format!("{:?}", Rejection::FieldStatusConflict { line: 1, field: LineField::FunctionalArea }));
}

#[test]
fn gl_034_required_profit_centre_met_by_the_split() {
    // Required profit centre and segment on the vendor account: the vendor line has none of
    // its own, so without splitting it is refused; with splitting every part has both.
    let mut k = kernel();
    k.config
        .field_status_groups
        .insert(s("VENDOR"), group(&[(LineField::ProfitCenter, FieldStatus::Required), (LineField::Segment, FieldStatus::Required)]));
    set_group(&mut k, "220900", "VENDOR");
    let inv = j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "600"), jcc("603000", "CC-200", "400"), jp("220900", "V-1", "-1000")]);
    let e = refuse(&mut k, &inv);
    assert_eq!(e, format!("{:?}", Rejection::FieldRequired { line: 3, field: LineField::ProfitCenter }));
    k.config.dims.splitting = split_cfg().dims.splitting;
    let doc = ok(&mut k, &inv);
    assert_eq!(parts(&doc.lines[2]), vec![p("PC-A", "-600"), p("PC-B", "-400")]);
    // Field status works without any dimension master data (free-text profit centre).
    let mut k = Kernel::new(sample::config());
    k.config.field_status_groups.insert(s("PL-PC"), group(&[(LineField::ProfitCenter, FieldStatus::Required)]));
    set_group(&mut k, "600500", "PL-PC");
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jl("600500", "5"), jl("111400", "-5")]));
    assert_eq!(e, format!("{:?}", Rejection::FieldRequired { line: 1, field: LineField::ProfitCenter }));
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "ANY", "5"), jl("111400", "-5")]));
    assert_eq!(doc.lines[0].profit_center.as_deref(), Some("ANY"));
}

#[test]
fn issue_97_substituted_cost_centre_derives_the_functional_area_again() {
    // CC-100 is administration, CC-200 production; a substitution moves the line from CC-100
    // to CC-200 after the first derivation: production, PC-B, SEG-2.
    let mut k = fa_kernel();
    k.config.rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("MOVE"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Cmp { field: Field::LineCostCenter, op: Op::Eq, value: s("CC-100") },
                set: vec![Assign { target: Target::LineCostCenter, value: Source::Const(s("CC-200")) }],
            }],
        }],
        validations: vec![],
    };
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "1500"), jl("111400", "-1500")]));
    assert_eq!(fa_of(&doc), vec![fa("600500", Some("PROD"), "1500"), fa("111400", None, "-1500")]);
    assert_eq!(dims_of(&doc)[0], row("600500", Some("PC-B"), Some("SEG-2"), "1500"));
    // A functional area typed by the user stands.
    let typed = ok(&mut k, &j("JE", d(2026, 6, 1), vec![with_fa(jcc("600500", "CC-100", "80"), "SALES"), jl("111400", "-80")]));
    assert_eq!(fa_of(&typed)[0], fa("600500", Some("SALES"), "80"));
    // "Derive always": the typed value is replaced by the one of the substituted cost centre.
    k.config.dims.functional_area_always = true;
    let always = ok(&mut k, &j("JE", d(2026, 6, 1), vec![with_fa(jcc("600500", "CC-100", "90"), "SALES"), jl("111400", "-90")]));
    assert_eq!(fa_of(&always)[0], fa("600500", Some("PROD"), "90"));
}
