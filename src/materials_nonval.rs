//! Non-valuated materials (the materials spec MAT-008): stock is kept as a quantity only (for
//! availability and counting), the value is expensed when the goods are bought.
//!
//! Standard practice: a non-valuated material is bought on an account-assigned order line
//! (cost centre, order, ...): its receipt posts consumption against GR/IR like any
//! account-assigned receipt and also adds the quantity to plant stock, without value; goods
//! movements (issues, other receipts, transfers) move the quantity and post nothing. A stock
//! order line (no account assignment) is refused for such a material.

use crate::engine::Draft;
use crate::logistics::{PurchaseOrder, R};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

pub fn is_non_valuated(cfg: &Config, mat: &str) -> bool {
    cfg.inventory.non_valuated.contains(mat)
}

fn qty(mat: &str, plant: &str, q: Decimal) -> StockDelta {
    StockDelta { material: mat.to_string(), plant: plant.to_string(), quantity: q, local: Decimal::ZERO, group: Decimal::ZERO }
}

fn short(mat: &str, plant: &str, have: Decimal, q: Decimal) -> Rejection {
    Rejection::InsufficientStock { material: mat.to_string(), plant: plant.to_string(), available: have, requested: q }
}

/// Goods movement of a non-valuated material: quantity only, no ledger lines.
pub(crate) fn movement(cfg: &Config, st: &State, r: &GoodsMovement, kind: MovementKind) -> R<Draft> {
    let (m, p, q) = (r.material.as_str(), r.plant.as_str(), r.quantity);
    let have = st.stock_of(m, p).quantity;
    let stock = match kind {
        MovementKind::Receipt => vec![qty(m, p, q)],
        MovementKind::Issue => {
            if q > have {
                return Err(short(m, p, have, q));
            }
            vec![qty(m, p, -q)]
        }
        MovementKind::Transfer => {
            let to = r.to_plant.as_deref().filter(|x| !x.is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "to plant" })?;
            if to == p {
                return Err(Rejection::SamePlant);
            }
            if q > have {
                return Err(short(m, p, have, q));
            }
            vec![qty(m, p, -q), qty(m, to, q)]
        }
    };
    let doc_type = if kind == MovementKind::Receipt { DOC_GOODS_RECEIPT } else { DOC_GOODS_ISSUE };
    Ok(Draft {
        doc_type: doc_type.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("{} {m} {p} (quantity only, non-valuated)", r.movement_type),
        material_movement: true,
        stock,
        ..Draft::default()
    })
}

/// A non-valuated material is bought only on account-assigned lines.
pub(crate) fn check_order(cfg: &Config, o: &PurchaseOrder) -> R<()> {
    for l in &o.lines {
        if l.account_assignment.is_none() && l.material.as_deref().is_some_and(|m| is_non_valuated(cfg, m)) {
            return Err(Rejection::OrderLineRule {
                key: crate::logistics::line_key(&o.po, l.item),
                reason: "a non-valuated material is bought on an account-assigned line",
            });
        }
    }
    Ok(())
}

/// After an order receipt (or return): the received quantity of non-valuated materials enters
/// (leaves) plant stock without value.
pub(crate) fn after_receipt(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    if cfg.inventory.non_valuated.is_empty() {
        return Ok(());
    }
    let Some(rec) = d.logistics.as_deref() else { return Ok(()) };
    let mut add = Vec::new();
    for ld in &rec.lines {
        if ld.received.is_zero() {
            continue;
        }
        let Some((_, line)) = st.logistics.order_line(&ld.key) else { continue };
        let Some(m) = line.material.as_deref().filter(|m| is_non_valuated(cfg, m)) else { continue };
        if line.account_assignment.is_none() {
            continue;
        }
        let have = st.stock_of(m, &line.plant).quantity;
        if have + ld.received < Decimal::ZERO {
            return Err(short(m, &line.plant, have, -ld.received));
        }
        add.push(qty(m, &line.plant, ld.received));
    }
    if !add.is_empty() {
        d.stock.extend(add);
        d.material_movement = true;
    }
    Ok(())
}
