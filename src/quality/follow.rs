//! Lots follow the stock (the quality spec QUA-029, QUA-083): with
//! `QualityConfig::lots_follow_stock`, stock that leaves quality inspection outside the usage
//! decision reduces the open quantity of the lots on that stock, as in standard practice:
//! a transfer posting from quality to unrestricted or blocked stock, a scrap or sample movement
//! out of quality stock (the movements a decision would post for those buckets), and a
//! physical-inventory loss on quality stock. A count surplus on quality stock opens a lot of
//! its own (the found quantity is inspected like any other receipt). Anything else that would
//! move quality stock (consumption, sale, a transfer into quality stock) stays refused
//! (QUA-032), and the audit still finds quality stock = open lots.

use super::*;
use crate::logistics::StockKey;
use crate::valuation::real_plant;

const THROUGH_LOT: &str = "quality stock of an inspection-relevant material moves only through its inspection lot";

/// Open lots on a stock bucket (any storage location), those of the bucket's storage location
/// first, oldest first.
pub(super) fn lots_on<'a>(st: &'a State, key: &StockKey) -> Vec<(&'a ItemRef, &'a Lot)> {
    let mut v: Vec<(&ItemRef, &Lot)> = st
        .quality
        .lots
        .iter()
        .filter(|(_, l)| {
            let k = l.stock_key();
            !l.cancelled
                && l.open() > Decimal::ZERO
                && k.material == key.material
                && k.plant == key.plant
                && k.stock_type == key.stock_type
                && k.special == key.special
                && k.owner == key.owner
        })
        .collect();
    v.sort_by_key(|(id, l)| (l.storage_location != key.storage_location, l.opened, (*id).clone()));
    v
}

/// Take `q` out of the lots on a stock bucket as postings of `bucket`.
fn reduce(cfg: &Config, st: &State, key: &StockKey, bucket: Bucket, q: Decimal, events: &mut Vec<QualityEvent>) -> R<()> {
    let mut need = q;
    for (id, l) in lots_on(st, key) {
        if need <= Decimal::ZERO {
            break;
        }
        // Acceptance needs the certificate the set-up asks for.
        if bucket == Bucket::Unrestricted && certificate_ok(cfg, st, id, l).is_err() {
            continue;
        }
        let used = need.min(l.open());
        need -= used;
        events.push(QualityEvent::Posted { lot: id.clone(), bucket, quantity: used });
    }
    if need > Decimal::ZERO {
        return Err(rule(key.material.clone(), "more than the open quantity of the inspection lots on this stock"));
    }
    Ok(())
}

/// QUA-029: a stock movement out of quality stock of an inspection-relevant material.
pub(super) fn stock_movement(cfg: &Config, st: &State, x: &StockMovement, d: &mut Draft) -> R<()> {
    let refuse = || rule(x.material.clone(), THROUGH_LOT);
    let bucket = match cfg.logistics.transfer_postings.get(&x.movement_type) {
        Some(t) => {
            let from = t.from.unwrap_or(x.stock_type);
            match (from, t.to.or(x.to_stock_type).unwrap_or(from)) {
                (StockType::Quality, StockType::Unrestricted) => Bucket::Unrestricted,
                (StockType::Quality, StockType::Blocked) => Bucket::Blocked,
                _ => return Err(refuse()),
            }
        }
        None => {
            let issue = cfg.movement_types.get(&x.movement_type).is_some_and(|t| t.kind == MovementKind::Issue);
            let posts = |b: Bucket| {
                cfg.quality.decision_movements.iter().any(|m| m.bucket == b && m.from == StockType::Quality && m.movement == x.movement_type)
            };
            if x.stock_type != StockType::Quality || x.to_stock_type == Some(StockType::Quality) || !issue {
                return Err(refuse());
            }
            if posts(Bucket::Scrap) {
                Bucket::Scrap
            } else if posts(Bucket::Sample) {
                Bucket::Sample
            } else {
                return Err(refuse());
            }
        }
    };
    let key = StockKey::new(&x.material, &x.plant, x.storage_location.as_deref().unwrap_or(""), StockType::Quality);
    let mut events = Vec::new();
    reduce(cfg, st, &key, bucket, x.quantity, &mut events)?;
    for e in events {
        push(d, e);
    }
    Ok(())
}

/// QUA-083: physical-inventory differences on quality stock of an inspection-relevant material:
/// a loss reduces the lots on that stock (bucket "difference"), a surplus opens a lot.
pub(super) fn count(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(rec) = d.logistics.as_ref() else { return Ok(()) };
    let mut events = Vec::new();
    let mut n: u32 = 0;
    for b in rec.stock.clone() {
        let k = &b.key;
        if k.stock_type != StockType::Quality || !cfg.quality.managed(&k.material, real_plant(&k.plant)) {
            continue;
        }
        // The stock the lot sits in: own stock, a special-stock bucket or an object's record;
        // a stock that holds no lots is left to the gate.
        let special = if !k.special.is_empty() {
            match special::lot_code(cfg, &k.special) {
                Some(kind) => Some(LotSpecial { kind, owner: k.owner.clone(), valuated: false }),
                None => continue,
            }
        } else if k.plant != real_plant(&k.plant) {
            match special::object_of(cfg, &k.plant) {
                Some(o) => Some(o),
                None => continue,
            }
        } else {
            None
        };
        if b.quantity < Decimal::ZERO {
            reduce(cfg, st, k, Bucket::Difference, -b.quantity, &mut events)?;
        } else {
            n = n.checked_add(1).ok_or(Rejection::Overflow)?;
            let mut lot =
                Lot::new(LotOrigin::OtherReceipt, &k.material, real_plant(&k.plant), &k.storage_location, StockType::Quality, b.quantity, d.date);
            lot.special = special;
            events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
        }
    }
    for e in events {
        push(d, e);
    }
    Ok(())
}
