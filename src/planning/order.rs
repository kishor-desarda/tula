//! Production orders from planning master data (PLN-080…PLN-104): conversion of planned orders
//! and direct creation, reservations and operations from the bill of material and routing, the
//! cost plan from the same structure, release with a missing-parts check, withdrawal against
//! reservations, confirmations with activity and backflush proposals (setup once, run per
//! quantity), confirmation rules (required, milestone, impossible, quantity tolerance,
//! operation scrap), automatic receipt, co- and by-products, rework operations, external
//! operations bought for the order, quantity change and completion.
//!
//! Costing is controlling's (`crate::controlling::production`): every request here builds the
//! controlling request (production order, issue, confirmation, receipt, settlement) and adds
//! the planning record (reservations, operations, progress). Withdrawals, confirmations and
//! receipts are reversed exactly; creation, quantity changes and completion are changed by a
//! new request.

use super::bom::{self, ComponentKind, Purpose};
use super::*;
use crate::controlling::production::{
    self as prod, Backflush as ControllingBackflush, ComponentMovement, ConfirmedActivity, OrderReceipt, ProductionOrderCreate,
};
use crate::controlling::{ControllingAssign, ControllingRecord, ControllingRequest, CostItem, Obj, Resource, StatusAction, StatusChange};
use crate::engine::{fiscal, round_to, share, standard_price};
use crate::logistics::{AccountAssignment, OrderLine, PurchaseOrder};

// ---------------------------------------------------------------- order objects

/// Missing-parts check at release (PLN-086). Default: warn (standard practice: the release
/// checks availability and lets the order go with the missing parts named).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissingParts {
    /// No check.
    Ignore,
    /// Released with a warning naming the missing parts.
    #[default]
    Warn,
    /// Release refused.
    Refuse,
}

/// One standard value of an order operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpValue {
    pub activity: String,
    pub per_lot: bool,
    pub value: Decimal,
}

/// An operation of a production order (copied from the routing at creation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderOperation {
    pub number: u32,
    #[serde(default)]
    pub work_center: Option<String>,
    #[serde(default)]
    pub cost_center: String,
    #[serde(default)]
    pub confirmation: Confirmation,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_receipt: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub costing: bool,
    #[serde(default)]
    pub external: Option<ExternalProcessing>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rework: bool,
    pub base_quantity: Decimal,
    #[serde(default)]
    pub values: Vec<OpValue>,
}

/// A reservation of a production order (PLN-085).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub item: u32,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub date: Date,
    #[serde(default)]
    pub operation: Option<u32>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub backflush: bool,
    #[serde(default)]
    pub segment: Segment,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub withdrawn: Decimal,
    #[serde(default, skip_serializing_if = "is_false")]
    pub final_issue: bool,
}

impl Reservation {
    /// Open quantity (no demand after the final issue or once withdrawn in full).
    pub fn open(&self) -> Decimal {
        if self.final_issue {
            Decimal::ZERO
        } else {
            (self.quantity - self.withdrawn).max(Decimal::ZERO)
        }
    }
}

/// A co-product or by-product of the order (PLN-100, PLN-101).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderOutput {
    pub material: String,
    /// Planned quantity for the order.
    pub quantity: Decimal,
    pub co_product: bool,
    /// Equivalence number of the co-product (apportionment of the variance).
    #[serde(default)]
    pub equivalence: Decimal,
}

/// Progress of one operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpProgress {
    pub yield_quantity: Decimal,
    pub scrap: Decimal,
    /// Confirmations that charged the per-lot (setup) values.
    pub setups: u32,
    pub confirmations: u32,
    pub final_confirmation: bool,
}

/// A production order as planning keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPlan {
    pub order: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    /// Yield to deliver and the assembly scrap planned on top.
    pub quantity: Decimal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scrap: Decimal,
    pub start: Date,
    #[serde(default)]
    pub planned_order: Option<String>,
    /// Equivalence number of the order's own material (co-product orders).
    #[serde(default)]
    pub equivalence: Decimal,
    #[serde(default)]
    pub operations: Vec<OrderOperation>,
    #[serde(default)]
    pub reservations: Vec<Reservation>,
    #[serde(default)]
    pub outputs: Vec<OrderOutput>,
    #[serde(default)]
    pub progress: BTreeMap<u32, OpProgress>,
    /// Co- and by-products received.
    #[serde(default)]
    pub received: BTreeMap<String, Decimal>,
    /// External operations ordered (operation -> purchase order).
    #[serde(default)]
    pub external_orders: BTreeMap<u32, String>,
    /// Non-stock items bought for the order: material -> quantity (PLN-083).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub non_stock: BTreeMap<String, Decimal>,
    /// Non-stock items ordered (material -> purchase order).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub non_stock_orders: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub completed: bool,
    /// Backflushed quantities that could not be issued (stock missing), per reservation item,
    /// kept for postprocessing (PLN-093).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub failed: BTreeMap<u32, Decimal>,
    /// Variance settled to each output so far (co-product orders, PLN-100): local, group.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apportioned: BTreeMap<String, (Decimal, Decimal)>,
}

impl OrderPlan {
    /// Quantity the operations work on: yield plus planned assembly scrap.
    pub fn total(&self) -> Decimal {
        self.quantity + self.scrap
    }
    /// Operations that make the product (not rework, not external), in sequence.
    fn regular(&self) -> impl Iterator<Item = &OrderOperation> {
        self.operations.iter().filter(|o| !o.rework)
    }
    fn last_regular(&self) -> Option<u32> {
        self.regular().map(|o| o.number).max()
    }
    /// Quantity expected at an operation: the order quantity less the scrap reported at the
    /// operations before it (PLN-098). Scrap at different operations is lost from different
    /// pieces, so it adds up (#148).
    pub fn expected_at(&self, op: u32) -> Decimal {
        let lost: Decimal = self.progress.iter().filter(|(n, _)| **n < op).map(|(_, p)| p.scrap).sum();
        (self.total() - lost).max(Decimal::ZERO)
    }
}

/// What a production document changes in planning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProductionEvent {
    Created(Box<OrderPlan>),
    Withdrawn {
        order: String,
        item: u32,
        quantity: Decimal,
        #[serde(default)]
        final_issue: bool,
    },
    Confirmed {
        order: String,
        operation: u32,
        yield_quantity: Decimal,
        scrap: Decimal,
        setup: bool,
        final_confirmation: bool,
    },
    Output {
        order: String,
        material: String,
        quantity: Decimal,
    },
    Requantified {
        order: String,
        quantity: Decimal,
        scrap: Decimal,
        reservations: Vec<(u32, Decimal)>,
        /// Co- and by-product quantities (material, quantity) for the new quantity.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outputs: Vec<(String, Decimal)>,
        /// Non-stock item quantities for the new quantity.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        non_stock: Vec<(String, Decimal)>,
    },
    ExternalOrdered {
        order: String,
        operation: u32,
        po: String,
    },
    NonStockOrdered {
        order: String,
        material: String,
        po: String,
    },
    Completed {
        order: String,
    },
    /// A backflush that could not be issued, kept for postprocessing (positive) or posted by
    /// the postprocessing (negative) (PLN-093).
    BackflushFailed {
        order: String,
        item: u32,
        quantity: Decimal,
    },
    /// Variance of a co-product order settled to one of its outputs (PLN-100).
    Apportioned {
        order: String,
        material: String,
        local: Decimal,
        group: Decimal,
    },
}

impl ProductionEvent {
    /// Reversed exactly by a reversal document.
    pub fn reversible(&self) -> bool {
        matches!(
            self,
            Self::Withdrawn { .. } | Self::Confirmed { .. } | Self::Output { .. } | Self::BackflushFailed { .. } | Self::Apportioned { .. }
        )
    }
}

pub(crate) fn apply(orders: &mut BTreeMap<String, OrderPlan>, e: &ProductionEvent, s: Decimal) {
    let forward = s > Decimal::ZERO;
    match e {
        ProductionEvent::Created(p) => {
            if forward {
                orders.insert(p.order.clone(), (**p).clone());
            } else {
                orders.remove(&p.order);
            }
        }
        ProductionEvent::Withdrawn { order, item, quantity, final_issue } => {
            if let Some(r) = orders.get_mut(order).and_then(|o| o.reservations.iter_mut().find(|r| r.item == *item)) {
                r.withdrawn += *quantity * s;
                if *final_issue {
                    r.final_issue = forward;
                }
            }
        }
        ProductionEvent::Confirmed { order, operation, yield_quantity, scrap, setup, final_confirmation } => {
            if let Some(o) = orders.get_mut(order) {
                let p = o.progress.entry(*operation).or_default();
                p.yield_quantity += *yield_quantity * s;
                p.scrap += *scrap * s;
                if *setup {
                    p.setups = if forward { p.setups.saturating_add(1) } else { p.setups.saturating_sub(1) };
                }
                p.confirmations = if forward { p.confirmations.saturating_add(1) } else { p.confirmations.saturating_sub(1) };
                if *final_confirmation {
                    p.final_confirmation = forward;
                }
                if p.confirmations == 0 {
                    o.progress.remove(operation);
                }
            }
        }
        ProductionEvent::Output { order, material, quantity } => {
            if let Some(o) = orders.get_mut(order) {
                *o.received.entry(material.clone()).or_default() += *quantity * s;
                o.received.retain(|_, q| !q.is_zero());
            }
        }
        ProductionEvent::Requantified { order, quantity, scrap, reservations, outputs, non_stock } => {
            if let Some(o) = orders.get_mut(order) {
                o.quantity = *quantity;
                o.scrap = *scrap;
                for (item, q) in reservations {
                    if let Some(r) = o.reservations.iter_mut().find(|r| r.item == *item) {
                        r.quantity = *q;
                    }
                }
                for (m, q) in outputs {
                    if let Some(x) = o.outputs.iter_mut().find(|x| x.material == *m) {
                        x.quantity = *q;
                    }
                }
                for (m, q) in non_stock {
                    if let Some(x) = o.non_stock.get_mut(m) {
                        *x = *q;
                    }
                }
            }
        }
        ProductionEvent::ExternalOrdered { order, operation, po } => {
            if let Some(o) = orders.get_mut(order) {
                if forward {
                    o.external_orders.insert(*operation, po.clone());
                } else {
                    o.external_orders.remove(operation);
                }
            }
        }
        ProductionEvent::NonStockOrdered { order, material, po } => {
            if let Some(o) = orders.get_mut(order) {
                if forward {
                    o.non_stock_orders.insert(material.clone(), po.clone());
                } else {
                    o.non_stock_orders.remove(material);
                }
            }
        }
        ProductionEvent::Completed { order } => {
            if let Some(o) = orders.get_mut(order) {
                o.completed = forward;
            }
        }
        ProductionEvent::Apportioned { order, material, local, group } => {
            if let Some(o) = orders.get_mut(order) {
                let e = o.apportioned.entry(material.clone()).or_default();
                e.0 += *local * s;
                e.1 += *group * s;
                if e.0.is_zero() && e.1.is_zero() {
                    o.apportioned.remove(material);
                }
            }
        }
        ProductionEvent::BackflushFailed { order, item, quantity } => {
            if let Some(o) = orders.get_mut(order) {
                *o.failed.entry(*item).or_default() += *quantity * s;
                o.failed.retain(|_, q| !q.is_zero());
            }
        }
    }
}

// ---------------------------------------------------------------- requests

/// One planned order to convert (all of its open quantity, or part of it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertItem {
    pub planned_order: String,
    /// Production order number.
    pub order: String,
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// Planned orders into production orders (PLN-080, PLN-081).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertPlanned {
    pub date: Date,
    pub items: Vec<ConvertItem>,
}

/// A production order created directly, for stock, a sales-order item or a project element
/// (PLN-084).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateOrder {
    pub order: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    pub quantity: Decimal,
    pub date: Date,
    #[serde(default)]
    pub profit_center: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderDate {
    pub order: String,
    pub date: Date,
}

/// Issue (or return) against a reservation; without an item: an unplanned issue (PLN-090,
/// PLN-091).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    pub order: String,
    pub date: Date,
    #[serde(default)]
    pub item: Option<u32>,
    /// Material of an unplanned issue (default: the reservation's).
    #[serde(default)]
    pub material: Option<String>,
    pub quantity: Decimal,
    #[serde(default)]
    pub final_issue: bool,
}

/// Confirmation of an operation (PLN-092…PLN-098). Activities and backflushed components are
/// proposed from the order; given activities replace the proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmOperation {
    pub order: String,
    pub operation: u32,
    pub date: Date,
    #[serde(default)]
    pub yield_quantity: Decimal,
    #[serde(default)]
    pub scrap: Decimal,
    #[serde(default)]
    pub final_confirmation: bool,
    #[serde(default)]
    pub activities: Option<Vec<ConfirmedActivity>>,
}

/// Receipt of the order's material, a co-product or a by-product (PLN-099…PLN-101).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiveOutput {
    pub order: String,
    pub date: Date,
    /// Default: the order's material.
    #[serde(default)]
    pub material: Option<String>,
    pub quantity: Decimal,
}

/// New order quantity: reservations follow (PLN-104).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeQuantity {
    pub order: String,
    pub date: Date,
    pub quantity: Decimal,
}

/// Purchase order for an external operation, assigned to the order (PLN-045, PLN-083).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderExternal {
    pub order: String,
    pub operation: u32,
    pub po: String,
    pub vendor_account: String,
    pub date: Date,
}

/// Purchase order for a non-stock item of a production order: vendor and price from the
/// item's source, the line assigned to the order (PLN-083).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPurchase {
    pub order: String,
    pub material: String,
    pub po: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProductionRequest {
    Convert(ConvertPlanned),
    Create(CreateOrder),
    Release(OrderDate),
    Issue(Withdrawal),
    Return(Withdrawal),
    Confirm(ConfirmOperation),
    Receive(ReceiveOutput),
    ChangeQuantity(ChangeQuantity),
    External(OrderExternal),
    /// Purchase order for a non-stock item of the order (PLN-083).
    Purchase(OrderPurchase),
    /// Requisitions for the order's external operations and non-stock items not yet ordered
    /// (PLN-083; created at release unless `planning.order_requisitions_by_request`).
    Requisitions(OrderDate),
    /// Technically complete: open reservations no longer demand (PLN-103).
    Complete(OrderDate),
    /// Settlement of the variance; co-product orders apportion the joint cost by equivalence
    /// numbers (PLN-100).
    Settle(OrderDate),
    /// Postprocessing of failed backflushes: issues every quantity kept on the order (PLN-093).
    Postprocess(OrderDate),
}

impl ProductionRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Convert(_) => "ProductionConversion",
            Self::Create(_) => "ProductionOrder",
            Self::Release(_) => "ProductionRelease",
            Self::Issue(_) => "ProductionIssue",
            Self::Return(_) => "ProductionReturn",
            Self::Confirm(_) => "ProductionConfirmation",
            Self::Receive(_) => "ProductionReceipt",
            Self::ChangeQuantity(_) => "ProductionQuantity",
            Self::External(_) => "ProductionExternal",
            Self::Purchase(_) => "ProductionPurchase",
            Self::Requisitions(_) => "ProductionRequisitions",
            Self::Complete(_) => "ProductionComplete",
            Self::Settle(_) => "ControllingSettle",
            Self::Postprocess(_) => "ProductionPostprocess",
        }
    }
}

pub(crate) fn build(cfg: &Config, st: &State, r: &ProductionRequest) -> R<Draft> {
    match r {
        ProductionRequest::Convert(x) => convert(cfg, st, x),
        ProductionRequest::Create(x) => {
            let (d, plan) = create(cfg, st, x, None, x.date)?;
            Ok(with_events(d, st, vec![ProductionEvent::Created(Box::new(plan))], Vec::new()))
        }
        ProductionRequest::Release(x) => release(cfg, st, x),
        ProductionRequest::Issue(x) => withdraw(cfg, st, x, false),
        ProductionRequest::Return(x) => withdraw(cfg, st, x, true),
        ProductionRequest::Confirm(x) => confirm(cfg, st, x),
        ProductionRequest::Receive(x) => receive(cfg, st, x),
        ProductionRequest::ChangeQuantity(x) => change_quantity(cfg, st, x),
        ProductionRequest::External(x) => external(cfg, st, x),
        ProductionRequest::Purchase(x) => purchase(cfg, st, x),
        ProductionRequest::Requisitions(x) => {
            let plan = plan_of(st, &x.order)?;
            let (reqs, next) = requisitions_for(cfg, st, plan, x.date)?;
            if reqs.is_empty() {
                return Err(rule(&x.order, "no external operation or non-stock item left to request"));
            }
            let rec = PlanningRecord { requisitions: reqs, next, ..Default::default() };
            Ok(draft(cfg, x.date, format!("Requisitions for order {}", x.order), rec))
        }
        ProductionRequest::Complete(x) => complete(cfg, st, x),
        ProductionRequest::Settle(x) => settle(cfg, st, x),
        ProductionRequest::Postprocess(x) => postprocess(cfg, st, x),
    }
}

// ---------------------------------------------------------------- helpers

fn plan_of<'a>(st: &'a State, order: &str) -> R<&'a OrderPlan> {
    st.planning.orders.get(order).ok_or_else(|| rule(order, "unknown production order"))
}

fn controlling_post(cfg: &Config, st: &State, r: &ControllingRequest) -> R<Draft> {
    crate::controlling::post(cfg, st, r)
}

/// Attach production events (and planned-order changes) to a draft.
fn with_events(mut d: Draft, st: &State, events: Vec<ProductionEvent>, planned: Vec<PlannedOrder>) -> Draft {
    let mut rec = d.planning.take().map(|b| *b).unwrap_or_default();
    rec.production.extend(events);
    rec.planned.extend(planned);
    rec.next = rec.next.max(st.planning.next);
    d.planning = Some(Box::new(rec));
    d
}

/// Add the lines, stock movements and controlling record of `other` to `d`.
fn merge(d: &mut Draft, other: Draft) {
    d.lines.extend(other.lines);
    d.stock.extend(other.stock);
    d.material_movement |= other.material_movement;
    d.messages.extend(other.messages);
    if let Some(o) = other.controlling {
        match &mut d.controlling {
            Some(c) => {
                c.entries.extend(o.entries);
                c.events.extend(o.events);
            }
            None => d.controlling = Some(o),
        }
    }
}

fn blocked(cfg: &Config, material: &str, plant: &str, b: Blocked) -> bool {
    cfg.planning.material(material, plant).is_some_and(|m| m.blocked.contains(&b))
}

/// Segment of a component's reservation: individual and "both" components follow the order's
/// segment, collective ones are taken from plant stock (build decision 5).
fn component_segment(cfg: &Config, material: &str, plant: &str, parent: &Segment) -> Segment {
    match cfg.planning.material(material, plant).map(|m| m.requirements).unwrap_or_default() {
        ReqKind::Collective => Segment::Plant,
        _ => parent.clone(),
    }
}

fn add_days(d: Date, days: i32) -> Date {
    d.add_days(i64::from(days))
}

/// Operations of an order (or a cost estimate) from the routing: work centre, its cost centre
/// on the date, control key settings and the non-zero standard values with their activity
/// types; alternative sequences are left out.
pub(crate) fn operations(cfg: &Config, routing: Option<&Routing>, start: Date) -> R<Vec<OrderOperation>> {
    let mut operations = Vec::new();
    if let Some(r) = routing {
        for o in r.operations.iter().filter(|o| o.sequence != SequenceKind::Alternative) {
            let key = cfg.planning.control_keys.get(&o.control_key).ok_or_else(|| rule(&o.control_key, "unknown control key"))?;
            let mut values = Vec::new();
            let mut cost_center = String::new();
            if !key.external {
                let w = o.work_center.as_ref().ok_or_else(|| rule(&r.material, "operation without work centre"))?;
                let wc = cfg.planning.work_centers.get(w).ok_or_else(|| rule(w, "unknown work centre"))?;
                cost_center = wc.cost_center_on(start).to_string();
                for (v, def) in o.values.iter().zip(&wc.values) {
                    if !v.is_zero() {
                        values.push(OpValue { activity: def.activity.clone(), per_lot: def.per_lot, value: *v });
                    }
                }
            }
            operations.push(OrderOperation {
                number: o.number,
                work_center: o.work_center.clone(),
                cost_center,
                confirmation: key.confirmation,
                auto_receipt: key.auto_receipt,
                costing: key.costing,
                external: if key.external { o.external.clone() } else { None },
                rework: o.rework,
                base_quantity: o.base_quantity,
                values,
            });
        }
    }
    Ok(operations)
}

/// Production order, reservations, operations and the cost plan per unit from the planning
/// master data.
fn create(cfg: &Config, st: &State, x: &CreateOrder, planned: Option<&str>, start: Date) -> R<(Draft, OrderPlan)> {
    if x.order.trim().is_empty() || st.planning.orders.contains_key(&x.order) {
        return Err(rule(&x.order, "order number missing or already used"));
    }
    if blocked(cfg, &x.material, &x.plant, Blocked::Production) {
        return Err(rule(&x.material, "material blocked for production orders"));
    }
    if matches!(x.segment, Segment::Vendor { .. }) {
        return Err(rule(&x.order, "a production order is for plant stock, a sales-order item or a project element"));
    }
    let e = bom::explode(cfg, &x.material, &x.plant, x.quantity, start, &x.segment, Purpose::Production)?;
    let total = e.yield_quantity + e.scrap;
    let routing = bom::select_routing(cfg, &x.material, &x.plant, total, start);
    let operations = operations(cfg, routing, start)?;
    let mut reservations = Vec::new();
    for c in e.components.iter().filter(|c| c.kind == ComponentKind::Stock) {
        let item = u32::try_from(reservations.len() + 1).map_err(|_| Rejection::Overflow)?;
        reservations.push(Reservation {
            item,
            material: c.material.clone(),
            plant: c.plant.clone(),
            quantity: c.quantity,
            date: add_days(start, c.lead_offset_days),
            operation: c.operation,
            storage_location: c.storage_location.clone(),
            backflush: bom::backflushed(cfg, c, routing),
            segment: component_segment(cfg, &c.material, &c.plant, &x.segment),
            withdrawn: Decimal::ZERO,
            final_issue: false,
        });
    }
    let mut non_stock: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in e.components.iter().filter(|c| c.kind == ComponentKind::NonStock) {
        *non_stock.entry(c.material.clone()).or_default() += c.quantity;
    }
    let list = bom::select_bom(cfg, &x.material, &x.plant, total, start, &x.segment, Purpose::Production);
    let weight = |m: &str| list.and_then(|b| b.apportionment.get(m).copied()).unwrap_or(Decimal::ONE);
    let outputs: Vec<OrderOutput> = e
        .outputs
        .iter()
        .map(|o| OrderOutput { material: o.material.clone(), quantity: o.quantity, co_product: o.co_product, equivalence: weight(&o.material) })
        .collect();
    let plan = OrderPlan {
        order: x.order.clone(),
        material: x.material.clone(),
        plant: x.plant.clone(),
        segment: x.segment.clone(),
        quantity: e.yield_quantity,
        scrap: e.scrap,
        start,
        planned_order: planned.map(str::to_string),
        equivalence: weight(&x.material),
        operations,
        reservations,
        outputs,
        progress: BTreeMap::new(),
        received: BTreeMap::new(),
        external_orders: BTreeMap::new(),
        non_stock,
        non_stock_orders: BTreeMap::new(),
        completed: false,
        failed: BTreeMap::new(),
        apportioned: BTreeMap::new(),
    };
    let (items, external) = cost_plan(cfg, st, &plan, &e, x.date)?;
    let pc = ProductionOrderCreate {
        order: x.order.clone(),
        material: x.material.clone(),
        plant: x.plant.clone(),
        quantity: e.yield_quantity,
        date: x.date,
        costing_sheet: None,
        profit_center: x.profit_center.clone(),
        plan: items,
        plan_overhead: external,
    };
    let d = controlling_post(cfg, st, &ControllingRequest::ProductionOrder(Box::new(pc)))?;
    Ok((d, plan))
}

/// Planned inputs per unit of yield: components at their price (cost-relevant share only;
/// provided and bulk material not costed), activities of costing-relevant operations at the
/// activity price (rework operations not planned), co- and by-products as negative inputs at
/// their price; external operations as planned remaining input (their price in company
/// currency).
pub(crate) fn cost_plan(cfg: &Config, st: &State, plan: &OrderPlan, e: &bom::Explosion, date: Date) -> R<(Vec<CostItem>, Decimal)> {
    let (fy, period) = fiscal(cfg, date)?;
    let y = plan.quantity;
    let total = plan.total();
    let mut mats: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in e.components.iter().filter(|c| matches!(c.kind, ComponentKind::Stock | ComponentKind::NonStock)) {
        *mats.entry(c.material.clone()).or_default() += pct(c.quantity, c.cost_pct);
    }
    let mut items = Vec::new();
    for (m, q) in mats {
        if q.is_zero() {
            continue;
        }
        // A non-stock item is bought for the order: its source's price (PLN-083).
        let non_stock = e.components.iter().any(|c| c.material == m && c.kind == ComponentKind::NonStock);
        let price = match non_stock.then(|| super::mrp::fixed_source(cfg, &m, &plan.plant, date)).flatten() {
            Some(s) if s.currency == cfg.local_currency => s.price,
            _ => prod::component_price(cfg, st, &m, &plan.plant, fy, period)?,
        };
        items.push(CostItem {
            resource: Resource::Material(m.clone()),
            element: prod::component_element(cfg, &m, &plan.plant)?,
            quantity: (q / y).round_dp(6),
            price,
        });
    }
    let mut acts: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut external = Decimal::ZERO;
    for o in plan.operations.iter().filter(|o| o.costing && !o.rework) {
        if let Some(x) = &o.external {
            if x.currency != cfg.local_currency {
                return Err(rule(&plan.order, "external operation priced in a foreign currency"));
            }
            external += per_base(x.price, total, o.base_quantity, &plan.order)?;
            continue;
        }
        for v in &o.values {
            let q = if v.per_lot { v.value } else { per_base(v.value, total, o.base_quantity, &plan.order)? };
            *acts.entry((o.cost_center.clone(), v.activity.clone())).or_default() += q;
        }
    }
    for ((cc, act), q) in acts {
        let at = crate::controlling::activity_type(cfg, &act)?;
        items.push(CostItem {
            resource: Resource::Activity { cost_center: cc.clone(), activity: act.clone() },
            element: at.element.clone(),
            quantity: (q / y).round_dp(6),
            price: crate::controlling::activity_price(cfg, &cc, &act, fy)?,
        });
    }
    for o in &plan.outputs {
        items.push(CostItem {
            resource: Resource::Material(o.material.clone()),
            element: prod::output_account(cfg, &o.material, &plan.plant)?,
            quantity: -(o.quantity / y).round_dp(6),
            price: prod::component_price(cfg, st, &o.material, &plan.plant, fy, period)?,
        });
    }
    Ok((items, (external / y).round_dp(6)))
}

fn convert(cfg: &Config, st: &State, x: &ConvertPlanned) -> R<Draft> {
    if x.items.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let mut out: Option<Draft> = None;
    let mut events = Vec::new();
    let mut planned_changes: Vec<PlannedOrder> = Vec::new();
    let mut deleted = Vec::new();
    let mut orders = BTreeSet::new();
    for it in &x.items {
        if !orders.insert(it.order.as_str()) {
            return Err(rule(&it.order, "order number used twice"));
        }
        let p = st.planning.planned.get(&it.planned_order).ok_or_else(|| rule(&it.planned_order, "unknown planned order"))?;
        if p.kind != PlannedKind::InHouse {
            return Err(rule(&p.number, "only in-house planned orders become production orders"));
        }
        if planned_changes.iter().any(|q| q.number == p.number) || deleted.contains(&p.number) {
            return Err(rule(&p.number, "planned order listed twice"));
        }
        let q = it.quantity.unwrap_or_else(|| p.open());
        if q <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        if q > p.open() {
            return Err(rule(&p.number, format!("quantity {q} above the open quantity {}", p.open())));
        }
        let c = CreateOrder {
            order: it.order.clone(),
            material: p.material.clone(),
            plant: p.plant.clone(),
            segment: p.segment.clone(),
            quantity: q,
            date: x.date,
            profit_center: None,
        };
        let (d, plan) = create(cfg, st, &c, Some(&p.number), p.start)?;
        events.push(ProductionEvent::Created(Box::new(plan)));
        if q == p.open() {
            deleted.push(p.number.clone());
        } else {
            planned_changes.push(PlannedOrder { converted: p.converted + q, firm: true, ..p.clone() });
        }
        match &mut out {
            None => out = Some(d),
            Some(o) => merge(o, d),
        }
    }
    let mut d = out.ok_or(Rejection::TooFewLines)?;
    d.text = format!("Conversion of {} planned order(s) into production orders", x.items.len());
    let mut d = with_events(d, st, events, planned_changes);
    if let Some(rec) = d.planning.as_mut() {
        rec.delete_planned = deleted;
    }
    Ok(d)
}

/// Shortages of the open reservations against the plant stock available to planning:
/// unrestricted, with quality and blocked stock only where planning counts them, and without
/// stock at a vendor or customer (#150).
pub fn missing_parts(cfg: &Config, st: &State, plan: &OrderPlan) -> Vec<(String, Decimal)> {
    let mut need: BTreeMap<(&str, &str), Decimal> = BTreeMap::new();
    for r in &plan.reservations {
        *need.entry((r.material.as_str(), r.plant.as_str())).or_default() += r.open();
    }
    let mut out = Vec::new();
    for ((m, p), q) in need {
        let have = super::mrp::plant_available(cfg, st, m, p);
        if q > have {
            out.push((m.to_string(), q - have));
        }
    }
    out
}

fn release(cfg: &Config, st: &State, x: &OrderDate) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    let missing = missing_parts(cfg, st, plan);
    let text = missing.iter().map(|(m, q)| format!("{m} {}", q.normalize())).collect::<Vec<_>>().join(", ");
    if !missing.is_empty() && cfg.planning.missing_parts == MissingParts::Refuse {
        return Err(rule(&x.order, format!("missing parts: {text}")));
    }
    let mut d = controlling_post(
        cfg,
        st,
        &ControllingRequest::Status(StatusChange { object: Obj::order(&x.order), date: x.date, action: StatusAction::Release }),
    )?;
    if !missing.is_empty() && cfg.planning.missing_parts == MissingParts::Warn {
        d.messages.push(crate::engine::engine_message("PLN-086", format!("order {} released with missing parts: {text}", x.order)));
    }
    // The order's requisitions came with the status change (`release_requisitions`).
    Ok(d)
}

/// The standard practice: a production order's requisitions for external operations and
/// non-stock items are created with its release (PLN-083), through planning or by a
/// controlling status change alike; `planning.order_requisitions_by_request` keeps them for
/// an explicit request. Orders not built from planning are left alone.
pub(crate) fn release_requisitions(cfg: &Config, st: &State, order: &str, date: Date, d: &mut Draft) -> R<()> {
    if cfg.planning.order_requisitions_by_request {
        return Ok(());
    }
    let Some(plan) = st.planning.orders.get(order) else { return Ok(()) };
    let (reqs, next) = requisitions_for(cfg, st, plan, date)?;
    if !reqs.is_empty() {
        let mut rec = d.planning.take().map(|b| *b).unwrap_or_default();
        rec.requisitions.extend(reqs);
        rec.next = rec.next.max(next);
        d.planning = Some(Box::new(rec));
    }
    Ok(())
}

/// The open requisition of an order for an external operation (`Some(op)`) or a non-stock
/// item (`material`).
fn order_requisition<'a>(st: &'a State, order: &str, operation: Option<u32>, material: &str) -> Option<&'a Requisition> {
    st.planning.requisitions.values().find(|r| {
        r.purchase.as_deref().is_some_and(|p| {
            p.assignment.as_ref().and_then(|a| a.object.as_deref()) == Some(order)
                && p.operation == operation
                && (operation.is_some() || r.material == material)
        }) && r.open() > Decimal::ZERO
    })
}

/// Requisitions assigned to the order for each external operation and non-stock item that is
/// neither ordered nor requested yet (PLN-083): an external operation at its vendor and price
/// on the external-processing account (none configured: no requisition), a non-stock item at
/// its source's price (none: without price) on its consumption element. Numbers continue the
/// planning counter; returns the counter after them.
pub(crate) fn requisitions_for(cfg: &Config, st: &State, plan: &OrderPlan, date: Date) -> R<(Vec<Requisition>, u64)> {
    let mut next = st.planning.next;
    let mut out = Vec::new();
    let number = |next: &mut u64| -> R<String> {
        *next = next.checked_add(1).ok_or(Rejection::Overflow)?;
        Ok(format!("RQ{:07}", *next))
    };
    let assign = |account: String| Some(AccountAssignment { account: Some(account), cost_center: None, object: Some(plan.order.clone()) });
    if let Some(account) = cfg.planning.external_account.clone() {
        for op in &plan.operations {
            let Some(ext) = &op.external else { continue };
            if plan.external_orders.contains_key(&op.number) || order_requisition(st, &plan.order, Some(op.number), "").is_some() {
                continue;
            }
            let delivery = add_days(date, i32::try_from(ext.delivery_days).map_err(|_| Rejection::Overflow)?);
            let price = per_base(ext.price, Decimal::ONE, op.base_quantity, &plan.order)?.round_dp(6);
            out.push(Requisition {
                number: number(&mut next)?,
                material: String::new(),
                plant: plan.plant.clone(),
                segment: Segment::Plant,
                kind: RequisitionKind::Standard,
                quantity: plan.total(),
                release: date,
                delivery,
                available: delivery,
                vendor: Some(ext.vendor.clone()),
                firm: true,
                ordered: Decimal::ZERO,
                components: Vec::new(),
                parent: None,
                purchase: Some(Box::new(RequisitionPurchase {
                    price: Some(price),
                    currency: Some(ext.currency.clone()),
                    assignment: assign(account.clone()),
                    operation: Some(op.number),
                    text: Some(format!("Operation {} of order {}", op.number, plan.order)),
                })),
            });
        }
    }
    for (m, q) in &plan.non_stock {
        if plan.non_stock_orders.contains_key(m) || order_requisition(st, &plan.order, None, m).is_some() || q.is_zero() {
            continue;
        }
        let src = super::mrp::fixed_source(cfg, m, &plan.plant, date);
        let account = prod::component_element(cfg, m, &plan.plant)?;
        out.push(Requisition {
            number: number(&mut next)?,
            material: m.clone(),
            plant: plan.plant.clone(),
            segment: Segment::Plant,
            kind: RequisitionKind::Standard,
            quantity: *q,
            release: date,
            delivery: date,
            available: date,
            vendor: src.map(|s| s.vendor.clone()),
            firm: true,
            ordered: Decimal::ZERO,
            components: Vec::new(),
            parent: None,
            purchase: Some(Box::new(RequisitionPurchase {
                price: src.map(|s| s.price),
                currency: src.map(|s| s.currency.clone()),
                assignment: assign(account),
                operation: None,
                text: None,
            })),
        });
    }
    Ok((out, next))
}

fn withdraw(cfg: &Config, st: &State, x: &Withdrawal, ret: bool) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let res = match x.item {
        Some(i) => Some(plan.reservations.iter().find(|r| r.item == i).ok_or_else(|| rule(&x.order, format!("unknown reservation item {i}")))?),
        None => None,
    };
    let material = match (res, &x.material) {
        (Some(r), Some(m)) if *m != r.material => return Err(rule(m, "material differs from the reservation")),
        (Some(r), _) => r.material.clone(),
        (None, Some(m)) => m.clone(),
        (None, None) => return Err(rule(&x.order, "an unplanned issue names its material")),
    };
    if let Some(r) = res {
        if ret && x.quantity > r.withdrawn {
            return Err(rule(&x.order, format!("return of {} above the {} withdrawn", x.quantity.normalize(), r.withdrawn.normalize())));
        }
        if !ret && r.final_issue {
            return Err(rule(&x.order, format!("reservation item {} is closed by its final issue", r.item)));
        }
    }
    let m = ComponentMovement { order: x.order.clone(), date: x.date, material, plant: plan.plant.clone(), quantity: x.quantity };
    let d = controlling_post(cfg, st, &if ret { ControllingRequest::Return(m) } else { ControllingRequest::Issue(m) })?;
    let events = match res {
        Some(r) => vec![ProductionEvent::Withdrawn {
            order: x.order.clone(),
            item: r.item,
            quantity: if ret { -x.quantity } else { x.quantity },
            final_issue: x.final_issue && !ret,
        }],
        None => Vec::new(),
    };
    Ok(with_events(d, st, events, Vec::new()))
}

/// Activity quantities of an operation for a confirmed quantity: per-lot values once (the
/// first confirmation), the others per quantity (PLN-094).
fn activity_proposal(op: &OrderOperation, q: Decimal, setup: bool, order: &str) -> R<Vec<ConfirmedActivity>> {
    let mut by: BTreeMap<String, Decimal> = BTreeMap::new();
    for v in &op.values {
        let x = if v.per_lot {
            if setup {
                v.value
            } else {
                Decimal::ZERO
            }
        } else {
            per_base(v.value, q, op.base_quantity, order)?
        };
        *by.entry(v.activity.clone()).or_default() += x;
    }
    Ok(by
        .into_iter()
        .map(|(a, x)| ConfirmedActivity { cost_center: op.cost_center.clone(), activity: a, quantity: round_up(x) })
        .filter(|a| a.quantity > Decimal::ZERO)
        .collect())
}

fn confirm(cfg: &Config, st: &State, x: &ConfirmOperation) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    if x.yield_quantity < Decimal::ZERO || x.scrap < Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let op = plan.operations.iter().find(|o| o.number == x.operation).ok_or_else(|| rule(&x.order, format!("unknown operation {}", x.operation)))?;
    if op.confirmation == Confirmation::Impossible {
        return Err(rule(&x.order, format!("operation {} cannot be confirmed", op.number)));
    }
    if op.external.is_some() {
        return Err(rule(&x.order, format!("operation {} is processed externally (received with its purchase order)", op.number)));
    }
    let q = x.yield_quantity + x.scrap;
    // The operations to confirm: a milestone confirms the earlier unconfirmed ones with it
    // (PLN-096); a required confirmation of an earlier operation must exist (PLN-097).
    let mut ops: Vec<&OrderOperation> = Vec::new();
    if !op.rework {
        for before in plan.regular().filter(|o| o.number < op.number) {
            let done = plan.progress.contains_key(&before.number);
            if done || before.confirmation == Confirmation::Impossible || before.external.is_some() {
                continue;
            }
            if op.confirmation == Confirmation::Milestone {
                ops.push(before);
            } else if before.confirmation == Confirmation::Required {
                return Err(rule(&x.order, format!("operation {} must be confirmed before {}", before.number, op.number)));
            }
        }
    }
    ops.push(op);
    // Quantity check (PLN-097, PLN-098): the cumulative quantity of the operation stays within
    // the quantity expected there plus the overdelivery tolerance.
    let tol = cfg.planning.material(&plan.material, &plan.plant).map(|m| m.over_tolerance_pct).unwrap_or_default();
    if !op.rework {
        let done = plan.progress.get(&op.number).map(|p| p.yield_quantity + p.scrap).unwrap_or_default();
        let limit = plan.expected_at(op.number);
        let limit = limit + pct(limit, tol);
        if done + q > limit {
            return Err(rule(
                &x.order,
                format!("operation {} confirmed {} above the {} expected", op.number, (done + q).normalize(), limit.normalize()),
            ));
        }
    }
    let mut events = Vec::new();
    let mut activities = Vec::new();
    for o in &ops {
        let setup = plan.progress.get(&o.number).is_none_or(|p| p.setups == 0);
        if o.number == op.number {
            match &x.activities {
                Some(a) => activities.extend(a.iter().cloned()),
                None => activities.extend(activity_proposal(o, q, setup, &x.order)?),
            }
        } else {
            activities.extend(activity_proposal(o, q, setup, &x.order)?);
        }
        let has_lot = o.values.iter().any(|v| v.per_lot);
        // The scrap is reported at the confirmed operation; an operation a milestone confirms
        // with it passed all the pieces on, so the scrap is counted once (#148).
        let swept = o.number != op.number;
        events.push(ProductionEvent::Confirmed {
            order: x.order.clone(),
            operation: o.number,
            yield_quantity: if swept { q } else { x.yield_quantity },
            scrap: if swept { Decimal::ZERO } else { x.scrap },
            setup: setup && has_lot,
            final_confirmation: x.final_confirmation,
        });
    }
    // Backflush (PLN-092): open backflush reservations of the confirmed operations for their
    // share of the quantity (reservation quantity x confirmed / order quantity). A quantity
    // the unrestricted plant stock cannot cover is not issued: the confirmation posts and the
    // quantity is kept for postprocessing (PLN-093, standard practice).
    let total = plan.total();
    let mut backflush = Vec::new();
    let mut avail: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut failed = Vec::new();
    for o in &ops {
        for r in plan.reservations.iter().filter(|r| r.backflush && r.operation == Some(o.number) && !r.final_issue) {
            if total.is_zero() {
                continue;
            }
            let bq = round_up(r.quantity * q / total);
            if bq.is_zero() {
                continue;
            }
            let have = avail.entry((r.material.clone(), r.plant.clone())).or_insert_with(|| st.stock_of(&r.material, &r.plant).quantity);
            if *have < bq && !crate::valuation::negative_allowed(cfg, &r.material, &r.plant) {
                events.push(ProductionEvent::BackflushFailed { order: x.order.clone(), item: r.item, quantity: bq });
                failed.push(format!("{} {}", r.material, bq.normalize()));
                continue;
            }
            *have -= bq;
            backflush.push(ControllingBackflush { material: r.material.clone(), plant: r.plant.clone(), quantity: bq });
            events.push(ProductionEvent::Withdrawn { order: x.order.clone(), item: r.item, quantity: bq, final_issue: false });
        }
    }
    let last = plan.last_regular() == Some(op.number) && !op.rework;
    let c = prod::Confirmation {
        order: x.order.clone(),
        date: x.date,
        activities,
        yield_quantity: if last { x.yield_quantity } else { Decimal::ZERO },
        scrap: x.scrap,
        final_confirmation: last && x.final_confirmation,
        backflush,
    };
    let mut d = controlling_post(cfg, st, &ControllingRequest::Confirm(Box::new(c)))?;
    // Automatic receipt of the yield at the last operation (PLN-095).
    if last && op.auto_receipt && x.yield_quantity > Decimal::ZERO {
        check_receipt(cfg, st, plan, x.yield_quantity)?;
        let gr = order_receipt(cfg, st, plan, x.date, x.yield_quantity)?;
        merge(&mut d, gr);
    }
    if !failed.is_empty() {
        d.messages.push(crate::engine::engine_message(
            "PLN-093",
            format!("order {}: backflush failed for {}, kept for postprocessing", x.order, failed.join(", ")),
        ));
    }
    Ok(with_events(d, st, events, Vec::new()))
}

/// Postprocessing of failed backflushes (PLN-093): every quantity kept on the order is issued
/// to it now, one issue per material; refused while the stock is still missing.
fn postprocess(cfg: &Config, st: &State, x: &OrderDate) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    if plan.failed.is_empty() {
        return Err(rule(&x.order, "no failed backflush to postprocess"));
    }
    let mut by: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut events = Vec::new();
    for (item, q) in plan.failed.iter().filter(|(_, q)| **q > Decimal::ZERO) {
        let r = plan.reservations.iter().find(|r| r.item == *item).ok_or_else(|| rule(&x.order, format!("unknown reservation item {item}")))?;
        *by.entry((r.material.clone(), r.plant.clone())).or_default() += *q;
        events.push(ProductionEvent::Withdrawn { order: x.order.clone(), item: *item, quantity: *q, final_issue: false });
        events.push(ProductionEvent::BackflushFailed { order: x.order.clone(), item: *item, quantity: -*q });
    }
    let mut d: Option<Draft> = None;
    for ((material, plant), quantity) in by {
        let m = ComponentMovement { order: x.order.clone(), date: x.date, material, plant, quantity };
        let one = controlling_post(cfg, st, &ControllingRequest::Issue(m))?;
        match &mut d {
            Some(d) => merge(d, one),
            None => d = Some(one),
        }
    }
    let mut d = d.ok_or_else(|| rule(&x.order, "no failed backflush to postprocess"))?;
    d.text = format!("Postprocessing of failed backflushes of order {}", x.order);
    Ok(with_events(d, st, events, Vec::new()))
}

/// Receipt of the order's own material (PLN-099): an order of the plant segment into plant
/// stock (controlling receipt); an order for a sales-order item or a project element into the
/// valuated sales-order or project stock of that object (standard practice), at the order's
/// standard, crediting the order like any receipt.
fn order_receipt(cfg: &Config, st: &State, plan: &OrderPlan, date: Date, q: Decimal) -> R<Draft> {
    use crate::special_stock::{SpecialAction, SpecialKind, SpecialMovement};
    let order = &plan.order;
    let special = match &plan.segment {
        Segment::Plant => return controlling_post(cfg, st, &ControllingRequest::Receipt(OrderReceipt { order: order.clone(), date, quantity: q })),
        Segment::SalesOrder { .. } => SpecialKind::SalesOrder,
        Segment::Project { .. } => SpecialKind::Project,
        Segment::Vendor { .. } => return Err(rule(order, "a production order does not receive into stock at a vendor")),
    };
    if !super::object_stock::object_valuated(cfg, &plan.segment) {
        return Err(rule(order, "receipt into non-valuated sales-order or project stock (cost settled to the object) is not built"));
    }
    let p = prod::prod(st, order)?;
    let s = prod::settings(cfg)?;
    let open = p.order.quantity + p.order.quantity * s.overdelivery_pct / Decimal::ONE_HUNDRED - p.delivered;
    if q > open {
        return Err(crate::controlling::err(crate::controlling::ControllingRejection::OverDelivery { order: order.clone(), open }));
    }
    // Valued like the plant receipt: at the standard price of the object's valuation record
    // when the material has standard price control, else at the order's standard.
    let key = crate::valuation::object_key(
        &plan.plant,
        if special == SpecialKind::SalesOrder { crate::valuation::SALES_ORDER } else { crate::valuation::PROJECT },
        &plan.segment.owner(),
    );
    let value = match standard_price(cfg, st, &plan.material, &key)? {
        Some(_) => None,
        None => Some(round_to(crate::engine::mul(p.order.standard, q)?, crate::controlling::dl(cfg)?)),
    };
    let r = SpecialMovement {
        action: SpecialAction::Receipt,
        special,
        owner: plan.segment.owner(),
        date,
        material: plan.material.clone(),
        plant: plan.plant.clone(),
        quantity: q,
        movement_type: Some(s.receipt_movement.clone()),
        storage_location: None,
        stock_type: crate::logistics::StockType::default(),
        cost_center: None,
        account: None,
        reason: None,
        value,
        reference: None,
    };
    // Valuated object stock here (checked above), whatever the materials default says.
    let mut d = crate::special_stock::movement_with(cfg, st, &r, true)?;
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
        l.controlling = Some(ControllingAssign::order(order));
    }
    let off = d.lines.iter().find(|l| l.role == LineRole::Offsetting).ok_or_else(|| Rejection::Internal("receipt without offsetting line".into()))?;
    let mut rec = ControllingRecord::new(crate::controlling::ControllingKind::Movement);
    rec.events.push(crate::controlling::ControllingEvent::Delivered { order: order.clone(), quantity: q, local: -off.local, group: -off.group });
    d.controlling = Some(rec);
    d.text = format!("Receipt from order {} {} x {} into {} stock {}", order, plan.material, q, special.code(), plan.segment.owner());
    Ok(d)
}

/// The order's tolerance (PLN-014).
fn check_receipt(cfg: &Config, st: &State, plan: &OrderPlan, q: Decimal) -> R<()> {
    let delivered = st.controlling.production.get(&plan.order).map(|p| p.delivered).unwrap_or_default();
    let tol = cfg.planning.material(&plan.material, &plan.plant).map(|m| m.over_tolerance_pct).unwrap_or_default();
    let limit = plan.quantity + pct(plan.quantity, tol);
    if delivered + q > limit {
        return Err(rule(
            &plan.order,
            format!("receipt of {} above the open {} (tolerance {} %)", q.normalize(), (limit - delivered).normalize(), tol.normalize()),
        ));
    }
    Ok(())
}

fn receive(cfg: &Config, st: &State, x: &ReceiveOutput) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let material = x.material.clone().unwrap_or_else(|| plan.material.clone());
    if material == plan.material {
        check_receipt(cfg, st, plan, x.quantity)?;
        return order_receipt(cfg, st, plan, x.date, x.quantity);
    }
    // Co- or by-product: received at its standard price, else at the planned price; the
    // factory output line credits the order (PLN-100, PLN-101).
    plan.outputs.iter().find(|o| o.material == material).ok_or_else(|| rule(&material, "not an output of the order"))?;
    prod::prod(st, &x.order)?;
    let s = prod::settings(cfg)?;
    let value = match standard_price(cfg, st, &material, &plan.plant)? {
        Some(_) => None,
        None => {
            let p = st
                .controlling
                .production
                .get(&x.order)
                .and_then(|p| p.order.plan.iter().find(|i| i.resource == Resource::Material(material.clone())));
            let price = p.map(|i| i.price).ok_or_else(|| rule(&material, "no planned price"))?;
            Some(round_to(price * x.quantity, crate::controlling::dl(cfg)?))
        }
    };
    let gm = prod::goods_movement(&s.receipt_movement, x.date, &material, &plan.plant, x.quantity, value);
    let mut d = prod::order_movement(cfg, st, &x.order, &gm)?;
    d.text = format!("Receipt of {material} x {} from order {}", x.quantity, x.order);
    d.controlling = Some(ControllingRecord::new(crate::controlling::ControllingKind::Movement));
    Ok(with_events(d, st, vec![ProductionEvent::Output { order: x.order.clone(), material, quantity: x.quantity }], Vec::new()))
}

fn change_quantity(cfg: &Config, st: &State, x: &ChangeQuantity) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    let co = prod::prod(st, &x.order)?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    if x.quantity < co.delivered {
        return Err(rule(&x.order, "quantity below the quantity delivered"));
    }
    let e = bom::explode(cfg, &plan.material, &plan.plant, x.quantity, plan.start, &plan.segment, Purpose::Production)?;
    // Reservations take the quantities of the re-explosion (fixed quantities stay per order):
    // the n-th reservation of a material and operation gets the n-th stock component of the
    // same material and operation; one that no longer matches follows in proportion (#145).
    let old = plan.total();
    let new_total = e.yield_quantity + e.scrap;
    let mut fresh: BTreeMap<(&str, Option<u32>), Vec<Decimal>> = BTreeMap::new();
    for c in e.components.iter().filter(|c| c.kind == ComponentKind::Stock) {
        fresh.entry((c.material.as_str(), c.operation)).or_default().push(c.quantity);
    }
    let mut used: BTreeMap<(&str, Option<u32>), usize> = BTreeMap::new();
    let mut res = Vec::new();
    for r in &plan.reservations {
        let k = (r.material.as_str(), r.operation);
        let n = used.entry(k).or_default();
        let matched = fresh.get(&k).and_then(|v| v.get(*n)).copied();
        *n = n.saturating_add(1);
        let q = match matched {
            Some(q) => q,
            None if old.is_zero() => Decimal::ZERO,
            None => round_up(crate::engine::div(crate::engine::mul(r.quantity, new_total)?, old)?),
        };
        res.push((r.item, q));
    }
    // Co- and by-products and non-stock items follow in the same proportion.
    let scale = |q: Decimal| if old.is_zero() { Decimal::ZERO } else { round_up(q * new_total / old) };
    let outputs: Vec<(String, Decimal)> = plan.outputs.iter().map(|o| (o.material.clone(), scale(o.quantity))).collect();
    let non_stock: Vec<(String, Decimal)> = plan.non_stock.iter().map(|(m, q)| (m.clone(), scale(*q))).collect();
    // The order is re-costed for the new quantity (setup spread over the new lot; outputs at
    // their new quantities); a standard-price product keeps its standard.
    let mut changed = plan.clone();
    changed.quantity = e.yield_quantity;
    changed.scrap = e.scrap;
    for o in &mut changed.outputs {
        o.quantity = scale(o.quantity);
    }
    let (items, external) = cost_plan(cfg, st, &changed, &e, x.date)?;
    let mut order = co.order.clone();
    order.quantity = e.yield_quantity;
    order.plan = items;
    order.overhead = external;
    let m = crate::engine::material(cfg, &plan.material)?;
    if !(m.price_control == PriceControl::Standard && standard_price(cfg, st, &plan.material, &plan.plant)?.is_some()) {
        order.standard = round_to(order.plan.iter().map(CostItem::value).sum::<Decimal>() + order.overhead, crate::controlling::dl(cfg)?);
    }
    let rec = PlanningRecord {
        production: vec![ProductionEvent::Requantified {
            order: x.order.clone(),
            quantity: e.yield_quantity,
            scrap: e.scrap,
            reservations: res,
            outputs,
            non_stock,
        }],
        next: st.planning.next,
        ..Default::default()
    };
    let mut d = draft(cfg, x.date, format!("Quantity of order {} changed to {}", x.order, x.quantity), rec);
    let mut controlling_rec = ControllingRecord::new(crate::controlling::ControllingKind::ProductionOrder);
    controlling_rec.events.push(crate::controlling::ControllingEvent::ProductionChanged(Box::new(order)));
    d.controlling = Some(controlling_rec);
    Ok(d)
}

fn complete(cfg: &Config, st: &State, x: &OrderDate) -> R<Draft> {
    plan_of(st, &x.order)?;
    let d = controlling_post(
        cfg,
        st,
        &ControllingRequest::Status(StatusChange { object: Obj::order(&x.order), date: x.date, action: StatusAction::TechnicallyComplete }),
    )?;
    Ok(with_events(d, st, vec![ProductionEvent::Completed { order: x.order.clone() }], Vec::new()))
}

/// Purchase order for an external operation: vendor and price from the operation, the line
/// assigned to the production order so its receipt charges the order (PLN-045, PLN-083).
fn external(cfg: &Config, st: &State, x: &OrderExternal) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    let op = plan.operations.iter().find(|o| o.number == x.operation).ok_or_else(|| rule(&x.order, format!("unknown operation {}", x.operation)))?;
    let ext = op.external.as_ref().ok_or_else(|| rule(&x.order, format!("operation {} is not processed externally", op.number)))?;
    if plan.external_orders.contains_key(&op.number) {
        return Err(rule(&x.order, format!("operation {} already ordered", op.number)));
    }
    let account = cfg.planning.external_account.clone().ok_or_else(|| rule(&x.order, "no account for external processing"))?;
    // The operation's requisition, if any, is ordered by this purchase order (PLN-083).
    let req = order_requisition(st, &x.order, Some(op.number), "");
    let q = req.map_or_else(|| plan.total(), Requisition::open);
    let price = per_base(ext.price, Decimal::ONE, op.base_quantity, &x.order)?.round_dp(6);
    let line: OrderLine = serde_json::from_value(serde_json::json!({
        "item": 10,
        "plant": plan.plant,
        "quantity": q,
        "price": price,
        "delivery_date": add_days(x.date, i32::try_from(ext.delivery_days).map_err(|_| Rejection::Overflow)?),
    }))
    .map_err(|e| Rejection::Internal(e.to_string()))?;
    let line = OrderLine {
        account_assignment: Some(AccountAssignment { account: Some(account), cost_center: None, object: Some(x.order.clone()) }),
        ..line
    };
    let po = PurchaseOrder {
        po: x.po.clone(),
        date: x.date,
        vendor: ext.vendor.clone(),
        vendor_account: x.vendor_account.clone(),
        currency: ext.currency.clone(),
        fixed_rate: None,
        terms: None,
        validity: None,
        lines: vec![line],
    };
    let mut d = crate::po_receipt::purchase_order(cfg, st, &po)?;
    d.text = format!("Purchase order {} for operation {} of order {}", x.po, op.number, x.order);
    if let Some(r) = req {
        d.planning = Some(Box::new(PlanningRecord { ordered: vec![(r.number.clone(), q)], next: st.planning.next, ..Default::default() }));
    }
    Ok(with_events(d, st, vec![ProductionEvent::ExternalOrdered { order: x.order.clone(), operation: op.number, po: x.po.clone() }], Vec::new()))
}

/// Purchase order for a non-stock item: the item's source (fixed or only valid) gives vendor
/// and price; the line carries the material and is assigned to the production order with the
/// item's consumption account, so its receipt charges the order (PLN-083).
fn purchase(cfg: &Config, st: &State, x: &OrderPurchase) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    let q = *plan.non_stock.get(&x.material).ok_or_else(|| rule(&x.material, "not a non-stock item of the order"))?;
    let req = order_requisition(st, &x.order, None, &x.material);
    let q = req.map_or(q, Requisition::open);
    if plan.non_stock_orders.contains_key(&x.material) {
        return Err(rule(&x.order, format!("non-stock item {} already ordered", x.material)));
    }
    if blocked(cfg, &x.material, &plan.plant, Blocked::Purchasing) {
        return Err(rule(&x.material, "material blocked for purchasing"));
    }
    let src = super::mrp::fixed_source(cfg, &x.material, &plan.plant, x.date).ok_or_else(|| rule(&x.material, "no source for the non-stock item"))?;
    let account = prod::component_element(cfg, &x.material, &plan.plant)?;
    let line: OrderLine = serde_json::from_value(serde_json::json!({
        "item": 10,
        "plant": plan.plant,
        "quantity": q,
        "price": src.price,
        "delivery_date": x.date,
    }))
    .map_err(|e| Rejection::Internal(e.to_string()))?;
    let line = OrderLine {
        material: Some(x.material.clone()),
        account_assignment: Some(AccountAssignment { account: Some(account), cost_center: None, object: Some(x.order.clone()) }),
        ..line
    };
    let po = PurchaseOrder {
        po: x.po.clone(),
        date: x.date,
        vendor: src.vendor.clone(),
        vendor_account: src.vendor_account.clone(),
        currency: src.currency.clone(),
        fixed_rate: None,
        terms: None,
        validity: None,
        lines: vec![line],
    };
    let mut d = crate::po_receipt::purchase_order(cfg, st, &po)?;
    d.text = format!("Purchase order {} for non-stock item {} of order {}", x.po, x.material, x.order);
    if let Some(r) = req {
        d.planning = Some(Box::new(PlanningRecord { ordered: vec![(r.number.clone(), q)], next: st.planning.next, ..Default::default() }));
    }
    Ok(with_events(
        d,
        st,
        vec![ProductionEvent::NonStockOrdered { order: x.order.clone(), material: x.material.clone(), po: x.po.clone() }],
        Vec::new(),
    ))
}

/// Settlement of the order's variance (controlling). For an order with co-products the joint
/// cost is apportioned (PLN-100, standard practice) over the header material and its
/// co-products by their equivalence numbers alone. The base is cumulative: the joint cost to
/// date (the balance now, plus every receipt credit of these outputs, plus the variances
/// already settled to them); each output's variance now is its share less its receipts and
/// less what earlier settlements gave it, so a later settlement only distributes what is new.
/// The per-output amounts are posted even when they add up to zero. By-products are not
/// shares: their receipt only lowers the joint cost.
fn settle(cfg: &Config, st: &State, x: &OrderDate) -> R<Draft> {
    let plan = plan_of(st, &x.order)?;
    let req = ControllingRequest::Settle(crate::controlling::Settle { sender: Obj::order(&x.order), date: x.date, full: true });
    let co_products: Vec<&OrderOutput> = plan.outputs.iter().filter(|o| o.co_product).collect();
    if co_products.is_empty() {
        return controlling_post(cfg, st, &req);
    }
    let (mut d, nothing) = match controlling_post(cfg, st, &req) {
        Ok(d) => (d, None),
        Err(e @ Rejection::Controlling(crate::controlling::ControllingRejection::NothingToSettle(_))) => (Draft::default(), Some(e)),
        Err(e) => return Err(e),
    };
    // (material, equivalence number, receipt credit + settled before, local and group)
    let main = st.controlling.production.get(&x.order).map(|p| p.received).unwrap_or_default();
    let before = |m: &str| plan.apportioned.get(m).copied().unwrap_or_default();
    let (bl, bg) = before(&plan.material);
    let mut outs: Vec<(String, Decimal, Decimal, Decimal)> = vec![(plan.material.clone(), plan.equivalence, main.local + bl, main.group + bg)];
    for o in co_products {
        let v = st.controlling.resources.get(&(x.order.clone(), Resource::Material(o.material.clone()))).copied().unwrap_or_default();
        let (bl, bg) = before(&o.material);
        outs.push((o.material.clone(), o.equivalence, -v.local + bl, -v.group + bg));
    }
    let whole: Decimal = outs.iter().map(|o| o.1).sum();
    if whole <= Decimal::ZERO || outs.iter().any(|o| o.1 < Decimal::ZERO) {
        return Err(rule(&x.order, "equivalence numbers of the outputs must be positive"));
    }
    let pos = d.lines.iter().position(|l| l.role == LineRole::PriceDifference);
    let pd = match pos {
        Some(i) => d.lines.remove(i),
        None => {
            let mut l = crate::controlling::ledger_line("", Decimal::ZERO, Decimal::ZERO, None);
            l.role = LineRole::PriceDifference;
            l.plant = Some(plan.plant.clone());
            if cfg.controlling.market_derivation {
                l.controlling = Some(ControllingAssign::market(&[("product", &plan.material)]));
            }
            l
        }
    };
    let dl = crate::controlling::dl(cfg)?;
    let dg = crate::engine::decimals(cfg, &cfg.group_currency)?;
    // Joint cost to date = variance now + receipt credits + variances settled before.
    let joint_l = pd.local + outs.iter().map(|o| o.2).sum::<Decimal>();
    let joint_g = pd.group + outs.iter().map(|o| o.3).sum::<Decimal>();
    let (mut rl, mut rg) = (pd.local, pd.group);
    let n = outs.len();
    let mut split = Vec::new();
    let mut events = Vec::new();
    let (mut stock_lines, mut deltas) = (Vec::new(), Vec::new());
    // Valuation key of the outputs: the order's receiving record.
    let key = st.controlling.production.get(&x.order).map(|p| p.order.plant.clone()).unwrap_or_else(|| plan.plant.clone());
    for (i, (m, w, cl, cg)) in outs.into_iter().enumerate() {
        let (l, g) = if i + 1 == n { (rl, rg) } else { (share(joint_l, w, whole, dl)? - cl, share(joint_g, w, whole, dg)? - cg) };
        rl -= l;
        rg -= g;
        if l.is_zero() && g.is_zero() {
            continue;
        }
        let class = crate::valuation::class_for(cfg, &m, Some(&plan.plant))?;
        // A moving-price output's stock takes its share by coverage of the quantity it
        // received from the order, the rest goes to price differences (MAT-109, #321;
        // `planning.co_product_variance_to_price_differences` keeps all of it there).
        let to_stock = if cfg.planning.co_product_variance_to_price_differences {
            crate::logistics::Amt::default()
        } else {
            let q = if m == plan.material {
                st.controlling.production.get(&x.order).map(|p| p.delivered).unwrap_or_default()
            } else {
                plan.received.get(&m).copied().unwrap_or_default()
            };
            crate::valuation::variance_to_stock(cfg, st, &m, &key, crate::logistics::Amt { doc: l, local: l, group: g }, q, &cfg.local_currency)?
        };
        if !to_stock.is_zero() {
            let mut sl = crate::valuation::stock_line(cfg, &m, &key, Decimal::ZERO, to_stock)?;
            sl.quantity = None;
            stock_lines.push(sl);
            deltas.push(crate::valuation::delta(&m, &key, Decimal::ZERO, to_stock));
        }
        let (full_l, full_g) = (l, g);
        let (l, g) = (l - to_stock.local, g - to_stock.group);
        let mut line = pd.clone();
        line.account = crate::engine::determine(cfg, AutoKey::PriceDifference, Some(&class))?;
        line.local = l;
        line.group = g;
        line.doc = l;
        line.material = Some(m.clone());
        if line.controlling.as_ref().is_some_and(|c| !c.market.is_empty()) {
            line.controlling = Some(ControllingAssign::market(&[("product", &m)]));
        }
        if !(l.is_zero() && g.is_zero() && !to_stock.is_zero()) {
            split.push(line);
        }
        events.push(ProductionEvent::Apportioned { order: x.order.clone(), material: m, local: full_l, group: full_g });
    }
    if let Some(e) = nothing {
        if split.is_empty() && deltas.is_empty() {
            return Err(e);
        }
        // Nothing left on the order, but the shares differ from the receipts: post the
        // offsetting per-output amounts as a settlement of zero.
        let mut rec = ControllingRecord::new(crate::controlling::ControllingKind::Settlement);
        rec.events.push(crate::controlling::ControllingEvent::Settled {
            object: Obj::order(&x.order),
            full: true,
            local: Decimal::ZERO,
            group: Decimal::ZERO,
        });
        d = Draft {
            doc_type: crate::controlling::doc_type(cfg)?,
            date: x.date,
            currency: cfg.local_currency.clone(),
            text: format!("Settlement of production order {} (co-product shares)", x.order),
            controlling: Some(rec),
            ..Draft::default()
        };
    }
    let at = pos.unwrap_or(d.lines.len());
    for (i, l) in split.into_iter().enumerate() {
        d.lines.insert(at + i, l);
    }
    if !deltas.is_empty() {
        d.lines.extend(stock_lines);
        d.stock.extend(deltas);
        d.material_movement = true;
    }
    Ok(with_events(d, st, events, Vec::new()))
}

/// Open reservation quantity of the production orders that still demand (not completed).
pub fn open_reservations(st: &State) -> Vec<(&str, &Reservation)> {
    st.planning
        .orders
        .values()
        .filter(|o| !o.completed)
        .flat_map(|o| o.reservations.iter().filter(|r| r.open() > Decimal::ZERO).map(move |r| (o.order.as_str(), r)))
        .collect()
}
