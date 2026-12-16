//! Repetitive manufacturing with a product cost collector (PLN-107, AST-B42, build
//! decision 36).
//!
//! High volumes are produced without orders: the costs of a material in a plant are
//! collected per period on one cost collector, a controlling production object created once
//! (released at creation) with the plan per unit of the bill of material and routing,
//! costed for a planning lot (default 1).
//!
//! Backflush: the reported quantity issues the components and charges the activities of the
//! operations the reporting point covers. Reporting points are the milestone operations of
//! the routing; a point covers the operations after the previous point up to itself, the final
//! backflush the operations after the last point and the components not assigned to an
//! operation. A backflush at a point (or the final one) also posts what earlier points have
//! not reported yet for the same quantity, so a point that was skipped is caught up. Scrap is
//! consumed at the operations up to the point and not reported further. The final backflush
//! receives the yield into plant stock at the material's standard price (else the
//! collector's standard per unit), crediting the collector. Activities are charged for the
//! per-quantity standard values; per-lot (setup) values are not backflushed.
//!
//! Period end: the collector's balance of the period is settled to price differences against
//! the factory output account, as a production order's variance; there is no work in process
//! on a collector.

use super::bom::{self, ComponentKind, Purpose};
use super::*;
use crate::controlling::production::{self as prod, Backflush as ControllingBackflush, ConfirmedActivity, ProductionOrderCreate};
use crate::controlling::{ControllingAssign, ControllingEvent, ControllingKind, ControllingRecord, ControllingRequest, Obj, StatusAction};
use crate::engine::{round_to, standard_price};

/// The final backflush as a reporting point.
const FINAL: u32 = u32::MAX;

/// A product cost collector as kept in planning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collector {
    pub collector: String,
    pub material: String,
    pub plant: String,
    /// Operations of the routing at creation.
    pub operations: Vec<order::OrderOperation>,
    /// Reporting points: the milestone operations, ascending.
    pub points: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCollector {
    pub collector: String,
    pub material: String,
    pub plant: String,
    pub date: Date,
    /// Quantity the plan per unit is costed for (default 1).
    #[serde(default)]
    pub lot: Option<Decimal>,
    #[serde(default)]
    pub profit_center: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepetitiveBackflush {
    pub collector: String,
    pub date: Date,
    /// Yield reported at the point.
    #[serde(default)]
    pub quantity: Decimal,
    #[serde(default)]
    pub scrap: Decimal,
    /// Reporting point (a milestone operation); none: the final backflush with the receipt.
    #[serde(default)]
    pub reporting_point: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorSettle {
    pub collector: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepetitiveRequest {
    Collector(CreateCollector),
    Backflush(RepetitiveBackflush),
    Settle(CollectorSettle),
}

impl RepetitiveRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Collector(_) => "CostCollector",
            Self::Backflush(_) => "RepetitiveBackflush",
            Self::Settle(_) => "ControllingSettle",
        }
    }
}

pub(crate) fn build(cfg: &Config, st: &State, r: &RepetitiveRequest) -> R<Draft> {
    match r {
        RepetitiveRequest::Collector(x) => create(cfg, st, x),
        RepetitiveRequest::Backflush(x) => backflush(cfg, st, x),
        RepetitiveRequest::Settle(x) => settle(cfg, st, x),
    }
}

fn collector<'a>(st: &'a State, id: &str) -> R<&'a Collector> {
    st.planning.collectors.get(id).ok_or_else(|| rule(id, "unknown cost collector"))
}

fn create(cfg: &Config, st: &State, x: &CreateCollector) -> R<Draft> {
    if x.collector.trim().is_empty()
        || st.planning.collectors.contains_key(&x.collector)
        || st.controlling.production.contains_key(&x.collector)
        || st.planning.orders.contains_key(&x.collector)
        || cfg.controlling.orders.contains_key(&x.collector)
    {
        return Err(rule(&x.collector, "cost collector number missing or already used"));
    }
    if st.planning.collectors.values().any(|c| c.material == x.material && c.plant == x.plant) {
        return Err(rule(&x.material, "the material has a cost collector in this plant"));
    }
    let lot = x.lot.unwrap_or(Decimal::ONE);
    let e = bom::explode(cfg, &x.material, &x.plant, lot, x.date, &Segment::Plant, Purpose::Production)?;
    let routing = bom::select_routing(cfg, &x.material, &x.plant, e.yield_quantity + e.scrap, x.date);
    let operations = order::operations(cfg, routing, x.date)?;
    let plan = order::OrderPlan {
        order: x.collector.clone(),
        material: x.material.clone(),
        plant: x.plant.clone(),
        segment: Segment::Plant,
        quantity: e.yield_quantity,
        scrap: e.scrap,
        start: x.date,
        planned_order: None,
        equivalence: Decimal::ONE,
        operations: operations.clone(),
        reservations: Vec::new(),
        outputs: Vec::new(),
        progress: BTreeMap::new(),
        received: BTreeMap::new(),
        external_orders: BTreeMap::new(),
        non_stock: BTreeMap::new(),
        non_stock_orders: BTreeMap::new(),
        completed: false,
        failed: BTreeMap::new(),
        apportioned: BTreeMap::new(),
    };
    let (items, external) = order::cost_plan(cfg, st, &plan, &e, x.date)?;
    let pc = ProductionOrderCreate {
        order: x.collector.clone(),
        material: x.material.clone(),
        plant: x.plant.clone(),
        quantity: Decimal::ONE,
        date: x.date,
        costing_sheet: None,
        profit_center: x.profit_center.clone(),
        plan: items,
        plan_overhead: external,
    };
    let mut d = crate::controlling::post(cfg, st, &ControllingRequest::ProductionOrder(Box::new(pc)))?;
    if let Some(rec) = d.controlling.as_mut() {
        rec.events.push(ControllingEvent::Status { object: Obj::order(&x.collector), action: StatusAction::Release });
    }
    let mut points: Vec<u32> = operations.iter().filter(|o| o.confirmation == Confirmation::Milestone && !o.rework).map(|o| o.number).collect();
    points.sort_unstable();
    let c = Collector { collector: x.collector.clone(), material: x.material.clone(), plant: x.plant.clone(), operations, points };
    d.planning = Some(Box::new(PlanningRecord { collectors: vec![c], next: st.planning.next, ..Default::default() }));
    d.text = format!("Cost collector {} for {} in {}", x.collector, x.material, x.plant);
    Ok(d)
}

/// The operations a reporting point covers: after the previous point, up to the point.
fn covers(c: &Collector, point: u32, op: u32) -> bool {
    let prev = c.points.iter().copied().filter(|p| *p < point).max().unwrap_or(0);
    let prev_open = c.points.iter().all(|p| *p >= point);
    (prev_open || op > prev) && op <= point
}

fn backflush(cfg: &Config, st: &State, x: &RepetitiveBackflush) -> R<Draft> {
    let c = collector(st, &x.collector)?;
    if x.quantity < Decimal::ZERO || x.scrap < Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity.is_zero() && x.scrap.is_zero() {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT || x.scrap > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let point = match x.reporting_point {
        Some(p) if c.points.contains(&p) => p,
        Some(p) => return Err(rule(&x.collector, format!("operation {p} is not a reporting point"))),
        None => FINAL,
    };
    let reported = |p: u32| st.planning.reported.get(&(c.collector.clone(), p)).copied().unwrap_or_default();
    let target = reported(point) + x.quantity;
    let mut all: Vec<u32> = c.points.iter().copied().filter(|p| *p <= point).collect();
    if point == FINAL {
        all.push(FINAL);
    }
    let mut deltas = Vec::new();
    let mut mats: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut acts: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let known: BTreeSet<u32> = c.operations.iter().map(|o| o.number).collect();
    for p in all {
        let delta = (target - reported(p)).max(Decimal::ZERO);
        if !delta.is_zero() {
            deltas.push((c.collector.clone(), p, delta));
        }
        let q = delta + x.scrap;
        if q.is_zero() {
            continue;
        }
        let e = bom::explode(cfg, &c.material, &c.plant, q, x.date, &Segment::Plant, Purpose::Production)?;
        for comp in e.components.iter().filter(|m| m.kind == ComponentKind::Stock) {
            let here = match comp.operation {
                Some(op) if known.contains(&op) => covers(c, p, op),
                _ => p == FINAL,
            };
            if here {
                *mats.entry((comp.material.clone(), comp.plant.clone())).or_default() += comp.quantity;
            }
        }
        for o in c.operations.iter().filter(|o| !o.rework && o.external.is_none() && covers(c, p, o.number)) {
            if o.base_quantity <= Decimal::ZERO {
                return Err(rule(&x.collector, format!("operation {} without base quantity", o.number)));
            }
            for v in o.values.iter().filter(|v| !v.per_lot && !v.value.is_zero()) {
                let a = crate::engine::mul(v.value, q)? / o.base_quantity;
                *acts.entry((o.cost_center.clone(), v.activity.clone())).or_default() += a.round_dp(3);
            }
        }
    }
    let conf = prod::Confirmation {
        order: c.collector.clone(),
        date: x.date,
        activities: acts
            .into_iter()
            .filter(|(_, q)| !q.is_zero())
            .map(|((cost_center, activity), quantity)| ConfirmedActivity { cost_center, activity, quantity })
            .collect(),
        yield_quantity: if point == FINAL { x.quantity } else { Decimal::ZERO },
        scrap: x.scrap,
        final_confirmation: false,
        backflush: mats
            .into_iter()
            .filter(|(_, q)| !q.is_zero())
            .map(|((material, plant), quantity)| ControllingBackflush { material, plant, quantity })
            .collect(),
    };
    let mut d = crate::controlling::post(cfg, st, &ControllingRequest::Confirm(Box::new(conf)))?;
    if point == FINAL && x.quantity > Decimal::ZERO {
        let gr = receipt(cfg, st, c, x.date, x.quantity)?;
        d.lines.extend(gr.lines);
        d.stock.extend(gr.stock);
        d.material_movement |= gr.material_movement;
        if let (Some(a), Some(b)) = (d.controlling.as_mut(), gr.controlling) {
            a.entries.extend(b.entries);
            a.events.extend(b.events);
        }
    }
    d.planning = Some(Box::new(PlanningRecord { reported: deltas, next: st.planning.next, ..Default::default() }));
    d.text = match x.reporting_point {
        Some(p) => format!("Backflush {} x {} at reporting point {p} ({})", c.material, x.quantity.normalize(), c.collector),
        None => format!("Final backflush {} x {} ({})", c.material, x.quantity.normalize(), c.collector),
    };
    Ok(d)
}

/// Receipt of the yield into plant stock at the standard price (else the collector's
/// standard per unit), crediting the collector.
fn receipt(cfg: &Config, st: &State, c: &Collector, date: Date, q: Decimal) -> R<Draft> {
    let p = prod::prod(st, &c.collector)?;
    let s = prod::settings(cfg)?;
    let value = match standard_price(cfg, st, &c.material, &c.plant)? {
        Some(_) => None,
        None => Some(round_to(crate::engine::mul(p.order.standard, q)?, crate::controlling::dl(cfg)?)),
    };
    let mut d = prod::order_movement(cfg, st, &c.collector, &prod::goods_movement(&s.receipt_movement, date, &c.material, &c.plant, q, value))?;
    let off = d.lines.iter().find(|l| l.role == LineRole::Offsetting).ok_or_else(|| Rejection::Internal("receipt without offsetting line".into()))?;
    let mut rec = ControllingRecord::new(ControllingKind::Movement);
    rec.events.push(ControllingEvent::Delivered { order: c.collector.clone(), quantity: q, local: -off.local, group: -off.group });
    d.controlling = Some(rec);
    Ok(d)
}

/// Period-end settlement of the collector's balance up to the period to price differences.
fn settle(cfg: &Config, st: &State, x: &CollectorSettle) -> R<Draft> {
    let c = collector(st, &x.collector)?;
    let obj = Obj::order(&c.collector);
    let (fy, period) = crate::engine::fiscal(cfg, x.date)?;
    if let Some(last) = st.controlling.last_settlement(&obj) {
        if (fy, period) < last {
            return Err(rule(&c.collector, "a settlement of a later period exists"));
        }
    }
    let bal = st.controlling.balance(&obj, Some((fy, period)));
    if bal.local.is_zero() && bal.group.is_zero() {
        return Err(rule(&c.collector, "nothing to settle"));
    }
    let class = crate::valuation::class_for(cfg, &c.material, Some(&c.plant))?;
    let mut pd = crate::controlling::ledger_line(&crate::engine::determine(cfg, AutoKey::PriceDifference, Some(&class))?, bal.local, bal.group, None);
    pd.role = LineRole::PriceDifference;
    pd.material = Some(c.material.clone());
    pd.plant = Some(c.plant.clone());
    if cfg.controlling.market_derivation {
        pd.controlling = Some(ControllingAssign::market(&[("product", &c.material)]));
    }
    let out = crate::controlling::ledger_line(
        &prod::output_account(cfg, &c.material, &c.plant)?,
        -bal.local,
        -bal.group,
        Some(ControllingAssign::order(&c.collector)),
    );
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    rec.events.push(ControllingEvent::Settled { object: obj, full: false, local: bal.local, group: bal.group });
    let mut d = crate::controlling::draft(cfg, x.date, format!("Settlement of cost collector {} period {period}/{fy}", c.collector), rec)?;
    d.lines = vec![pd, out];
    Ok(d)
}
