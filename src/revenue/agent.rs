//! Principal or agent (Ind AS 115.B34-B38): an obligation the company only arranges (bought-out
//! instruments or drives the supplier ships straight to the mill) is an agent item. The
//! customer is billed the full price and the supplier's invoice is debited to an agent clearing
//! account; when the obligation is satisfied the run credits the supplier's cost to that
//! clearing account and only the rest (the commission) to the obligation's revenue account.
//!
//! The contract position is unchanged: the consideration of the agent item is earned as it is
//! satisfied (the customer owes it), so contract asset and liability are as for a principal
//! item; only the split between revenue and the clearing account differs.

use super::calc::progress;
use super::*;

/// The supplier side of an agent item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentItem {
    /// What the company owes the supplier for the arranged goods or services (company
    /// currency, without recoverable tax).
    pub supplier_cost: Decimal,
    /// Agent clearing account the supplier's invoice is debited to.
    pub account: String,
}

pub(crate) fn validate(o: &Obligation) -> R<()> {
    if let Some(a) = &o.agent {
        if a.supplier_cost < Decimal::ZERO {
            return Err(Rejection::NotPositive("supplier cost"));
        }
        if a.account.is_empty() {
            return Err(err(RevenueRejection::NotConfigured("agent clearing account")));
        }
    }
    Ok(())
}

/// Progress that drives the costs of an obligation (agent supplier cost, deferred cost of
/// goods): frozen with its revenue (issue #101). A terminated contract keeps the progress
/// reached at the termination; after a prospective modification the progress does not fall
/// below the progress then (revenue stays at the base until it is passed).
pub(crate) fn cost_progress(st: &State, cs: &ContractState, o: &Obligation, date: Date) -> Decimal {
    let q = cs.bases.get(&o.id).map(|b| b.1).unwrap_or_default();
    let p = if cs.terminated { q } else { progress(st, cs, o, date).max(q) };
    p.clamp(Decimal::ZERO, Decimal::ONE)
}

/// Supplier cost of an agent obligation passed through so far (target at the date): the cost in
/// proportion to the obligation's progress (frozen with its revenue); unchanged while
/// collection is not probable.
pub(crate) fn cost_target(cfg: &Config, st: &State, cs: &ContractState, o: &Obligation, date: Date) -> R<Decimal> {
    let Some(a) = &o.agent else { return Ok(Decimal::ZERO) };
    let done = cs.agent.get(&o.id).copied().unwrap_or_default();
    if !cs.contract.collectable {
        return Ok(done);
    }
    let dp = decimals(cfg, &cfg.local_currency)?;
    let p = cost_progress(st, cs, o, date);
    Ok(round_to(a.supplier_cost.checked_mul(p).ok_or(Rejection::Overflow)?, dp))
}

/// Revenue of a run entry net of the supplier cost passed through for agent items, by
/// obligation (the commission for agent items; the revenue itself for the others). An
/// obligation with a supplier cost change but no revenue change still gets its line, so the
/// run stays balanced.
pub fn net_revenue(e: &RunEntry) -> Vec<(String, Decimal)> {
    let agent = |o: &String| e.agent.iter().filter(|x| &x.0 == o).map(|x| x.1).sum::<Decimal>();
    let mut out: Vec<(String, Decimal)> = e.revenue.iter().map(|(o, v)| (o.clone(), *v - agent(o))).collect();
    for (o, _) in &e.agent {
        if !out.iter().any(|x| &x.0 == o) {
            out.push((o.clone(), -agent(o)));
        }
    }
    out
}
