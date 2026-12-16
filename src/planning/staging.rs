//! Staging of components to a production supply area (PLN-105, build decision 32).
//!
//! The pull list of a production order is read from its open reservations: per reservation
//! item, the quantity still to withdraw (reserved less withdrawn) less what was staged before,
//! to be moved from the staging source storage location (`planning.staging.from`) to the
//! supply area of the operation's work centre (`planning.staging.supply_areas`), else to the
//! reservation's issue storage location. Staging posts a storage-location transfer (quantity
//! only, the stock value stays in the plant) and records the quantity staged per reservation
//! item. Staging is not reversed; material taken back is moved by an ordinary transfer.

use super::*;

/// Staging settings of the company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagingSettings {
    /// Movement type of the storage-location transfer (a transfer posting).
    pub movement_type: String,
    /// Storage location staged from (the warehouse).
    pub from: String,
    /// Production supply area (storage location) of a work centre.
    #[serde(default)]
    pub supply_areas: BTreeMap<String, String>,
}

/// Stage one reservation item of a production order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    pub order: String,
    pub item: u32,
    pub date: Date,
    /// Default: the quantity on the pull list.
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// One line of the pull list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullItem {
    pub item: u32,
    pub material: String,
    pub from: String,
    pub to: String,
    pub quantity: Decimal,
}

/// Pull list of an order: open reservation items with a quantity left to stage.
pub fn pull_list(cfg: &Config, st: &State, order: &str) -> R<Vec<PullItem>> {
    let s = cfg.planning.staging.as_ref().ok_or_else(|| rule(order, "no staging settings"))?;
    let plan = st.planning.orders.get(order).ok_or_else(|| rule(order, "unknown production order"))?;
    let mut out = Vec::new();
    for r in plan.reservations.iter().filter(|r| !r.final_issue) {
        let staged = st.planning.staged.get(&(order.to_string(), r.item)).copied().unwrap_or_default();
        let q = r.open() - staged;
        if q <= Decimal::ZERO {
            continue;
        }
        let wc = r.operation.and_then(|n| plan.operations.iter().find(|o| o.number == n)).and_then(|o| o.work_center.as_ref());
        let to = wc.and_then(|w| s.supply_areas.get(w)).or(r.storage_location.as_ref());
        let Some(to) = to else { continue };
        if *to == s.from {
            continue;
        }
        out.push(PullItem { item: r.item, material: r.material.clone(), from: s.from.clone(), to: to.clone(), quantity: q });
    }
    Ok(out)
}

pub(crate) fn build(cfg: &Config, st: &State, x: &Stage) -> R<Draft> {
    let s = cfg.planning.staging.as_ref().ok_or_else(|| rule(&x.order, "no staging settings"))?;
    let list = pull_list(cfg, st, &x.order)?;
    let p = list.iter().find(|p| p.item == x.item).ok_or_else(|| rule(&x.order, format!("reservation item {} has nothing to stage", x.item)))?;
    let q = x.quantity.unwrap_or(p.quantity);
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if q > p.quantity {
        return Err(rule(&x.order, format!("staging {} above the {} on the pull list", q.normalize(), p.quantity.normalize())));
    }
    let plant = st.planning.orders.get(&x.order).map(|o| o.plant.clone()).unwrap_or_default();
    let m = crate::stock_types::StockMovement {
        movement_type: s.movement_type.clone(),
        date: x.date,
        material: p.material.clone(),
        plant,
        quantity: q,
        storage_location: Some(p.from.clone()),
        stock_type: crate::logistics::StockType::default(),
        to_storage_location: Some(p.to.clone()),
        to_stock_type: None,
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    };
    if !cfg.logistics.transfer_postings.contains_key(&s.movement_type) {
        return Err(rule(&s.movement_type, "staging needs a transfer posting movement type"));
    }
    let mut d = crate::stock_types::movement(cfg, st, &m)?;
    d.planning = Some(Box::new(PlanningRecord { staged: vec![(x.order.clone(), x.item, q)], next: st.planning.next, ..Default::default() }));
    d.text = format!("Staging of {} x {} for order {} to {}", p.material, q.normalize(), x.order, p.to);
    Ok(d)
}
