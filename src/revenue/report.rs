//! Reports for the Ind AS 115 disclosures: billing vs recognised revenue per contract,
//! remaining performance obligations with time bands, contract balance movements, and
//! revenue disaggregated by timing and account.

use super::calc::{add_months, billed, months_between, total_allocated};
use super::*;

/// Billing vs recognised revenue of a contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconciliation {
    pub contract: String,
    /// Billed so far (clearing account, including billings not yet taken over by a run).
    pub billed: Decimal,
    /// Billed and taken over by runs.
    pub billed_posted: Decimal,
    /// Of the billings: non-cash consideration received at fair value.
    pub non_cash: Decimal,
    /// Consideration earned (agent items at their gross price).
    pub recognised: Decimal,
    /// Of which supplier cost of agent items passed to the agent clearing account (revenue is
    /// `recognised - agent_costs`).
    pub agent_costs: Decimal,
    pub financing_expense: Decimal,
    pub financing_income: Decimal,
    pub contract_asset: Decimal,
    pub contract_liability: Decimal,
    /// Down payments received on the contract's orders and not yet settled by an invoice
    /// (company currency, without the tax on the advance): a contract liability as well.
    pub advances: Decimal,
    /// One net position per contract (Ind AS 115.105-106): contract asset less advances, or
    /// contract liability plus advances.
    pub net_asset: Decimal,
    pub net_liability: Decimal,
}

/// Advance (net of its tax) and the sales order of a down-payment item.
fn advance_of(st: &State, it: &ItemRef) -> Option<(String, Decimal)> {
    let x = st.sales.dp_items.get(it)?;
    let tax: Decimal = x.tax.iter().map(|t| t.2).sum();
    Some((x.order.clone(), x.local - tax))
}

/// Down-payment effects of one document (+ received, - settled by an invoice), by order.
fn advance_effects(st: &State, d: &Document) -> Vec<(String, Decimal)> {
    use crate::sales::SalesRecord;
    let (rec, number, sign) = match d.reverses.as_ref().and_then(|r| st.documents.get(r)) {
        Some(orig) => (orig.sales.as_deref(), orig.number.as_str(), Decimal::NEGATIVE_ONE),
        None => (d.sales.as_deref(), d.number.as_str(), Decimal::ONE),
    };
    match rec {
        Some(SalesRecord::DownPayment(dp)) => {
            advance_of(st, &ItemRef { document: number.to_string(), line: dp.line }).map(|(o, v)| vec![(o, sign * v)]).unwrap_or_default()
        }
        Some(SalesRecord::Billing(b)) => b.dp_settled.iter().filter_map(|it| advance_of(st, it)).map(|(o, v)| (o, -sign * v)).collect(),
        _ => Vec::new(),
    }
}

/// Advances of each contract open after the documents whose posting date passes `upto`.
pub fn advances(st: &State, upto: impl Fn(Date) -> bool) -> BTreeMap<String, Decimal> {
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if !upto(d.date) {
            continue;
        }
        for (order, v) in advance_effects(st, d) {
            if let Some(c) = st.contracts.order_contract(&order) {
                *out.entry(c.to_string()).or_default() += v;
            }
        }
    }
    out
}

pub fn reconciliation(cfg: &Config, st: &State) -> R<Vec<Reconciliation>> {
    let adv = advances(st, |_| true);
    let mut out = Vec::new();
    for (id, c) in &st.contracts.contracts {
        let a = adv.get(id).copied().unwrap_or_default();
        let net = c.asset - c.liability - a;
        out.push(Reconciliation {
            contract: id.clone(),
            billed: billed(cfg, st, id)?.0,
            billed_posted: c.billed.0,
            non_cash: c.non_cash,
            recognised: c.revenue_total(),
            agent_costs: c.agent.values().copied().sum(),
            financing_expense: c.financing_expense,
            financing_income: c.financing_income,
            contract_asset: c.asset,
            contract_liability: c.liability,
            advances: a,
            net_asset: net.max(Decimal::ZERO),
            net_liability: (-net).max(Decimal::ZERO),
        });
    }
    Ok(out)
}

/// Transaction price allocated to the unsatisfied part of an obligation, split into what is
/// expected within a year of the report date and later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remaining {
    pub contract: String,
    pub obligation: String,
    pub remaining: Decimal,
    pub within_year: Decimal,
    pub later: Decimal,
}

/// Amounts in the contract currency (the company currency unless the contract is in the
/// customer's currency, REV-018).
pub fn remaining(cfg: &Config, st: &State, date: Date) -> R<Vec<Remaining>> {
    let mut out = Vec::new();
    for (id, c) in &st.contracts.contracts {
        if c.terminated {
            continue;
        }
        let dp = super::fx::contract_decimals(cfg, &c.contract)?;
        let total = total_allocated(cfg, st, c)?;
        for o in &c.contract.obligations {
            let rem = total.get(&o.id).copied().unwrap_or_default() - super::fx::recognised(cfg, c, &o.id);
            if rem.is_zero() {
                continue;
            }
            let horizon = add_months(date, 12);
            let within = match (&o.method, o.expected_end) {
                (_, Some(e)) => {
                    if e <= horizon {
                        rem
                    } else {
                        Decimal::ZERO
                    }
                }
                (Method::Time { start, months }, None) => {
                    let end = add_months(*start, *months);
                    let left = months_between(date, end).max(0);
                    if left <= 12 {
                        rem
                    } else {
                        round_to(rem * Decimal::from(12) / Decimal::from(left), dp)
                    }
                }
                _ => Decimal::ZERO,
            };
            out.push(Remaining { contract: id.clone(), obligation: o.id.clone(), remaining: rem, within_year: within, later: rem - within });
        }
    }
    Ok(out)
}

/// Movement of a contract's balances over a period (Ind AS 115.116-118).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Movement {
    pub contract: String,
    pub opening_asset: Decimal,
    pub opening_liability: Decimal,
    pub revenue: Decimal,
    pub billed: Decimal,
    /// Revenue of the period that was in the opening contract liability.
    pub from_opening_liability: Decimal,
    pub closing_asset: Decimal,
    pub closing_liability: Decimal,
    /// Down payments of the contract's orders open at the start and at the end of the period
    /// (contract liabilities outside the contract position until an invoice settles them).
    pub opening_advances: Decimal,
    pub closing_advances: Decimal,
}

pub fn movements(st: &State, from: Date, to: Date) -> Vec<Movement> {
    let before = advances(st, |d| d < from);
    let at_end = advances(st, |d| d <= to);
    let mut out = Vec::new();
    for (id, c) in &st.contracts.contracts {
        let mut m = Movement {
            contract: id.clone(),
            opening_advances: before.get(id).copied().unwrap_or_default(),
            closing_advances: at_end.get(id).copied().unwrap_or_default(),
            ..Movement::default()
        };
        for (d, e) in &c.history {
            if *d < from {
                m.opening_asset += e.asset;
                m.opening_liability += e.liability;
            } else if *d <= to {
                m.revenue += e.revenue.iter().map(|x| x.1).sum::<Decimal>();
                m.billed += e.billed.0;
            }
            if *d <= to {
                m.closing_asset += e.asset;
                m.closing_liability += e.liability;
            }
        }
        m.from_opening_liability = m.revenue.max(Decimal::ZERO).min(m.opening_liability);
        out.push(m);
    }
    out
}

/// Revenue of a period by timing of transfer and revenue account.
pub fn disaggregation(st: &State, from: Date, to: Date) -> BTreeMap<(&'static str, String), Decimal> {
    let mut out = BTreeMap::new();
    for c in st.contracts.contracts.values() {
        for (d, e) in &c.history {
            if *d < from || *d > to {
                continue;
            }
            for (o, v) in &super::agent::net_revenue(e) {
                let Some(ob) = c.contract.obligations.iter().find(|x| &x.id == o) else { continue };
                let timing = match ob.method {
                    Method::PointInTime { .. } => "point in time",
                    _ => "over time",
                };
                *out.entry((timing, ob.revenue_account.clone())).or_default() += *v;
            }
        }
    }
    out
}
