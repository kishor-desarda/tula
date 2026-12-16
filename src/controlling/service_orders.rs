//! Service orders in controlling (SRV-029): when a controlling order master carries the number
//! of a service order, the costs posted to the service order (spare parts, labour, external
//! services, expenses) are also values of that controlling order on their cost types. The
//! order is then settled in controlling like any order, for example to a profitability segment
//! or a cost centre with the internal settlement element, which has no ledger effect; the
//! service module's own settlement keeps the ledger (cost of services, provision, goodwill).
//! Without such an order master nothing changes.

use super::*;

/// Give the cost-element lines of a service order's cost posting the controlling order of the
/// same number (lines that already carry a cost object keep it).
pub(crate) fn derive(cfg: &Config, d: &mut Draft) {
    let Some(crate::service::ServiceRecord::Cost(rec)) = d.service.as_ref() else { return };
    if !cfg.controlling.orders.contains_key(&rec.order) {
        return;
    }
    let order = rec.order.clone();
    for l in &mut d.lines {
        if l.controlling.as_ref().is_some_and(|c| !c.is_empty()) || l.assignment.as_deref() != Some(order.as_str()) {
            continue;
        }
        if cfg.controlling.cost_elements.get(&l.account).is_some_and(|e| !e.category.secondary()) {
            l.controlling = Some(ControllingAssign::order(&order));
        }
    }
}
