//! Ledger dimensions, package 1: cost centre and profit centre master data, profit centre and
//! segment on every line (GL-122, GL-125, GL-131 without splitting, GL-184, AST-B05,
//! SAL-005, material lines).

mod dims_common;
mod sales_common;

use ledger_kernel::dims::*;
use ledger_kernel::rules::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use dims_common::*;

#[test]
fn dims_nothing_configured_posts_as_before() {
    let mut k = Kernel::new(sample::config());
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "ANY-CC", "100"), jl("111400", "-100")]));
    assert!(doc.lines.iter().all(|l| l.profit_center.is_none() && l.segment.is_none() && l.split.is_empty()));
    let text = serde_json::to_string(&doc).unwrap_or_default();
    assert!(!text.contains("profit_center") && !text.contains("segment") && !text.contains("split") && !text.contains("\"dims\""));
    // A free-text cost centre stays allowed while no cost centre master exists.
    assert_eq!(doc.lines[0].cost_center.as_deref(), Some("ANY-CC"));
}

#[test]
fn assets_b05_cost_centre_validity_and_locks() {
    let mut k = kernel();
    let x = &mut k.config.dims;
    x.cost_centers.insert(s("CC-OLD"), CostCenter::new(FROM, d(2026, 3, 31), Some("PC-A")));
    let mut locked = CostCenter::new(FROM, TO, Some("PC-B"));
    locked.intervals[0].lock_primary = true;
    x.cost_centers.insert(s("CC-LOCKED"), locked);
    let mut norev = CostCenter::new(FROM, TO, Some("PC-B"));
    norev.intervals[0].lock_revenue = true;
    x.cost_centers.insert(s("CC-NOREV"), norev);
    x.cost_elements.insert(s("860500"), CostElement::Revenue);

    // Expired: valid to 31 Mar 2026, posting on 2 Apr 2026.
    let e = refuse(&mut k, &j("JE", d(2026, 4, 2), vec![jcc("600500", "CC-OLD", "100"), jl("111400", "-100")]));
    assert!(e.contains("cost centre CC-OLD is not valid on 2026-04-02"), "{e}");
    let e = refuse(&mut k, &j("JE", d(2026, 4, 2), vec![jcc("600500", "CC-999", "100"), jl("111400", "-100")]));
    assert!(e.contains("unknown cost centre CC-999"), "{e}");
    // Locked for primary costs: expenses refused, revenue allowed.
    let e = refuse(&mut k, &j("JE", d(2026, 4, 2), vec![jcc("600500", "CC-LOCKED", "100"), jl("111400", "-100")]));
    assert!(e.contains("locked for actual primary costs"), "{e}");
    let doc = ok(&mut k, &j("JE", d(2026, 4, 2), vec![jl("111400", "100"), jcc("860500", "CC-LOCKED", "-100")]));
    assert_eq!(doc.lines[1].profit_center.as_deref(), Some("PC-B"));
    // Locked for revenues: revenue refused, expense allowed.
    let e = refuse(&mut k, &j("JE", d(2026, 4, 2), vec![jl("111400", "100"), jcc("860500", "CC-NOREV", "-100")]));
    assert!(e.contains("locked for revenues"), "{e}");
    ok(&mut k, &j("JE", d(2026, 4, 2), vec![jcc("600500", "CC-NOREV", "100"), jl("111400", "-100")]));
    // The cost module's check for secondary costs.
    assert!(check_cost_center(&k.config, "CC-100", d(2026, 4, 2), CostElement::Secondary).is_ok());
    assert_eq!(profit_center_of_cost_center(&k.config, "CC-200", d(2026, 4, 2)).as_deref(), Some("PC-B"));
}

#[test]
fn gl_122_profit_centre_from_cost_centre_valid_on_the_posting_date() {
    let mut k = kernel();
    // CC-300 moves from PC-A to PC-B on 1 Oct 2026; September keeps PC-A.
    let mut cc = CostCenter::new(FROM, d(2026, 9, 30), Some("PC-A"));
    cc.intervals.push(CostCenterInterval { from: d(2026, 10, 1), to: TO, profit_center: Some(s("PC-B")), ..Default::default() });
    k.config.dims.cost_centers.insert(s("CC-300"), cc);
    let sep = ok(&mut k, &j("JE", d(2026, 9, 30), vec![jcc("603000", "CC-300", "5000"), jl("111400", "-5000")]));
    assert_eq!(dims_of(&sep), vec![row("603000", Some("PC-A"), Some("SEG-1"), "5000"), row("111400", None, None, "-5000")]);
    let oct = ok(&mut k, &j("JE", d(2026, 10, 1), vec![jcc("603000", "CC-300", "5000"), jl("111400", "-5000")]));
    assert_eq!(dims_of(&oct), vec![row("603000", Some("PC-B"), Some("SEG-2"), "5000"), row("111400", None, None, "-5000")]);
    // A typed profit centre that differs from the cost centre's is refused.
    let mut line = jcc("603000", "CC-300", "10");
    line.profit_center = Some(s("PC-C"));
    let e = refuse(&mut k, &j("JE", d(2026, 10, 2), vec![line, jl("111400", "-10")]));
    assert!(e.contains("profit centre PC-C differs from the derived PC-B"), "{e}");
    // The reversal mirrors the original's dimensions.
    let r = ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 9, 30), document: sep.number.clone(), reason: s("01") }));
    assert_eq!(dims_of(&r), vec![row("603000", Some("PC-A"), Some("SEG-1"), "-5000"), row("111400", None, None, "5000")]);
    assert_eq!(pc_bal(&k, "603000", Some("PC-A")), dec("0"));
    assert_eq!(pc_bal(&k, "603000", Some("PC-B")), dec("5000"));
}

#[test]
fn gl_122_profit_centre_and_segment_master_checks() {
    let mut k = kernel();
    let x = &mut k.config.dims;
    x.profit_centers.insert(s("PC-LOCK"), ProfitCenter { locked: true, ..pc("SEG-1") });
    x.profit_centers.insert(s("PC-NEW"), ProfitCenter { from: Some(d(2026, 7, 1)), ..pc("SEG-2") });
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "PC-LOCK", "10"), jl("111400", "-10")]));
    assert!(e.contains("profit centre PC-LOCK is locked"), "{e}");
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "PC-NEW", "10"), jl("111400", "-10")]));
    assert!(e.contains("profit centre PC-NEW is not valid on 2026-06-01"), "{e}");
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "PC-X", "10"), jl("111400", "-10")]));
    assert!(e.contains("unknown profit centre PC-X"), "{e}");
    // Segment comes from the profit centre; a different typed segment is refused.
    let mut line = jpc("600500", "PC-A", "10");
    line.segment = Some(s("SEG-2"));
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![line, jl("111400", "-10")]));
    assert!(e.contains("segment SEG-2 differs from the derived SEG-1"), "{e}");
    // A segment alone is allowed (no profit centre), but must exist.
    let mut seg = jl("600500", "10");
    seg.segment = Some(s("SEG-2"));
    let doc = ok(&mut k, &j("JE", d(2026, 7, 1), vec![seg, jpc("111400", "PC-NEW", "-10")]));
    assert_eq!(dims_of(&doc), vec![row("600500", None, Some("SEG-2"), "10"), row("111400", Some("PC-NEW"), Some("SEG-2"), "-10")]);
    let mut bad = jl("600500", "10");
    bad.segment = Some(s("SEG-9"));
    let e = refuse(&mut k, &j("JE", d(2026, 7, 1), vec![bad, jl("111400", "-10")]));
    assert!(e.contains("unknown segment SEG-9"), "{e}");
}

#[test]
fn gl_122_material_and_account_defaults() {
    let mut k = kernel();
    let x = &mut k.config.dims;
    x.material_profit_centers.insert(s("M-100"), s("PC-A"));
    x.material_profit_centers.insert(s("M-100/P2"), s("PC-B"));
    x.account_profit_centers.insert(s("621100"), s("PC-C"));
    // Stock and GR/IR lines of a receipt take the material's profit centre (plant view first).
    let gr = ok(&mut k, &sample::receipt(d(2026, 6, 1), "PO-1", "M-100", "P1", "10", "100", "INR"));
    assert_eq!(dims_of(&gr), vec![row("441400", Some("PC-A"), Some("SEG-1"), "1000"), row("270200", Some("PC-A"), Some("SEG-1"), "-1000")]);
    let gr2 = ok(&mut k, &sample::receipt(d(2026, 6, 1), "PO-2", "M-100", "P2", "1", "100", "INR"));
    assert!(gr2.lines.iter().all(|l| l.profit_center.as_deref() == Some("PC-B")));
    // Goods issue: consumption from the cost centre CC-100 (PC-A), stock from the material.
    let gi = ok(&mut k, &sample::issue(d(2026, 6, 2), "M-100", "P2", "1"));
    assert!(gi.lines.iter().all(|l| l.profit_center.is_some()));
    // Account default for a line without other source.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 3), vec![jl("621100", "25"), jl("111400", "-25")]));
    assert_eq!(dims_of(&doc), vec![row("621100", Some("PC-C"), Some("SEG-1"), "25"), row("111400", None, None, "-25")]);
}

#[test]
fn gl_184_substitution_and_validation_of_profit_centre() {
    let mut k = kernel();
    k.config.rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("FREIGHT"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("672400") },
                set: vec![Assign { target: Target::LineProfitCenter, value: Source::Const(s("PC-B")) }],
            }],
        }],
        validations: vec![Validation {
            name: s("PC-ON-EXPENSE"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("600500") },
                check: Cond::Cmp { field: Field::LineProfitCenter, op: Op::Ne, value: String::new() },
                severity: Severity::Error,
                message: s("office expenses need a profit centre"),
            }],
        }],
    };
    assert!(rules::problems(&k.config).is_empty(), "{:?}", rules::problems(&k.config));
    // Substituted profit centre: its segment is derived after the substitution.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jl("672400", "40"), jl("111400", "-40")]));
    assert_eq!(dims_of(&doc)[0], row("672400", Some("PC-B"), Some("SEG-2"), "40"));
    // The validation sees the profit centre derived from the cost centre.
    ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "40"), jl("111400", "-40")]));
    assert!(matches!(k.execute(&j("JE", d(2026, 6, 1), vec![jl("600500", "40"), jl("111400", "-40")])), Err(Rejection::Validation(_))));
}

#[test]
fn gl_125_mandatory_profit_centre_by_level() {
    let mut k = kernel();
    let r = j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "40"), jl("111400", "-40")]);
    k.config.dims.mandatory.insert(Characteristic::ProfitCenter, Level::Log);
    let (_, m) = ok_msgs(&mut k, &r);
    assert!(m.iter().any(|m| m.rule == "GL-125" && m.severity == Severity::Info && m.line == Some(2)), "{m:?}");
    k.config.dims.mandatory.insert(Characteristic::ProfitCenter, Level::Warning);
    let (_, m) = ok_msgs(&mut k, &r);
    assert!(
        m.iter().any(|m| m.rule == "GL-125" && m.severity == Severity::Warning && m.text.contains("(account 111400) has no profit centre")),
        "{m:?}"
    );
    k.config.dims.mandatory.insert(Characteristic::ProfitCenter, Level::Error);
    let e = refuse(&mut k, &r);
    assert!(e.contains("line 2 (account 111400) has no profit centre"), "{e}");
    // Off: nothing reported.
    k.config.dims.mandatory.insert(Characteristic::ProfitCenter, Level::Off);
    let (_, m) = ok_msgs(&mut k, &r);
    assert!(m.iter().all(|m| m.rule != "GL-125"));
}

#[test]
fn gl_131_balances_per_profit_centre_agree_with_the_trial_balance() {
    let mut k = kernel();
    ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "600"), jcc("603000", "CC-200", "400"), jl("111400", "-1000")]));
    ok(&mut k, &j("JE", d(2026, 7, 1), vec![jl("111400", "1500"), jpc("860500", "PC-A", "-900"), jpc("860500", "PC-C", "-600")]));
    let rows = ledger_kernel::dims::reports::balances(&k.config, &k.state, Characteristic::ProfitCenter, 2026, d(2027, 3, 31)).unwrap_or_default();
    let get = |pc: Option<&str>, a: &str| rows.iter().find(|r| r.value.as_deref() == pc && r.account == a).map(|r| r.closing);
    assert_eq!(get(Some("PC-A"), "600500"), Some(dec("600")));
    assert_eq!(get(Some("PC-B"), "603000"), Some(dec("400")));
    assert_eq!(get(Some("PC-A"), "860500"), Some(dec("-900")));
    assert_eq!(get(Some("PC-C"), "860500"), Some(dec("-600")));
    assert_eq!(get(None, "111400"), Some(dec("500")));
    // Per segment: SEG-1 = PC-A + PC-C.
    let seg = ledger_kernel::dims::reports::balances(&k.config, &k.state, Characteristic::Segment, 2026, d(2027, 3, 31)).unwrap_or_default();
    let t = ledger_kernel::dims::reports::totals(&seg);
    assert_eq!(t.get(&Some(s("SEG-1"))).copied(), Some(dec("-900")));
    assert_eq!(t.get(&Some(s("SEG-2"))).copied(), Some(dec("400")));
    // Every account's rows add up to the company trial balance.
    let tb = ledger_kernel::closing::trial_balance(&k.config, &k.state, 2026, d(2027, 3, 31)).unwrap_or_default();
    for r in &tb {
        let sum: rust_decimal::Decimal = rows.iter().filter(|x| x.account == r.account).map(|x| x.closing).sum();
        assert_eq!(sum, r.closing, "account {}", r.account);
    }
}

#[test]
fn sales_005_billing_lines_carry_the_profit_centre_of_the_item() {
    use sales_common as salesc;
    let mut k = salesc::kernel();
    let c = cfg();
    k.config.dims.profit_centers = c.dims.profit_centers.clone();
    k.config.dims.segments = c.dims.segments.clone();
    k.config.dims.material_profit_centers.insert(s("SV-1/P1"), s("PC-B"));
    let o = salesc::order(&mut k, salesc::so(d(2026, 6, 1), "C-1", vec![salesc::taxed(salesc::item(10, "SV-1", "1", "SRV"), "G18")]));
    let inv = salesc::bill(&mut k, "INV", d(2026, 6, 1), vec![salesc::of_order(&o)]);
    let pcs: Vec<_> = inv.lines.iter().filter(|l| l.role == LineRole::Sales).map(|l| (l.profit_center.clone(), l.segment.clone())).collect();
    assert!(pcs.contains(&(Some(s("PC-B")), Some(s("SEG-2")))), "{pcs:?}");
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// Company rules with one line substitution: when `when` holds, set `target` to `value`.
fn substitute(when: Cond, target: Target, value: &str) -> Rules {
    Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("SUBST"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep { when, set: vec![Assign { target, value: Source::Const(s(value)) }] }],
        }],
        validations: vec![],
    }
}

#[test]
fn issue_97_substituted_profit_centre_replaces_the_derived_segment() {
    // 621100 defaults to PC-C (SEG-1); a substitution moves it to PC-B (SEG-2).
    let mut k = kernel();
    k.config.dims.account_profit_centers.insert(s("621100"), s("PC-C"));
    k.config.rules = substitute(Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("621100") }, Target::LineProfitCenter, "PC-B");
    assert!(rules::problems(&k.config).is_empty(), "{:?}", rules::problems(&k.config));
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jl("621100", "25"), jl("111400", "-25")]));
    assert_eq!(dims_of(&doc), vec![row("621100", Some("PC-B"), Some("SEG-2"), "25"), row("111400", None, None, "-25")]);
    assert_eq!(pc_bal(&k, "621100", Some("PC-B")), dec("25"));
    assert_eq!(pc_bal(&k, "621100", Some("PC-C")), dec("0"));
}

#[test]
fn issue_97_substituted_cost_centre_derives_profit_centre_and_segment_again() {
    // 600500 on CC-100 (PC-A, SEG-1); a substitution moves it to CC-200 (PC-B, SEG-2).
    let mut k = kernel();
    k.config.rules = substitute(Cond::Cmp { field: Field::LineCostCenter, op: Op::Eq, value: s("CC-100") }, Target::LineCostCenter, "CC-200");
    assert!(rules::problems(&k.config).is_empty(), "{:?}", rules::problems(&k.config));
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "1000"), jl("111400", "-1000")]));
    assert_eq!(doc.lines[0].cost_center.as_deref(), Some("CC-200"));
    assert_eq!(dims_of(&doc), vec![row("600500", Some("PC-B"), Some("SEG-2"), "1000"), row("111400", None, None, "-1000")]);
    // A profit centre typed by the user is still checked against the substituted cost centre.
    let mut typed = jcc("600500", "CC-100", "1000");
    typed.profit_center = Some(s("PC-A"));
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![typed, jl("111400", "-1000")]));
    assert!(e.contains("line 1: profit centre PC-A differs from the derived PC-B"), "{e}");
}
