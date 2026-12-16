//! Reports: balances per period with special periods apart (GL-172), financial statement by a
//! statement version (GL-174), indirect cash-flow statement (GL-175), document journal with
//! period totals (GL-176), account audit trail (GL-178), trial balance by alternative
//! account numbers (GL-179). Everything is derived from the documents.

use super::model::*;
use crate::closing::{carry_forward, trial_balance, year_start, TrialRow};
use crate::model::*;
use crate::state::{State, Turnover};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

type Problems = Vec<String>;
/// Accounts (and partners) placed directly in each statement node.
type Placed = BTreeMap<String, Vec<(String, Option<String>, Decimal)>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeriodRow {
    /// 0 = balance carried forward.
    pub period: u32,
    pub debit: Decimal,
    pub credit: Decimal,
    pub balance: Decimal,
    pub cumulative: Decimal,
}

/// Debit, credit and balance per period of a fiscal year, special periods 13-16 apart; in
/// company currency, or in a transaction currency when `currency` is given.
pub fn period_balances(cfg: &Config, st: &State, account: &str, year: i32, currency: Option<&str>) -> Result<Vec<PeriodRow>, Problems> {
    let open = carry_forward(cfg, st, year, None)?;
    let opening: Decimal = open
        .lines
        .iter()
        .filter(|l| l.account == account && currency.is_none_or(|c| c == l.currency))
        .map(|l| if currency.is_some() { l.doc } else { l.local })
        .sum();
    let last = super::fiscal::last_period(cfg, year);
    let mut periods: Vec<u32> = (1..=last).collect();
    periods.extend(13..=12 + cfg.special_periods.min(4));
    let mut rows: BTreeMap<u32, (Decimal, Decimal)> = periods.iter().map(|p| (*p, (Decimal::ZERO, Decimal::ZERO))).collect();
    for d in st.documents.values().filter(|d| d.fiscal_year == year) {
        for l in d.lines.iter().filter(|l| l.account == account) {
            if currency.is_some_and(|c| c != d.line_currency(l)) {
                continue;
            }
            let mut t = Turnover::default();
            if currency.is_some() {
                let mut x = l.clone();
                x.local = l.doc;
                t.add(&x);
            } else {
                t.add(l);
            }
            let e = rows.entry(d.period).or_default();
            e.0 += t.debit;
            e.1 += t.credit;
        }
    }
    let mut out = vec![PeriodRow { period: 0, debit: Decimal::ZERO, credit: Decimal::ZERO, balance: opening, cumulative: opening }];
    let mut cum = opening;
    for (p, (dr, cr)) in rows {
        cum += dr - cr;
        out.push(PeriodRow { period: p, debit: dr, credit: cr, balance: dr - cr, cumulative: cum });
    }
    Ok(out)
}

fn statement_add(a: Decimal, b: Decimal) -> Result<Decimal, Problems> {
    a.checked_add(b).ok_or_else(|| vec!["financial statement amount overflow".to_string()])
}

/// Balance per account and partner at the end of `to`, for the fiscal year `year` (P&L
/// accounts: the year's result; balance sheet: carried forward plus movements).
fn closing_by_partner(cfg: &Config, st: &State, year: i32, to: Date) -> Result<BTreeMap<(String, Option<String>), Decimal>, Problems> {
    let open = carry_forward(cfg, st, year, None)?;
    let start = year_start(cfg, year);
    let mut out: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
    for l in &open.lines {
        let balance = out.entry((l.account.clone(), l.partner.clone())).or_default();
        *balance = statement_add(*balance, l.local)?;
    }
    for d in st.documents.values().filter(|d| d.date >= start && d.date <= to) {
        for l in &d.lines {
            let balance = out.entry((l.account.clone(), l.partner.clone())).or_default();
            *balance = statement_add(*balance, l.local)?;
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementRow {
    pub node: String,
    pub text: String,
    pub level: usize,
    /// Debit positive.
    pub amount: Decimal,
    /// Accounts (and partners, where placed per partner) in this node directly.
    pub items: Vec<(String, Option<String>, Decimal)>,
}

pub const NOT_ASSIGNED: &str = "NOT_ASSIGNED";

struct StatementTree<'a> {
    children: BTreeMap<&'a str, Vec<&'a StatementNode>>,
    // (node, level) in display order.
    preorder: Vec<(&'a StatementNode, usize)>,
}

fn statement_tree(v: &StatementVersion) -> Result<StatementTree<'_>, Problems> {
    let mut children = BTreeMap::new();
    let mut problems = Vec::new();
    for n in &v.nodes {
        if n.id == NOT_ASSIGNED {
            problems.push(format!("statement node {NOT_ASSIGNED} is reserved"));
        }
        if children.insert(n.id.as_str(), Vec::new()).is_some() {
            problems.push(format!("duplicate statement node {}", n.id));
        }
    }
    let mut roots = Vec::new();
    for n in &v.nodes {
        match n.parent.as_deref() {
            None => roots.push(n),
            Some(p) => match children.get_mut(p) {
                Some(siblings) => siblings.push(n),
                None => problems.push(format!("node {} has unknown parent {p}", n.id)),
            },
        }
    }
    for a in &v.assignments {
        for n in std::iter::once(&a.debit_node).chain(a.credit_node.iter()) {
            if !children.contains_key(n.as_str()) {
                problems.push(format!("assignment {}-{} uses unknown node {n}", a.from_account, a.to_account));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    // Push siblings in reverse so the stack visits them in configured order.
    let mut stack: Vec<_> = roots.into_iter().rev().map(|node| (node, 0)).collect();
    let mut preorder = Vec::with_capacity(v.nodes.len());
    while let Some((node, level)) = stack.pop() {
        preorder.push((node, level));
        stack.extend(children.get(node.id.as_str()).into_iter().flatten().rev().map(|&child| (child, level + 1)));
    }
    // Every non-root has exactly one known parent, so only cycles can leave nodes unreachable.
    if preorder.len() != v.nodes.len() {
        return Err(vec!["cycle in statement hierarchy".to_string()]);
    }
    Ok(StatementTree { children, preorder })
}

/// Financial statement by a statement version: each account (or each partner of accounts
/// placed per partner) goes to the node of its balance's side; nodes add up to their
/// parents; accounts in no range show under "not assigned" (GL-174).
pub fn financial_statement(cfg: &Config, st: &State, version: &str, year: i32, to: Date) -> Result<Vec<StatementRow>, Problems> {
    let v = cfg.gl.statement_versions.get(version).ok_or_else(|| vec![format!("statement version {version} not found")])?;
    let tree = statement_tree(v)?;
    let balances = closing_by_partner(cfg, st, year, to)?;
    let mut direct: Placed = BTreeMap::new();
    let mut per_account: BTreeMap<String, Vec<(Option<String>, Decimal)>> = BTreeMap::new();
    for ((acc, p), b) in balances {
        if !b.is_zero() {
            per_account.entry(acc).or_default().push((p, b));
        }
    }
    for (acc, parts) in per_account {
        let asg = v.assignments.iter().find(|a| a.from_account.as_str() <= acc.as_str() && acc.as_str() <= a.to_account.as_str());
        let node_for = |b: Decimal| -> String {
            match asg {
                None => NOT_ASSIGNED.to_string(),
                Some(a) if b < Decimal::ZERO => a.credit_node.clone().unwrap_or_else(|| a.debit_node.clone()),
                Some(a) => a.debit_node.clone(),
            }
        };
        if asg.is_some_and(|a| a.by_partner) {
            for (p, b) in parts {
                direct.entry(node_for(b)).or_default().push((acc.clone(), p, b));
            }
        } else {
            let total = parts.iter().map(|x| x.1).try_fold(Decimal::ZERO, statement_add)?;
            if !total.is_zero() {
                direct.entry(node_for(total)).or_default().push((acc, None, total));
            }
        }
    }
    // In reverse display order each child already has a total. Sum siblings in their original order.
    let mut totals = BTreeMap::new();
    let total_for = |node: &StatementNode, totals: &BTreeMap<&str, Decimal>| {
        totals.get(node.id.as_str()).copied().ok_or_else(|| vec![format!("missing total for statement node {}", node.id)])
    };
    for &(n, _) in tree.preorder.iter().rev() {
        let own = direct.get(&n.id).into_iter().flatten().map(|item| item.2).try_fold(Decimal::ZERO, statement_add)?;
        let mut subtotal = Decimal::ZERO;
        for child in tree.children.get(n.id.as_str()).into_iter().flatten() {
            subtotal = statement_add(subtotal, total_for(child, &totals)?)?;
        }
        totals.insert(n.id.as_str(), statement_add(own, subtotal)?);
    }
    let mut out = Vec::with_capacity(v.nodes.len());
    for (n, level) in tree.preorder {
        out.push(StatementRow {
            node: n.id.clone(),
            text: n.text.clone(),
            level,
            amount: total_for(n, &totals)?,
            items: direct.remove(&n.id).unwrap_or_default(),
        });
    }
    if let Some(items) = direct.remove(NOT_ASSIGNED) {
        out.push(StatementRow {
            node: NOT_ASSIGNED.to_string(),
            text: "Not assigned".to_string(),
            level: 0,
            amount: items.iter().map(|i| i.2).try_fold(Decimal::ZERO, statement_add)?,
            items,
        });
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashFlowRow {
    pub section: Option<CashFlowSection>,
    pub text: String,
    /// Inflow positive.
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashFlow {
    pub rows: Vec<CashFlowRow>,
    /// Profit for the period (income positive).
    pub profit: Decimal,
    /// Sum of the rows.
    pub net: Decimal,
    /// Movement of the cash accounts.
    pub cash_change: Decimal,
    /// Cash change not explained by the rows (zero when non-cash items are classified on both
    /// sides).
    pub unexplained: Decimal,
}

/// Indirect cash-flow statement for postings dated `from` to `to` (GL-175): profit, non-cash
/// P&L items added back, then the movement of every other balance-sheet account by section
/// (an increase of an asset uses cash); unclassified movements are shown, not dropped.
pub fn cash_flow(cfg: &Config, st: &State, from: Date, to: Date) -> Result<CashFlow, Problems> {
    let s = cfg.gl.cash_flow.as_ref().ok_or_else(|| vec!["no cash-flow settings".to_string()])?;
    let mut delta: BTreeMap<String, Decimal> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date >= from && d.date <= to) {
        for l in &d.lines {
            *delta.entry(l.account.clone()).or_default() += l.local;
        }
    }
    let rule = |acc: &str| s.rules.iter().find(|r| r.from_account.as_str() <= acc && acc <= r.to_account.as_str());
    let mut rows: BTreeMap<(Option<CashFlowSection>, String), Decimal> = BTreeMap::new();
    let mut profit = Decimal::ZERO;
    let mut cash_change = Decimal::ZERO;
    for (acc, dlt) in &delta {
        if s.cash_accounts.contains(acc) {
            cash_change += *dlt;
            continue;
        }
        let pl = cfg.accounts.get(acc).is_some_and(|a| a.pl_type.is_some());
        if pl {
            profit -= *dlt;
            if let Some(r) = rule(acc).filter(|r| r.section == CashFlowSection::NonCash) {
                *rows.entry((Some(CashFlowSection::Operating), r.text.clone())).or_default() += *dlt;
            }
            continue;
        }
        match rule(acc) {
            Some(r) if r.section == CashFlowSection::NonCash => {}
            Some(r) => *rows.entry((Some(r.section), r.text.clone())).or_default() -= *dlt,
            None => *rows.entry((None, "Not classified".to_string())).or_default() -= *dlt,
        }
    }
    let mut out = vec![CashFlowRow { section: Some(CashFlowSection::Operating), text: "Profit for the period".to_string(), amount: profit }];
    out.extend(rows.into_iter().filter(|(_, v)| !v.is_zero()).map(|((section, text), amount)| CashFlowRow { section, text, amount }));
    let net: Decimal = out.iter().map(|r| r.amount).sum();
    Ok(CashFlow { rows: out, profit, net, cash_change, unexplained: cash_change - net })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRow {
    pub number: String,
    pub date: Date,
    pub fiscal_year: i32,
    pub period: u32,
    pub doc_type: String,
    pub text: String,
    pub line: u32,
    pub account: String,
    pub partner: Option<String>,
    pub category: Option<LineCategory>,
    pub debit: Decimal,
    pub credit: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalReport {
    pub rows: Vec<JournalRow>,
    /// Debit and credit per fiscal year and period.
    pub totals: BTreeMap<(i32, u32), (Decimal, Decimal)>,
    pub debit: Decimal,
    pub credit: Decimal,
}

/// Document journal (day book) for posting dates `from` to `to`, in posting order, with
/// period totals; debit and credit follow the turnover rules (GL-176).
pub fn journal(st: &State, from: Date, to: Date) -> JournalReport {
    let mut rows = Vec::new();
    let mut totals: BTreeMap<(i32, u32), (Decimal, Decimal)> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date < from || d.date > to || d.lines.is_empty() {
            continue;
        }
        let text = super::changes::current(st, d, None, &ChangeField::HeaderText).unwrap_or_default();
        for l in &d.lines {
            let mut t = Turnover::default();
            t.add(l);
            let e = totals.entry((d.fiscal_year, d.period)).or_default();
            e.0 += t.debit;
            e.1 += t.credit;
            rows.push(JournalRow {
                number: d.number.clone(),
                date: d.date,
                fiscal_year: d.fiscal_year,
                period: d.period,
                doc_type: d.doc_type.clone(),
                text: text.clone(),
                line: l.no,
                account: l.account.clone(),
                partner: l.partner.clone(),
                category: l.category,
                debit: t.debit,
                credit: t.credit,
            });
        }
    }
    let debit = totals.values().map(|t| t.0).sum();
    let credit = totals.values().map(|t| t.1).sum();
    JournalReport { rows, totals, debit, credit }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrailRow {
    pub period: u32,
    /// Empty for the carried-forward balance.
    pub document: String,
    pub line: u32,
    pub date: Date,
    pub amount: Decimal,
    pub running: Decimal,
}

/// Audit trail of an account for a fiscal year: carried-forward balance, then every line by
/// period and posting order with the running balance (GL-178).
pub fn account_trail(cfg: &Config, st: &State, account: &str, year: i32) -> Result<Vec<TrailRow>, Problems> {
    let open = carry_forward(cfg, st, year, None)?;
    let opening: Decimal = open.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum();
    let start = year_start(cfg, year);
    let mut lines: Vec<(u32, usize, &Document, &Line)> = Vec::new();
    for (i, n) in st.order.iter().enumerate() {
        let Some(d) = st.documents.get(n) else { continue };
        if d.fiscal_year != year {
            continue;
        }
        for l in d.lines.iter().filter(|l| l.account == account) {
            lines.push((d.period, i, d, l));
        }
    }
    lines.sort_by_key(|x| (x.0, x.1));
    let mut running = opening;
    let mut out = vec![TrailRow { period: 0, document: String::new(), line: 0, date: start, amount: opening, running }];
    for (p, _, d, l) in lines {
        running += l.local;
        out.push(TrailRow { period: p, document: d.number.clone(), line: l.no, date: d.date, amount: l.local, running });
    }
    Ok(out)
}

/// Trial balance by alternative (country) account numbers (GL-179): accounts without one keep
/// their own number.
pub fn trial_balance_alt(cfg: &Config, st: &State, year: i32, to: Date) -> Result<Vec<TrialRow>, Problems> {
    let mut rows: BTreeMap<String, TrialRow> = BTreeMap::new();
    for r in trial_balance(cfg, st, year, to)? {
        let alt = cfg.accounts.get(&r.account).and_then(|a| a.alt_number.clone()).unwrap_or_else(|| r.account.clone());
        let e = rows.entry(alt.clone()).or_insert_with(|| TrialRow {
            account: alt,
            opening: Decimal::ZERO,
            debit: Decimal::ZERO,
            credit: Decimal::ZERO,
            closing: Decimal::ZERO,
        });
        e.opening += r.opening;
        e.debit += r.debit;
        e.credit += r.credit;
        e.closing += r.closing;
    }
    Ok(rows.into_values().collect())
}
