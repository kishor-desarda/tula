//! Batches in production (PLN-106, build decision 33) for batch-valued materials
//! (`mm.split` with batch valuation: every batch is a valuation record `<plant>#<batch>`).
//!
//! * Issue against a reservation from a batch: the batch named, else batch determination:
//!   the first batch, in ascending batch number (first in, first out), whose stock covers the
//!   quantity; a quantity no single batch covers is refused (issue it per batch). The issue
//!   posts like every component issue (stock of the batch to the order, at the batch's
//!   price) and updates the reservation.
//! * Receipt of the order's material into a new or existing batch: valued like the plant
//!   receipt (the batch record's standard price under standard price control, else the
//!   order's standard), crediting the order; for orders on plant stock.

use super::*;
use crate::controlling::production::{self as prod, ComponentMovement};
use crate::controlling::{ControllingAssign, ControllingEvent, ControllingKind, ControllingRecord, ControllingRequest};
use crate::valuation::{real_plant, type_key, valuation_type};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchIssue {
    pub order: String,
    pub date: Date,
    /// Reservation item.
    pub item: u32,
    pub quantity: Decimal,
    /// Default: batch determination.
    #[serde(default)]
    pub batch: Option<String>,
    #[serde(default)]
    pub final_issue: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchReceipt {
    pub order: String,
    pub date: Date,
    pub quantity: Decimal,
    pub batch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatchRequest {
    Issue(BatchIssue),
    Receive(BatchReceipt),
}

fn batch_valued(cfg: &Config, material: &str) -> bool {
    cfg.inventory.split.get(material).is_some_and(|s| s.batch)
}

/// Batch determination: the first batch (ascending number) in the plant whose stock covers
/// the quantity.
pub fn determine(st: &State, material: &str, plant: &str, quantity: Decimal) -> Option<String> {
    st.stock
        .iter()
        .filter(|((m, k), b)| m == material && real_plant(k) == plant && !k.contains('|') && b.quantity >= quantity)
        .filter_map(|((_, k), _)| valuation_type(k).map(str::to_string))
        .min()
}

pub(crate) fn build(cfg: &Config, st: &State, r: &BatchRequest) -> R<Draft> {
    match r {
        BatchRequest::Issue(x) => issue(cfg, st, x),
        BatchRequest::Receive(x) => receive(cfg, st, x),
    }
}

fn check_quantity(q: Decimal) -> R<()> {
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if q > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    Ok(())
}

fn issue(cfg: &Config, st: &State, x: &BatchIssue) -> R<Draft> {
    check_quantity(x.quantity)?;
    let plan = st.planning.orders.get(&x.order).ok_or_else(|| rule(&x.order, "unknown production order"))?;
    let res = plan.reservations.iter().find(|r| r.item == x.item).ok_or_else(|| rule(&x.order, format!("unknown reservation item {}", x.item)))?;
    if res.final_issue {
        return Err(rule(&x.order, format!("reservation item {} is closed by its final issue", res.item)));
    }
    if !batch_valued(cfg, &res.material) {
        return Err(rule(&res.material, "the material is not managed in batches"));
    }
    let batch = match &x.batch {
        Some(b) if !b.trim().is_empty() => b.clone(),
        Some(_) => return Err(rule(&x.order, "batch missing")),
        None => determine(st, &res.material, &plan.plant, x.quantity)
            .ok_or_else(|| rule(&res.material, format!("no batch covers {}", x.quantity.normalize())))?,
    };
    let m = ComponentMovement {
        order: x.order.clone(),
        date: x.date,
        material: res.material.clone(),
        plant: type_key(&plan.plant, &batch),
        quantity: x.quantity,
    };
    let mut d = crate::controlling::post(cfg, st, &ControllingRequest::Issue(m))?;
    let event = order::ProductionEvent::Withdrawn { order: x.order.clone(), item: res.item, quantity: x.quantity, final_issue: x.final_issue };
    d.planning = Some(Box::new(PlanningRecord { production: vec![event], next: st.planning.next, ..Default::default() }));
    d.text = format!("Issue {} batch {batch} x {} order {}", res.material, x.quantity.normalize(), x.order);
    Ok(d)
}

fn receive(cfg: &Config, st: &State, x: &BatchReceipt) -> R<Draft> {
    check_quantity(x.quantity)?;
    let plan = st.planning.orders.get(&x.order).ok_or_else(|| rule(&x.order, "unknown production order"))?;
    if !plan.segment.is_plant() {
        return Err(rule(&x.order, "a batch receipt is for an order on plant stock"));
    }
    if !batch_valued(cfg, &plan.material) {
        return Err(rule(&plan.material, "the material is not managed in batches"));
    }
    if x.batch.trim().is_empty() || x.batch.contains(['#', '|']) {
        return Err(rule(&x.order, "batch missing or invalid"));
    }
    let p = prod::prod(st, &x.order)?;
    let tol = cfg.planning.material(&plan.material, &plan.plant).map(|m| m.over_tolerance_pct).unwrap_or_default();
    let limit = plan.quantity + pct(plan.quantity, tol);
    if p.delivered + x.quantity > limit {
        return Err(rule(
            &x.order,
            format!("receipt of {} above the open {} (tolerance {} %)", x.quantity.normalize(), (limit - p.delivered).normalize(), tol.normalize()),
        ));
    }
    let s = prod::settings(cfg)?;
    let key = type_key(&plan.plant, &x.batch);
    let value = match crate::engine::standard_price(cfg, st, &plan.material, &key) {
        Ok(Some(_)) => None,
        _ => Some(crate::engine::round_to(crate::engine::mul(p.order.standard, x.quantity)?, crate::controlling::dl(cfg)?)),
    };
    let gm = prod::goods_movement(&s.receipt_movement, x.date, &plan.material, &key, x.quantity, value);
    let mut d = prod::order_movement(cfg, st, &x.order, &gm)?;
    let off = d.lines.iter().find(|l| l.role == LineRole::Offsetting).ok_or_else(|| Rejection::Internal("receipt without offsetting line".into()))?;
    if off.controlling.as_ref() != Some(&ControllingAssign::order(&x.order)) {
        return Err(Rejection::Internal("receipt offsetting line without the order".into()));
    }
    let mut rec = ControllingRecord::new(ControllingKind::Movement);
    rec.events.push(ControllingEvent::Delivered { order: x.order.clone(), quantity: x.quantity, local: -off.local, group: -off.group });
    d.controlling = Some(rec);
    d.text = format!("Receipt from order {} {} batch {} x {}", x.order, plan.material, x.batch, x.quantity.normalize());
    Ok(d)
}
