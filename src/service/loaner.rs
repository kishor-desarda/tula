//! Loaner equipment lent under a service order (SRV-045): standard practice keeps the loan
//! with the repair or service order it serves, so each loan, return and write-off of a loaner
//! names its order and the order shows what is still at the customer.
//!
//! The stock side is the materials special stock "our returnable stock at the customer" (owner:
//! the order's customer): lending and returning move quantity only, a loaner the customer keeps
//! is issued from that stock with a valued movement (`special_stock::movement`). Lending needs
//! an open order; a return or write-off may come after completion but never more than the
//! order has out. The movement for the order is recorded on the document, so the service state
//! (and `check::audit`) knows the loans per order.

use super::*;
use crate::special_stock::{SpecialAction, SpecialKind, SpecialMovement};

/// A loaner moved for a service order: lend (`ToSpecial`), return (`FromSpecial`) or write-off
/// of a loaner not returned (`Issue`, valued through its movement type).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loaner {
    pub order: String,
    pub movement: SpecialMovement,
}

/// What the document did to the order's loans: quantity of a material, positive when lent,
/// negative when returned or written off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanerRecord {
    pub order: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
}

pub(crate) fn post(cfg: &Config, st: &State, l: &Loaner) -> R<Draft> {
    let os = order_of(st, &l.order)?;
    let m = &l.movement;
    if m.special != SpecialKind::PackagingAtCustomer {
        return Err(err(ServiceRejection::WrongKind("a loaner is our returnable stock at the customer")));
    }
    if m.owner != os.order.customer {
        return Err(err(ServiceRejection::WrongCustomer { expected: os.order.customer.clone() }));
    }
    let quantity = match m.action {
        SpecialAction::ToSpecial => {
            if os.status != Status::Open {
                return Err(err(ServiceRejection::Status { order: l.order.clone(), status: os.status }));
            }
            m.quantity
        }
        SpecialAction::FromSpecial | SpecialAction::Issue => {
            let out = os.lent(&m.material, &m.plant);
            if m.quantity > out {
                return Err(err(ServiceRejection::ReturnTooLarge { material: m.material.clone(), issued: out }));
            }
            -m.quantity
        }
        SpecialAction::Receipt => return Err(err(ServiceRejection::WrongKind("a loaner is lent from our own stock"))),
    };
    let mut d = crate::special_stock::movement(cfg, st, m)?;
    for x in d.lines.iter_mut().filter(|x| x.assignment.is_none()) {
        x.assignment = Some(l.order.clone());
    }
    d.reference = Some(l.order.clone());
    d.service = Some(ServiceRecord::Loaner(LoanerRecord { order: l.order.clone(), material: m.material.clone(), plant: m.plant.clone(), quantity }));
    Ok(d)
}

/// A loan is reversed only while what it lent is still out for the order (a return or
/// write-off is reversed freely: the loaner is out again).
pub(crate) fn reversal_allowed(st: &State, r: &LoanerRecord) -> bool {
    r.quantity <= Decimal::ZERO || st.service.orders.get(&r.order).is_some_and(|o| o.lent(&r.material, &r.plant) >= r.quantity)
}

/// A plain special-stock return or issue (one that names no service order) of our returnable
/// stock at a customer may not take what service orders have out with that customer: the
/// standard practice returns a loaner only through the order that lent it. Without the check the
/// stock would come back while the order still showed the loaner out, and every later return
/// or write-off under the order would fail for want of stock. Stock lent without an order
/// (anything above what the orders have out) still moves freely.
pub(crate) fn plain_movement_allowed(st: &State, m: &SpecialMovement) -> R<()> {
    if m.special != SpecialKind::PackagingAtCustomer || !matches!(m.action, SpecialAction::FromSpecial | SpecialAction::Issue) {
        return Ok(());
    }
    let mut out = Decimal::ZERO;
    let mut first: Option<&str> = None;
    for (id, o) in st.service.orders.iter().filter(|(_, o)| o.order.customer == m.owner) {
        let q = o.lent(&m.material, &m.plant);
        if q > Decimal::ZERO {
            out = out.checked_add(q).ok_or(Rejection::Overflow)?;
            first.get_or_insert(id.as_str());
        }
    }
    let Some(order) = first else {
        return Ok(());
    };
    let code = m.special.code();
    let mut have = Decimal::ZERO;
    for (k, q) in st.logistics.stock.iter() {
        if k.special == code && k.owner == m.owner && k.material == m.material && k.plant == m.plant {
            have = have.checked_add(*q).ok_or(Rejection::Overflow)?;
        }
    }
    let after = have.checked_sub(m.quantity).ok_or(Rejection::Overflow)?;
    if after < out {
        return Err(err(ServiceRejection::LoanerOutForOrder { order: order.to_string(), material: m.material.clone(), out }));
    }
    Ok(())
}

/// Loaners still at the customer, per service order, material and plant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoanerRow {
    pub order: String,
    pub customer: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
}

pub fn open_loaners(st: &State) -> Vec<LoanerRow> {
    let mut out = Vec::new();
    for (id, o) in &st.service.orders {
        for ((material, plant), q) in &o.loaners {
            if !q.is_zero() {
                out.push(LoanerRow {
                    order: id.clone(),
                    customer: o.order.customer.clone(),
                    material: material.clone(),
                    plant: plant.clone(),
                    quantity: *q,
                });
            }
        }
    }
    out
}
