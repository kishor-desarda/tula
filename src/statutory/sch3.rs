//! Schedule III (Division II, Ind AS) layout, balance check, presentation rounding, ageing
//! schedules, ratios and comparative figures (STA-060..068).

use super::*;
use crate::engine::{div, mul, round_to};
use crate::gl::model::{StatementAssignment, StatementNode, StatementVersion};
use crate::gl::statements::{financial_statement, StatementRow, NOT_ASSIGNED};

/// Node ids of the Division II layout (own short ids; the texts are the headings).
pub const NODES: &[(&str, &str, Option<&str>)] = &[
    ("A", "Assets", None),
    ("A.NC", "Non-current assets", Some("A")),
    ("A.NC.PPE", "Property, plant and equipment", Some("A.NC")),
    ("A.NC.CWIP", "Capital work-in-progress", Some("A.NC")),
    ("A.NC.INT", "Other intangible assets", Some("A.NC")),
    ("A.NC.FIN", "Financial assets (non-current)", Some("A.NC")),
    ("A.NC.DTA", "Deferred tax assets (net)", Some("A.NC")),
    ("A.NC.OTH", "Other non-current assets", Some("A.NC")),
    ("A.C", "Current assets", Some("A")),
    ("A.C.INV", "Inventories", Some("A.C")),
    ("A.C.TR", "Trade receivables", Some("A.C")),
    ("A.C.CASH", "Cash and cash equivalents", Some("A.C")),
    ("A.C.BANK", "Bank balances other than cash and cash equivalents", Some("A.C")),
    ("A.C.FIN", "Other financial assets (current)", Some("A.C")),
    ("A.C.TAX", "Current tax assets (net)", Some("A.C")),
    ("A.C.OTH", "Other current assets", Some("A.C")),
    ("EL", "Equity and liabilities", None),
    ("EL.EQ", "Equity", Some("EL")),
    ("EL.EQ.SH", "Equity share capital", Some("EL.EQ")),
    ("EL.EQ.OTH", "Other equity", Some("EL.EQ")),
    ("EL.NCL", "Non-current liabilities", Some("EL")),
    ("EL.NCL.BORR", "Borrowings (non-current)", Some("EL.NCL")),
    ("EL.NCL.LEASE", "Lease liabilities (non-current)", Some("EL.NCL")),
    ("EL.NCL.PROV", "Provisions (non-current)", Some("EL.NCL")),
    ("EL.NCL.DTL", "Deferred tax liabilities (net)", Some("EL.NCL")),
    ("EL.NCL.OTH", "Other non-current liabilities", Some("EL.NCL")),
    ("EL.CL", "Current liabilities", Some("EL")),
    ("EL.CL.BORR", "Borrowings (current)", Some("EL.CL")),
    ("EL.CL.LEASE", "Lease liabilities (current)", Some("EL.CL")),
    ("EL.CL.TP", "Trade payables", Some("EL.CL")),
    ("EL.CL.TP.MSME", "Total outstanding dues of micro and small enterprises", Some("EL.CL.TP")),
    ("EL.CL.TP.OTH", "Total outstanding dues of others", Some("EL.CL.TP")),
    ("EL.CL.FIN", "Other financial liabilities (current)", Some("EL.CL")),
    ("EL.CL.OTH", "Other current liabilities", Some("EL.CL")),
    ("EL.CL.PROV", "Provisions (current)", Some("EL.CL")),
    ("EL.CL.TAX", "Current tax liabilities (net)", Some("EL.CL")),
    ("PL", "Profit for the period", None),
    ("PL.REV", "Revenue from operations", Some("PL")),
    ("PL.OI", "Other income", Some("PL")),
    ("PL.MAT", "Cost of materials consumed", Some("PL")),
    ("PL.PUR", "Purchases of stock-in-trade", Some("PL")),
    ("PL.CHG", "Changes in inventories of finished goods, work-in-progress and stock-in-trade", Some("PL")),
    ("PL.EMP", "Employee benefits expense", Some("PL")),
    ("PL.FIN", "Finance costs", Some("PL")),
    ("PL.DEP", "Depreciation and amortisation expense", Some("PL")),
    ("PL.OTH", "Other expenses", Some("PL")),
    ("PL.EXC", "Exceptional items", Some("PL")),
    ("PL.TAX", "Tax expense", Some("PL")),
    ("PL.TAX.CUR", "Current tax", Some("PL.TAX")),
    ("PL.TAX.DEF", "Deferred tax", Some("PL.TAX")),
    ("OCI", "Other comprehensive income", None),
    ("OCI.NR", "Items that will not be reclassified to profit or loss", Some("OCI")),
    ("OCI.NR.TAX", "Income tax relating to items that will not be reclassified to profit or loss", Some("OCI.NR")),
    ("OCI.R", "Items that will be reclassified to profit or loss", Some("OCI")),
    ("OCI.R.TAX", "Income tax relating to items that will be reclassified to profit or loss", Some("OCI.R")),
];

/// Statement version with the Division II nodes and the given account assignments (STA-060).
pub fn division_ii(assignments: Vec<StatementAssignment>) -> StatementVersion {
    StatementVersion {
        nodes: NODES
            .iter()
            .map(|(id, text, parent)| StatementNode { id: (*id).to_string(), text: (*text).to_string(), parent: parent.map(str::to_string) })
            .collect(),
        assignments,
    }
}

fn amount(rows: &[StatementRow], node: &str) -> Decimal {
    rows.iter().find(|r| r.node == node).map_or(Decimal::ZERO, |r| r.amount)
}

/// Totals of the balance sheet: assets (debit positive), equity and liabilities and the
/// profit of the period (credit positive), amounts on no node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BalanceCheck {
    pub assets: Decimal,
    pub equity_liabilities: Decimal,
    pub profit: Decimal,
    pub not_assigned: Decimal,
    pub not_assigned_accounts: Vec<String>,
    pub balanced: bool,
}

/// Balance check of a Division II statement (STA-060): assets equal equity, liabilities and
/// the period's profit, and every balance has a node.
pub fn balance_check(rows: &[StatementRow]) -> BalanceCheck {
    let assets = amount(rows, "A");
    let equity_liabilities = -amount(rows, "EL");
    let profit = -amount(rows, "PL");
    let na = rows.iter().find(|r| r.node == NOT_ASSIGNED);
    let not_assigned = na.map_or(Decimal::ZERO, |r| r.amount);
    let not_assigned_accounts: Vec<String> =
        na.map(|r| r.items.iter().map(|i| i.0.clone()).collect::<BTreeSet<String>>().into_iter().collect()).unwrap_or_default();
    // Other comprehensive income booked on income-statement accounts closes to equity too.
    let oci = -amount(rows, "OCI");
    let balanced = assets == equity_liabilities + profit + oci && not_assigned_accounts.is_empty();
    BalanceCheck { assets, equity_liabilities, profit, not_assigned, not_assigned_accounts, balanced }
}

/// Division II statement of a fiscal year to a date with its balance check.
pub fn statement(cfg: &Config, st: &State, version: &str, year: i32, to: Date) -> Result<(Vec<StatementRow>, BalanceCheck), Vec<String>> {
    let rows = financial_statement(cfg, st, version, year, to)?;
    let check = balance_check(&rows);
    Ok((rows, check))
}

/// Turnover from which the larger presentation units apply: 100 crore rupees.
const LARGE_TURNOVER: i64 = 1_000_000_000;

/// Units Schedule III allows for a turnover: below 100 crore hundreds, thousands, lakhs or
/// millions; from 100 crore lakhs, millions or crores (STA-063).
pub fn allowed_units(turnover: Decimal) -> &'static [i64] {
    if turnover < Decimal::from(LARGE_TURNOVER) {
        &[100, 1_000, 100_000, 1_000_000]
    } else {
        &[100_000, 1_000_000, 10_000_000]
    }
}

/// Presentation in a rounding unit with the given decimals (STA-063): each node rounded on
/// its own; liabilities, equity and income shown positive. The unit must be one Schedule III
/// allows for the company's turnover (`allowed_units`); another is refused. Unit zero gives
/// the working figures in rupees, unrounded.
pub fn present(rows: &[StatementRow], turnover: Decimal, unit: Decimal, dp: u32) -> Result<Vec<(String, Decimal)>, String> {
    if !unit.is_zero() && !allowed_units(turnover).iter().any(|u| Decimal::from(*u) == unit) {
        return Err(format!("presentation unit {unit} is not allowed for a turnover of {turnover}"));
    }
    Ok(rows
        .iter()
        .map(|r| {
            let sign = if r.node.starts_with("EL") || r.node.starts_with("PL") { -Decimal::ONE } else { Decimal::ONE };
            let v = if unit.is_zero() { r.amount } else { div(r.amount * sign, unit).unwrap_or_default() };
            (r.node.clone(), round_to(v, dp))
        })
        .collect())
}

/// A partner item open at a key date: posted on or before it and cleared after it or not at
/// all.
pub(crate) fn open_at(cfg: &Config, st: &State, kind: AccountKind, key_date: Date) -> Vec<(ItemRef, Document, Line)> {
    let mut out = Vec::new();
    for d in st.documents.values().filter(|d| d.date <= key_date) {
        for l in &d.lines {
            if !l.open_item || cfg.accounts.get(&l.account).is_none_or(|a| a.kind != kind) {
                continue;
            }
            let it = ItemRef { document: d.number.clone(), line: l.no };
            let open = st.open.contains(&it) || st.cleared.get(&it).is_some_and(|(_, on)| *on > key_date);
            if open {
                out.push((it, d.clone(), l.clone()));
            }
        }
    }
    out
}

pub(crate) fn disputed(cfg: &Config, l: &Line) -> bool {
    l.reason.as_deref().and_then(|r| cfg.difference_reasons.get(r)).is_some_and(|r| r.disputed)
}

/// Receivable ageing class: disputed or not and the credit class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReceivableClass {
    pub disputed: bool,
    pub credit: CreditClass,
}

/// Ageing columns: not due, then by time past the due date.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ageing {
    pub not_due: Decimal,
    /// Receivables: under 6 months, 6 months to 1 year, 1-2, 2-3, over 3 years.
    /// Payables: under 1 year, 1-2, 2-3, over 3 years.
    pub buckets: Vec<Decimal>,
    pub total: Decimal,
}

fn add_to(a: &mut Ageing, n: usize, due: Date, key_date: Date, amount: Decimal, edges: &[u32]) {
    if a.buckets.len() != n {
        a.buckets = vec![Decimal::ZERO; n];
    }
    a.total += amount;
    if due >= key_date {
        a.not_due += amount;
        return;
    }
    let idx = edges.iter().position(|m| key_date <= due.add_months(*m, None)).unwrap_or(edges.len());
    if let Some(b) = a.buckets.get_mut(idx) {
        *b += amount;
    }
}

/// Trade receivables ageing at a key date from the due date (STA-064): customer open items
/// (down payments apart), by dispute and credit class; company currency.
pub fn receivables_ageing(cfg: &Config, st: &State, key_date: Date) -> BTreeMap<ReceivableClass, Ageing> {
    let mut out: BTreeMap<ReceivableClass, Ageing> = BTreeMap::new();
    for (_, d, l) in open_at(cfg, st, AccountKind::Customer, key_date) {
        if l.special.is_some() || l.noted.is_some() {
            continue;
        }
        let credit = l.partner.as_deref().and_then(|p| cfg.statutory.receivable_class.get(p)).copied().unwrap_or_default();
        let class = ReceivableClass { disputed: disputed(cfg, &l), credit };
        let due = due_of(cfg, st, &d, &l);
        add_to(out.entry(class).or_default(), 5, due, key_date, l.local, &[6, 12, 24, 36]);
    }
    out
}

/// Payables ageing class: MSME or other, disputed or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PayableClass {
    pub msme: bool,
    pub disputed: bool,
}

/// Trade payables ageing at a key date from the due date (STA-065): vendor open items (down
/// payments apart), MSME (micro and small, traders apart) or others, disputed or not; credit positive.
pub fn payables_ageing(cfg: &Config, st: &State, key_date: Date) -> BTreeMap<PayableClass, Ageing> {
    let mut out: BTreeMap<PayableClass, Ageing> = BTreeMap::new();
    for (_, d, l) in open_at(cfg, st, AccountKind::Vendor, key_date) {
        if l.special.is_some() || l.noted.is_some() {
            continue;
        }
        let msme = l.partner.as_deref().is_some_and(|p| super::msme::covered(cfg, p).is_some());
        let class = PayableClass { msme, disputed: disputed(cfg, &l) };
        let due = due_of(cfg, st, &d, &l);
        add_to(out.entry(class).or_default(), 4, due, key_date, -l.local, &[12, 24, 36]);
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ratio {
    pub name: &'static str,
    pub current: Option<Decimal>,
    pub previous: Option<Decimal>,
    /// Change in % of the previous ratio.
    pub change_pct: Option<Decimal>,
    /// Change over 25 %: the reason must be disclosed.
    pub explain: bool,
}

fn quotient(n: Decimal, d: Decimal) -> Option<Decimal> {
    if d.is_zero() {
        return None;
    }
    div(n, d).ok().map(|x| round_to(x, 2))
}

/// Income from investments and the funds invested in them at the start and end of a year,
/// for the return on investment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InvestmentReturn {
    pub income: Decimal,
    pub opening: Decimal,
    pub closing: Decimal,
}

/// Figures the ratios need that the statement does not hold, per year.
#[derive(Clone, Copy, Debug, Default)]
pub struct RatioYear<'a> {
    /// Net credit purchases; none = purchases from the statement (materials, purchased goods
    /// and other expenses).
    pub credit_purchases: Option<Decimal>,
    /// Investment income and invested funds; none = no return on investment.
    pub investment: Option<InvestmentReturn>,
    /// Statement at the start of the year (the closing statement of the year before), for the
    /// averages; none = the closing balance alone.
    pub opening: Option<&'a [StatementRow]>,
}

fn half(x: Decimal) -> Decimal {
    div(x, Decimal::TWO).unwrap_or_default()
}

fn ratio_values(rows: &[StatementRow], year: &RatioYear) -> Vec<(&'static str, Option<Decimal>)> {
    let a = |n: &str| amount(rows, n);
    let equity = -(a("EL.EQ") + a("PL"));
    let profit = -a("PL");
    let revenue = -a("PL.REV");
    let debt = -(a("EL.NCL.BORR") + a("EL.CL.BORR") + a("EL.NCL.LEASE") + a("EL.CL.LEASE"));
    let purchases = year.credit_purchases.unwrap_or_else(|| a("PL.MAT") + a("PL.PUR") + a("PL.OTH"));
    let cogs = a("PL.MAT") + a("PL.PUR") + a("PL.CHG");
    let capital_employed = equity + debt - a("A.NC.DTA") + -a("EL.NCL.DTL");
    let ebit = profit + a("PL.TAX") + a("PL.FIN");
    // Average trade payables: opening and closing, or the closing alone without an opening.
    let payables = -a("EL.CL.TP");
    let avg_payables = match year.opening {
        Some(o) => half(payables + -amount(o, "EL.CL.TP")),
        None => payables,
    };
    let roi = year.investment.and_then(|i| quotient(i.income * Decimal::ONE_HUNDRED, half(i.opening + i.closing)));
    vec![
        ("Current ratio", quotient(a("A.C"), -a("EL.CL"))),
        ("Debt-equity ratio", quotient(debt, equity)),
        ("Debt service coverage ratio", quotient(profit + a("PL.DEP") + a("PL.FIN"), a("PL.FIN") - (a("EL.CL.BORR") + a("EL.CL.LEASE")))),
        ("Return on equity", quotient(profit * Decimal::ONE_HUNDRED, equity)),
        ("Inventory turnover ratio", quotient(cogs, a("A.C.INV"))),
        ("Trade receivables turnover ratio", quotient(revenue, a("A.C.TR"))),
        ("Trade payables turnover ratio", quotient(purchases, avg_payables)),
        ("Net capital turnover ratio", quotient(revenue, a("A.C") + a("EL.CL"))),
        ("Net profit ratio", quotient(profit * Decimal::ONE_HUNDRED, revenue)),
        ("Return on capital employed", quotient(ebit * Decimal::ONE_HUNDRED, capital_employed)),
        ("Return on investment", roi),
    ]
}

/// The eleven ratios Division II asks for, this year against the previous one, with the 25 %
/// flag (STA-067). Trade payables turnover is net purchases over average trade payables
/// (this year's average from the two statements; the previous year's from its closing
/// balance alone); return on investment needs the investment figures and is empty here (see
/// `ratios_with`).
pub fn ratios(current: &[StatementRow], previous: &[StatementRow]) -> Vec<Ratio> {
    let cur = RatioYear { opening: Some(previous), ..RatioYear::default() };
    ratios_with(current, previous, &cur, &RatioYear::default())
}

/// The ratios with the figures the statement does not hold, per year: net credit purchases
/// (the guidance note's numerator of trade payables turnover), the opening statement for the
/// averages and the investment income and funds for the return on investment (income over
/// average invested funds, in %).
pub fn ratios_with(current: &[StatementRow], previous: &[StatementRow], cur_year: &RatioYear, prev_year: &RatioYear) -> Vec<Ratio> {
    let prev = ratio_values(previous, prev_year);
    ratio_values(current, cur_year)
        .into_iter()
        .map(|(name, cur)| {
            let p = prev.iter().find(|x| x.0 == name).and_then(|x| x.1);
            let change_pct = match (cur, p) {
                (Some(c), Some(p)) if !p.is_zero() => mul(c - p, Decimal::ONE_HUNDRED).and_then(|x| div(x, p.abs())).ok().map(|x| round_to(x, 2)),
                _ => None,
            };
            let explain = change_pct.is_some_and(|c| c.abs() > Decimal::new(25, 0));
            Ratio { name, current: cur, previous: p, change_pct, explain }
        })
        .collect()
}

/// A node with this year's and the previous year's amount (debit positive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparativeRow {
    pub node: String,
    pub text: String,
    pub level: usize,
    pub current: Decimal,
    pub previous: Decimal,
}

/// The statement at two key dates side by side, each of its own fiscal year (STA-062): the
/// nodes in the order of the version; amounts not assigned to a node in either year last.
pub fn comparative(cfg: &Config, st: &State, version: &str, current: (i32, Date), previous: (i32, Date)) -> Result<Vec<ComparativeRow>, Vec<String>> {
    let cur = financial_statement(cfg, st, version, current.0, current.1)?;
    let prev = financial_statement(cfg, st, version, previous.0, previous.1)?;
    let mut out: Vec<ComparativeRow> = cur
        .iter()
        .map(|r| ComparativeRow { node: r.node.clone(), text: r.text.clone(), level: r.level, current: r.amount, previous: amount(&prev, &r.node) })
        .collect();
    if let Some(r) = prev.iter().find(|r| r.node == NOT_ASSIGNED && !out.iter().any(|o| o.node == NOT_ASSIGNED)) {
        out.push(ComparativeRow { node: r.node.clone(), text: r.text.clone(), level: r.level, current: Decimal::ZERO, previous: r.amount });
    }
    Ok(out)
}
