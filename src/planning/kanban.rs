//! Kanban (PLN-078): control cycles that replenish a production supply area by containers.
//! A container set empty starts its replenishment element; set full it is available again
//! (build decision 30).
//!
//! * In-house: the empty signal creates a firm planned order for the container quantity
//!   (available after the cycle's replenishment days), converted and received like any
//!   planned order.
//! * External: the empty signal is a just-in-time call: a firm requisition for the container
//!   quantity, from the cycle's vendor (else the fixed or only valid source), delivered after
//!   the replenishment days; it is ordered and received like any requisition.
//! * Stock transfer: the full signal posts the transfer of the container quantity from the
//!   cycle's source storage location to the supply area's storage location.
//!
//! Containers start full. A container is set empty only when full and full only when empty.
//! Kanban documents are not reversed: the next signal changes the container.

use super::*;

/// How a control cycle is replenished.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Replenishment {
    InHouse,
    External {
        #[serde(default)]
        vendor: Option<String>,
    },
    Transfer {
        from_storage_location: String,
        /// Movement type of the storage-location transfer.
        movement_type: String,
    },
}

/// Control cycle: material, supply area, number and quantity of containers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlCycle {
    pub id: String,
    pub material: String,
    pub plant: String,
    /// Storage location of the production supply area.
    pub storage_location: String,
    pub containers: u32,
    pub quantity: Decimal,
    pub replenishment: Replenishment,
    /// Replenishment lead time in days.
    #[serde(default)]
    pub days: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    #[default]
    Full,
    Empty,
}

/// State of one container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Container {
    pub cycle: String,
    pub number: u32,
    pub status: Status,
    pub date: Date,
    /// Replenishment element of an empty container (planned order or requisition).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
}

/// Kanban signal for one container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    pub cycle: String,
    pub container: u32,
    pub date: Date,
    pub status: Status,
}

pub(crate) fn check_config(cfg: &Config) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for c in &cfg.planning.kanban {
        if !ids.insert(c.id.as_str()) {
            return Err(format!("kanban control cycle {} given twice", c.id));
        }
        if !cfg.materials.contains_key(&c.material) {
            return Err(format!("kanban control cycle {}: unknown material {}", c.id, c.material));
        }
        if c.containers == 0 || c.quantity <= Decimal::ZERO || c.quantity > crate::engine::MAX_AMOUNT {
            return Err(format!("kanban control cycle {}: containers and quantity must be positive", c.id));
        }
    }
    Ok(())
}

/// Status of a container (full when never signalled).
pub fn status(st: &State, cycle: &str, number: u32) -> Status {
    st.planning.kanban.get(&(cycle.to_string(), number)).map(|c| c.status).unwrap_or_default()
}

pub(crate) fn build(cfg: &Config, st: &State, x: &Signal) -> R<Draft> {
    let c = cfg.planning.kanban.iter().find(|c| c.id == x.cycle).ok_or_else(|| rule(&x.cycle, "unknown kanban control cycle"))?;
    if x.container == 0 || x.container > c.containers {
        return Err(rule(&x.cycle, format!("the control cycle has containers 1 to {}", c.containers)));
    }
    let word = |s: Status| if s == Status::Full { "full" } else { "empty" };
    let now = status(st, &c.id, x.container);
    if now == x.status {
        return Err(rule(&x.cycle, format!("container {} is already {}", x.container, word(now))));
    }
    let mut container = Container { cycle: c.id.clone(), number: x.container, status: x.status, date: x.date, proposal: None };
    let text = format!("Kanban {} container {} {}", c.id, x.container, word(x.status));
    match (x.status, &c.replenishment) {
        (Status::Empty, Replenishment::InHouse) => {
            let available = x.date.add_days(i64::from(c.days));
            let change = PlannedChange::Create {
                material: c.material.clone(),
                plant: c.plant.clone(),
                segment: Segment::Plant,
                quantity: c.quantity,
                available,
            };
            let mut d = mrp::planned_change(cfg, st, &PlannedOrderChange { date: x.date, change })?;
            let mut rec = d.planning.take().map(|b| *b).unwrap_or_default();
            container.proposal = rec.planned.first().map(|p| p.number.clone());
            rec.kanban.push(container);
            d.planning = Some(Box::new(rec));
            d.text = text;
            Ok(d)
        }
        (Status::Empty, Replenishment::External { vendor }) => {
            let mp = cfg.planning.material(&c.material, &c.plant);
            if mp.is_some_and(|m| m.blocked.contains(&Blocked::Purchasing)) {
                return Err(rule(&c.material, "material blocked for purchasing"));
            }
            let vendor = vendor.clone().or_else(|| mrp::fixed_source(cfg, &c.material, &c.plant, x.date).map(|s| s.vendor.clone()));
            let delivery = x.date.add_days(i64::from(c.days));
            let next = st.planning.next + 1;
            let number = format!("RQ{next:07}");
            container.proposal = Some(number.clone());
            let q = Requisition {
                number,
                material: c.material.clone(),
                plant: c.plant.clone(),
                segment: Segment::Plant,
                kind: RequisitionKind::Standard,
                quantity: c.quantity,
                release: x.date,
                delivery,
                available: delivery,
                vendor,
                firm: true,
                ordered: Decimal::ZERO,
                components: Vec::new(),
                parent: None,
                purchase: None,
            };
            let rec = PlanningRecord { requisitions: vec![q], kanban: vec![container], next, ..Default::default() };
            Ok(draft(cfg, x.date, text, rec))
        }
        (Status::Full, Replenishment::Transfer { from_storage_location, movement_type }) => {
            let m = crate::stock_types::StockMovement {
                movement_type: movement_type.clone(),
                date: x.date,
                material: c.material.clone(),
                plant: c.plant.clone(),
                quantity: c.quantity,
                storage_location: Some(from_storage_location.clone()),
                stock_type: crate::logistics::StockType::default(),
                to_storage_location: Some(c.storage_location.clone()),
                to_stock_type: None,
                to_plant: None,
                value: None,
                cost_center: None,
                account: None,
                reason: None,
            };
            let mut d = crate::stock_types::movement(cfg, st, &m)?;
            d.planning = Some(Box::new(PlanningRecord { kanban: vec![container], next: st.planning.next, ..Default::default() }));
            d.text = text;
            Ok(d)
        }
        _ => {
            let rec = PlanningRecord { kanban: vec![container], next: st.planning.next, ..Default::default() };
            Ok(draft(cfg, x.date, text, rec))
        }
    }
}
