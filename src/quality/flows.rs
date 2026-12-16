//! Quality routing and gates for the stock flows other than purchase receipts and plain stock
//! movements: receipts of stock transfers (QUA-005), customer returns (QUA-006), outbound
//! inspection before a delivery (QUA-012, QUA-073), the bucket "another material" (QUA-025), and
//! the gate that keeps special-stock movements, two-step and material transfers, transport
//! issues, physical-inventory differences and deliveries out of the quality and receipt-blocked
//! stock of inspection-relevant materials unless a lot is opened for exactly that quantity.

use super::*;
use crate::logistics::StockKey;
use crate::sales::{Delivery, OrderKind, SalesRequest};
use crate::special_stock::SpecialAction;
use crate::stock_transfer::{MaterialTransfer, TransferStep};
use crate::valuation::real_plant;

/// Outbound inspection lot for a sales order item: opened before the delivery, its acceptance
/// releases the quantity for the goods issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryLot {
    pub date: Date,
    pub order: String,
    pub item: u32,
    pub plant: String,
    pub quantity: Decimal,
    #[serde(default)]
    pub storage_location: Option<String>,
}

/// Set-up of an origin that sends the goods to quality-inspection stock.
fn to_quality<'a>(cfg: &'a Config, m: &str, p: &str, o: LotOrigin) -> Option<&'a InspectionSetup> {
    cfg.quality.setup_for(m, p, o).filter(|s| s.post_to_quality && !s.skip)
}

/// Move `q` of a bucket from one stock type to another in a record (default keys are implicit).
fn retype(rec: &mut LogisticsRecord, m: &str, p: &str, sloc: &str, from: StockType, to: StockType, q: Decimal) {
    rec.bucket(StockKey::new(m, p, sloc, from), -q);
    rec.bucket(StockKey::new(m, p, sloc, to), q);
}

fn transfer_lot(m: &str, p: &str, sloc: &str, q: Decimal, date: Date) -> QualityEvent {
    QualityEvent::Opened { n: 1, lot: Box::new(Lot::new(LotOrigin::Transfer, m, p, sloc, StockType::Quality, q, date)) }
}

/// Before the build: a two-step placement of an inspection-relevant material goes into quality
/// stock at the receiving location; special-stock receipts of materials whose receipts are
/// inspected are refused (they would bypass the lot).
pub(super) fn route(cfg: &Config, st: &State, req: &LogisticsRequest) -> R<Option<Request>> {
    match req {
        LogisticsRequest::TwoStep(x) if x.step == TransferStep::Placement => {
            let to = x.to_plant.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| x.plant.clone());
            // Stock in transfer that left quality stock with its lots goes back there (QUA-085).
            let lots = cfg.quality.special_stock_lots() && super::relocate::open_on(st, &super::relocate::in_transfer_key(x).0) > Decimal::ZERO;
            if x.to_stock_type == StockType::Unrestricted && (lots || to_quality(cfg, &x.material, &to, LotOrigin::Transfer).is_some()) {
                let mut y = (**x).clone();
                y.to_stock_type = StockType::Quality;
                return Ok(Some(Request::Logistics(LogisticsRequest::TwoStep(Box::new(y)))));
            }
            Ok(None)
        }
        LogisticsRequest::Special(x) if x.action == SpecialAction::Receipt => {
            let inspected = [LotOrigin::PurchaseReceipt, LotOrigin::OtherReceipt, LotOrigin::Production]
                .into_iter()
                .any(|o| to_quality(cfg, &x.material, &x.plant, o).is_some());
            if inspected {
                // Lots on special stock: the receipt goes into the special stock's quality stock.
                if let Some(routed) = super::special::route_receipt(cfg, x) {
                    return Ok(Some(routed));
                }
                return Err(rule(
                    x.material.clone(),
                    "an inspection-relevant material is received through its order or an other receipt, which opens the inspection lot",
                ));
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// After the build of a logistics request other than receipts and stock movements: open the
/// transfer lot of a placement or one-step transport issue into quality stock, then gate.
pub(super) fn movement_hook(cfg: &Config, st: &State, req: &LogisticsRequest, d: &mut Draft) -> R<()> {
    match req {
        LogisticsRequest::TwoStep(x) if x.step == TransferStep::Placement => {
            // Lots waiting in stock in transfer are handed on first (QUA-085); the rest of a
            // placement into quality stock gets a transfer lot as before.
            let (handed, n) = if cfg.quality.special_stock_lots() { super::relocate::placement(st, x, d)? } else { (Decimal::ZERO, 0) };
            let to = x.to_plant.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| x.plant.clone());
            let rest = x.quantity - handed;
            if x.to_stock_type == StockType::Quality && rest > Decimal::ZERO && cfg.quality.managed(&x.material, &to) {
                let sloc = x.to_storage_location.clone().unwrap_or_default();
                let lot = Lot::new(LotOrigin::Transfer, &x.material, &to, &sloc, StockType::Quality, rest, x.date);
                push(d, QualityEvent::Opened { n: n.checked_add(1).ok_or(Rejection::Overflow)?, lot: Box::new(lot) });
            }
        }
        LogisticsRequest::TwoStep(x) if x.step == TransferStep::Removal && x.stock_type == StockType::Quality && cfg.quality.special_stock_lots() => {
            super::relocate::removal(st, x, d)?
        }
        LogisticsRequest::Special(x)
            if matches!(x.action, SpecialAction::ToSpecial | SpecialAction::FromSpecial)
                && x.stock_type == StockType::Quality
                && x.special.at_partner()
                && super::special::lot_code(cfg, x.special.code()).is_some() =>
        {
            super::relocate::special_move(st, x, d)?
        }
        LogisticsRequest::TransportIssue(x) if x.one_step => {
            let key = format!("{}/{}", x.po, x.item);
            if let Some((_, l)) = st.logistics.order_line(&key) {
                let m = l.material.clone().unwrap_or_default();
                if l.stock_type == StockType::Unrestricted && to_quality(cfg, &m, &l.plant, LotOrigin::Transfer).is_some() {
                    let sloc = l.storage_location.clone().unwrap_or_default();
                    let rec = d.logistics.get_or_insert_with(Default::default);
                    retype(rec, &m, &l.plant, &sloc, StockType::Unrestricted, StockType::Quality, x.quantity);
                    for r in rec.receipts.iter_mut().filter(|r| r.key == key) {
                        r.stock_type = StockType::Quality;
                    }
                    push(d, transfer_lot(&m, &l.plant, &sloc, x.quantity, x.date));
                }
            }
        }
        LogisticsRequest::Special(x)
            if x.action == SpecialAction::Receipt && x.stock_type == StockType::Quality && cfg.quality.special_stock_lots() =>
        {
            super::special::receipt_lot(cfg, x, d)?
        }
        LogisticsRequest::CountPost(_) if cfg.quality.lots_follow_stock() => super::follow::count(cfg, st, d)?,
        _ => {}
    }
    gate(cfg, st, d)
}

type GateKey = (String, String, StockType, String, String);

/// Key of a stock for the gate: material, plant (a sales-order / project valuation record
/// that holds lots, else the real plant), stock type, special stock and owner.
fn gate_key(cfg: &Config, k: &StockKey) -> GateKey {
    let plant = if super::special::object_of(cfg, &k.plant).is_some() { k.plant.clone() } else { real_plant(&k.plant).to_string() };
    (k.material.clone(), plant, k.stock_type, k.special.clone(), k.owner.clone())
}

/// Quality and receipt-blocked stock of an inspection-relevant material changes only by the
/// lots this document opens, less what it posts out of existing lots, stock by stock (never in
/// a special stock, unless lots on special stock are on). Stock in transfer that holds lots
/// keeps at least their open quantity.
pub(super) fn gate(cfg: &Config, st: &State, d: &Draft) -> R<()> {
    let Some(rec) = d.logistics.as_ref() else { return Ok(()) };
    let mut moved: BTreeMap<GateKey, Decimal> = BTreeMap::new();
    let mut transfer: BTreeMap<StockKey, Decimal> = BTreeMap::new();
    for b in &rec.stock {
        let (m, p, t) = (&b.key.material, real_plant(&b.key.plant), b.key.stock_type);
        if !cfg.quality.managed(m, p) {
            continue;
        }
        if b.key.special == crate::special_stock::IN_TRANSFER && cfg.quality.special_stock_lots() {
            *transfer.entry(b.key.clone()).or_default() += b.quantity;
            continue;
        }
        if !matches!(t, StockType::Quality | StockType::ReceiptBlocked) {
            continue;
        }
        if !b.key.special.is_empty() && super::special::lot_code(cfg, &b.key.special).is_none() {
            return Err(rule(m.clone(), "quality stock of an inspection-relevant material is not held as special stock"));
        }
        *moved.entry(gate_key(cfg, &b.key)).or_default() += b.quantity;
    }
    let mut opened: BTreeMap<GateKey, Decimal> = BTreeMap::new();
    let mut transfer_lots: BTreeMap<StockKey, Decimal> = BTreeMap::new();
    for e in d.quality.iter().flat_map(|q| q.events.iter()) {
        let (k, q) = match e {
            QualityEvent::Opened { lot, .. } => (lot.stock_key(), lot.quantity),
            // A posting out of an existing lot in quality or receipt-blocked stock (lots that
            // follow the stock, lots handed on) takes its quantity out of that stock.
            QualityEvent::Posted { lot, quantity, .. } if !lot.document.is_empty() => {
                match st.quality.lots.get(lot).filter(|l| matches!(l.stock, StockType::Quality | StockType::ReceiptBlocked)) {
                    Some(l) => (l.stock_key(), -*quantity),
                    None => continue,
                }
            }
            _ => continue,
        };
        if k.special == crate::special_stock::IN_TRANSFER {
            *transfer_lots.entry(k).or_default() += q;
        } else {
            *opened.entry(gate_key(cfg, &k)).or_default() += q;
        }
    }
    for (k, q) in moved {
        if !q.is_zero() && opened.get(&k).copied().unwrap_or_default() != q {
            return Err(rule(k.0, "quality stock of an inspection-relevant material moves only through its inspection lot"));
        }
    }
    for (k, q) in transfer {
        let after = st.logistics.bucket(st, &k) + q;
        let lots = super::relocate::open_on(st, &k) + transfer_lots.get(&k).copied().unwrap_or_default();
        if q < Decimal::ZERO && lots > after {
            return Err(rule(k.material, "stock in transfer from quality inspection is placed into quality stock"));
        }
    }
    Ok(())
}

/// Deliveries: a customer return of a material inspected on return goes to quality stock with
/// a lot (QUA-006); the goods issue of a material inspected before delivery needs accepted
/// delivery lots of the order item and uses them up (QUA-012).
pub(super) fn sales_hook(cfg: &Config, st: &State, req: &SalesRequest, d: &mut Draft) -> R<()> {
    let SalesRequest::Delivery(x) = req else { return Ok(()) };
    delivery(cfg, st, x, d)?;
    gate(cfg, st, d)
}

fn delivery(cfg: &Config, st: &State, x: &Delivery, d: &mut Draft) -> R<()> {
    let Some(os) = st.sales.orders.get(&x.order) else { return Ok(()) };
    let orec = crate::sales::order_record(st, &x.order).ok();
    let mut events = Vec::new();
    for (i, di) in x.items.iter().enumerate() {
        let n = u32::try_from(i + 1).map_err(|_| Rejection::Overflow)?;
        let Some(it) = os.items.get(&di.item) else { continue };
        let m = it.material.as_str();
        // The item's own plant, as the delivery resolves it (one material may be delivered
        // from two plants); its stock movement is the one of that material in that plant.
        let item_plant = orec
            .and_then(|r| r.order.items.iter().find(|oi| oi.item == di.item))
            .and_then(|oi| oi.plant.clone())
            .or_else(|| x.plant.clone())
            .filter(|p| !p.is_empty());
        let of_item = |s: &&StockDelta| s.material == m && item_plant.as_deref().is_none_or(|p| real_plant(&s.plant) == p);
        let Some(plant) = d.stock.iter().find(of_item).map(|s| item_plant.clone().unwrap_or_else(|| s.plant.clone())) else { continue };
        let key = format!("{}/{}", x.order, di.item);
        match os.kind {
            OrderKind::Returns => {
                // Standard practice: the item type decides. A category with special stock or
                // with a stock type of its own (blocked returns stock) keeps it and opens no lot
                // (owner question 8, QUA-D13).
                if cfg
                    .sales
                    .item_categories
                    .get(&it.category)
                    .is_some_and(|c| c.special.is_some() || c.stock_type.is_some_and(|t| t != StockType::Quality))
                {
                    continue;
                }
                let Some(su) = cfg.quality.setup_for(m, &plant, LotOrigin::CustomerReturn) else { continue };
                let q: Decimal = d.stock.iter().filter(of_item).map(|s| s.quantity).sum();
                if q <= Decimal::ZERO {
                    continue;
                }
                // Inspection of returns is active: a lot is opened in any case. A set-up that does
                // not post to quality stock leaves the goods where the receipt put them, and the
                // lot is opened in that stock type.
                if !su.post_to_quality || su.skip {
                    let t = d
                        .logistics
                        .as_ref()
                        .and_then(|r| {
                            r.stock.iter().find(|b| {
                                b.key.material == m && real_plant(&b.key.plant) == plant && b.key.special.is_empty() && b.quantity > Decimal::ZERO
                            })
                        })
                        .map(|b| b.key.stock_type)
                        .unwrap_or(StockType::Unrestricted);
                    let mut lot = Lot::new(LotOrigin::CustomerReturn, m, &plant, "", t, q, x.date);
                    lot.sales_item = Some(key);
                    events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
                    if su.skip && t == StockType::Unrestricted {
                        let id = ItemRef { document: String::new(), line: n };
                        events.push(QualityEvent::Decided { lot: id.clone(), code: "SKIP".into(), valuation: Valuation::Accepted, change: false });
                        events.push(QualityEvent::Posted { lot: id, bucket: Bucket::Unrestricted, quantity: q });
                    }
                    continue;
                }
                // The returned quantity goes to quality stock.
                let rec = d.logistics.get_or_insert_with(Default::default);
                let typed: Vec<_> = rec
                    .stock
                    .iter()
                    .filter(|b| b.key.material == m && real_plant(&b.key.plant) == plant && b.key.special.is_empty() && b.quantity > Decimal::ZERO)
                    .cloned()
                    .collect();
                for b in typed {
                    rec.bucket(b.key, -b.quantity);
                }
                rec.bucket(StockKey::new(m, &plant, "", StockType::Quality), q);
                d.material_movement = true;
                let mut lot = Lot::new(LotOrigin::CustomerReturn, m, &plant, "", StockType::Quality, q, x.date);
                lot.sales_item = Some(key);
                events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
            }
            OrderKind::Standard => {
                if cfg.quality.setup_for(m, &plant, LotOrigin::Delivery).is_none() {
                    continue;
                }
                let mut need = di.quantity;
                for (id, l) in &st.quality.lots {
                    if need <= Decimal::ZERO {
                        break;
                    }
                    let accepted = l.decisions.last().is_some_and(|dc| dc.2 == Valuation::Accepted);
                    if l.cancelled || l.origin != LotOrigin::Delivery || l.sales_item.as_deref() != Some(key.as_str()) || !accepted {
                        continue;
                    }
                    let used = need.min(l.open());
                    if used > Decimal::ZERO {
                        need -= used;
                        events.push(QualityEvent::Posted { lot: id.clone(), bucket: Bucket::Unrestricted, quantity: used });
                    }
                }
                if need > Decimal::ZERO {
                    return Err(rule(key, "the delivery needs an accepted inspection lot for its quantity"));
                }
            }
            OrderKind::CreditMemoRequest | OrderKind::DebitMemoRequest => {}
        }
    }
    for e in events {
        push(d, e);
    }
    Ok(())
}

/// QUA-012: open an outbound inspection lot for a sales order item.
pub(super) fn delivery_lot(cfg: &Config, st: &State, x: &DeliveryLot) -> R<Draft> {
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let key = format!("{}/{}", x.order, x.item);
    let os = st.sales.orders.get(&x.order).ok_or_else(|| rule(key.clone(), "unknown sales order item"))?;
    let it = os.items.get(&x.item).ok_or_else(|| rule(key.clone(), "unknown sales order item"))?;
    if os.kind != OrderKind::Standard {
        return Err(rule(key, "an outbound inspection lot is for an order item that is delivered"));
    }
    if cfg.quality.setup_for(&it.material, &x.plant, LotOrigin::Delivery).is_none() {
        return Err(rule(it.material.clone(), "material is not inspected before delivery in this plant"));
    }
    let sloc = x.storage_location.clone().unwrap_or_default();
    let mut lot = Lot::new(LotOrigin::Delivery, &it.material, &x.plant, &sloc, StockType::Unrestricted, x.quantity, x.date);
    lot.sales_item = Some(key.clone());
    Ok(record(cfg, x.date, format!("Outbound inspection lot for {key}"), vec![QualityEvent::Opened { n: 1, lot: Box::new(lot) }]))
}

/// QUA-025: the bucket "another material": the lot quantity is transferred to the receiving
/// material with its value (materials transfer) and arrives in its unrestricted stock.
pub(super) fn other_material(cfg: &Config, st: &State, l: &Lot, p: &LotPosting) -> R<Draft> {
    let tm = p.to_material.clone().filter(|m| !m.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "receiving material" })?;
    if tm == l.material {
        return Err(rule(tm, "another material: the receiving material differs from the lot's"));
    }
    let sloc = l.storage_location.clone();
    let mt = MaterialTransfer {
        date: p.date,
        material: l.material.clone(),
        plant: l.plant.clone(),
        quantity: p.quantity,
        to_material: Some(tm.clone()),
        to_plant: None,
        storage_location: Some(sloc.clone()).filter(|s| !s.is_empty()),
        stock_type: l.stock,
    };
    let mut d = crate::stock_transfer::material_transfer(cfg, st, &mt)?;
    if l.stock != StockType::Unrestricted {
        let rec = d.logistics.get_or_insert_with(Default::default);
        retype(rec, &tm, &l.plant, &sloc, l.stock, StockType::Unrestricted, p.quantity);
    }
    d.text = format!("Inspection lot {}: {} to {tm}", lot_key(&p.lot), l.material);
    Ok(d)
}
