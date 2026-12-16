//! Settlement-rule generation to a profitability segment (PROJ-113, PROJ-122): two strategies
//! beside those of `master::generate_rules`.
//! - Sales-order item: an element of a customer project settles to the profitability segment of
//!   the sales item assigned to it or to the nearest billing element above it (characteristics
//!   customer, material, sales order and item), so the contract's costs meet its revenue in
//!   profitability (the reference settles to the sales-order item, which passes its values on to
//!   profitability; the kernel settles to the item's segment directly).
//! - Fixed segment: every element settles to one given segment.
//!
//! Like `generate_rules`, only account-assignment elements without a rule are given one
//! (statistical elements excluded); master data is configuration, the caller stores the rules.

use super::*;
use crate::controlling::{Distribution, Receiver, RuleKind, SettleShare};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SegmentStrategy {
    SalesOrderItem,
    Fixed(BTreeMap<String, String>),
}

/// Profitability segment of a sales item: customer, material, sales order and item.
pub fn sales_item_segment(st: &State, order: &str, item: u32) -> Option<BTreeMap<String, String>> {
    let d = st.documents.get(order)?;
    let crate::sales::SalesRecord::Order(o) = d.sales.as_deref()? else { return None };
    let i = o.order.items.iter().find(|i| i.item == item)?;
    Some(
        [("customer", o.order.sold_to.clone()), ("material", i.material.clone()), ("sales_order", order.to_string()), ("item", item.to_string())]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

/// The one sales item assigned to an element (none or several: none).
fn item_of(st: &State, w: &str) -> Option<(String, u32)> {
    let mut found = Vec::new();
    for n in &st.order {
        let Some(crate::sales::SalesRecord::Order(o)) = st.documents.get(n).and_then(|d| d.sales.as_deref()) else { continue };
        for i in o.order.items.iter().filter(|i| i.wbs.as_deref() == Some(w)) {
            found.push((n.clone(), i.item));
        }
    }
    if found.len() == 1 {
        found.pop()
    } else {
        None
    }
}

pub fn generate_segment_rules(cfg: &Config, st: &State, top: &str, strategy: &SegmentStrategy) -> BTreeMap<String, Vec<Distribution>> {
    let rule = |m: BTreeMap<String, String>| Distribution {
        receiver: Receiver::Market(m),
        share: SettleShare::Percent(Decimal::ONE_HUNDRED),
        kind: RuleKind::Periodic,
        from: None,
        to: None,
    };
    let mut out = BTreeMap::new();
    for w in controlling::subtree(cfg, top) {
        let Some(m) = cfg.controlling.projects.get(&w) else { continue };
        if !m.account_assignment || !m.settlement.is_empty() || master::is_statistical(cfg, &w) {
            continue;
        }
        let seg = match strategy {
            SegmentStrategy::Fixed(s) => Some(s.clone()),
            SegmentStrategy::SalesOrderItem => std::iter::once(w.clone())
                .chain(controlling::ancestors(cfg, &w))
                .filter(|x| cfg.controlling.projects.get(x).is_some_and(|e| e.billing))
                .find_map(|x| item_of(st, &x))
                .and_then(|(o, i)| sales_item_segment(st, &o, i)),
        };
        if let Some(s) = seg {
            out.insert(w, vec![rule(s)]);
        }
    }
    out
}
