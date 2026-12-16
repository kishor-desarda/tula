//! Inspection lots on special stock (the quality spec QUA-081, QUA-082; owner question 5): with
//! `QualityConfig::special_stock_lots`, a receipt of an inspected material into vendor
//! consignment, sales-order or project stock goes into the quality stock of that special stock
//! with a lot of its own, and the inspection decision posts the lot bucket by bucket within that
//! special stock. Valuated sales-order and project stock is a valuation record of its own
//! (`valuation::object_key`): its lots post through the ordinary stock movements on that
//! record; vendor consignment and non-valuated object stock are special-stock buckets: their
//! acceptance and blocking move quantity only, scrap and samples leave the special stock as
//! its issue (for consignment the withdrawal that creates the liability to the vendor).

use super::*;
use crate::logistics::StockKey;
use crate::special_stock::{SpecialAction, SpecialKind, SpecialMovement};
use crate::valuation::real_plant;

/// Special stocks that can hold inspection lots: vendor consignment, sales-order and project
/// stock (QUA-081), our stock at a vendor and at a customer (QUA-084).
const LOT_KINDS: [SpecialKind; 5] =
    [SpecialKind::Consignment, SpecialKind::SalesOrder, SpecialKind::Project, SpecialKind::AtVendor, SpecialKind::AtCustomer];

fn lot_kind(k: SpecialKind) -> bool {
    LOT_KINDS.contains(&k)
}

/// The special-stock code of a bucket holds lots (the option is on and the kind is one of them).
pub(super) fn lot_code(cfg: &Config, code: &str) -> Option<SpecialKind> {
    if !cfg.quality.special_stock_lots() {
        return None;
    }
    LOT_KINDS.into_iter().find(|k| k.code() == code)
}

/// The sales-order or project stock whose valuation record a plant key names, when lots on
/// special stock are on.
pub(super) fn object_of(cfg: &Config, plant: &str) -> Option<LotSpecial> {
    if !cfg.quality.special_stock_lots() {
        return None;
    }
    let mut parts = plant.splitn(3, '|');
    let (_, object, owner) = (parts.next()?, parts.next()?, parts.next()?);
    let kind = match object {
        crate::valuation::SALES_ORDER => SpecialKind::SalesOrder,
        crate::valuation::PROJECT => SpecialKind::Project,
        _ => return None,
    };
    Some(LotSpecial { kind, owner: owner.to_string(), valuated: true })
}

/// Plant whose inspection set-up applies to a plant key: the real plant of a sales-order or
/// project valuation record when lots on special stock are on; else the key itself (as before).
pub(super) fn setup_plant<'a>(cfg: &Config, plant: &'a str) -> &'a str {
    if object_of(cfg, plant).is_some() {
        real_plant(plant)
    } else {
        plant
    }
}

/// A special-stock receipt of an inspected material: into the special stock's quality stock.
pub(super) fn route_receipt(cfg: &Config, x: &SpecialMovement) -> Option<Request> {
    if !cfg.quality.special_stock_lots() || !lot_kind(x.special) || !matches!(x.stock_type, StockType::Unrestricted | StockType::Quality) {
        return None;
    }
    let mut y = x.clone();
    y.stock_type = StockType::Quality;
    Some(Request::Logistics(LogisticsRequest::Special(Box::new(y))))
}

/// Open the lot of a special-stock receipt into quality stock. A valuated sales-order or
/// project receipt lands on the object's valuation record; its quantity is put into that
/// record's quality stock here.
pub(super) fn receipt_lot(cfg: &Config, x: &SpecialMovement, d: &mut Draft) -> R<()> {
    if !lot_kind(x.special) || !cfg.quality.managed(&x.material, &x.plant) {
        return Ok(());
    }
    let order = if x.special == SpecialKind::Consignment {
        [LotOrigin::PurchaseReceipt, LotOrigin::OtherReceipt, LotOrigin::Production]
    } else {
        [LotOrigin::OtherReceipt, LotOrigin::PurchaseReceipt, LotOrigin::Production]
    };
    let Some(origin) = order.into_iter().find(|o| cfg.quality.setup_for(&x.material, &x.plant, *o).is_some()) else { return Ok(()) };
    let sloc = x.storage_location.clone().unwrap_or_default();
    let mut lot = Lot::new(origin, &x.material, &x.plant, &sloc, StockType::Quality, x.quantity, x.date);
    lot.special =
        Some(LotSpecial { kind: x.special, owner: x.owner.clone(), valuated: x.special.object() && !cfg.inventory.non_valuated_object_stock });
    if lot.special.as_ref().is_some_and(LotSpecial::own_record) {
        d.logistics.get_or_insert_with(Default::default).bucket(lot.stock_key(), x.quantity);
    }
    push(d, QualityEvent::Opened { n: 1, lot: Box::new(lot) });
    Ok(())
}

/// A bucket of a lot in a special-stock bucket (vendor consignment, non-valuated sales-order or
/// project stock): accepted and blocked quantities change stock type within the special stock;
/// scrap and samples are issued from it with the bucket's movement.
pub(super) fn post_bucket(cfg: &Config, st: &State, l: &Lot, p: &LotPosting) -> R<Draft> {
    let id = lot_key(&p.lot);
    let sp = l.special.as_ref().ok_or_else(|| rule(id.clone(), "the lot is not on special stock"))?;
    let key = l.stock_key();
    match p.bucket {
        Bucket::Unrestricted | Bucket::Blocked if !sp.own_record() => {
            cfg.quality.movement(p.bucket, l.origin, l.stock).ok_or_else(|| rule(id.clone(), "no movement configured for this bucket"))?;
            let have = st.logistics.bucket(st, &key);
            if p.quantity > have {
                return Err(Rejection::InsufficientStock {
                    material: l.material.clone(),
                    plant: l.plant.clone(),
                    available: have,
                    requested: p.quantity,
                });
            }
            let to = if p.bucket == Bucket::Unrestricted { StockType::Unrestricted } else { StockType::Blocked };
            let mut rec = LogisticsRecord::default();
            rec.bucket(key.clone(), -p.quantity);
            rec.bucket(StockKey { stock_type: to, ..key }, p.quantity);
            Ok(Draft {
                doc_type: DOC_GOODS_ISSUE.to_string(),
                date: p.date,
                currency: cfg.local_currency.clone(),
                text: format!("Inspection lot {id}: {:?} in {} stock {}", p.bucket, sp.kind.code(), sp.owner),
                material_movement: true,
                logistics: Some(Box::new(rec)),
                ..Draft::default()
            })
        }
        Bucket::Scrap | Bucket::Sample if !sp.own_record() => {
            let mt = cfg.quality.movement(p.bucket, l.origin, l.stock).ok_or_else(|| rule(id.clone(), "no movement configured for this bucket"))?;
            let cc = p.cost_center.clone().or_else(|| cfg.quality.setup_for(&l.material, &l.plant, l.origin).and_then(|s| s.cost_center.clone()));
            let r = SpecialMovement {
                action: SpecialAction::Issue,
                special: sp.kind,
                owner: sp.owner.clone(),
                date: p.date,
                material: l.material.clone(),
                plant: l.plant.clone(),
                quantity: p.quantity,
                movement_type: Some(mt.to_string()),
                storage_location: Some(l.storage_location.clone()).filter(|s| !s.is_empty()),
                stock_type: l.stock,
                cost_center: cc,
                account: None,
                reason: p.reason.clone(),
                value: None,
                reference: None,
            };
            let mut d = crate::special_stock::movement_with(cfg, st, &r, sp.valuated)?;
            if let Some(o) = p.order.as_ref().or(l.order.as_ref()) {
                super::orders::charge_order(&mut d, o);
            }
            d.text = format!("Inspection lot {id}: {:?} from {} stock {}", p.bucket, sp.kind.code(), sp.owner);
            Ok(d)
        }
        _ => Err(rule(id, "this bucket is not posted out of a lot on special stock")),
    }
}

type Key = (String, String, StockType, String, String);

fn key_of(k: &StockKey) -> Key {
    (k.material.clone(), k.plant.clone(), k.stock_type, k.special.clone(), k.owner.clone())
}

/// Audit: the quality and receipt-blocked stock of each special stock holding lots equals the
/// open quantity of its lots (all storage locations).
pub(super) fn audit(cfg: &Config, st: &State, s: &QualityState) -> Result<(), String> {
    let mut lots: BTreeMap<Key, Decimal> = BTreeMap::new();
    for l in s.lots.values().filter(|l| !l.cancelled && (l.special.is_some() || l.in_transfer.is_some()) && l.stock != StockType::Unrestricted) {
        *lots.entry(key_of(&StockKey { storage_location: String::new(), ..l.stock_key() })).or_default() += l.open();
    }
    let mut stock: BTreeMap<Key, Decimal> = BTreeMap::new();
    for (k, q) in &st.logistics.stock {
        let k = StockKey { storage_location: String::new(), ..k.clone() };
        let held = matches!(k.stock_type, StockType::Quality | StockType::ReceiptBlocked)
            && ((object_of(cfg, &k.plant).is_some() && k.special.is_empty()) || lot_code(cfg, &k.special).is_some())
            && cfg.quality.managed(&k.material, real_plant(&k.plant));
        let key = key_of(&k);
        if held || lots.contains_key(&key) {
            *stock.entry(key).or_default() += *q;
        }
    }
    let keys: BTreeSet<&Key> = lots.keys().chain(stock.keys()).collect();
    for k in keys {
        let (a, b) = (lots.get(k).copied().unwrap_or_default(), stock.get(k).copied().unwrap_or_default());
        // Stock in transfer also holds goods that never were in quality stock.
        let in_transfer = k.3 == crate::special_stock::IN_TRANSFER;
        if (in_transfer && a > b) || (!in_transfer && a != b) {
            return Err(format!("{}/{} {} {}: {:?} stock {b} but open inspection lots {a}", k.0, k.1, k.3, k.4, k.2));
        }
    }
    Ok(())
}
