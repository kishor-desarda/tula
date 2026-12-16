//! Division II statement of profit and loss with other comprehensive income and earnings per
//! share (STA-061) and the cash flow statement under the Division II headings (STA-068).

use super::*;
use crate::engine::{div, round_to};
use crate::gl::model::CashFlowSection;
use crate::gl::statements::StatementRow;

fn amount(rows: &[StatementRow], node: &str) -> Decimal {
    rows.iter().find(|r| r.node == node).map_or(Decimal::ZERO, |r| r.amount)
}

/// Shares for earnings per share (Ind AS 33), owner data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EpsData {
    /// Weighted average number of equity shares outstanding in the period.
    pub weighted_shares: Decimal,
    /// Weighted average including dilutive potential shares; none = no dilution.
    pub diluted_shares: Option<Decimal>,
    /// Preference dividend (and its tax) deducted from the profit attributable to equity.
    pub preference_dividend: Decimal,
    /// Profit adjustment for dilutive potential shares (interest saved on convertibles, net
    /// of tax).
    pub diluted_profit_adjustment: Decimal,
}

/// The statement of profit and loss in the Division II order; income, profit and other
/// comprehensive income positive, expenses positive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfitAndLoss {
    pub revenue: Decimal,
    pub other_income: Decimal,
    /// I + II.
    pub total_income: Decimal,
    /// Expense nodes in the layout order (node, heading, amount).
    pub expenses: Vec<(String, String, Decimal)>,
    pub total_expenses: Decimal,
    pub before_exceptional: Decimal,
    pub exceptional: Decimal,
    pub before_tax: Decimal,
    pub current_tax: Decimal,
    pub deferred_tax: Decimal,
    /// Tax booked on the tax node itself, not split into current and deferred.
    pub other_tax: Decimal,
    pub profit: Decimal,
    /// Other comprehensive income: items not reclassified and items reclassified, each net
    /// of its income tax, and the tax on each.
    pub oci_not_reclassified: Decimal,
    pub oci_not_reclassified_tax: Decimal,
    pub oci_reclassified: Decimal,
    pub oci_reclassified_tax: Decimal,
    pub oci: Decimal,
    pub total_comprehensive_income: Decimal,
    /// Earnings per equity share, basic and diluted (two decimals).
    pub eps_basic: Option<Decimal>,
    pub eps_diluted: Option<Decimal>,
}

const EXPENSES: &[&str] = &["PL.MAT", "PL.PUR", "PL.CHG", "PL.EMP", "PL.FIN", "PL.DEP", "PL.OTH"];

/// Division II statement of profit and loss from the rows of a Division II statement
/// (STA-061): total income, expenses by nature, profit before exceptional items and tax,
/// current and deferred tax, profit, other comprehensive income in its two parts with the tax
/// on each, total comprehensive income and earnings per share.
pub fn profit_and_loss(rows: &[StatementRow], eps: Option<&EpsData>) -> ProfitAndLoss {
    // Report arithmetic saturates instead of panicking on overflow (never crash on input).
    let mut p = ProfitAndLoss { revenue: -amount(rows, "PL.REV"), other_income: -amount(rows, "PL.OI"), ..ProfitAndLoss::default() };
    p.total_income = p.revenue.saturating_add(p.other_income);
    let text = |node: &str| rows.iter().find(|r| r.node == node).map(|r| r.text.clone()).unwrap_or_default();
    for n in EXPENSES {
        let a = amount(rows, n);
        p.expenses.push(((*n).to_string(), text(n), a));
        p.total_expenses = p.total_expenses.saturating_add(a);
    }
    p.before_exceptional = p.total_income.saturating_sub(p.total_expenses);
    p.exceptional = -amount(rows, "PL.EXC");
    p.before_tax = p.before_exceptional.saturating_add(p.exceptional);
    p.current_tax = amount(rows, "PL.TAX.CUR");
    p.deferred_tax = amount(rows, "PL.TAX.DEF");
    p.other_tax = amount(rows, "PL.TAX").saturating_sub(p.current_tax).saturating_sub(p.deferred_tax);
    p.profit = p.before_tax.saturating_sub(p.current_tax).saturating_sub(p.deferred_tax).saturating_sub(p.other_tax);
    p.oci_not_reclassified_tax = amount(rows, "OCI.NR.TAX");
    p.oci_not_reclassified = -amount(rows, "OCI.NR");
    p.oci_reclassified_tax = amount(rows, "OCI.R.TAX");
    p.oci_reclassified = -amount(rows, "OCI.R");
    p.oci = p.oci_not_reclassified.saturating_add(p.oci_reclassified);
    p.total_comprehensive_income = p.profit.saturating_add(p.oci);
    if let Some(e) = eps.filter(|e| e.weighted_shares > Decimal::ZERO) {
        let attributable = p.profit.saturating_sub(e.preference_dividend);
        p.eps_basic = div(attributable, e.weighted_shares).map(|x| round_to(x, 2)).ok();
        let diluted = e.diluted_shares.filter(|d| *d > Decimal::ZERO).unwrap_or(e.weighted_shares);
        // Anti-dilution: diluted earnings never above basic.
        p.eps_diluted =
            div(attributable.saturating_add(e.diluted_profit_adjustment), diluted).map(|x| round_to(x, 2)).ok().map(|d| match p.eps_basic {
                Some(b) if d > b => b,
                _ => d,
            });
    }
    p
}

// ---------------------------------------------------------------- cash flow

/// Cash flow statement (indirect method) under the Division II / Ind AS 7 headings; inflows
/// positive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CashFlowII {
    pub profit_before_tax: Decimal,
    /// Non-cash items added back (rule text, amount).
    pub adjustments: Vec<(String, Decimal)>,
    pub operating_before_working_capital: Decimal,
    /// Working-capital changes (rule text, amount; an increase of an asset is negative).
    pub working_capital: Vec<(String, Decimal)>,
    pub cash_generated: Decimal,
    /// Income taxes paid (negative) net of refunds.
    pub taxes_paid: Decimal,
    /// A. Net cash from operating activities.
    pub operating: Decimal,
    pub investing: Vec<(String, Decimal)>,
    /// B. Net cash used in investing activities.
    pub investing_total: Decimal,
    pub financing: Vec<(String, Decimal)>,
    /// C. Net cash from financing activities.
    pub financing_total: Decimal,
    /// A + B + C.
    pub net_change: Decimal,
    pub opening_cash: Decimal,
    pub closing_cash: Decimal,
    /// Movements of balance-sheet accounts without a rule (cash change not explained).
    pub not_classified: Decimal,
}

fn node_of<'a>(v: &'a crate::gl::model::StatementVersion, acc: &str) -> Vec<&'a str> {
    v.assignments
        .iter()
        .filter(|a| a.from_account.as_str() <= acc && acc <= a.to_account.as_str())
        .flat_map(|a| std::iter::once(a.debit_node.as_str()).chain(a.credit_node.as_deref()))
        .collect()
}

fn acc_is_oci_tax(v: &crate::gl::model::StatementVersion, acc: &str) -> bool {
    node_of(v, acc).iter().any(|n| n.starts_with("OCI") && n.ends_with(".TAX"))
}

fn add(rows: &mut Vec<(String, Decimal)>, text: &str, x: Decimal) -> Result<(), Vec<String>> {
    match rows.iter_mut().find(|r| r.0 == text) {
        Some(r) => r.1 = plus(r.1, x)?,
        None => rows.push((text.to_string(), x)),
    }
    Ok(())
}

/// Checked addition for the cash flow: an overflow is reported, never a panic.
fn plus(a: Decimal, b: Decimal) -> Result<Decimal, Vec<String>> {
    a.checked_add(b).ok_or_else(|| vec!["amount overflows".to_string()])
}

fn total(rows: &[(String, Decimal)]) -> Result<Decimal, Vec<String>> {
    rows.iter().try_fold(Decimal::ZERO, |s, r| plus(s, r.1))
}

/// Cash flow statement of postings dated `from` to `to` under the Division II headings
/// (STA-068): profit before tax, non-cash adjustments, operating profit before working
/// capital changes, working-capital changes, cash generated from operations, income taxes
/// paid, then investing and financing, and the reconciliation of cash at the beginning and the
/// end. Sections and texts come from the cash-flow settings of the ledger; tax accounts are
/// the accounts on the tax nodes of the Division II version `version` (tax expense, current
/// tax assets and liabilities, deferred tax). Income-statement accounts on the other
/// comprehensive income nodes stay out of the profit; the tax on them counts as tax paid.
pub fn cash_flow_ii(cfg: &Config, st: &State, version: &str, from: Date, to: Date) -> Result<CashFlowII, Vec<String>> {
    let s = cfg.gl.cash_flow.as_ref().ok_or_else(|| vec!["no cash-flow settings".to_string()])?;
    let v = cfg.gl.statement_versions.get(version).ok_or_else(|| vec![format!("statement version {version} not found")])?;
    let is_tax =
        |acc: &str| node_of(v, acc).iter().any(|n| ["PL.TAX", "A.C.TAX", "EL.CL.TAX", "A.NC.DTA", "EL.NCL.DTL"].iter().any(|p| n.starts_with(p)));
    let on = |acc: &str, prefix: &str| node_of(v, acc).iter().any(|n| n.starts_with(prefix));
    let rule = |acc: &str| s.rules.iter().find(|r| r.from_account.as_str() <= acc && acc <= r.to_account.as_str());
    let mut delta: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut c = CashFlowII::default();
    for d in st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.date <= to) {
        for l in &d.lines {
            if d.date < from {
                if s.cash_accounts.contains(&l.account) {
                    c.opening_cash = plus(c.opening_cash, l.local)?;
                }
                continue;
            }
            let e = delta.entry(l.account.clone()).or_default();
            *e = plus(*e, l.local)?;
        }
    }
    let mut profit = Decimal::ZERO;
    let mut tax_expense = Decimal::ZERO;
    let mut tax_bs = Decimal::ZERO;
    let mut oci_tax = Decimal::ZERO;
    let mut cash_change = Decimal::ZERO;
    for (acc, dlt) in &delta {
        if s.cash_accounts.contains(acc) {
            cash_change = plus(cash_change, *dlt)?;
            continue;
        }
        let pl = cfg.accounts.get(acc).is_some_and(|a| a.pl_type.is_some());
        let tax = is_tax(acc);
        if pl && on(acc, "OCI") {
            // Other comprehensive income is not profit; its tax is part of the tax paid.
            if acc_is_oci_tax(v, acc) {
                oci_tax = plus(oci_tax, *dlt)?;
            }
            continue;
        }
        if pl {
            profit = plus(profit, -*dlt)?;
            if tax {
                tax_expense = plus(tax_expense, *dlt)?;
            } else if let Some(r) = rule(acc).filter(|r| r.section == CashFlowSection::NonCash) {
                add(&mut c.adjustments, &r.text, *dlt)?;
            }
            continue;
        }
        if tax {
            tax_bs = plus(tax_bs, *dlt)?;
            continue;
        }
        match rule(acc) {
            Some(r) if r.section == CashFlowSection::NonCash => {}
            Some(r) if r.section == CashFlowSection::Operating => add(&mut c.working_capital, &r.text, -*dlt)?,
            Some(r) if r.section == CashFlowSection::Investing => add(&mut c.investing, &r.text, -*dlt)?,
            Some(r) => add(&mut c.financing, &r.text, -*dlt)?,
            None => c.not_classified = plus(c.not_classified, -*dlt)?,
        }
    }
    for rows in [&mut c.adjustments, &mut c.working_capital, &mut c.investing, &mut c.financing] {
        rows.retain(|r| !r.1.is_zero());
    }
    c.profit_before_tax = plus(profit, tax_expense)?;
    c.operating_before_working_capital = plus(c.profit_before_tax, total(&c.adjustments)?)?;
    c.cash_generated = plus(c.operating_before_working_capital, total(&c.working_capital)?)?;
    c.taxes_paid = -plus(plus(tax_expense, oci_tax)?, tax_bs)?;
    c.operating = plus(c.cash_generated, c.taxes_paid)?;
    c.investing_total = total(&c.investing)?;
    c.financing_total = total(&c.financing)?;
    c.net_change = plus(plus(c.operating, c.investing_total)?, c.financing_total)?;
    c.closing_cash = plus(c.opening_cash, cash_change)?;
    Ok(c)
}
