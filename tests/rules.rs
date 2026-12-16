//! Company validation and substitution rules. Expected results worked out by hand.

use ledger_kernel::rules::*;
use ledger_kernel::sample::{self, dec, invoice, issue, journal, receipt, reverse};
use ledger_kernel::*;

const DEC5: Date = Date::new(2026, 12, 5);

fn s(x: &str) -> String {
    x.to_string()
}

fn kernel(rules: Rules) -> Kernel {
    let mut cfg = sample::config();
    cfg.rules = rules;
    Kernel::new(cfg)
}

fn post(k: &Kernel, r: &Request) -> Result<Posting, Rejection> {
    ledger_kernel::post(&k.config, &k.state, r)
}

/// Office expenses (47xxxx) need a cost center; one is filled automatically for doc type JE.
fn cost_center_rules() -> Rules {
    Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("CC-OFFICE"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::All(vec![
                    Cond::Like { field: Field::LineAccount, pattern: s("60*") },
                    Cond::Cmp { field: Field::DocType, op: Op::Eq, value: s("JE") },
                    Cond::Not(Box::new(Cond::Filled(Field::LineCostCenter))),
                ]),
                set: vec![Assign { target: Target::LineCostCenter, value: Source::Const(s("CC-ADMIN")) }],
            }],
        }],
        validations: vec![Validation {
            name: s("NEED-CC"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::Between { field: Field::LineAccount, low: s("510900"), high: s("664883") },
                check: Cond::Filled(Field::LineCostCenter),
                severity: Severity::Error,
                message: s("Account {line.account} needs a cost center"),
            }],
        }],
    }
}

#[test]
fn substitution_fills_cost_center_and_validation_sees_it() {
    let mut k = kernel(cost_center_rules());
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]);
    let d = k.execute(&r).expect("posts");
    let first = d.lines.first().expect("line 1");
    assert_eq!(first.cost_center.as_deref(), Some("CC-ADMIN"));
    // The bank line is outside the 47* pattern and keeps no cost center.
    assert_eq!(d.lines.get(1).and_then(|l| l.cost_center.clone()), None);
    // Substituted values are part of the document and its hash.
    assert!(d.verify());
}

#[test]
fn validation_error_refuses_and_names_the_line() {
    // Doc type SI is not covered by the substitution, so 600500 has no cost center.
    let k = kernel(cost_center_rules());
    let r = journal("SI", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]);
    match post(&k, &r) {
        Err(Rejection::Validation(m)) => {
            assert_eq!(m.len(), 1);
            let m = m.first().expect("one");
            assert_eq!((m.rule.as_str(), m.step, m.line), ("NEED-CC", 1, Some(1)));
            assert_eq!(m.text, "Account 600500 needs a cost center");
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
    // A refused posting consumes no number: the next legal invoice number is still 1.
    let mut k = k;
    k.config.rules.validations.clear();
    let d = k.execute(&r).expect("posts without the rule");
    assert_eq!(d.number, "INV260000001");
}

#[test]
fn all_errors_are_reported_together() {
    let k = kernel(cost_center_rules());
    let r = journal("SI", DEC5, "INR", &[("600500", None, "60"), ("510900", None, "40"), ("111400", None, "-100")]);
    match post(&k, &r) {
        Err(Rejection::Validation(m)) => {
            let lines: Vec<_> = m.iter().map(|x| x.line).collect();
            assert_eq!(lines, vec![Some(1), Some(2)]);
        }
        other => panic!("expected two errors, got {other:?}"),
    }
}

#[test]
fn warnings_post_and_are_returned() {
    let rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![],
        validations: vec![Validation {
            name: s("BIG-CASH"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("111400") },
                check: Cond::Cmp { field: Field::LineLocal, op: Op::Ge, value: s("-50000") },
                severity: Severity::Warning,
                message: s("Large payment {line.local} {currency}"),
            }],
        }],
    };
    let k = kernel(rules);
    let r = journal("JE", DEC5, "INR", &[("860500", None, "60000"), ("111400", None, "-60000")]);
    let p = post(&k, &r).expect("warning does not block");
    assert_eq!(p.messages.len(), 1);
    let m = p.messages.first().expect("one");
    assert_eq!(m.severity, Severity::Warning);
    assert_eq!(m.text, "Large payment -60000 INR");
    // Below the limit: no message.
    let r = journal("JE", DEC5, "INR", &[("860500", None, "500"), ("111400", None, "-500")]);
    assert!(post(&k, &r).expect("posts").messages.is_empty());
}

#[test]
fn document_rule_looks_across_lines() {
    // Any document with a vendor line must be in company currency.
    let rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![],
        validations: vec![Validation {
            name: s("VENDOR-REF"),
            point: Point::Document,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::AnyLine(Box::new(Cond::Cmp { field: Field::LineAccountKind, op: Op::Eq, value: s("Vendor") })),
                check: Cond::Cmp { field: Field::Currency, op: Op::Eq, value: s("INR") },
                severity: Severity::Error,
                message: s("{transaction} to a vendor must be in INR, not {currency}"),
            }],
        }],
    };
    let mut k = kernel(rules);
    k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).expect("receipt has no vendor line");
    match post(&k, &invoice(DEC5, "PO1", "10", "50")) {
        Err(Rejection::Validation(m)) => {
            assert_eq!(m.first().map(|x| x.text.as_str()), Some("VendorInvoice to a vendor must be in INR, not USD"));
        }
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn header_substitution_then_header_validation() {
    let rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("TEXT"),
            point: Point::Header,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Not(Box::new(Cond::Filled(Field::Text))),
                set: vec![Assign { target: Target::Text, value: Source::Field(Field::Transaction) }],
            }],
        }],
        validations: vec![Validation {
            name: s("HAS-TEXT"),
            point: Point::Header,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep { when: Cond::True, check: Cond::Filled(Field::Text), severity: Severity::Error, message: s("text missing") }],
        }],
    };
    let mut k = kernel(rules);
    let d = k.execute(&issue(DEC5, "M-100", "P1", "1")).err();
    // No stock yet: refused by the engine before rules matter.
    assert!(matches!(d, Some(Rejection::InsufficientStock { .. })));
    let d = k.execute(&journal("JE", DEC5, "INR", &[("860500", None, "1"), ("111400", None, "-1")])).expect("posts");
    assert_eq!(d.text, "Journal");
}

#[test]
fn account_substitution_only_on_entered_lines() {
    // Redirect office expenses to consumption for doc type JE.
    let redirect = |pattern: &str| Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("REDIRECT"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Like { field: Field::LineAccount, pattern: s(pattern) },
                set: vec![Assign { target: Target::LineAccount, value: Source::Const(s("510900")) }],
            }],
        }],
        validations: vec![],
    };
    let mut k = kernel(redirect("600500"));
    let d = k.execute(&journal("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")])).expect("posts");
    assert_eq!(d.lines.first().map(|l| l.account.as_str()), Some("510900"));
    assert_eq!(k.state.balances.get("510900").map(|b| b.local), Some(dec("100.00")));
    assert!(!k.state.balances.contains_key("600500"));
    check::audit(&k.config, &k.state).expect("audit");

    // A rule that would move a system-generated stock line is refused, not silently applied.
    let mut k = kernel(redirect("441400"));
    match k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")) {
        Err(Rejection::SubstitutionRefused { rule, .. }) => assert_eq!(rule, "REDIRECT"),
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn faulty_rules_stop_all_postings() {
    let rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![],
        validations: vec![Validation {
            name: s("BAD"),
            point: Point::Header,
            active: true,
            skip_on_import: false,
            steps: vec![ValidationStep {
                when: Cond::True,
                // A line field in a header rule is a configuration fault.
                check: Cond::Filled(Field::LineCostCenter),
                severity: Severity::Error,
                message: s("x"),
            }],
        }],
    };
    let k = kernel(rules);
    assert_eq!(problems(&k.config).len(), 1);
    let r = journal("JE", DEC5, "INR", &[("860500", None, "1"), ("111400", None, "-1")]);
    assert!(matches!(post(&k, &r), Err(Rejection::RuleError(_))));
}

#[test]
fn inactive_rules_do_nothing_and_reversals_are_validated() {
    let mut rules = cost_center_rules();
    for v in &mut rules.validations {
        v.active = false;
    }
    let mut k = kernel(rules);
    let d = k.execute(&journal("SI", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")])).expect("inactive validation does not block");
    // Switch the rule on. The reversal posts the same lines again, so it is validated too.
    for v in &mut k.config.rules.validations {
        v.active = true;
    }
    assert!(matches!(post(&k, &reverse(DEC5, &d.number)), Err(Rejection::Validation(_))));
    // The company exempts reversals on purpose: the reversal posts, mirrors the original
    // exactly, and no substitution adds a cost center.
    for v in &mut k.config.rules.validations {
        for st in &mut v.steps {
            st.when = Cond::All(vec![st.when.clone(), Cond::Not(Box::new(Cond::Filled(Field::Reversal)))]);
        }
    }
    let rev = k.execute(&reverse(DEC5, &d.number)).expect("exempted reversal posts");
    assert_eq!(rev.lines.first().and_then(|l| l.cost_center.clone()), None);
    check::audit(&k.config, &k.state).expect("audit");
}

#[test]
fn import_skips_rules_marked_so() {
    let mut rules = cost_center_rules();
    for v in &mut rules.validations {
        v.skip_on_import = true;
    }
    let k = kernel(rules);
    let mut r = journal("SI", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert!(matches!(post(&k, &r), Err(Rejection::Validation(_))));
    if let Request::Journal(j) = &mut r {
        j.import = true;
    }
    assert!(post(&k, &r).is_ok());
}

#[test]
fn sets_and_lookup_tables() {
    // Expense accounts are a set with a range and a single value; the cost center comes from
    // a table keyed by account, with a default.
    let mut rules = Rules::default();
    rules.sets.insert(s("EXPENSE"), vec![s("510900..531197"), s("600500")]);
    rules.tables.insert(s("CC-BY-ACCOUNT"), [(s("600500"), s("CC-ADMIN"))].into_iter().collect());
    rules.substitutions.push(Substitution {
        name: s("CC"),
        point: Point::Line,
        active: true,
        skip_on_import: false,
        steps: vec![SubstitutionStep {
            when: Cond::InSet { field: Field::LineAccount, set: s("EXPENSE") },
            set: vec![Assign {
                target: Target::LineCostCenter,
                value: Source::Lookup { table: s("CC-BY-ACCOUNT"), key: Field::LineAccount, default: Some(s("CC-GENERAL")) },
            }],
        }],
    });
    let mut k = kernel(rules);
    let d = k.execute(&journal("JE", DEC5, "INR", &[("600500", None, "60"), ("510900", None, "40"), ("111400", None, "-100")])).expect("posts");
    let cc: Vec<_> = d.lines.iter().map(|l| l.cost_center.clone()).collect();
    assert_eq!(cc, vec![Some(s("CC-ADMIN")), Some(s("CC-GENERAL")), None]);
    // A missing set is a configuration fault.
    k.config.rules.sets.clear();
    assert_eq!(problems(&k.config), vec![s("set EXPENSE not found")]);
}

#[test]
fn rules_round_trip_as_json() {
    let r = cost_center_rules();
    let j = serde_json::to_string(&r).expect("json");
    let back: Rules = serde_json::from_str(&j).expect("parse");
    assert_eq!(r, back);
    // Defaults: active = true, when = True, severity = Error.
    let v: Validation =
        serde_json::from_str(r#"{"name":"X","point":"Header","steps":[{"check":{"Filled":"Text"},"message":"m"}]}"#).expect("parse minimal");
    assert!(v.active);
    assert_eq!(v.steps.first().map(|x| (x.when.clone(), x.severity)), Some((Cond::True, Severity::Error)));
}

/// Issue 162: numeric keys compare by value, so a range of six-digit accounts does not take
/// in a four-digit account (4500) and 1000..1999 does not take in 200410.
#[test]
fn issue_162_numeric_ranges_of_mixed_length_keys() {
    use std::cmp::Ordering;
    assert_eq!(key_cmp("4500", "400000"), Ordering::Less);
    assert_eq!(key_cmp("150000", "1999"), Ordering::Greater);
    assert_eq!(key_cmp("470000", "470000"), Ordering::Equal);
    assert_ne!(key_cmp("0470000", "470000"), Ordering::Equal);
    assert_eq!(key_cmp("CC-200", "CC-1000"), Ordering::Greater, "other keys compare as text");
    let mut k = kernel(cost_center_rules());
    let sub = k.config.accounts.get("600500").cloned().expect("600500");
    k.config.accounts.insert(s("4500"), sub);
    // 4500 lies outside 510900..664883: 100 posts without a cost center.
    let r = journal("SI", DEC5, "INR", &[("4500", None, "100"), ("111400", None, "-100")]);
    let d = k.execute(&r).expect("posts");
    assert_eq!(d.lines.first().map(|l| (l.account.clone(), l.local)), Some((s("4500"), dec("100"))));
}
