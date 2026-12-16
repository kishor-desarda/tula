//! Maintenance state re-derived from the documents' maintenance records. A reversal applies
//! its original's record with the opposite sign.

use super::*;

/// A maintenance order as created: the plan, the derived rule and the controlling master.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintOrder {
    pub order: String,
    pub order_type: String,
    pub kind: MaintKind,
    pub activity: Activity,
    #[serde(default)]
    pub object: Option<String>,
    pub created: Date,
    #[serde(default)]
    pub superior: Option<String>,
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub components: Vec<Component>,
    /// Unit price of each planned component at creation (reservation value).
    #[serde(default)]
    pub component_prices: Vec<Decimal>,
    #[serde(default)]
    pub services: Vec<Service>,
    /// Planned costs by value category (MNT-020).
    #[serde(default)]
    pub planned: BTreeMap<ValueCategory, Decimal>,
    #[serde(default)]
    pub estimated: BTreeMap<ValueCategory, Decimal>,
    pub rules: Vec<MaintRule>,
    /// Controlling master: kind maintenance, cost centre, profit centre, budget, settlement
    /// profile and the plain settlement rule (empty when the rule splits by element group).
    pub master: crate::controlling::OrderMaster,
    #[serde(default)]
    pub capitalise_reason: Option<String>,
    #[serde(default)]
    pub refurbishment: Option<Refurbishment>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaintState {
    pub orders: BTreeMap<String, MaintOrder>,
    /// Installation history per equipment: (from date, location; none = dismantled).
    pub installations: BTreeMap<String, Vec<(Date, Option<String>)>>,
    /// Net quantity issued per (order, material).
    pub issued: BTreeMap<(String, String), Decimal>,
    /// Serialised equipment issued from stock to an order.
    pub serials: BTreeMap<String, String>,
    /// Hours confirmed per order.
    pub hours: BTreeMap<String, Decimal>,
    /// Final confirmations per order (count).
    pub final_confirmations: BTreeMap<String, i32>,
    /// Refurbished quantity and value received per order.
    pub received: BTreeMap<String, (Decimal, Decimal)>,
    /// Orders whose last refurbishment receipt was posted.
    pub last_received: BTreeMap<String, i32>,
    /// Plan calls: (plan, due date) -> order.
    pub calls: BTreeMap<(String, Date), String>,
    /// Warranty claims per order.
    pub claimed: BTreeMap<String, Decimal>,
    /// Preventive maintenance: readings, plan calls, notifications.
    pub plans: plan::PlanState,
    /// Settled so far by each element-group line of an order's rule: (order, line) -> amount.
    pub rule_settled: BTreeMap<(String, u32), Decimal>,
}

impl MaintState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(o) = &d.reverses {
            if let Some(rec) = docs.get(o).and_then(|x| x.maint.as_deref()) {
                self.record(rec, Decimal::NEGATIVE_ONE);
            }
        }
        if let Some(rec) = d.maint.as_deref() {
            self.record(rec, Decimal::ONE);
        }
    }

    /// Net quantity of a material issued to an order (all valuation types).
    pub fn issued_of(&self, order: &str, material: &str) -> Decimal {
        self.issued.get(&(order.to_string(), material.to_string())).copied().unwrap_or_default()
    }

    /// Location of an equipment on a date (installation history).
    pub fn location_on(&self, equipment: &str, date: Date) -> Option<&str> {
        self.installations.get(equipment)?.iter().rev().find(|(from, _)| *from <= date).and_then(|(_, l)| l.as_deref())
    }

    fn record(&mut self, rec: &MaintRecord, s: Decimal) {
        let one = if s > Decimal::ZERO { 1 } else { -1 };
        for e in &rec.events {
            match e {
                MaintEvent::Installed { equipment, location, date } => {
                    if s > Decimal::ZERO {
                        self.installations.entry(equipment.clone()).or_default().push((*date, Some(location.clone())));
                    }
                }
                MaintEvent::Dismantled { equipment, date } => {
                    if s > Decimal::ZERO {
                        self.installations.entry(equipment.clone()).or_default().push((*date, None));
                    }
                }
                MaintEvent::Order(o) => {
                    if s > Decimal::ZERO {
                        self.orders.insert(o.order.clone(), (**o).clone());
                    }
                }
                MaintEvent::PlanCalled { plan, due, order } => {
                    if s > Decimal::ZERO {
                        self.calls.insert((plan.clone(), *due), order.clone());
                    }
                }
                MaintEvent::Issued { order, material, quantity, equipment } => {
                    *self.issued.entry((order.clone(), material.clone())).or_default() += *quantity * s;
                    if let Some(eq) = equipment {
                        // Issue (positive) or return (negative), mirrored by a reversal.
                        if *quantity * s > Decimal::ZERO {
                            self.serials.insert(eq.clone(), order.clone());
                        } else {
                            self.serials.remove(eq);
                        }
                    }
                }
                MaintEvent::Confirmed { order, hours, final_confirmation, .. } => {
                    *self.hours.entry(order.clone()).or_default() += *hours * s;
                    if *final_confirmation {
                        *self.final_confirmations.entry(order.clone()).or_default() += one;
                    }
                }
                MaintEvent::Received { order, quantity, local, last } => {
                    let r = self.received.entry(order.clone()).or_default();
                    r.0 += *quantity * s;
                    r.1 += *local * s;
                    if *last {
                        *self.last_received.entry(order.clone()).or_default() += one;
                    }
                }
                MaintEvent::Capitalised { .. } => {}
                MaintEvent::Plan(p) => self.plans.record(p, s),
                MaintEvent::RuleSettled { order, rule, amount } => {
                    *self.rule_settled.entry((order.clone(), *rule)).or_default() += *amount * s;
                }
                MaintEvent::Claimed { order, amount, .. } => {
                    *self.claimed.entry(order.clone()).or_default() += *amount * s;
                }
            }
        }
        self.issued.retain(|_, v| !v.is_zero());
        self.hours.retain(|_, v| !v.is_zero());
        self.final_confirmations.retain(|_, v| *v != 0);
        self.received.retain(|_, v| !(v.0.is_zero() && v.1.is_zero()));
        self.last_received.retain(|_, v| *v != 0);
        self.claimed.retain(|_, v| !v.is_zero());
        self.rule_settled.retain(|_, v| !v.is_zero());
    }
}
