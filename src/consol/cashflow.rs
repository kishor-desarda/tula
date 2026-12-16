//! Consolidated cash flow statement, indirect method (the consolidation spec CON-073,
//! Ind AS 7), derived from two consolidated results: the previous year's and this year's.
//!
//! Each balance-sheet item of the group chart is classified (cash, operating, investing,
//! financing); income and expense items without cash effect name the balance-sheet item they
//! move (depreciation against property, plant and equipment). The flow of an item is the
//! negative of its change, without its translation difference (CON-017) and adjusted by the
//! non-cash income and expense posted against it. Transactions with owners come from the
//! statement of changes in equity ("other" column). Exchange differences on cash are shown on
//! their own line (Ind AS 7.28); what the classification does not explain is reported as
//! `unexplained`.

use super::*;
use serde::{Deserialize, Serialize};

/// Section of the cash flow statement for a group item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CashFlowClass {
    /// Cash and cash equivalents.
    Cash,
    Operating,
    Investing,
    Financing,
    /// Income or expense without cash effect, posted against the named balance-sheet item.
    NonCash(String),
}

/// Section of a cash flow line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CashFlowSection {
    Operating,
    Investing,
    Financing,
}

/// One line of the cash flow statement (inflow positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashFlowLine {
    pub section: CashFlowSection,
    pub item: String,
    pub amount: Decimal,
}

/// The consolidated cash flow statement (inflow positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashFlow {
    pub profit: Decimal,
    /// Non-cash income and expense added back.
    pub non_cash: Decimal,
    pub lines: Vec<CashFlowLine>,
    pub operating: Decimal,
    pub investing: Decimal,
    pub financing: Decimal,
    /// Exchange differences on cash and cash equivalents.
    pub fx_effect: Decimal,
    pub opening_cash: Decimal,
    pub closing_cash: Decimal,
    /// Change in cash not explained by the sections (zero when the chart is fully classified).
    pub unexplained: Decimal,
}

/// Cash flow statement of `current` with `previous` as the opening balance sheet.
pub fn cash_flow(cfg: &ConsConfig, previous: &ConsResult, current: &ConsResult) -> CashFlow {
    let class = |i: &str| cfg.items.get(i).and_then(|x| x.cash_flow.clone());
    let fx = |i: &str| -> Decimal { current.movements.iter().filter(|m| m.item == i).map(|m| m.difference).sum() };
    let mut non_cash = Decimal::ZERO;
    let mut against: BTreeMap<String, Decimal> = BTreeMap::new();
    for r in current.statement.iter().filter(|r| r.kind.is_pl()) {
        if let Some(CashFlowClass::NonCash(b)) = class(&r.item) {
            non_cash += r.total;
            *against.entry(b).or_default() += r.total;
        }
    }
    // Amounts the deconsolidation of disposed units removed (assets, liabilities, NCI): not a
    // movement of the item; shown as cash disposed and as the disposal (CON-059).
    let disposed: BTreeSet<&str> = current.disposals.iter().map(|d| d.unit.as_str()).collect();
    let mut removed: BTreeMap<String, Decimal> = BTreeMap::new();
    for (k, v) in current.values.iter().filter(|(k, _)| k.0 == Level::Divestiture && disposed.contains(k.1.as_str())) {
        let kind = cfg.items.get(&k.2).map(|i| i.kind);
        if matches!(kind, Some(ItemKind::Asset | ItemKind::Liability)) || k.2 == cfg.special.nci {
            *removed.entry(k.2.clone()).or_default() += *v;
        }
    }
    let out = |i: &str| removed.get(i).copied().unwrap_or_default();
    let mut items: BTreeSet<String> = BTreeSet::new();
    items.extend(previous.statement.iter().filter(|r| matches!(r.kind, ItemKind::Asset | ItemKind::Liability)).map(|r| r.item.clone()));
    items.extend(current.statement.iter().filter(|r| matches!(r.kind, ItemKind::Asset | ItemKind::Liability)).map(|r| r.item.clone()));
    let (mut opening_cash, mut closing_cash, mut fx_effect) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut lines = Vec::new();
    let mut cash_disposed = Decimal::ZERO;
    for item in items {
        let (open, close) = (previous.total(&item), current.total(&item));
        let section = match class(&item) {
            Some(CashFlowClass::Cash) => {
                opening_cash += open;
                closing_cash += close;
                fx_effect += fx(&item);
                cash_disposed += out(&item);
                continue;
            }
            Some(CashFlowClass::Operating) => CashFlowSection::Operating,
            Some(CashFlowClass::Investing) => CashFlowSection::Investing,
            Some(CashFlowClass::Financing) => CashFlowSection::Financing,
            _ => continue,
        };
        let amount = -(close - out(&item) - open - fx(&item) + against.get(&item).copied().unwrap_or_default());
        if !amount.is_zero() {
            lines.push(CashFlowLine { section, item, amount });
        }
    }
    // Transactions with owners: the "other" column of the statement of changes in equity.
    for e in &current.equity_changes {
        // A disposed unit's NCI leaves with the unit, not as a transaction with owners.
        let amount = e.other + out(&e.item);
        if !amount.is_zero() {
            lines.push(CashFlowLine { section: CashFlowSection::Financing, item: e.item.clone(), amount });
        }
    }
    if !removed.is_empty() {
        let names: Vec<&str> = disposed.iter().copied().collect();
        let item = format!("disposal of {}", names.join(", "));
        let total: Decimal = removed.values().copied().sum();
        lines.push(CashFlowLine { section: CashFlowSection::Investing, item, amount: -total });
        if let Some(cash) = cfg.items.iter().find(|(_, i)| i.cash_flow == Some(CashFlowClass::Cash)).map(|(k, _)| k.clone()) {
            if !cash_disposed.is_zero() {
                lines.push(CashFlowLine { section: CashFlowSection::Investing, item: cash, amount: cash_disposed });
            }
        }
    }
    let sum = |s: CashFlowSection| lines.iter().filter(|l| l.section == s).map(|l| l.amount).sum::<Decimal>();
    let operating = current.profit + non_cash + sum(CashFlowSection::Operating);
    let (investing, financing) = (sum(CashFlowSection::Investing), sum(CashFlowSection::Financing));
    let unexplained = closing_cash - opening_cash - operating - investing - financing - fx_effect;
    lines.sort_by(|a, b| a.section.cmp(&b.section).then_with(|| a.item.cmp(&b.item)));
    CashFlow { profit: current.profit, non_cash, lines, operating, investing, financing, fx_effect, opening_cash, closing_cash, unexplained }
}
