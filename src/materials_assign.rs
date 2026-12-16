//! Account-assigned goods movements (the materials spec MAT-004, MAT-036, MAT-037, MAT-038): the
//! consumption object of a movement decides where the offsetting line of an issue (or of its
//! return) is charged.
//!
//! - cost centre: the consumption account with the cost centre (as a plain stock movement);
//! - internal or production order, work breakdown element: the consumption account with the
//!   order or the element as the line's cost object, so controlling collects the cost there;
//! - sales order item: the consumption account with the item as the line's profitability
//!   characteristic `sales_order`;
//! - asset: no consumption at all, the issue value is capitalised on the asset (asset
//!   acquisition in all areas), stock is credited in the same document.
//!
//! The movement type keeps deciding direction, required fields and the offsetting account; only
//! a stock issue or receipt may carry an object (no transfers, no transfer postings).

use crate::engine::{account, Draft};
use crate::logistics::*;
use crate::model::*;
use crate::state::State;
use crate::stock_types::StockMovement;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Profitability characteristic that carries the sales order item of a consumption.
pub const SALES_ORDER_CHARACTERISTIC: &str = "sales_order";

/// The object a movement charges (consumption indicator).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Consumption {
    CostCenter(String),
    /// Internal order or production order.
    Order(String),
    /// Work breakdown element of a project.
    Wbs(String),
    /// Sales order item (`<order>/<item>`).
    SalesOrder(String),
    /// Asset (or asset under construction) the material is capitalised on.
    Asset(String),
}

impl Consumption {
    fn id(&self) -> &str {
        match self {
            Self::CostCenter(x) | Self::Order(x) | Self::Wbs(x) | Self::SalesOrder(x) | Self::Asset(x) => x,
        }
    }
}

/// A goods issue (or the return of an issue) charged to a consumption object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignedMovement {
    pub movement: StockMovement,
    pub object: Consumption,
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

pub(crate) fn movement(cfg: &Config, st: &State, r: &AssignedMovement) -> R<Draft> {
    let m = &r.movement;
    let id = r.object.id().trim();
    if id.is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "account-assignment object" });
    }
    if cfg.logistics.transfer_postings.contains_key(&m.movement_type) {
        return Err(rule(&m.movement_type, "a transfer posting carries no account-assignment object"));
    }
    let mt = cfg.movement_types.get(&m.movement_type).ok_or_else(|| Rejection::UnknownMovementType(m.movement_type.clone()))?;
    if mt.kind == MovementKind::Transfer {
        return Err(rule(&m.movement_type, "a transfer carries no account-assignment object"));
    }
    let typed_cc = m.cost_center.as_deref().is_some_and(|c| !c.trim().is_empty());
    match &r.object {
        Consumption::CostCenter(cc) => {
            if typed_cc && m.cost_center.as_deref() != Some(cc.as_str()) {
                return Err(rule(cc, "one real account-assignment object per movement"));
            }
            let mut x = m.clone();
            x.cost_center = Some(cc.clone());
            crate::stock_types::movement(cfg, st, &x)
        }
        Consumption::Order(_) | Consumption::Wbs(_) | Consumption::SalesOrder(_) => {
            if typed_cc {
                return Err(rule(id, "one real account-assignment object per movement"));
            }
            let assign = match &r.object {
                Consumption::Order(o) => {
                    if !cfg.controlling.orders.contains_key(o) && !st.controlling.production.contains_key(o) {
                        return Err(Rejection::Controlling(crate::controlling::ControllingRejection::Unknown { what: "order", id: o.clone() }));
                    }
                    crate::controlling::ControllingAssign::order(o)
                }
                Consumption::Wbs(w) => {
                    if !cfg.controlling.projects.contains_key(w) {
                        return Err(Rejection::Controlling(crate::controlling::ControllingRejection::Unknown {
                            what: "project element",
                            id: w.clone(),
                        }));
                    }
                    crate::controlling::ControllingAssign::wbs(w)
                }
                _ => crate::controlling::ControllingAssign::market(&[(SALES_ORDER_CHARACTERISTIC, id)]),
            };
            let mut d = crate::stock_types::movement(cfg, st, m)?;
            for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
                l.controlling = Some(assign.clone());
                l.assignment = Some(id.to_string());
            }
            Ok(d)
        }
        Consumption::Asset(asset) => to_asset(cfg, st, m, mt, asset),
    }
}

/// Issue to an asset: the stock line of the issue and the asset acquisition at the issue value,
/// in one document.
fn to_asset(cfg: &Config, st: &State, m: &StockMovement, mt: &MovementType, asset: &str) -> R<Draft> {
    if mt.kind != MovementKind::Issue {
        return Err(rule(asset, "only an issue is capitalised on an asset; correct it by reversal"));
    }
    if m.account.as_deref().is_some_and(|a| !a.is_empty()) || m.cost_center.as_deref().is_some_and(|c| !c.trim().is_empty()) {
        return Err(rule(asset, "one real account-assignment object per movement"));
    }
    let issue = crate::stock_types::movement(cfg, st, m)?;
    let value: Decimal = issue.lines.iter().filter(|l| l.role == LineRole::Offsetting).map(|l| l.local).sum();
    if value <= Decimal::ZERO {
        return Err(Rejection::NotPositive("value"));
    }
    let acq = crate::assets::Acquisition {
        asset: asset.to_string(),
        date: m.date,
        value_date: None,
        ttype: None,
        currency: cfg.local_currency.clone(),
        amount: value,
        offset: crate::assets::Offset::Clearing,
        quantity: None,
        area_amounts: BTreeMap::new(),
        accumulated: None,
        orig_date: None,
        tax: vec![],
        reason: m.reason.clone(),
        reference: None,
        text: format!("{} {} {} {} to asset {asset}", m.movement_type, mt.description, m.material, m.plant),
    };
    let mut d = crate::assets::post::acquisition(cfg, st, &acq)?;
    // The acquisition's offsetting line (the only line without an asset) becomes the stock
    // line(s) of the issue.
    let offsets: Vec<usize> = d.lines.iter().enumerate().filter(|(_, l)| l.asset.is_none()).map(|(i, _)| i).collect();
    let [at] = offsets.as_slice() else {
        return Err(rule(asset, "the asset acquisition must have one offsetting line"));
    };
    let at = *at;
    let off_total = d.lines.get(at).map(|l| l.local).unwrap_or_default();
    if off_total + value != Decimal::ZERO {
        return Err(rule(asset, "the asset acquisition does not match the issue value"));
    }
    let stock_lines: Vec<Line> = issue.lines.iter().filter(|l| l.role != LineRole::Offsetting).cloned().collect();
    for l in &stock_lines {
        account(cfg, &l.account)?;
    }
    let mut stock_lines = Some(stock_lines);
    let old = std::mem::take(&mut d.lines);
    for (i, l) in old.into_iter().enumerate() {
        if i == at {
            d.lines.extend(stock_lines.take().unwrap_or_default());
        } else {
            d.lines.push(l);
        }
    }
    // The asset takes the issue at the stock's carried group value (no rate difference).
    let stock_group: Decimal = d.lines.iter().filter(|l| l.asset.is_none()).map(|l| l.group).sum();
    if let Some(l) = d.lines.iter_mut().find(|l| l.asset.is_some() && l.role == LineRole::Asset && l.local == value && l.doc == value) {
        l.group = -stock_group;
    }
    for l in d.lines.iter_mut().filter(|l| l.asset.is_some()) {
        l.material = Some(m.material.clone());
        l.plant = Some(m.plant.clone());
        l.quantity = Some(m.quantity);
    }
    d.stock = issue.stock;
    d.logistics = issue.logistics;
    d.material_movement = true;
    d.doc_type = issue.doc_type;
    Ok(d)
}
