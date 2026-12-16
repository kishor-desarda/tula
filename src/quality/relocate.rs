//! Quality stock that moves to another stock with its lots (the quality spec QUA-084, QUA-085):
//! with `QualityConfig::special_stock_lots`, quality stock of an inspection-relevant material
//! may be provided to a vendor (subcontractor) or a customer and taken back, and may be moved
//! by a two-step transfer. The movement hands the open quantity of the lots on the issuing
//! stock (oldest first) on to successor lots on the receiving stock (bucket `Relocated` on the
//! old lot, a new lot that remembers it); the inspection decision then posts the successor where the
//! goods are. Stock in transfer has no stock type of its own: its lots wait for the placement,
//! which puts the goods back into quality stock.

use super::*;
use crate::logistics::StockKey;
use crate::special_stock::{SpecialAction, SpecialMovement, IN_TRANSFER};
use crate::stock_transfer::TwoStepTransfer;

/// The stock that receives the lots.
struct Dest {
    plant: String,
    sloc: String,
    special: Option<LotSpecial>,
    in_transfer: Option<String>,
}

/// Hand up to `q` of the open lots on `from` on to successor lots at `dest`; the quantity
/// handed on.
fn hand_on(st: &State, from: &StockKey, q: Decimal, dest: &Dest, n: &mut u32, events: &mut Vec<QualityEvent>) -> R<Decimal> {
    let mut left = q;
    for (id, l) in super::follow::lots_on(st, from) {
        if left <= Decimal::ZERO {
            break;
        }
        // Stock in transfer is kept per receiving storage location.
        if from.special == IN_TRANSFER && l.storage_location != from.storage_location {
            continue;
        }
        let used = left.min(l.open());
        left -= used;
        events.push(QualityEvent::Posted { lot: id.clone(), bucket: Bucket::Relocated, quantity: used });
        let mut next = Lot::new(l.origin, &l.material, &dest.plant, &dest.sloc, StockType::Quality, used, l.opened);
        next.order_line = l.order_line.clone();
        next.receipt = l.receipt.clone();
        next.sales_item = l.sales_item.clone();
        next.order = l.order.clone();
        next.special = dest.special.clone();
        next.in_transfer = dest.in_transfer.clone();
        next.from_lot = Some(id.clone());
        *n = n.checked_add(1).ok_or(Rejection::Overflow)?;
        events.push(QualityEvent::Opened { n: *n, lot: Box::new(next) });
    }
    Ok(q - left)
}

fn all(st: &State, from: &StockKey, q: Decimal, dest: &Dest, d: &mut Draft) -> R<()> {
    let (mut n, mut events) = (0, Vec::new());
    if hand_on(st, from, q, dest, &mut n, &mut events)? != q {
        return Err(rule(from.material.clone(), "more than the open quantity of the inspection lots on this stock"));
    }
    for e in events {
        push(d, e);
    }
    Ok(())
}

/// QUA-084: quality stock provided to a vendor or a customer, or taken back from there.
pub(super) fn special_move(st: &State, x: &SpecialMovement, d: &mut Draft) -> R<()> {
    let sloc = x.storage_location.clone().unwrap_or_default();
    let own = StockKey::new(&x.material, &x.plant, &sloc, StockType::Quality);
    let at = StockKey { special: x.special.code().to_string(), owner: x.owner.clone(), ..own.clone() };
    let dest = |special: Option<LotSpecial>| Dest { plant: x.plant.clone(), sloc: sloc.clone(), special, in_transfer: None };
    match x.action {
        SpecialAction::ToSpecial => {
            all(st, &own, x.quantity, &dest(Some(LotSpecial { kind: x.special, owner: x.owner.clone(), valuated: false })), d)
        }
        SpecialAction::FromSpecial => all(st, &at, x.quantity, &dest(None), d),
        _ => Ok(()),
    }
}

/// Stock in transfer a two-step transfer passes through, and its origin.
pub(super) fn in_transfer_key(x: &TwoStepTransfer) -> (StockKey, String) {
    let to = x.to_plant.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| x.plant.clone());
    let sloc = x.storage_location.clone().unwrap_or_default();
    let origin = if to != x.plant { x.plant.clone() } else { sloc };
    let to_sloc = x.to_storage_location.clone().unwrap_or_default();
    let key =
        StockKey { special: IN_TRANSFER.to_string(), owner: origin.clone(), ..StockKey::new(&x.material, &to, &to_sloc, StockType::Unrestricted) };
    (key, origin)
}

/// Open quantity of the lots on a stock bucket (this storage location only).
pub(super) fn open_on(st: &State, key: &StockKey) -> Decimal {
    st.quality.lots.values().filter(|l| !l.cancelled && l.stock_key() == *key).map(Lot::open).sum()
}

/// QUA-085: removal from quality stock: the lots go into stock in transfer.
pub(super) fn removal(st: &State, x: &TwoStepTransfer, d: &mut Draft) -> R<()> {
    let (key, origin) = in_transfer_key(x);
    let from = StockKey::new(&x.material, &x.plant, &x.storage_location.clone().unwrap_or_default(), StockType::Quality);
    let dest = Dest { plant: key.plant.clone(), sloc: key.storage_location.clone(), special: None, in_transfer: Some(origin) };
    all(st, &from, x.quantity, &dest, d)
}

/// QUA-085: placement of stock in transfer that holds lots: back into quality stock with them;
/// the quantity handed on (the rest of the placement is not from quality stock).
pub(super) fn placement(st: &State, x: &TwoStepTransfer, d: &mut Draft) -> R<(Decimal, u32)> {
    let (key, _) = in_transfer_key(x);
    if open_on(st, &key) <= Decimal::ZERO {
        return Ok((Decimal::ZERO, 0));
    }
    if x.to_stock_type != StockType::Quality {
        return Err(rule(x.material.clone(), "stock in transfer from quality inspection is placed into quality stock"));
    }
    let dest = Dest { plant: key.plant.clone(), sloc: key.storage_location.clone(), special: None, in_transfer: None };
    let (mut n, mut events) = (0, Vec::new());
    let handed = hand_on(st, &key, x.quantity, &dest, &mut n, &mut events)?;
    for e in events {
        push(d, e);
    }
    Ok((handed, n))
}
