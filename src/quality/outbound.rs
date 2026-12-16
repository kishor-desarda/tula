//! QUA-012: outbound inspection with a lot opened automatically for each delivery (owner
//! question 7, standard practice). The goods issue of a sales delivery is the kernel's delivery
//! posting, so the delivery before its goods issue is recorded here: an outbound delivery names
//! the order items and quantities to be shipped, and every item whose material is inspected
//! before delivery in its plant gets an inspection lot (origin delivery) at once, without any
//! choice by the user; items of other materials open nothing. The goods issue then uses the
//! accepted lots of the item (QUA-073). A skip set-up accepts the lot at once.

use super::*;
use crate::sales::OrderKind;

/// An outbound delivery created before its goods issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundDelivery {
    pub date: Date,
    /// The delivery's own number (kept in the document text).
    pub delivery: String,
    /// The sales order delivered.
    pub order: String,
    /// Shipping plant when the order item names none.
    #[serde(default)]
    pub plant: Option<String>,
    pub items: Vec<OutboundItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundItem {
    pub item: u32,
    pub quantity: Decimal,
    #[serde(default)]
    pub storage_location: Option<String>,
}

pub(super) fn outbound_delivery(cfg: &Config, st: &State, x: &OutboundDelivery) -> R<Draft> {
    if x.delivery.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "delivery" });
    }
    let os = st.sales.orders.get(&x.order).ok_or_else(|| rule(x.order.clone(), "unknown sales order"))?;
    if os.kind != OrderKind::Standard {
        return Err(rule(x.order.clone(), "an outbound inspection lot is for an order item that is delivered"));
    }
    let orec = crate::sales::order_record(st, &x.order).ok();
    let mut events = Vec::new();
    for (i, di) in x.items.iter().enumerate() {
        let n = u32::try_from(i + 1).map_err(|_| Rejection::Overflow)?;
        let key = format!("{}/{}", x.order, di.item);
        if di.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let it = os.items.get(&di.item).ok_or_else(|| rule(key.clone(), "unknown sales order item"))?;
        let plant = orec
            .and_then(|r| r.order.items.iter().find(|oi| oi.item == di.item))
            .and_then(|oi| oi.plant.clone())
            .or_else(|| x.plant.clone())
            .filter(|p| !p.is_empty())
            .ok_or(Rejection::HeaderFieldRequired { field: "plant" })?;
        let Some(su) = cfg.quality.setup_for(&it.material, &plant, LotOrigin::Delivery) else { continue };
        let sloc = di.storage_location.clone().unwrap_or_default();
        let mut lot = Lot::new(LotOrigin::Delivery, &it.material, &plant, &sloc, StockType::Unrestricted, di.quantity, x.date);
        lot.sales_item = Some(key);
        events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
        if su.skip {
            let id = ItemRef { document: String::new(), line: n };
            events.push(QualityEvent::Decided { lot: id, code: "SKIP".into(), valuation: Valuation::Accepted, change: false });
        }
    }
    if events.is_empty() {
        return Err(rule(x.delivery.clone(), "no item of the delivery is inspected before delivery"));
    }
    Ok(record(cfg, x.date, format!("Outbound delivery {} for order {}: inspection lots", x.delivery, x.order), events))
}
