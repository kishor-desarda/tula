//! Receipt into non-valuated sales-order or project stock (PLN-099, build decision 31).
//!
//! With non-valuated object stock (`mm.non_valuated_object_stock`) a production order for a
//! sales-order item or project element receives its material as quantity only: no ledger line,
//! the order is not credited. Its cost stays on the order and is settled in full to the
//! object: to the project element, or, for a sales-order item, to the profitability segment of
//! that item (characteristics `sales_order` = "<order>/<item>" and `product`), by the
//! company's settlement element (`planning.object_settlement_element`, a secondary element)
//! as cost-accounting entries (debit the object, credit the order; profit-centre crossing
//! lines as in every settlement). No variance is computed: the object carries the actual cost.
//! Valuated object stock and plant stock keep the receipt at standard (`order`).
//!
//! Project stock follows the project's own choice where it makes one (PROJ-032, PROJ-035:
//! `ps.project_stock`), else the materials setting; sales-order stock follows the materials
//! setting.

use super::*;
use crate::controlling::{ControllingEntry, ControllingEvent, ControllingKind, ControllingRecord, Obj};
use crate::special_stock::{SpecialAction, SpecialKind as StockKind, SpecialMovement};

/// Whether the stock of an order's object is valuated: the project's choice for a WBS
/// element (PROJ-035), the materials setting for a sales-order item; plant stock always is.
pub(crate) fn object_valuated(cfg: &Config, segment: &Segment) -> bool {
    match segment {
        Segment::Project { wbs } => crate::projects::pstock::valuated(cfg, wbs),
        Segment::SalesOrder { .. } => !cfg.inventory.non_valuated_object_stock,
        _ => true,
    }
}

/// The order receives into non-valuated sales-order or project stock.
pub(crate) fn applies(cfg: &Config, st: &State, order: &str) -> bool {
    st.planning
        .orders
        .get(order)
        .is_some_and(|p| matches!(p.segment, Segment::SalesOrder { .. } | Segment::Project { .. }) && !object_valuated(cfg, &p.segment))
}

fn plan<'a>(st: &'a State, order: &str) -> R<&'a order::OrderPlan> {
    st.planning.orders.get(order).ok_or_else(|| rule(order, "unknown production order"))
}

/// Quantity-only receipt of the order's material into the object's stock.
pub(crate) fn receive(cfg: &Config, st: &State, x: &order::ReceiveOutput) -> R<Draft> {
    let p = plan(st, &x.order)?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let co = crate::controlling::production::prod(st, &x.order)?;
    let s = crate::controlling::production::settings(cfg)?;
    let tol = cfg.planning.material(&p.material, &p.plant).map(|m| m.over_tolerance_pct).unwrap_or_default();
    let limit = p.quantity + pct(p.quantity, tol);
    if co.delivered + x.quantity > limit {
        return Err(rule(
            &p.order,
            format!("receipt of {} above the open {} (tolerance {} %)", x.quantity.normalize(), (limit - co.delivered).normalize(), tol.normalize()),
        ));
    }
    let special = if matches!(p.segment, Segment::SalesOrder { .. }) { StockKind::SalesOrder } else { StockKind::Project };
    let r = SpecialMovement {
        action: SpecialAction::Receipt,
        special,
        owner: p.segment.owner(),
        date: x.date,
        material: p.material.clone(),
        plant: p.plant.clone(),
        quantity: x.quantity,
        movement_type: Some(s.receipt_movement.clone()),
        storage_location: None,
        stock_type: crate::logistics::StockType::default(),
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    };
    let mut d = crate::special_stock::movement_with(cfg, st, &r, false)?;
    if !d.lines.is_empty() {
        return Err(Rejection::Internal("a receipt into non-valuated object stock posted ledger lines".into()));
    }
    let mut rec = ControllingRecord::new(ControllingKind::Movement);
    rec.events.push(ControllingEvent::Delivered { order: p.order.clone(), quantity: x.quantity, local: Decimal::ZERO, group: Decimal::ZERO });
    d.controlling = Some(rec);
    d.text =
        format!("Receipt from order {} {} x {} into non-valuated {} stock {}", p.order, p.material, x.quantity, special.code(), p.segment.owner());
    Ok(d)
}

/// The receiver of the order's cost.
pub fn receiver(p: &order::OrderPlan) -> R<Obj> {
    match &p.segment {
        Segment::Project { wbs } => Ok(Obj::wbs(wbs)),
        Segment::SalesOrder { order, item } => Ok(Obj::Market(
            [("sales_order".to_string(), format!("{order}/{item}")), ("product".to_string(), p.material.clone())].into_iter().collect(),
        )),
        _ => Err(rule(&p.order, "the order is not for a sales-order item or project element")),
    }
}

/// Settlement of the order's whole balance to the sales-order item or project element.
pub(crate) fn settle(cfg: &Config, st: &State, x: &order::OrderDate) -> R<Draft> {
    let p = plan(st, &x.order)?;
    let co = crate::controlling::production::prod(st, &x.order)?;
    if co.delivered.is_zero() && !p.completed {
        return Err(rule(&p.order, "nothing received and not technically complete"));
    }
    let element = cfg
        .planning
        .object_settlement_element
        .clone()
        .ok_or_else(|| rule(&p.order, "no settlement element for orders of non-valuated object stock"))?;
    let obj = Obj::order(&p.order);
    let (fy, period) = crate::engine::fiscal(cfg, x.date)?;
    if let Some(last) = st.controlling.last_settlement(&obj) {
        if (fy, period) < last {
            return Err(rule(&p.order, "a settlement of a later period exists"));
        }
    }
    let bal = st.controlling.balance(&obj, Some((fy, period)));
    if bal.local.is_zero() && bal.group.is_zero() {
        return Err(rule(&p.order, "nothing to settle"));
    }
    let to = receiver(p)?;
    if let Obj::Wbs(w) = &to {
        if !cfg.controlling.projects.contains_key(w) {
            return Err(rule(w, "unknown project element"));
        }
    }
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    let mut dr = ControllingEntry::new(to.clone(), &element, bal.local, bal.group);
    dr.partner = Some(obj.clone());
    let mut cr = ControllingEntry::new(obj.clone(), &element, -bal.local, -bal.group);
    cr.partner = Some(to.clone());
    cr.settled = true;
    rec.entries.push(dr);
    rec.entries.push(cr);
    let lines = crate::controlling::alloc::crossing(cfg, st, x.date, ControllingKind::Settlement, &obj, &to, &element, (bal.local, bal.group))?;
    rec.events.push(ControllingEvent::Settled { object: obj, full: true, local: bal.local, group: bal.group });
    let mut d = crate::controlling::draft(cfg, x.date, format!("Settlement of production order {} to {}", p.order, p.segment.owner()), rec)?;
    d.lines = lines;
    Ok(d)
}

/// The confirmation of the order's last regular operation receives the yield automatically
/// (PLN-095) into the non-valuated object stock.
pub(crate) fn receives_at_confirmation(cfg: &Config, st: &State, x: &order::ConfirmOperation) -> bool {
    if !applies(cfg, st, &x.order) || x.yield_quantity <= Decimal::ZERO {
        return false;
    }
    let Some(p) = st.planning.orders.get(&x.order) else { return false };
    let last = p.operations.iter().filter(|o| !o.rework).map(|o| o.number).max();
    last == Some(x.operation) && p.operations.iter().any(|o| o.number == x.operation && o.auto_receipt && !o.rework)
}

/// Confirmation with automatic receipt for an order of non-valuated object stock (build
/// decision 34): the confirmation posts as for any order (activities, backflush, events), the
/// yield is received quantity only as in `receive`, both in one document.
pub(crate) fn confirm(cfg: &Config, st: &State, r: &order::ProductionRequest, x: &order::ConfirmOperation) -> R<Draft> {
    // The confirmation without its valued receipt: the same order with the automatic receipt
    // switched off for this one build.
    let mut without = st.clone();
    if let Some(p) = without.planning.orders.get_mut(&x.order) {
        for o in p.operations.iter_mut().filter(|o| o.number == x.operation) {
            o.auto_receipt = false;
        }
    }
    let mut d = order::build(cfg, &without, r)?;
    let gr = receive(cfg, st, &order::ReceiveOutput { order: x.order.clone(), date: x.date, material: None, quantity: x.yield_quantity })?;
    d.lines.extend(gr.lines);
    d.stock.extend(gr.stock);
    d.material_movement |= gr.material_movement;
    d.messages.extend(gr.messages);
    if let Some(o) = gr.controlling {
        match &mut d.controlling {
            Some(c) => {
                c.entries.extend(o.entries);
                c.events.extend(o.events);
            }
            None => d.controlling = Some(o),
        }
    }
    if let Some(l) = gr.logistics {
        match &mut d.logistics {
            Some(a) => l.stock.into_iter().for_each(|b| a.bucket(b.key, b.quantity)),
            None => d.logistics = Some(l),
        }
    }
    Ok(d)
}
