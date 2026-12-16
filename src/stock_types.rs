//! Goods movements with storage location and stock type (MAT-002, MAT-019..MAT-021, MAT-042,
//! MAT-043, MAT-045, MAT-053, MAT-054). Valued movements reuse the movement types of
//! `materials::movement` and record which bucket the quantity leaves or enters;
//! quantity-only transfer postings (storage location to storage location, quality
//! inspection, blocked, unrestricted) move between buckets and post nothing.

use crate::engine::{material, Draft};
use crate::logistics::*;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockMovement {
    pub movement_type: String,
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    /// Storage location issued from / received into (empty = none).
    #[serde(default)]
    pub storage_location: Option<String>,
    /// Stock type issued from / received into.
    #[serde(default)]
    pub stock_type: StockType,
    #[serde(default)]
    pub to_storage_location: Option<String>,
    #[serde(default)]
    pub to_stock_type: Option<StockType>,
    #[serde(default)]
    pub to_plant: Option<String>,
    /// Value of a receipt in company currency (default quantity x current price).
    #[serde(default)]
    pub value: Option<Decimal>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

pub(crate) fn movement(cfg: &Config, st: &State, r: &StockMovement) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    material(cfg, &r.material)?;
    if r.stock_type == StockType::ReceiptBlocked || r.to_stock_type == Some(StockType::ReceiptBlocked) {
        return Err(Rejection::OrderLineRule { key: r.material.clone(), reason: "receipt-blocked stock moves only against its order" });
    }
    let (m, p, q) = (r.material.as_str(), r.plant.as_str(), r.quantity);
    let sloc = r.storage_location.clone().unwrap_or_default();
    let mut rec = LogisticsRecord::default();
    if let Some(tp) = cfg.logistics.transfer_postings.get(&r.movement_type) {
        // Quantity-only: value stays with the plant stock.
        if r.to_plant.as_deref().is_some_and(|x| !x.is_empty() && x != p) {
            return Err(Rejection::OrderLineRule { key: r.movement_type.clone(), reason: "a transfer posting stays in the plant" });
        }
        let ft = tp.from.unwrap_or(r.stock_type);
        let tt = tp.to.or(r.to_stock_type).unwrap_or(ft);
        let to_sloc = r.to_storage_location.clone().unwrap_or_else(|| sloc.clone());
        let from = StockKey::new(m, p, &sloc, ft);
        let to = StockKey::new(m, p, &to_sloc, tt);
        if from == to {
            return Err(Rejection::NothingToChange);
        }
        let have = st.logistics.bucket(st, &from);
        if q > have {
            return Err(Rejection::InsufficientStock { material: m.to_string(), plant: p.to_string(), available: have, requested: q });
        }
        rec.bucket(from, -q);
        rec.bucket(to, q);
        return Ok(Draft {
            doc_type: DOC_GOODS_ISSUE.to_string(),
            date: r.date,
            currency: cfg.local_currency.clone(),
            text: format!("{} {} {m} {p} {sloc}/{ft:?} to {to_sloc}/{tt:?}", r.movement_type, tp.description),
            material_movement: true,
            logistics: Some(Box::new(rec)),
            ..Draft::default()
        });
    }
    let mt = cfg.movement_types.get(&r.movement_type).ok_or_else(|| Rejection::UnknownMovementType(r.movement_type.clone()))?;
    let gm = GoodsMovement {
        movement_type: r.movement_type.clone(),
        date: r.date,
        material: r.material.clone(),
        plant: r.plant.clone(),
        quantity: q,
        value: r.value,
        cost_center: r.cost_center.clone(),
        account: r.account.clone(),
        to_plant: r.to_plant.clone(),
        reason: r.reason.clone(),
    };
    let mut d = crate::materials::movement(cfg, st, &gm)?;
    let from = StockKey::new(m, p, &sloc, r.stock_type);
    match mt.kind {
        MovementKind::Issue => {
            let have = st.logistics.bucket(st, &from);
            if q > have {
                return Err(Rejection::InsufficientStock { material: m.to_string(), plant: p.to_string(), available: have, requested: q });
            }
            rec.bucket(from, -q);
        }
        MovementKind::Receipt => rec.bucket(from, q),
        MovementKind::Transfer => {
            let have = st.logistics.bucket(st, &from);
            if q > have {
                return Err(Rejection::InsufficientStock { material: m.to_string(), plant: p.to_string(), available: have, requested: q });
            }
            rec.bucket(from, -q);
            let to_plant = r.to_plant.clone().unwrap_or_default();
            let to_sloc = r.to_storage_location.clone().unwrap_or_default();
            rec.bucket(StockKey::new(m, &to_plant, &to_sloc, r.to_stock_type.unwrap_or_default()), q);
        }
    }
    if !rec.is_empty() {
        d.logistics = Some(Box::new(rec));
    }
    Ok(d)
}
