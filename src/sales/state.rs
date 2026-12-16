//! Sales state: what is ordered, delivered, billed, held, scheduled and accrued. Changed only
//! by the sales records of posted documents (a reversal applies its original's record with
//! the opposite sign), so `check::audit` can re-derive it from the documents.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemState {
    pub material: String,
    pub category: String,
    pub ordered: Decimal,
    pub delivered: Decimal,
    pub billed: Decimal,
    /// Net + tax of the ordered quantity in company currency (credit exposure).
    pub gross_local: Decimal,
    /// Plan dates billed and the share of the item value billed by milestones.
    pub plan_billed: BTreeSet<usize>,
    pub fraction: Decimal,
    /// Events recorded for the item (plan blocks released).
    pub events: BTreeSet<String>,
    /// Quantity invoiced by the supplier of a third-party item (SAL-105).
    pub supplied: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrderState {
    pub kind: OrderKind,
    pub payer: String,
    pub sold_to: String,
    pub currency: String,
    pub credit_block: bool,
    pub credit_released: Option<Decimal>,
    pub billing_block: bool,
    pub items: BTreeMap<u32, ItemState>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveryState {
    pub order: String,
    /// item -> (delivered, billed)
    pub items: BTreeMap<u32, (Decimal, Decimal)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldState {
    pub payer: String,
    pub reason: Option<HoldReason>,
    pub value: Decimal,
    /// The ledger document that posted the billing.
    pub released: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DpRequestState {
    pub order: String,
    pub payer: String,
    pub currency: String,
    pub amount: Decimal,
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DpItem {
    pub order: String,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    pub tax: Vec<(String, Decimal, Decimal, Decimal)>,
    pub settled: bool,
}

/// Revenue schedule of an order item (company and group currency).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    pub start: Option<Date>,
    pub months: u32,
    pub months_done: u32,
    pub billed: (Decimal, Decimal),
    pub recognized: (Decimal, Decimal),
    /// Revenue accounts of what was billed (weights for releasing the deferral).
    pub accounts: BTreeMap<String, (Decimal, Decimal)>,
    pub cost_deferred: (Decimal, Decimal),
    pub cost_released: (Decimal, Decimal),
    pub event_done: bool,
}

impl Schedule {
    /// Billed, not yet recognised (negative: recognised ahead of billing = unbilled).
    pub fn deferred(&self) -> (Decimal, Decimal) {
        (self.billed.0 - self.recognized.0, self.billed.1 - self.recognized.1)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RebateState {
    pub accrued: Decimal,
    pub paid: Decimal,
    pub closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SalesState {
    pub orders: BTreeMap<String, OrderState>,
    pub deliveries: BTreeMap<String, DeliveryState>,
    pub held: BTreeMap<String, HeldState>,
    pub dp_requests: BTreeMap<String, DpRequestState>,
    pub dp_items: BTreeMap<ItemRef, DpItem>,
    pub schedules: BTreeMap<(String, u32, u32), Schedule>,
    pub rebates: BTreeMap<String, RebateState>,
    /// Billing document -> the invoice list it is on (SAL-055).
    pub listed: BTreeMap<String, String>,
    /// Subscriptions (SAL-070a to SAL-070h).
    pub subscriptions: BTreeMap<String, super::subscription::SubState>,
}

fn add2(a: &mut (Decimal, Decimal), b: (Decimal, Decimal), s: Decimal) {
    a.0 += b.0 * s;
    a.1 += b.1 * s;
}

impl SalesState {
    /// Apply a posted document: its own record, and the opposite of the record of the
    /// document it reverses.
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(o) = &d.reverses {
            if let Some(rec) = docs.get(o).and_then(|x| x.sales.as_deref()) {
                self.record(o, rec, Decimal::NEGATIVE_ONE);
            }
        }
        if let Some(rec) = d.sales.as_deref() {
            self.record(&d.number, rec, Decimal::ONE);
        }
    }

    pub(crate) fn cost_released_for(&self, order: &str, item: u32) -> bool {
        self.schedules.get(&(order.to_string(), item, 0)).is_some_and(|s| !s.cost_released.0.is_zero())
    }

    fn item(&mut self, order: &str, item: u32) -> Option<&mut ItemState> {
        self.orders.get_mut(order).and_then(|o| o.items.get_mut(&item))
    }

    fn billed_items(&mut self, items: &[BilledItem], s: Decimal) {
        for bi in items {
            if let Some(it) = self.item(&bi.order, bi.item) {
                it.billed += bi.quantity * s;
                it.fraction += bi.fraction * s;
                if let Some(i) = bi.plan_index {
                    if s > Decimal::ZERO {
                        it.plan_billed.insert(i);
                    } else {
                        it.plan_billed.remove(&i);
                    }
                }
            }
            if let Some(dl) = &bi.delivery {
                if let Some(x) = self.deliveries.get_mut(dl).and_then(|x| x.items.get_mut(&bi.item)) {
                    x.1 += bi.quantity * s;
                }
            }
        }
    }

    fn recognised(&mut self, list: &[Recognised], s: Decimal) {
        for r in list {
            let sc = self.schedules.entry(r.key.clone()).or_default();
            add2(&mut sc.recognized, r.amount, s);
            add2(&mut sc.cost_released, r.cost, s);
            if s > Decimal::ZERO {
                sc.months_done += r.months;
            } else {
                sc.months_done = sc.months_done.saturating_sub(r.months);
            }
            if r.event_done {
                sc.event_done = s > Decimal::ZERO;
            }
        }
    }

    fn record(&mut self, number: &str, rec: &SalesRecord, s: Decimal) {
        let pos = s > Decimal::ZERO;
        match rec {
            SalesRecord::Order(o) => {
                if !pos {
                    self.orders.remove(number);
                    return;
                }
                let order = &o.order;
                let items = order
                    .items
                    .iter()
                    .map(|i| {
                        let gross = o.values.iter().find(|v| v.item == i.item).map_or(Decimal::ZERO, |v| v.gross_local);
                        (
                            i.item,
                            ItemState {
                                material: i.material.clone(),
                                category: i.category.clone(),
                                ordered: i.quantity,
                                gross_local: gross,
                                ..ItemState::default()
                            },
                        )
                    })
                    .collect();
                self.orders.insert(
                    number.to_string(),
                    OrderState {
                        kind: order.kind,
                        payer: order.payer.clone().unwrap_or_else(|| order.sold_to.clone()),
                        sold_to: order.sold_to.clone(),
                        currency: order.currency.clone(),
                        credit_block: o.credit_block,
                        credit_released: None,
                        billing_block: order.billing_block,
                        items,
                    },
                );
            }
            SalesRecord::Delivery(dl) => {
                for i in &dl.items {
                    if let Some(it) = self.item(&dl.order, i.item) {
                        it.delivered += i.quantity * s;
                    }
                    if !i.deferred_cost.0.is_zero() || !i.deferred_cost.1.is_zero() {
                        let sc = self.schedules.entry((dl.order.clone(), i.item, 0)).or_default();
                        add2(&mut sc.cost_deferred, i.deferred_cost, s);
                    }
                }
                if pos {
                    let items = dl.items.iter().map(|i| (i.item, (i.quantity, Decimal::ZERO))).collect();
                    self.deliveries.insert(number.to_string(), DeliveryState { order: dl.order.clone(), items });
                } else {
                    self.deliveries.remove(number);
                }
            }
            SalesRecord::Billing(b) => {
                // Cancellation of selected items (SAL-124): its items are billed no more.
                if b.category == Category::Cancellation && !b.items.is_empty() {
                    self.billed_items(&b.items, -s);
                    return;
                }
                if matches!(b.category, Category::ProForma | Category::Cancellation | Category::DownPaymentRequest) {
                    return;
                }
                // A released held billing was counted when it was held; its cancellation
                // takes the quantities back.
                if b.from_held.is_none() || !pos {
                    self.billed_items(&b.items, s);
                }
                for bi in &b.items {
                    if let Some(rv) = &bi.rev {
                        let sc = self.schedules.entry(rv.key.clone()).or_default();
                        add2(&mut sc.billed, rv.billed, s);
                        add2(&mut sc.recognized, rv.recognized, s);
                        for (a, l, g) in &rv.accounts {
                            add2(sc.accounts.entry(a.clone()).or_default(), (*l, *g), s);
                        }
                        if pos && rv.start.is_some() {
                            sc.start = rv.start;
                            sc.months = rv.months;
                        }
                    }
                    for r in &bi.rebates {
                        self.rebates.entry(r.agreement.clone()).or_default().accrued += r.accrual * s;
                    }
                }
                for it in &b.dp_settled {
                    if let Some(x) = self.dp_items.get_mut(it) {
                        x.settled = pos;
                    }
                }
                if let (Some(h), true) = (&b.from_held, pos) {
                    if let Some(x) = self.held.get_mut(h) {
                        x.released = Some(number.to_string());
                    }
                }
            }
            SalesRecord::Held(h) => {
                if pos {
                    self.held
                        .insert(number.to_string(), HeldState { payer: h.payer.clone(), reason: Some(h.reason), value: h.value, released: None });
                } else {
                    self.held.remove(number);
                }
                self.billed_items(&h.items, s);
            }
            SalesRecord::ReleaseBillingBlock { order, .. } => {
                if let Some(o) = self.orders.get_mut(order) {
                    o.billing_block = !pos;
                }
            }
            SalesRecord::ReleaseCredit { order, value, .. } => {
                if let Some(o) = self.orders.get_mut(order) {
                    o.credit_released = if pos { Some(*value) } else { None };
                }
            }
            SalesRecord::Event { order, item, event, recognised } => {
                if let Some(it) = self.item(order, *item) {
                    if pos {
                        it.events.insert(event.clone());
                    } else {
                        it.events.remove(event);
                    }
                }
                self.recognised(recognised, s);
            }
            SalesRecord::DownPaymentRequest(r) => {
                if let Some(it) = self.item(&r.order, r.item) {
                    if pos {
                        it.plan_billed.insert(r.plan_index);
                    } else {
                        it.plan_billed.remove(&r.plan_index);
                    }
                }
                if pos {
                    self.dp_requests.insert(
                        number.to_string(),
                        DpRequestState { order: r.order.clone(), payer: r.payer.clone(), currency: r.currency.clone(), amount: r.amount, open: true },
                    );
                } else {
                    self.dp_requests.remove(number);
                }
            }
            SalesRecord::DownPayment(dp) => {
                let it = ItemRef { document: number.to_string(), line: dp.line };
                if pos {
                    self.dp_items.insert(
                        it,
                        DpItem { order: dp.order.clone(), doc: dp.doc, local: dp.local, group: dp.group, tax: dp.tax.clone(), settled: false },
                    );
                } else {
                    self.dp_items.remove(&it);
                }
                if let Some(r) = dp.request.as_ref().and_then(|r| self.dp_requests.get_mut(r)) {
                    r.open = !pos;
                }
            }
            SalesRecord::Recognition(list) => self.recognised(list, s),
            SalesRecord::Rebate(r) => {
                let a = self.rebates.entry(r.agreement.clone()).or_default();
                a.accrued += r.accrual * s;
                a.paid += r.paid * s;
                if r.close {
                    a.closed = pos;
                }
            }
            SalesRecord::Supplied { order, item, quantity } => {
                if let Some(it) = self.item(order, *item) {
                    it.supplied += *quantity * s;
                }
            }
            SalesRecord::Subscription(r) => super::subscription::apply(&mut self.subscriptions, number, r, s),
            SalesRecord::List(l) => {
                for b in &l.billings {
                    if pos {
                        self.listed.insert(b.clone(), number.to_string());
                    } else {
                        self.listed.remove(b);
                    }
                }
            }
        }
    }
}
