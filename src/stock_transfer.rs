//! Transfers (the materials spec package 7): two-step transfer between plants or storage
//! locations (removal into "stock in transfer", placement out of it), stock transport orders
//! within the company (issue into "stock in transit" of the receiving plant, receipt against
//! the order line with its delivery costs), material-to-material transfers and transfers
//! between valuation types or batches of a split-valued material.
//!
//! Value moves with the goods at removal or issue: the receiving record takes the issuing
//! value (moving price) or its standard with the difference to its price differences
//! (`valuation::transfer_value`). Placement and the transport-order receipt move quantity
//! between buckets; the receipt adds the planned delivery costs.

use crate::engine::Draft;
use crate::logistics::*;
use crate::model::*;
use crate::po_receipt::{Ctx, Out};
use crate::special_stock::{rule, IN_TRANSFER, IN_TRANSIT};
use crate::state::State;
use crate::valuation::{self, by_coverage, transfer_value};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStep {
    /// Goods leave the issuing location: into stock in transfer at the receiving one.
    #[default]
    Removal,
    /// Goods are put away at the receiving location.
    Placement,
}

/// Two-step transfer between plants (value at removal) or storage locations (quantity only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TwoStepTransfer {
    #[serde(default)]
    pub step: TransferStep,
    pub date: Date,
    pub material: String,
    /// Issuing plant (valuation key).
    pub plant: String,
    pub quantity: Decimal,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub stock_type: StockType,
    /// Receiving plant; empty = the same plant (storage location to storage location).
    #[serde(default)]
    pub to_plant: Option<String>,
    #[serde(default)]
    pub to_storage_location: Option<String>,
    /// Stock type a placement puts the goods into (default unrestricted).
    #[serde(default)]
    pub to_stock_type: StockType,
}

/// Material to material (regrading), or between valuation types / batches of one material.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialTransfer {
    pub date: Date,
    pub material: String,
    /// Issuing valuation key (plant, or plant#type).
    pub plant: String,
    pub quantity: Decimal,
    /// Receiving material; empty = the same material.
    #[serde(default)]
    pub to_material: Option<String>,
    /// Receiving valuation key; empty = the issuing key.
    #[serde(default)]
    pub to_plant: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub stock_type: StockType,
}

/// Goods issue for a stock transport order line (within the company).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportIssue {
    pub date: Date,
    pub po: String,
    pub item: u32,
    pub quantity: Decimal,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub stock_type: StockType,
    /// One step: received at the same time (no stock in transit, no delivery costs).
    #[serde(default)]
    pub one_step: bool,
}

fn opt(x: &Option<String>) -> String {
    x.clone().unwrap_or_default()
}

fn in_transfer(m: &str, plant: &str, sloc: &str, from: &str) -> StockKey {
    StockKey { special: IN_TRANSFER.to_string(), owner: from.to_string(), ..StockKey::new(m, plant, sloc, StockType::Unrestricted) }
}

/// Stock in transit of a transport order line at the receiving plant.
pub fn in_transit(m: &str, plant: &str, key: &str) -> StockKey {
    StockKey { special: IN_TRANSIT.to_string(), owner: key.to_string(), ..StockKey::new(m, plant, "", StockType::Unrestricted) }
}

fn quantity_doc(cfg: &Config, date: Date, doc_type: &str, text: String, rec: LogisticsRecord) -> Draft {
    Draft {
        doc_type: doc_type.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        material_movement: true,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    }
}

/// MAT-051 / MAT-053: removal or placement of a two-step transfer.
pub(crate) fn two_step(cfg: &Config, st: &State, r: &TwoStepTransfer) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    crate::engine::material(cfg, &r.material)?;
    let (m, p, q) = (r.material.as_str(), r.plant.as_str(), r.quantity);
    let to = r.to_plant.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| p.to_string());
    let (sloc, to_sloc) = (opt(&r.storage_location), opt(&r.to_storage_location));
    let cross = to != p;
    if !cross && sloc == to_sloc {
        return Err(Rejection::NothingToChange);
    }
    // Between plants the plant is the origin; inside a plant the storage location.
    let origin = if cross { p.to_string() } else { sloc.clone() };
    let mut rec = LogisticsRecord::default();
    match r.step {
        TransferStep::Removal => {
            rec.bucket(StockKey::new(m, p, &sloc, r.stock_type), -q);
            rec.bucket(in_transfer(m, &to, &to_sloc, &origin), q);
            let text = format!("Removal {m} {p}/{sloc} to {to}/{to_sloc}");
            if !cross {
                return Ok(quantity_doc(cfg, r.date, DOC_GOODS_ISSUE, text, rec));
            }
            let mut d = transfer_value(cfg, st, (m, p), (m, &to), q, r.date, text)?;
            d.logistics = Some(Box::new(rec));
            Ok(d)
        }
        TransferStep::Placement => {
            rec.bucket(in_transfer(m, &to, &to_sloc, &origin), -q);
            rec.bucket(StockKey::new(m, &to, &to_sloc, r.to_stock_type), q);
            Ok(quantity_doc(cfg, r.date, DOC_GOODS_RECEIPT, format!("Placement {m} {to}/{to_sloc} from {origin}"), rec))
        }
    }
}

/// MAT-055 / MAT-056: material to material, valuation type to valuation type, batch to batch.
pub(crate) fn material_transfer(cfg: &Config, st: &State, r: &MaterialTransfer) -> R<Draft> {
    let tm = r.to_material.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| r.material.clone());
    let tk = r.to_plant.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| r.plant.clone());
    if valuation::real_plant(&tk) != valuation::real_plant(&r.plant) {
        return Err(rule(&tk, "a material-to-material transfer stays in the plant"));
    }
    crate::engine::material(cfg, &tm)?;
    let text = format!("Transfer {} {} to {} {}", r.material, r.plant, tm, tk);
    let mut d = transfer_value(cfg, st, (&r.material, &r.plant), (&tm, &tk), r.quantity, r.date, text)?;
    let sloc = opt(&r.storage_location);
    let mut rec = LogisticsRecord::default();
    rec.bucket(StockKey::new(&r.material, &r.plant, &sloc, r.stock_type), -r.quantity);
    rec.bucket(StockKey::new(&tm, &tk, &sloc, r.stock_type), r.quantity);
    if !rec.is_empty() {
        d.logistics = Some(Box::new(rec));
    }
    Ok(d)
}

fn transport_line<'a>(st: &'a State, key: &str) -> R<(&'a PurchaseOrder, &'a OrderLine, String)> {
    let (o, l) = st.logistics.order_line(key).ok_or_else(|| Rejection::UnknownOrderLine(key.to_string()))?;
    if l.category != ItemCategory::StockTransport {
        return Err(Rejection::OrderLineRule { key: key.to_string(), reason: "not a stock transport line" });
    }
    let from = l
        .supplying_plant
        .clone()
        .filter(|x| !x.is_empty())
        .ok_or(Rejection::OrderLineRule { key: key.to_string(), reason: "a stock transport line needs the supplying plant" })?;
    Ok((o, l, from))
}

/// MAT-059: goods issue for a stock transport order. The value leaves the supplying plant and
/// enters the receiving plant (its standard, difference to its price differences); the
/// quantity waits in stock in transit until the receipt (two step) or is received at once.
pub(crate) fn transport_issue(cfg: &Config, st: &State, r: &TransportIssue) -> R<Draft> {
    let key = format!("{}/{}", r.po, r.item);
    let (_, l, from) = transport_line(st, &key)?;
    let m = l.material.clone().unwrap_or_default();
    let q = r.quantity;
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.one_step && !l.conditions.is_empty() {
        return Err(rule(&key, "a line with delivery costs is received in two steps"));
    }
    let ordered = ordered_base(cfg, l)?;
    let pending = st.logistics.bucket(st, &in_transit(&m, &l.plant, &key));
    let received = st.logistics.line(&key).received;
    if received + pending + q > ordered && !l.unlimited_over {
        return Err(Rejection::OrderLineRule { key, reason: "issue beyond the ordered quantity" });
    }
    let text = format!("Transport order {key} {m} {from} to {}", l.plant);
    let mut d = transfer_value(cfg, st, (&m, &from), (&m, &l.plant), q, r.date, text)?;
    for x in &mut d.lines {
        x.po = Some(key.clone());
    }
    let assigned = l.account_assignment.is_some();
    if r.one_step && assigned {
        // Non-valuated object stock (PLN-082): consumed by the object at once.
        crate::object_procurement::transport_one_step(cfg, st, &r.po, r.item, q, &mut d)?;
    }
    let mut rec = LogisticsRecord::default();
    rec.bucket(StockKey::new(&m, &from, &opt(&r.storage_location), r.stock_type), -q);
    if r.one_step {
        if !assigned {
            rec.bucket(StockKey::new(&m, &l.plant, &opt(&l.storage_location), l.stock_type), q);
        }
        rec.with_line(&key, |x| x.received += q);
        rec.receipts.push(ReceiptDelta {
            receipt: ItemRef { document: String::new(), line: 1 },
            key: key.clone(),
            date: r.date,
            delivery_note: None,
            bill_of_lading: None,
            storage_location: opt(&l.storage_location),
            stock_type: l.stock_type,
            quantity: q,
            value: Amt::default(),
            costs: vec![],
            invoiced: Decimal::ZERO,
            cleared: Amt::default(),
        });
    } else {
        rec.bucket(in_transit(&m, &l.plant, &key), q);
    }
    d.logistics = Some(Box::new(rec));
    Ok(d)
}

/// MAT-059 / MAT-060: receipt against a stock transport line: quantity out of stock in transit;
/// planned delivery costs to the receiving plant's stock (by coverage) or price differences.
pub(crate) fn transport_receipt(cx: &Ctx, out: &mut Out, m: &Money, q: Decimal, sloc: &str, t: StockType, mut rd: ReceiptDelta) -> R<()> {
    let mat = cx.mat()?.to_string();
    let plant = cx.line.plant.clone();
    out.rec.bucket(in_transit(&mat, &plant, &cx.key), -q);
    // An account-assigned line (non-valuated object stock, PLN-082) is consumed by its object.
    let assigned = cx.line.account_assignment.is_some();
    if assigned {
        crate::object_procurement::transport_consumption(cx, out, m, q)?;
    } else {
        out.rec.bucket(StockKey::new(&mat, &plant, sloc, t), q);
    }
    let mut costs = Amt::default();
    for c in &cx.line.conditions {
        let (cur, v) = crate::po_receipt::condition_value(cx, c, q, m.dd)?;
        let a = m.in_currency(&cur, v)?;
        if a.is_zero() {
            continue;
        }
        costs = costs + a;
        out.push(cx.cost_line(&c.condition, -a)?);
        out.rec.costs.push(CostDelta {
            key: cx.key.clone(),
            condition: c.condition.clone(),
            vendor: crate::po_receipt::condition_vendor(cx, c),
            account: crate::po_receipt::cond_account(cx.cfg, &c.condition)?,
            received: q,
            received_value: a,
            invoiced: Decimal::ZERO,
            open: a,
        });
        rd.costs.push((c.condition.clone(), a));
    }
    if !costs.is_zero() && assigned {
        out.push(cx.object_line(costs)?);
    } else if !costs.is_zero() {
        let have = out.have(cx.st, &mat, &plant);
        let s = by_coverage(costs, &have, q, cx.standard()?.is_some(), m.dd, m.dl, m.dg)?;
        if !s.is_zero() {
            let mut sl = cx.stock_line(s, q)?;
            sl.quantity = Some(Decimal::ZERO);
            out.push(sl);
            out.stock_delta(&mat, &plant, Decimal::ZERO, s);
        }
        if !(costs - s).is_zero() {
            out.push(cx.pd_line(costs - s)?);
        }
    }
    out.rec.receipts.push(rd);
    Ok(())
}
