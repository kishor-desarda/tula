//! Cost of goods of a contract obligation delivered before its revenue (REV-025): a machine
//! dispatched in August whose revenue waits for commissioning in October. The delivery of a
//! contract item whose item type defers the cost posts the goods issue to the deferred cost
//! account (`ContractConfig.deferred_cost`) instead of cost of sales; the run releases it to the
//! obligation's cost-of-sales account (`Obligation.cost_account`) in step with the obligation's
//! progress (frozen with its revenue after a termination), so the margin appears with the revenue.
//!
//! The deferred cost of an obligation is found on the deferred cost account by the sales order
//! (the delivery's assignment) and the material of its items; when two obligations hold items of
//! the same material on the same order, the first one takes the cost.

use super::*;

/// Deferred cost of goods delivered for each obligation with a cost account (company, group
/// currency).
pub fn delivered(cfg: &Config, st: &State, cs: &ContractState) -> BTreeMap<String, (Decimal, Decimal)> {
    let mut out = BTreeMap::new();
    let Some(acc) = cfg.contracts.deferred_cost.as_deref() else { return out };
    let mut owner: BTreeMap<(String, String), String> = BTreeMap::new();
    for o in cs.contract.obligations.iter().filter(|o| o.cost_account.is_some()) {
        for (ord, item) in &o.items {
            if let Some(it) = st.sales.orders.get(ord).and_then(|x| x.items.get(item)) {
                owner.entry((ord.clone(), it.material.clone())).or_insert_with(|| o.id.clone());
            }
        }
    }
    if owner.is_empty() {
        return out;
    }
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        // The contract's own releases are not deliveries.
        let ours = |x: &Document| x.revenue.is_some();
        if ours(d) || d.reverses.as_ref().and_then(|r| st.documents.get(r)).is_some_and(ours) {
            continue;
        }
        for l in d.lines.iter().filter(|l| l.account == acc) {
            let (Some(ord), Some(mat)) = (&l.assignment, &l.material) else { continue };
            if let Some(o) = owner.get(&(ord.clone(), mat.clone())) {
                let x = out.entry(o.clone()).or_insert((Decimal::ZERO, Decimal::ZERO));
                (x.0, x.1) = (x.0 + l.local, x.1 + l.group);
            }
        }
    }
    out
}

/// Deferred cost of an obligation that should be released at a date: in proportion to its
/// progress; unchanged while collection is not probable.
pub(crate) fn release_target(
    cfg: &Config,
    st: &State,
    cs: &ContractState,
    o: &Obligation,
    cost: (Decimal, Decimal),
    date: Date,
) -> R<(Decimal, Decimal)> {
    if !cs.contract.collectable {
        return Ok(cs.cost_released.get(&o.id).copied().unwrap_or_default());
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    let p = super::agent::cost_progress(st, cs, o, date);
    Ok((round_to(cost.0 * p, dl), round_to(cost.1 * p, dg)))
}
