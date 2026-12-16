//! Quality postings on controlling orders (the quality spec QUA-003, QUA-053..QUA-055,
//! QUA-060, QUA-061): lots of production receipts, scrap charged to the order of the lot or of a
//! notification, inspection hours on appraisal orders, notification costs on quality orders,
//! and rework of blocked stock through a rework order.
//!
//! The order framework is the controlling module's (`crate::controlling`): an appraisal or quality order
//! is an internal order of the configuration, settled by its settlement rule; activity hours are
//! direct activity allocations at the cost centre's activity price.

use super::*;
use crate::controlling::alloc::ActivityAllocation;
use crate::controlling::{ControllingAssign, ControllingEvent, ControllingRequest, Obj};

/// Movements of rework: issue of blocked stock to the rework order, receipt from it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReworkMovements {
    pub issue: String,
    pub receipt: String,
}

/// QUA-060: inspection hours confirmed for a lot, charged to its appraisal order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appraisal {
    pub date: Date,
    pub lot: ItemRef,
    /// Appraisal order (internal order of the controlling configuration).
    pub order: String,
    /// Quality-control cost centre and its activity (inspection hour).
    pub cost_center: String,
    pub activity: String,
    pub hours: Decimal,
}

/// QUA-053 / QUA-054: hours spent on a notification, charged to the notification's order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationCost {
    pub date: Date,
    pub notification: String,
    pub cost_center: String,
    pub activity: String,
    pub hours: Decimal,
}

/// QUA-055: blocked stock issued to a rework order, or reworked goods received back from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rework {
    pub date: Date,
    pub order: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    #[serde(default)]
    pub storage_location: Option<String>,
}

/// Charge the offsetting (cost) lines of a draft to an order instead of a cost centre.
pub(super) fn charge_order(d: &mut Draft, order: &str) {
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
        l.cost_center = None;
        l.controlling = Some(ControllingAssign::order(order));
    }
}

fn allocate(cfg: &Config, st: &State, date: Date, cost_center: &str, activity: &str, hours: Decimal, order: &str) -> R<(Draft, Decimal)> {
    if !cfg.controlling.orders.contains_key(order) {
        return Err(rule(order.to_string(), "unknown order"));
    }
    let receiver = Obj::order(order);
    let a = ActivityAllocation {
        date,
        cost_center: cost_center.to_string(),
        activity: activity.to_string(),
        receiver: receiver.clone(),
        quantity: hours,
    };
    let d = crate::controlling::alloc::activity_allocation(cfg, st, &a)?;
    let amount = d.controlling.as_ref().map(|r| r.entries.iter().filter(|e| e.object == receiver).map(|e| e.local).sum()).unwrap_or_default();
    Ok((d, amount))
}

pub(super) fn appraisal(cfg: &Config, st: &State, x: &Appraisal) -> R<Draft> {
    lot(st, &x.lot)?;
    let (mut d, amount) = allocate(cfg, st, x.date, &x.cost_center, &x.activity, x.hours, &x.order)?;
    d.text = format!("Inspection of lot {}: {} h on {}", lot_key(&x.lot), x.hours, x.order);
    push(&mut d, QualityEvent::Appraised { lot: x.lot.clone(), order: x.order.clone(), hours: x.hours, amount });
    Ok(d)
}

pub(super) fn notification_cost(cfg: &Config, st: &State, x: &NotificationCost) -> R<Draft> {
    let n = st.quality.notifications.get(&x.notification).ok_or_else(|| rule(x.notification.clone(), "unknown notification"))?;
    let order = n.order.clone().ok_or_else(|| rule(x.notification.clone(), "the notification has no order for its costs"))?;
    let (mut d, amount) = allocate(cfg, st, x.date, &x.cost_center, &x.activity, x.hours, &order)?;
    d.text = format!("Notification {}: {} h on {order}", x.notification, x.hours);
    push(&mut d, QualityEvent::NotificationCost { notification: x.notification.clone(), amount });
    Ok(d)
}

fn rework_movement(cfg: &Config, st: &State, x: &Rework, issue: bool) -> R<Draft> {
    let mv = cfg.quality.rework.as_ref().ok_or_else(|| rule(x.order.clone(), "no rework movements configured"))?;
    if !cfg.controlling.orders.contains_key(&x.order) {
        return Err(rule(x.order.clone(), "unknown order"));
    }
    let m = StockMovement {
        movement_type: if issue { mv.issue.clone() } else { mv.receipt.clone() },
        date: x.date,
        material: x.material.clone(),
        plant: x.plant.clone(),
        quantity: x.quantity,
        storage_location: x.storage_location.clone(),
        // Rework takes rejected goods held in blocked stock; reworked goods come back usable.
        stock_type: if issue { StockType::Blocked } else { StockType::Unrestricted },
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    };
    let mut d = crate::stock_types::movement(cfg, st, &m)?;
    charge_order(&mut d, &x.order);
    d.text = format!("Rework order {}: {} {} x {}", x.order, if issue { "issue of" } else { "receipt of" }, x.material, x.quantity);
    Ok(d)
}

pub(super) fn rework_issue(cfg: &Config, st: &State, x: &Rework) -> R<Draft> {
    rework_movement(cfg, st, x, true)
}

pub(super) fn rework_receipt(cfg: &Config, st: &State, x: &Rework) -> R<Draft> {
    rework_movement(cfg, st, x, false)
}

/// QUA-003: a receipt from a production order of a material inspected on production receipt
/// goes to quality stock with a lot that carries the order (the cost object of its scrap).
pub(super) fn controlling_hook(cfg: &Config, st: &State, req: &ControllingRequest, d: &mut Draft) -> R<()> {
    let ControllingRequest::Receipt(r) = req else { return Ok(()) };
    production_lot(cfg, st, &r.order, r.quantity, r.date, d);
    Ok(())
}

/// The same for the receipts production planning makes through controlling (a receipt of the
/// order's material, or the automatic receipt of the last confirmation): the quantities the
/// draft delivers from its production orders.
pub(super) fn planning_hook(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let delivered: Vec<(String, Decimal)> =
        d.controlling.iter()
            .flat_map(|r| r.events.iter())
            .filter_map(|e| match e {
                ControllingEvent::Delivered { order, quantity, .. } => Some((order.clone(), *quantity)),
                _ => None,
            })
            .collect();
    let date = d.date;
    for (order, q) in delivered {
        production_lot(cfg, st, &order, q, date, d);
    }
    Ok(())
}

fn production_lot(cfg: &Config, st: &State, order: &str, quantity: Decimal, date: Date, d: &mut Draft) {
    let Some(p) = st.controlling.production.get(order) else { return };
    let (m, plant) = (p.order.material.clone(), p.order.plant.clone());
    if !cfg.quality.setup_for(&m, &plant, LotOrigin::Production).is_some_and(|s| s.post_to_quality && !s.skip) {
        return;
    }
    let rec = d.logistics.get_or_insert_with(Default::default);
    rec.bucket(crate::logistics::StockKey::new(&m, &plant, "", StockType::Quality), quantity);
    d.material_movement = true;
    let mut l = Lot::new(LotOrigin::Production, &m, &plant, "", StockType::Quality, quantity, date);
    l.order = Some(order.to_string());
    push(d, QualityEvent::Opened { n: 1, lot: Box::new(l) });
}
