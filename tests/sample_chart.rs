//! The standard chart of accounts (src/sample/chart.rs, issue #266) against the companies of the
//! tests: the sample company, the asset sample and the test company of every module
//! (tests/*_common). A module test company keeps its own flags (automatic only, profit and
//! loss type, open items, currency; also the kind, see below) but takes number and name of each
//! account from the chart, so that the companies can be merged into one
//! (tests/e2e_company_year.rs) without one number meaning two things.
//!
//! Not collected: the company of tests/company_year.rs (tests/company_year/generator.rs) and
//! the scenario companies of docs/usecases (tests/uc_*.rs). They are standalone companies with
//! a chart of their own (for example 121200 "Plant and machinery", 231520 "Output GST
//! payable", 452400 for share capital under another name), are never merged with the module
//! test companies and check their year with their own arithmetic; renumbering them would change
//! those self-contained scenarios without making any merged company more correct.
//!
//! Accounts that a single test adds to a module company by hand (`accounts.insert(s("..."),
//! Account::new("...", ..))`, a list of number and name looped into `Account::new`, or the
//! `gl(&mut k, "...", "...")` helper) are collected from the test sources
//! (`hand_added_accounts_agree_with_the_chart`): a chart number keeps the chart's name, and a
//! number outside the chart has one name in all tests.

// The common modules are declared under the names they use for one another
// (`crate::controlling_common`, `crate::tax_common`, `super::materials_common`). Some of them load
// the sales and controlling companies themselves (planning, projects, revenue), so those files are loaded
// more than once in this test.
#![allow(clippy::duplicate_mod)]
mod apar_common;
mod controlling_common;
mod cons_common;
mod ctl_common;
mod dims_common;
mod gl_common;
mod group_common;
mod payroll_common;
mod materials_common;
mod materials_b_common;
mod maintenance_common;
mod maintenance_c_common;
#[allow(unused_imports)]
mod planning_common;
mod projects_common;
mod revenue_common;
mod sales_common;
mod tax_common;
mod trade_common;
mod try_common;

use ledger_kernel::sample::chart::{self, CHART};
use ledger_kernel::Config;
use std::collections::{BTreeMap, BTreeSet};

/// Every company that draws its accounts from the chart, by name.
fn companies() -> Vec<(&'static str, Config)> {
    vec![
        ("sample", ledger_kernel::sample::config()),
        ("assets", ledger_kernel::assets::sample::config()),
        ("apar", apar_common::cfg()),
        ("controlling", controlling_common::cfg()),
        ("cons GP01", cons_common::company("GP01", "INR")),
        ("cons GS01", cons_common::company("GS01", "USD")),
        ("ctl", ctl_common::base_config()),
        ("dims", dims_common::cfg()),
        ("dims split", dims_common::split_cfg()),
        ("gl", gl_common::cfg()),
        ("group PM01", group_common::company("PM01", "PM02", None)),
        ("group PM02", group_common::company("PM02", "PM01", None)),
        ("payroll", payroll_common::cfg()),
        ("materials", materials_common::cfg()),
        ("materials-b", materials_b_common::cfg_b()),
        ("maintenance", maintenance_common::cfg()),
        ("maintenance-c", maintenance_c_common::maint_cfg()),
        ("planning", planning_common::cfg()),
        ("projects", projects_common::cfg()),
        ("revenue", revenue_common::rcfg()),
        ("sales", sales_common::cfg()),
        ("tax", tax_common::cfg()),
        ("trade", trade_common::trade_cfg()),
        ("treasury", try_common::cfg()),
    ]
}

#[test]
fn no_number_has_two_names() {
    // number -> name -> companies using that name
    let mut names: BTreeMap<String, BTreeMap<String, Vec<&str>>> = BTreeMap::new();
    for (company, c) in companies() {
        for (no, a) in &c.accounts {
            names.entry(no.clone()).or_default().entry(a.name.clone()).or_default().push(company);
        }
    }
    let clashes: Vec<String> = names.iter().filter(|(_, by_name)| by_name.len() > 1).map(|(no, by_name)| format!("{no}: {by_name:?}")).collect();
    assert!(clashes.is_empty(), "account numbers with more than one name:\n{}", clashes.join("\n"));
}

/// Number and name come from the chart; the kind is the company's own, like its flags: the
/// advance accounts (200800, 251900, 401600, 422400) are vendor or customer accounts in the
/// chart and plain ledger accounts in the tax, trade and general-ledger companies, which post
/// them by journal.
#[test]
fn every_module_account_is_in_the_chart() {
    let mut wrong = Vec::new();
    for (company, c) in companies() {
        for (no, a) in &c.accounts {
            match chart::find(no) {
                None => wrong.push(format!("{company}: {no} \"{}\" is not in the chart", a.name)),
                Some(x) if x.name != a.name => wrong.push(format!("{company}: {no} \"{}\", chart \"{}\"", a.name, x.name)),
                Some(_) => {}
            }
        }
    }
    assert!(wrong.is_empty(), "accounts not drawn from the chart:\n{}", wrong.join("\n"));
}

#[test]
fn materials_agree() {
    // material -> definition (as JSON) -> companies
    let mut defs: BTreeMap<String, BTreeMap<String, Vec<&str>>> = BTreeMap::new();
    for (company, c) in companies() {
        for (id, m) in &c.materials {
            let def = serde_json::to_string(m).unwrap_or_else(|e| panic!("{company} {id}: {e}"));
            defs.entry(id.clone()).or_default().entry(def).or_default().push(company);
        }
    }
    let clashes: Vec<String> = defs.iter().filter(|(_, d)| d.len() > 1).map(|(id, d)| format!("{id}: {d:?}")).collect();
    assert!(clashes.is_empty(), "materials defined differently:\n{}", clashes.join("\n"));
}

#[test]
fn chart_is_well_formed() {
    let mut seen = BTreeSet::new();
    let mut previous: Option<&str> = None;
    for a in CHART {
        assert!(a.no.len() == 6 && a.no.bytes().all(|b| b.is_ascii_digit()), "{}: six digits", a.no);
        assert!(previous.is_none_or(|p| p < a.no), "{} not sorted after {previous:?}", a.no);
        assert!(seen.insert(a.no), "{} twice", a.no);
        assert!(!a.name.trim().is_empty() && a.name.trim() == a.name, "{}: name {:?}", a.no, a.name);
        assert!(!a.group.is_empty() && !a.owner.is_empty(), "{}: group and owner", a.no);
        assert_eq!(chart::find(a.no), Some(a));
        let acc = chart::account(a.no).unwrap_or_else(|| panic!("{} has no account", a.no));
        assert_eq!((acc.name.as_str(), acc.kind, acc.automatic_only), (a.name, a.kind, false));
        previous = Some(a.no);
    }
    // Every company account is a chart account, and every chart section is used.
    let used: BTreeSet<String> = companies().into_iter().flat_map(|(_, c)| c.accounts.into_keys()).collect();
    assert!(used.iter().all(|no| seen.contains(no.as_str())));
    assert!(chart::find("000000").is_none() && chart::account("").is_none());
}

/// Test files left out of the source scan: standalone scenario companies (see the module
/// comment) and files that open pull requests change (renumbered with them).
const NOT_SCANNED: &[&str] = &[
    "uc_",
    "company_year",
    "sample_chart.rs",
    // Statement scenarios with a numbering of their own for the statement layout (011000
    // property, 051000 share capital, 286000 current tax, ...), like the standalone companies.
    "statutory_fs.rs",
    "statutory_sch3.rs",
];

/// String literals of a Rust source: (start, end, text) byte positions of the quoted text.
/// Comments, character literals and raw strings are skipped.
fn literals(src: &str) -> Vec<(usize, usize, &str)> {
    let b = src.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match (at(i), at(i + 1)) {
            (b'/', b'/') => {
                while i < b.len() && at(i) != b'\n' {
                    i += 1;
                }
            }
            (b'/', b'*') => {
                i += 2;
                while i < b.len() && !(at(i) == b'*' && at(i + 1) == b'/') {
                    i += 1;
                }
                i += 2;
            }
            (b'r', b'#') | (b'r', b'"') if i == 0 || !(at(i - 1).is_ascii_alphanumeric() || at(i - 1) == b'_') => {
                let mut hashes = 0;
                i += 1;
                while at(i) == b'#' {
                    hashes += 1;
                    i += 1;
                }
                i += 1;
                loop {
                    if i >= b.len() {
                        break;
                    }
                    if at(i) == b'"' && (1..=hashes).all(|h| at(i + h) == b'#') {
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
            }
            (b'\'', c) => {
                // Character literal ('x', '\n', '"') or a lifetime ('a).
                if c == b'\\' {
                    i += 3;
                    while i < b.len() && at(i) != b'\'' {
                        i += 1;
                    }
                    i += 1;
                } else if at(i + 2) == b'\'' {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            (b'"', _) => {
                let start = i + 1;
                i += 1;
                while i < b.len() && at(i) != b'"' {
                    if at(i) == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if let Some(text) = src.get(start..i) {
                    out.push((start, i, text));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_number(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())
}

/// (number, name) of the accounts a test source adds by hand.
fn hand_added(src: &str) -> Vec<(String, String)> {
    const BETWEEN: &[&str] = &[
        "),Account::new(",
        ",Account::new(",
        ").to_string(),Account::new(",
        ".to_string(),Account::new(",
        ").into(),Account::new(",
        ".into(),Account::new(",
        ",acc(",
        "),acc(",
    ];
    let lits = literals(src);
    let mut out = Vec::new();
    for pair in lits.windows(2) {
        let [(s1, e1, no), (s2, _, name)] = pair else { continue };
        if !is_number(no) {
            continue;
        }
        let between = squeeze(src.get(e1 + 1..s2.saturating_sub(1)).unwrap_or(""));
        let before = squeeze(src.get(s1.saturating_sub(24)..s1.saturating_sub(1)).unwrap_or(""));
        if BETWEEN.contains(&between.as_str()) || (between == "," && before.ends_with("gl(&mutk,")) {
            out.push((no.to_string(), name.to_string()));
        }
    }
    // for (no, name) in [("111400", "Bank"), ...] { ... Account::new(name ... }
    let mut from = 0;
    while let Some(p) = src.get(from..).and_then(|r| r.find("for (")) {
        let start = from + p;
        from = start + 5;
        let Some(head_end) = src.get(start..).and_then(|r| r.find(") in [")) else { break };
        let head = src.get(start + 5..start + head_end).unwrap_or("");
        let vars: Vec<&str> = head.split(',').map(str::trim).collect();
        let Some(name_var) = vars.get(1) else { continue };
        if vars.iter().any(|v| v.is_empty() || !v.chars().all(|c| c.is_alphanumeric() || c == '_')) {
            continue;
        }
        let open = start + head_end + 6;
        let mut depth = 1;
        let mut close = open;
        for (i, c) in src.get(open..).unwrap_or("").char_indices() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                close = open + i;
                break;
            }
        }
        if close == open {
            continue;
        }
        let body = src.get(close..(close + 300).min(src.len())).unwrap_or("");
        let uses = ["Account::new(", "pl(", "gl(", "acc("].iter().any(|f| body.contains(&format!("{f}{name_var}")));
        if !uses {
            continue;
        }
        let array = src.get(open..close).unwrap_or("");
        let lits = literals(array);
        for pair in lits.windows(2) {
            let [(s1, e1, no), (s2, _, name)] = pair else { continue };
            let lead = squeeze(array.get(..s1.saturating_sub(1)).unwrap_or(""));
            if is_number(no) && squeeze(array.get(e1 + 1..s2.saturating_sub(1)).unwrap_or("")) == "," && lead.ends_with('(') {
                out.push((no.to_string(), name.to_string()));
            }
        }
        from = close;
    }
    out
}

fn test_sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            test_sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn hand_added_accounts_agree_with_the_chart() {
    // The package directory at run time (set by the test runner); the one compiled in may be
    // gone when a test binary is reused from another checkout.
    let dir =
        std::env::var_os("CARGO_MANIFEST_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let root = dir.join("tests");
    let mut files = Vec::new();
    test_sources(&root, &mut files);
    files.sort();
    assert!(files.len() > 50, "test sources not found under {}", root.display());
    // number -> name -> files
    let mut names: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for f in &files {
        let rel = f.strip_prefix(&root).unwrap_or(f).to_string_lossy().replace('\\', "/");
        if NOT_SCANNED.iter().any(|x| rel.contains(x)) {
            continue;
        }
        let src = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{rel}: {e}"));
        for (no, name) in hand_added(&src) {
            names.entry(no).or_default().entry(name).or_default().insert(rel.clone());
        }
    }
    assert!(names.contains_key("238500"), "the scan finds no hand-added accounts");
    let mut wrong = Vec::new();
    for (no, by_name) in &names {
        match chart::find(no) {
            Some(a) => {
                for (name, files) in by_name.iter().filter(|(n, _)| n.as_str() != a.name) {
                    wrong.push(format!("{no} \"{name}\" in {files:?}, chart \"{}\"", a.name));
                }
            }
            None if by_name.len() > 1 => wrong.push(format!("{no} (not in the chart) has several names: {by_name:?}")),
            None => {}
        }
    }
    assert!(wrong.is_empty(), "hand-added accounts that clash:\n{}", wrong.join("\n"));
}

#[test]
fn the_source_scan_reads_the_three_forms() {
    let src = r#"
        // k.config.accounts.insert(s("999999"), Account::new("Commented out", AccountKind::Gl, false));
        k.config.accounts.insert(s("111400"), Account::new("Bank", AccountKind::Gl, false));
        gl(&mut k, "121200", "Buildings");
        let q = '"';
        for (no, name) in [("140710", "Plant and machinery"), ("CC-1", "Not an account")] {
            c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
        }
        for (a, b) in [("130000", "Not added")] {
            x.insert(a, b);
        }
    "#;
    assert_eq!(hand_added(src), vec![(s("111400"), s("Bank")), (s("121200"), s("Buildings")), (s("140710"), s("Plant and machinery"))]);
}

fn s(x: &str) -> String {
    x.to_string()
}
