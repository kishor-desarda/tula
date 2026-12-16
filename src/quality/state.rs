//! Quality state re-derived from the documents' quality records.

use super::{Bucket, LotOrigin, Notification, NotificationKind, QualityEvent, QualityRecord, Valuation};
use crate::logistics::{StockKey, StockType};
use crate::model::{Date, ItemRef};
use crate::special_stock::SpecialKind;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// An inspection lot: what was received for inspection, where it sits, and what has been
/// posted out of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lot {
    pub origin: LotOrigin,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub storage_location: String,
    /// Stock type the lot quantity sits in (quality, receipt-blocked or unrestricted).
    pub stock: StockType,
    pub quantity: Decimal,
    pub opened: Date,
    /// Order line "PO/item" of a purchase receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_line: Option<String>,
    /// Receipt (document, line) of a valuated purchase receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ItemRef>,
    /// Sales order item "order/item" of a delivery or customer-return lot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_item: Option<String>,
    /// Production order of a production lot (cost object of its scrap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// Inspection cost charged to appraisal orders (company currency).
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub appraisal: Decimal,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub posted: BTreeMap<Bucket, Decimal>,
    /// Decisions in order (the last one counts): date, code, valuation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<(Date, String, Valuation)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// Special stock the lot's quantity sits in (vendor consignment, sales-order or project
    /// stock); none for own stock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub special: Option<LotSpecial>,
    /// Stock in transfer of a two-step transfer (origin plant or storage location): the lot's
    /// goods left quality stock and wait for their placement (QUA-085).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_transfer: Option<String>,
    /// The lot whose quantity this lot took over when the goods moved to another stock (QUA-084,
    /// QUA-085).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_lot: Option<ItemRef>,
}

/// The special stock of a lot: kind, owner (vendor, sales order item, project) and whether
/// sales-order / project stock is valuated (then it is a valuation record of its own).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotSpecial {
    pub kind: SpecialKind,
    pub owner: String,
    #[serde(default)]
    pub valuated: bool,
}

impl LotSpecial {
    /// Valuated sales-order or project stock: a valuation record of its own, no special bucket.
    pub fn own_record(&self) -> bool {
        self.kind.object() && self.valuated
    }
}

impl Lot {
    pub fn new(origin: LotOrigin, material: &str, plant: &str, sloc: &str, stock: StockType, quantity: Decimal, opened: Date) -> Self {
        Lot {
            origin,
            material: material.to_string(),
            plant: plant.to_string(),
            storage_location: sloc.to_string(),
            stock,
            quantity,
            opened,
            order_line: None,
            receipt: None,
            sales_item: None,
            order: None,
            appraisal: Decimal::ZERO,
            posted: BTreeMap::new(),
            decisions: Vec::new(),
            cancelled: false,
            special: None,
            in_transfer: None,
            from_lot: None,
        }
    }
    /// Plant or valuation key of the lot's stock: the object's valuation record for valuated
    /// sales-order and project stock, else the plant.
    pub fn stock_plant(&self) -> String {
        match &self.special {
            Some(s) if s.own_record() => {
                let object = if s.kind == SpecialKind::SalesOrder { crate::valuation::SALES_ORDER } else { crate::valuation::PROJECT };
                crate::valuation::object_key(&self.plant, object, &s.owner)
            }
            _ => self.plant.clone(),
        }
    }
    /// Stock bucket the lot's open quantity sits in.
    pub fn stock_key(&self) -> StockKey {
        let mut k = StockKey::new(&self.material, &self.stock_plant(), &self.storage_location, self.stock);
        if let Some(s) = self.special.as_ref().filter(|s| !s.own_record()) {
            k.special = s.kind.code().to_string();
            k.owner = s.owner.clone();
        }
        // Stock in transfer carries no stock type of its own.
        if let Some(o) = &self.in_transfer {
            k.special = crate::special_stock::IN_TRANSFER.to_string();
            k.owner = o.clone();
            k.stock_type = StockType::Unrestricted;
        }
        k
    }
    /// Quantity still to be posted out of the lot.
    pub fn open(&self) -> Decimal {
        self.quantity - self.posted.values().copied().sum::<Decimal>()
    }
    /// All quantity posted: the lot is complete.
    pub fn complete(&self) -> bool {
        self.open().is_zero()
    }
    pub fn posted(&self, b: Bucket) -> Decimal {
        self.posted.get(&b).copied().unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationState {
    pub kind: NotificationKind,
    pub vendor: Option<String>,
    pub lot: Option<ItemRef>,
    pub defect_quantity: Decimal,
    pub document: String,
    /// Amount claimed from the vendor by recovery debit notes.
    pub recovered: Decimal,
    /// Quality order of the notification and the hours' cost charged to it.
    #[serde(default)]
    pub order: Option<String>,
    #[serde(default)]
    pub cost: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityState {
    pub lots: BTreeMap<ItemRef, Lot>,
    pub notifications: BTreeMap<String, NotificationState>,
    /// Certificates recorded for order lines (before or after receipt) and for lots.
    pub certificates_for_line: BTreeSet<String>,
    pub certificates_for_lot: BTreeSet<ItemRef>,
    /// Quantity accepted by source inspection and not yet received, per order line.
    pub source: BTreeMap<String, Decimal>,
}

impl QualityState {
    pub fn has_certificate(&self, lot: &ItemRef, order_line: Option<&str>) -> bool {
        self.certificates_for_lot.contains(lot) || order_line.is_some_and(|k| self.certificates_for_line.contains(k))
    }

    /// Open lots of an order line.
    pub fn lots_of_line<'a>(&'a self, key: &'a str) -> impl Iterator<Item = (&'a ItemRef, &'a Lot)> + 'a {
        self.lots.iter().filter(move |(_, l)| !l.cancelled && l.order_line.as_deref() == Some(key))
    }

    pub(crate) fn apply(&mut self, number: &str, date: Date, r: &QualityRecord) {
        let own = |id: &ItemRef| if id.document.is_empty() { ItemRef { document: number.to_string(), line: id.line } } else { id.clone() };
        for e in &r.events {
            match e {
                QualityEvent::Opened { n, lot } => {
                    let mut l = (**lot).clone();
                    l.receipt = l.receipt.as_ref().map(own);
                    self.lots.insert(ItemRef { document: number.to_string(), line: *n }, l);
                }
                QualityEvent::Cancelled { lot } => {
                    if let Some(l) = self.lots.get_mut(&own(lot)) {
                        l.cancelled = true;
                    }
                }
                QualityEvent::Posted { lot, bucket, quantity } => {
                    if let Some(l) = self.lots.get_mut(&own(lot)) {
                        let v = l.posted.entry(*bucket).or_default();
                        *v += *quantity;
                        if v.is_zero() {
                            l.posted.remove(bucket);
                        }
                    }
                }
                QualityEvent::Decided { lot, code, valuation, .. } => {
                    if let Some(l) = self.lots.get_mut(&own(lot)) {
                        l.decisions.push((date, code.clone(), *valuation));
                    }
                }
                QualityEvent::Certificate { lot, order_line, .. } => {
                    if let Some(id) = lot {
                        self.certificates_for_lot.insert(own(id));
                    }
                    if let Some(k) = order_line {
                        self.certificates_for_line.insert(k.clone());
                    }
                }
                QualityEvent::Source { order_line, quantity } => {
                    let v = self.source.entry(order_line.clone()).or_default();
                    *v += *quantity;
                    if v.is_zero() {
                        self.source.remove(order_line);
                    }
                }
                QualityEvent::Notification(n) => {
                    let Notification { id, kind, vendor, lot, defect_quantity, order, .. } = &**n;
                    self.notifications.insert(
                        id.clone(),
                        NotificationState {
                            kind: *kind,
                            vendor: vendor.clone(),
                            lot: lot.clone(),
                            defect_quantity: *defect_quantity,
                            document: number.to_string(),
                            recovered: Decimal::ZERO,
                            order: order.clone(),
                            cost: Decimal::ZERO,
                        },
                    );
                }
                QualityEvent::Recovered { notification, amount } => {
                    if let Some(n) = self.notifications.get_mut(notification) {
                        n.recovered += *amount;
                    }
                }
                QualityEvent::Appraised { lot, amount, .. } => {
                    if let Some(l) = self.lots.get_mut(&own(lot)) {
                        l.appraisal += *amount;
                    }
                }
                QualityEvent::NotificationCost { notification, amount } => {
                    if let Some(n) = self.notifications.get_mut(notification) {
                        n.cost += *amount;
                    }
                }
            }
        }
    }
}
