//! Change of a material's valuation category (the materials spec MAT-091).
//!
//! The valuation category decides the stock account, so standard practice refuses a change
//! while the material has stock (quantity or value) in any valuation record — plant, split
//! valuation type, sales-order or project stock — or an open GR/IR balance: the stock account
//! would no longer equal the stock value. The person empties the stock first (transfer to a
//! material of the new class, or issue and receipt), then changes the class.
//!
//! The configuration is data, so the change is a pure function returning the new
//! configuration; the caller replaces its configuration with it.

use crate::engine::{determine, material};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassChange {
    pub material: String,
    pub valuation_class: String,
}

fn refuse(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

/// The configuration with the material's new valuation category, or the reason it is refused.
pub fn change_class(cfg: &Config, st: &State, r: &ClassChange) -> R<Config> {
    let m = material(cfg, &r.material)?;
    if r.valuation_class.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "valuation category" });
    }
    if m.valuation_class == r.valuation_class {
        return Err(Rejection::NothingToChange);
    }
    for ((mat, key), s) in &st.stock {
        if mat == &r.material && (!s.quantity.is_zero() || !s.local.is_zero() || !s.group.is_zero()) {
            return Err(refuse(key, "valuation category cannot change while the material has stock"));
        }
    }
    for (po, o) in &st.open_receipts {
        if o.material == r.material && (o.quantity != Decimal::ZERO || !o.local.is_zero() || !o.group.is_zero()) {
            return Err(refuse(po, "valuation category cannot change while a purchase order has an open GR/IR balance"));
        }
    }
    // The new class must find its stock account.
    determine(cfg, AutoKey::Stock, Some(&r.valuation_class))?;
    let mut out = cfg.clone();
    if let Some(x) = out.materials.get_mut(&r.material) {
        x.valuation_class = r.valuation_class.clone();
    }
    Ok(out)
}
