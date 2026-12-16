//! General-ledger extension, package 5: balances per period with special periods apart,
//! financial statement by a statement version, indirect cash flow, document journal, account
//! audit trail and trial balance by alternative account numbers (the general-ledger spec WP5).

mod gl_common;

use gl_common::*;
use ledger_kernel::closing::trial_balance;
use ledger_kernel::gl::model::*;
use ledger_kernel::gl::statements::{self, NOT_ASSIGNED};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const NOV5: Date = Date::new(2026, 11, 5);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC31: Date = Date::new(2026, 12, 31);
const MAR31: Date = Date::new(2027, 3, 31);

/// GL-172: debit, credit, balance and cumulative balance per period; period 12 and the
/// special period 13 apart; per transaction currency too.
#[test]
fn gl_172_period_balances_with_special_periods() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "1000")));
    ok(&mut k, &plain(simple("JE", MAR31, "602500", "111400", "2000")));
    let mut j = simple("JE", MAR31, "602500", "421200", "5000");
    j.special_period = Some(13);
    ok(&mut k, &plain(j));
    ok(&mut k, &plain(simple("JE", DEC12, "111400", "602500", "300")));
    let rows = statements::period_balances(&k.config, &k.state, "602500", 2026, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows.len(), 17, "carried forward, 12 periods, 4 special periods");
    let row = |p: u32| rows.iter().find(|r| r.period == p).map(|r| (r.debit, r.credit, r.balance, r.cumulative)).unwrap_or_default();
    assert_eq!(row(9), (dec("1000"), dec("300"), dec("700"), dec("700")));
    assert_eq!(row(12), (dec("2000"), Decimal::ZERO, dec("2000"), dec("2700")));
    assert_eq!(row(13), (dec("5000"), Decimal::ZERO, dec("5000"), dec("7700")));
    assert_eq!(row(16).3, dec("7700"));
    assert_eq!(row(16).3, bal(&k, "602500"));

    ok(&mut k, &plain(journal("JE", DEC5, "USD", vec![jl("117010", None, "100"), jl("111400", None, "-100")])));
    let usd = statements::period_balances(&k.config, &k.state, "117010", 2026, Some("USD")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(usd.iter().find(|r| r.period == 9).map(|r| r.debit), Some(dec("100")));
    let inr = statements::period_balances(&k.config, &k.state, "117010", 2026, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(inr.iter().find(|r| r.period == 9).map(|r| r.debit), Some(dec("8400")));
}

fn version() -> StatementVersion {
    let node = |id: &str, text: &str, parent: Option<&str>| StatementNode { id: s(id), text: s(text), parent: parent.map(s) };
    StatementVersion {
        nodes: vec![
            node("ASSETS", "Assets", None),
            node("REC", "Trade receivables", Some("ASSETS")),
            node("CASH", "Cash and bank", Some("ASSETS")),
            node("LIAB", "Liabilities", None),
            node("OTHLIAB", "Other current liabilities", Some("LIAB")),
            node("PL", "Profit and loss", None),
        ],
        assignments: vec![
            StatementAssignment {
                from_account: s("180300"),
                to_account: s("180300"),
                debit_node: s("REC"),
                credit_node: Some(s("OTHLIAB")),
                by_partner: true,
            },
            StatementAssignment { from_account: s("111400"), to_account: s("116127"), debit_node: s("CASH"), credit_node: None, by_partner: false },
            StatementAssignment { from_account: s("510900"), to_account: s("979439"), debit_node: s("PL"), credit_node: None, by_partner: false },
        ],
    }
}

/// GL-174: a statement version places a customer with a debit balance under trade
/// receivables and one with a credit balance (an advance) under other liabilities; nodes add
/// up to their parents; unplaced accounts are shown, not dropped.
#[test]
fn gl_174_financial_statement_structure() {
    let mut k = kernel();
    let mut c2 = k.config.partners["C-1"].clone();
    c2.name = s("Advance customer");
    k.config.partners.insert(s("C-2"), c2);
    k.config.gl.statement_versions.insert(s("SCH3"), version());
    ok(&mut k, &plain(journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "10000"), jl("860500", None, "-10000")])));
    ok(&mut k, &plain(journal("JE", DEC5, "INR", vec![jl("111400", None, "50000"), jl("180300", Some("C-2"), "-50000")])));
    ok(&mut k, &plain(simple("JE", DEC5, "421200", "111400", "700")));
    let rows = statements::financial_statement(&k.config, &k.state, "SCH3", 2026, DEC31).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |id: &str| rows.iter().find(|r| r.node == id).cloned().unwrap_or_else(|| panic!("{id} missing"));
    assert_eq!(get("REC").items, vec![(s("180300"), Some(s("C-1")), dec("10000"))]);
    assert_eq!(get("OTHLIAB").items, vec![(s("180300"), Some(s("C-2")), dec("-50000"))]);
    assert_eq!((get("REC").level, get("ASSETS").level), (1, 0));
    assert_eq!(get("ASSETS").amount, dec("10000") + dec("49300"));
    assert_eq!(get("LIAB").amount, dec("-50000"));
    assert_eq!(get("PL").amount, dec("-10000"));
    assert_eq!(get(NOT_ASSIGNED).items, vec![(s("421200"), None, dec("700"))]);
    let total: Decimal = rows.iter().filter(|r| r.level == 0).map(|r| r.amount).sum();
    assert_eq!(total, Decimal::ZERO, "the statement balances");
    let mut bad = version();
    bad.nodes.push(StatementNode { id: s("X"), text: s("X"), parent: Some(s("NOPE")) });
    k.config.gl.statement_versions.insert(s("BAD"), bad);
    assert_eq!(statements::financial_statement(&k.config, &k.state, "BAD", 2026, DEC31), Err(vec![s("node X has unknown parent NOPE")]));
}

#[test]
fn gl_174_rejects_invalid_hierarchies() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", DEC5, "421200", "111400", "700")));
    let mut reject = |v, reason: &str| {
        k.config.gl.statement_versions.insert(s("BAD"), v);
        assert_eq!(statements::financial_statement(&k.config, &k.state, "BAD", 2026, DEC31), Err(vec![s(reason)]));
    };
    let mut duplicate = version();
    duplicate.nodes.push(duplicate.nodes[2].clone());
    reject(duplicate, "duplicate statement node CASH");
    let mut reserved = version();
    reserved.nodes.push(StatementNode { id: s(NOT_ASSIGNED), text: s("Other"), parent: None });
    reject(reserved, "statement node NOT_ASSIGNED is reserved");
    for parent in ["ASSETS", "CASH"] {
        let mut cycle = version();
        cycle.nodes[0].parent = Some(s(parent));
        reject(cycle, "cycle in statement hierarchy");
    }
}

#[test]
fn gl_174_deep_hierarchy_in_configured_order() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", DEC5, "421200", "111400", "700")));
    let mut v = version();
    // Parents can follow their children in the version.
    v.nodes[2].parent = Some(s("GROUP99"));
    for i in (0..100).rev() {
        let parent = if i == 0 { s("ASSETS") } else { format!("GROUP{}", i - 1) };
        v.nodes.push(StatementNode { id: format!("GROUP{i}"), text: s("Group"), parent: Some(parent) });
    }
    k.config.gl.statement_versions.insert(s("DEEP"), v);
    let rows = statements::financial_statement(&k.config, &k.state, "DEEP", 2026, DEC31).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows.len(), 107);
    assert_eq!((rows[0].node.as_str(), rows[0].amount), ("ASSETS", dec("-700")));
    assert_eq!(rows[1].node, "REC");
    for (i, row) in rows[2..102].iter().enumerate() {
        assert_eq!(row.node, format!("GROUP{i}"));
        assert_eq!((row.level, row.amount), (i + 1, dec("-700")));
    }
    assert_eq!(rows[102].level, 101);
    assert_eq!(rows[102].items, vec![(s("111400"), None, dec("-700"))]);
    assert_eq!(rows[102..].iter().map(|r| r.node.as_str()).collect::<Vec<_>>(), ["CASH", "LIAB", "OTHLIAB", "PL", NOT_ASSIGNED]);
    assert_eq!(rows[106].amount, dec("700"));
}

#[test]
fn gl_174_rejects_subtotal_overflow() {
    let mut k = kernel();
    k.config.gl.statement_versions.insert(s("SCH3"), version());
    ok(&mut k, &plain(journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "10000"), jl("860500", None, "-10000")])));
    ok(&mut k, &plain(simple("JE", DEC5, "111400", "421200", "700")));
    // Model an extreme balanced document. Both children fit, but their parent cannot.
    for doc in k.state.documents.values_mut().filter(|d| d.date == DEC1) {
        for line in &mut doc.lines {
            line.local = if line.local.is_sign_positive() { Decimal::MAX } else { Decimal::MIN };
        }
    }
    assert_eq!(statements::financial_statement(&k.config, &k.state, "SCH3", 2026, DEC31), Err(vec![s("financial statement amount overflow")]));
}

/// GL-175: indirect cash flow - profit, depreciation added back, the increase in receivables
/// and the purchase of a machine explain the change in cash exactly.
#[test]
fn gl_175_cash_flow_statement() {
    let mut k = kernel();
    k.config.accounts.insert(s("141400"), Account::new("Plant and machinery: accumulated depreciation", AccountKind::Gl, false));
    let rule = |from: &str, to: &str, section: CashFlowSection, text: &str| CashFlowRule {
        from_account: s(from),
        to_account: s(to),
        section,
        text: s(text),
    };
    k.config.gl.cash_flow = Some(CashFlowSettings {
        cash_accounts: vec![s("111400")],
        rules: vec![
            rule("180300", "180300", CashFlowSection::Operating, "Change in trade receivables"),
            rule("140710", "140710", CashFlowSection::Investing, "Purchase of fixed assets"),
            rule("141400", "141400", CashFlowSection::NonCash, "Accumulated depreciation"),
            rule("641600", "641600", CashFlowSection::NonCash, "Depreciation"),
        ],
    });
    ok(&mut k, &plain(journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "10000"), jl("860500", None, "-10000")])));
    ok(&mut k, &plain(journal("JE", DEC5, "INR", vec![jl("111400", None, "4000"), jl("180300", Some("C-1"), "-4000")])));
    ok(&mut k, &plain(simple("JE", DEC5, "140710", "111400", "20000")));
    ok(&mut k, &plain(simple("JE", DEC31, "641600", "141400", "1000")));
    let cf = statements::cash_flow(&k.config, &k.state, DEC1, DEC31).unwrap_or_else(|e| panic!("{e:?}"));
    let rows: Vec<(Option<CashFlowSection>, String, Decimal)> = cf.rows.iter().map(|r| (r.section, r.text.clone(), r.amount)).collect();
    assert_eq!(
        rows,
        vec![
            (Some(CashFlowSection::Operating), s("Profit for the period"), dec("9000")),
            (Some(CashFlowSection::Operating), s("Change in trade receivables"), dec("-6000")),
            (Some(CashFlowSection::Operating), s("Depreciation"), dec("1000")),
            (Some(CashFlowSection::Investing), s("Purchase of fixed assets"), dec("-20000")),
        ]
    );
    assert_eq!((cf.profit, cf.net, cf.cash_change, cf.unexplained), (dec("9000"), dec("-16000"), dec("-16000"), Decimal::ZERO));
}

/// GL-176, GL-178: the document journal's period totals equal the trial balance movements;
/// records without value do not appear; the audit trail of an account ends at its balance.
#[test]
fn gl_176_journal_and_audit_trail() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", NOV5, "602500", "111400", "500")));
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "1000")));
    ok(&mut k, &plain(journal("JE", DEC12, "USD", vec![jl("117010", None, "100"), jl("111400", None, "-100")])));
    k.config.gl.change_rules.push(ChangeRule { field: ChangeField::HeaderText, kind: None, not_if_cleared: false, not_if_period_closed: false });
    let first = k.state.order[1].clone();
    ok(
        &mut k,
        &gl(GlRequest::ChangeFields(FieldChanges {
            date: DEC12,
            changes: vec![FieldChange { document: first, line: None, field: ChangeField::HeaderText, value: Some(s("Power")) }],
        })),
    );

    let j = statements::journal(&k.state, DEC1, DEC31);
    assert_eq!(j.rows.len(), 4);
    assert_eq!(j.totals.keys().copied().collect::<Vec<_>>(), vec![(2026, 9)]);
    let tb = |to: Date| trial_balance(&k.config, &k.state, 2026, to).unwrap_or_else(|e| panic!("{e:?}"));
    let moves = |rows: &[ledger_kernel::closing::TrialRow]| rows.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, r| (a.0 + r.debit, a.1 + r.credit));
    let (dec_d, dec_c) = moves(&tb(DEC31));
    let (nov_d, nov_c) = moves(&tb(Date::new(2026, 11, 30)));
    assert_eq!((j.debit, j.credit), (dec_d - nov_d, dec_c - nov_c));
    assert_eq!(j.debit, dec("1000") + dec("8500"));
    assert!(j.rows.iter().any(|r| r.text == "Power"));

    let trail = statements::account_trail(&k.config, &k.state, "111400", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(trail.len(), 4);
    assert_eq!(trail.last().map(|r| r.running), Some(bal(&k, "111400")));
    assert_eq!(trail.iter().map(|r| r.period).collect::<Vec<_>>(), vec![0, 8, 9, 9]);
}

/// GL-179: trial balance by alternative (country) account numbers.
#[test]
fn gl_179_alternative_account_numbers() {
    let mut k = kernel();
    for (no, alt) in [("111400", "BANK"), ("112800", "BANK"), ("602500", "EXP-POWER")] {
        if let Some(a) = k.config.accounts.get_mut(no) {
            a.alt_number = Some(s(alt));
        }
    }
    ok(&mut k, &plain(simple("JE", DEC5, "111400", "860500", "1000")));
    ok(&mut k, &plain(simple("JE", DEC5, "112800", "860500", "500")));
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "112800", "200")));
    let rows = statements::trial_balance_alt(&k.config, &k.state, 2026, DEC31).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |a: &str| rows.iter().find(|r| r.account == a).map(|r| (r.debit, r.credit, r.closing));
    assert_eq!(get("BANK"), Some((dec("1500"), dec("200"), dec("1300"))));
    assert_eq!(get("EXP-POWER"), Some((dec("200"), Decimal::ZERO, dec("200"))));
    assert_eq!(get("860500"), Some((Decimal::ZERO, dec("1500"), dec("-1500"))));
    assert_eq!(get("111400"), None);
}
