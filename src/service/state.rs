//! Service state, changed only by the service records of posted documents (a reversal undoes
//! its original's record), so `check::audit` re-derives it.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pool {
    pub serial: Option<String>,
    pub billing: String,
    pub item: u32,
    pub material: String,
    pub customer: String,
    pub start: Date,
    /// Last day covered (inclusive).
    pub end: Date,
    pub provided: Decimal,
    pub adjusted: Decimal,
    pub used: Decimal,
    pub released: Decimal,
    /// Counter limit of the warranty (none: by date only).
    pub counter: Option<CounterLimit>,
}

/// Last covered day of a stored end: records made before the end was stored as the last day
/// hold start + months (the first day not covered).
fn last_of(end: Date, last_day: bool) -> Date {
    if last_day {
        end
    } else {
        end.add_days(-1)
    }
}

impl Pool {
    pub fn remaining(&self) -> Decimal {
        self.provided + self.adjusted - self.used - self.released
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Status {
    Open,
    Complete,
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderState {
    pub order: ServiceOrder,
    pub status: Status,
    /// Cost document -> cost.
    pub costs: BTreeMap<String, CostRecord>,
    /// Cost documents billed by billing requests.
    pub billed: BTreeSet<String>,
    pub billing_requests: Vec<String>,
    pub settled: Option<SettleRecord>,
    pub wip: Decimal,
    /// Loaners at the customer for the order: (material, plant) -> quantity (SRV-045).
    pub loaners: BTreeMap<(String, String), Decimal>,
}

impl OrderState {
    /// Quantity of a loaner still at the customer for the order.
    pub fn lent(&self, material: &str, plant: &str) -> Decimal {
        self.loaners.get(&(material.to_string(), plant.to_string())).copied().unwrap_or_default()
    }

    /// Net quantity and value of a spare part issued to the order from a plant (records made
    /// before the plant was recorded count for every plant).
    pub fn issued(&self, material: &str, plant: &str) -> (Decimal, Decimal) {
        self.costs
            .values()
            .filter(|c| c.material.as_deref() == Some(material) && c.plant.as_deref().is_none_or(|p| p == plant))
            .fold((Decimal::ZERO, Decimal::ZERO), |a, c| (a.0 + c.quantity.unwrap_or_default(), a.1 + c.amount))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VendorClaimState {
    pub vendor: String,
    pub amount: Decimal,
    pub answered: Option<Decimal>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceState {
    /// Warranty per machine (serial number) or per invoice item.
    pub pools: BTreeMap<String, Pool>,
    /// Serial number -> pool.
    pub serials: BTreeMap<String, String>,
    /// (billing, item) provided for.
    pub provided: BTreeSet<(String, u32)>,
    pub orders: BTreeMap<String, OrderState>,
    /// Customer claims: id -> (machine, accepted, from provision).
    pub claims: BTreeMap<String, (String, Decimal, Decimal)>,
    pub vendor_claims: BTreeMap<String, VendorClaimState>,
    /// Supplier warranties: (machine pool, supplier, component) -> (start, end) (SRV-004).
    pub supplier: BTreeMap<(String, String, String), (Date, Date)>,
    /// Measurement readings per warranty pool: (date, unit, value).
    pub readings: BTreeMap<String, Vec<(Date, String, Decimal)>>,
}

impl ServiceState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(orig) = d.reverses.as_ref().and_then(|r| docs.get(r)) {
            if let Some(rec) = orig.service.as_deref() {
                self.record(rec, &orig.number, false);
            }
            return;
        }
        if let Some(rec) = d.service.as_deref() {
            self.record(rec, &d.number, true);
        }
    }

    fn record(&mut self, rec: &ServiceRecord, doc: &str, on: bool) {
        let s = if on { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
        match rec {
            ServiceRecord::Provision(pools) => {
                for p in pools {
                    if on {
                        self.pools.insert(
                            p.id.clone(),
                            Pool {
                                serial: p.serial.clone(),
                                billing: p.billing.clone(),
                                item: p.item,
                                material: p.material.clone(),
                                customer: p.customer.clone(),
                                start: p.start,
                                end: last_of(p.end, p.last_day),
                                provided: p.amount,
                                counter: p.counter.clone(),
                                ..Pool::default()
                            },
                        );
                        if let Some(sn) = &p.serial {
                            self.serials.insert(sn.clone(), p.id.clone());
                        }
                        self.provided.insert((p.billing.clone(), p.item));
                    } else {
                        self.pools.remove(&p.id);
                        if let Some(sn) = &p.serial {
                            self.serials.remove(sn);
                        }
                        self.provided.remove(&(p.billing.clone(), p.item));
                    }
                }
            }
            ServiceRecord::Start { machine, start, end, last_day } => {
                if let Some(p) = self.pools.get_mut(machine) {
                    (p.start, p.end) = (*start, last_of(*end, *last_day));
                }
            }
            ServiceRecord::Order(o) => {
                self.orders.insert(
                    o.id.clone(),
                    OrderState {
                        order: (**o).clone(),
                        status: Status::Open,
                        costs: BTreeMap::new(),
                        billed: BTreeSet::new(),
                        billing_requests: Vec::new(),
                        settled: None,
                        wip: Decimal::ZERO,
                        loaners: BTreeMap::new(),
                    },
                );
            }
            ServiceRecord::Cost(c) => {
                if let Some(o) = self.orders.get_mut(&c.order) {
                    if on {
                        o.costs.insert(doc.to_string(), c.clone());
                    } else {
                        o.costs.remove(doc);
                    }
                }
            }
            ServiceRecord::Complete { order } => {
                if let Some(o) = self.orders.get_mut(order) {
                    o.status = Status::Complete;
                }
            }
            ServiceRecord::Settle(x) => {
                if let Some(o) = self.orders.get_mut(&x.order) {
                    o.status = if on { Status::Settled } else { Status::Complete };
                    o.settled = if on { Some(x.clone()) } else { None };
                }
                if let Some(p) = x.machine.as_ref().and_then(|m| self.pools.get_mut(m)) {
                    p.used += s * x.provision;
                }
            }
            ServiceRecord::BillingRequest { order, costs } => {
                if let Some(o) = self.orders.get_mut(order) {
                    o.billed.extend(costs.iter().cloned());
                    o.billing_requests.push(doc.to_string());
                }
            }
            ServiceRecord::Wip(list) => {
                for (id, v) in list {
                    if let Some(o) = self.orders.get_mut(id) {
                        o.wip += s * *v;
                    }
                }
            }
            ServiceRecord::Adjust { machine, amount } => {
                if let Some(p) = self.pools.get_mut(machine) {
                    p.adjusted += s * *amount;
                }
            }
            ServiceRecord::Expiry(list) => {
                for (id, v) in list {
                    if let Some(p) = self.pools.get_mut(id) {
                        p.released += s * *v;
                    }
                }
            }
            ServiceRecord::Claim { id, machine, accepted, provision } => {
                if let Some(p) = self.pools.get_mut(machine) {
                    p.used += s * *provision;
                }
                if on {
                    self.claims.insert(id.clone(), (machine.clone(), *accepted, *provision));
                } else {
                    self.claims.remove(id);
                }
            }
            ServiceRecord::VendorClaim { id, vendor, amount } => {
                if on {
                    self.vendor_claims.insert(id.clone(), VendorClaimState { vendor: vendor.clone(), amount: *amount, answered: None });
                } else {
                    self.vendor_claims.remove(id);
                }
            }
            ServiceRecord::SupplierWarranty(w) => {
                // Not reversed (a later record replaces the period).
                if on {
                    self.supplier.insert((w.machine.clone(), w.vendor.clone(), w.component.clone()), (w.start, last_of(w.end, w.last_day)));
                }
            }
            ServiceRecord::Reading { machine, date, unit, value } => {
                let list = self.readings.entry(machine.clone()).or_default();
                let x = (*date, unit.clone(), *value);
                if on {
                    list.push(x);
                } else if let Some(i) = list.iter().position(|y| *y == x) {
                    list.remove(i);
                }
                if list.is_empty() {
                    self.readings.remove(machine);
                }
            }
            ServiceRecord::Loaner(l) => {
                if let Some(o) = self.orders.get_mut(&l.order) {
                    let q = o.loaners.entry((l.material.clone(), l.plant.clone())).or_default();
                    *q += s * l.quantity;
                    if q.is_zero() {
                        o.loaners.remove(&(l.material.clone(), l.plant.clone()));
                    }
                }
            }
            ServiceRecord::VendorAnswer { id, accepted } => {
                if let Some(v) = self.vendor_claims.get_mut(id) {
                    v.answered = if on { Some(*accepted) } else { None };
                }
            }
        }
    }
}
