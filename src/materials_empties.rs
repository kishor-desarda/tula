//! Tied empties (the materials spec MAT-032): returnable packaging (crates, cylinders, drums)
//! that always travels with a full product and is valued on its own.
//!
//! Standard practice: the packaging material is tied to the product (`mm.tied_empties`: quantity
//! of packaging per unit of product). An order line for the product gets an automatic line for
//! the packaging (item number + 1, the packaging's own price as deposit); every receipt, return
//! or cancellation of the product line moves the packaging line in proportion. The packaging is
//! stock of its own material (own valuation, own account by its class) and is invoiced like any
//! order line.

use crate::logistics::{line_key, OrderLine, PurchaseOrder, R};
use crate::model::*;
use crate::po_receipt::{OrderReceipt, ReceiptLine};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiedEmpties {
    /// The packaging material.
    pub material: String,
    /// Packaging units per unit of the product.
    pub per_unit: Decimal,
    /// Deposit price per packaging unit in order currency.
    pub price: Decimal,
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

/// The order with its generated packaging lines.
pub(crate) fn order(cfg: &Config, o: &PurchaseOrder) -> R<PurchaseOrder> {
    if cfg.inventory.tied_empties.is_empty() {
        return Ok(o.clone());
    }
    let mut out = o.clone();
    for l in &o.lines {
        let Some(t) = l.material.as_deref().and_then(|m| cfg.inventory.tied_empties.get(m)) else { continue };
        if l.account_assignment.is_some() || l.returns_item {
            continue;
        }
        if t.per_unit <= Decimal::ZERO || t.price <= Decimal::ZERO {
            return Err(Rejection::NotPositive("tied empties"));
        }
        let item = l.item.checked_add(1).ok_or_else(|| rule(&line_key(&o.po, l.item), "no item number left for the tied empties"))?;
        let q = l.quantity.checked_mul(t.per_unit).ok_or(Rejection::NotPositive("quantity"))?;
        let empties = OrderLine {
            item,
            material: Some(t.material.clone()),
            quantity: q,
            unit: None,
            price: t.price,
            price_unit: None,
            price_uom: None,
            conditions: vec![],
            free_of_charge: false,
            components: vec![],
            ..l.clone()
        };
        match o.lines.iter().find(|x| x.item == item) {
            // Sent again with the order (a change): it is recomputed from the product line.
            Some(x) if x.material.as_deref() == Some(t.material.as_str()) => {
                out.lines.retain(|y| y.item != item);
                out.lines.push(empties);
            }
            Some(_) => return Err(rule(&line_key(&o.po, item), "item number after a product with tied empties is the packaging line")),
            None => out.lines.push(empties),
        }
    }
    out.lines.sort_by_key(|l| l.item);
    Ok(out)
}

/// The receipt with the packaging moving along with its product.
pub(crate) fn receipt(cfg: &Config, st: &State, r: &OrderReceipt) -> R<OrderReceipt> {
    if cfg.inventory.tied_empties.is_empty() {
        return Ok(r.clone());
    }
    let mut out = r.clone();
    for l in &r.lines {
        let Some((_, ol)) = st.logistics.order_line(&line_key(&l.po, l.item)) else { continue };
        let Some(t) = ol.material.as_deref().and_then(|m| cfg.inventory.tied_empties.get(m)) else { continue };
        let Some(item) = l.item.checked_add(1) else { continue };
        let tied = st.logistics.order_line(&line_key(&l.po, item)).is_some_and(|(_, x)| x.material.as_deref() == Some(t.material.as_str()));
        if !tied || r.lines.iter().any(|x| x.po == l.po && x.item == item) {
            continue;
        }
        if l.unit.as_deref().is_some_and(|u| !u.is_empty()) {
            return Err(rule(&line_key(&l.po, l.item), "a product with tied empties is received in its order unit"));
        }
        let q = l.quantity.checked_mul(t.per_unit).ok_or(Rejection::NotPositive("quantity"))?;
        out.lines.push(ReceiptLine { item, quantity: q, unit: None, receipt: None, ..l.clone() });
    }
    Ok(out)
}
