//! Quality management postings (the quality spec): inspection lots opened by receipts, the
//! inspection decision and the stock postings of a lot bucket by bucket, certificates and quality
//! gates, source inspection and skip lots, vendor complaints and recovery debit notes.
//!
//! The stock side is the materials module's: quality-inspection, blocked and receipt-blocked
//! stock, transfer postings, scrapping, sampling and returns to the vendor. This module adds the
//! lot that ties a receipt to its inspection, routes receipts of inspection-relevant materials
//! into quality stock, posts a lot's quantity out of it with the movement configured for each
//! bucket, and keeps every quality fact on the documents (`Document.quality`), so that
//! `check::audit` re-derives the lots and a reversal is an exact mirror.

pub mod blocked_value;
mod flows;
mod follow;
mod orders;
mod outbound;
mod relocate;
mod report;
mod special;
mod state;

pub use flows::DeliveryLot;
pub use orders::{Appraisal, NotificationCost, Rework, ReworkMovements};
pub use outbound::{OutboundDelivery, OutboundItem};
pub use report::{cost_report, CostCategory, QualityCost};
pub use state::{Lot, LotSpecial, NotificationState, QualityState};

use crate::engine::{account, new_line, translate, Draft};
use crate::logistics::{LogisticsRecord, LogisticsRequest, StockType};
use crate::model::*;
use crate::po_receipt::{OrderReceipt, ReceiptAction, ReceiptLine};
use crate::state::State;
use crate::stock_types::StockMovement;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn rule(key: impl Into<String>, reason: &'static str) -> Rejection {
    Rejection::Quality { key: key.into(), reason }
}

// ---------------------------------------------------------------- configuration

/// Where the goods of a lot came from (decides set-up and movements).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LotOrigin {
    /// Receipt for a purchase order.
    #[default]
    PurchaseReceipt,
    /// Other receipt (initial entry, receipt without order, receipt from refurbishment).
    OtherReceipt,
    /// Recurring inspection of stock already on hand.
    Recurring,
    /// Receipt from a production order.
    Production,
    /// Receipt at the receiving plant or storage location of a stock transfer (two-step
    /// placement, stock transport order).
    Transfer,
    /// Customer return received with a returns delivery.
    CustomerReturn,
    /// Outbound inspection: the lot must be accepted before the delivery's goods issue.
    Delivery,
}

/// What a missing certificate blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertificateControl {
    #[default]
    None,
    /// Receipt allowed; acceptance (decision accepted, posting to unrestricted) refused until
    /// the certificate is recorded for the lot or its order line.
    BlocksDecision,
    /// The receipt itself is refused until the certificate is recorded for the order line.
    BlocksReceipt,
}

fn yes() -> bool {
    true
}

/// Inspection set-up of a material in a plant for one lot origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionSetup {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub origin: LotOrigin,
    /// Receipts go to quality-inspection stock (else the stock stays unrestricted and the lot
    /// only records the decision).
    #[serde(default = "yes")]
    pub post_to_quality: bool,
    /// Skip lot: the receipt goes to unrestricted stock and the lot is accepted at once.
    #[serde(default)]
    pub skip: bool,
    #[serde(default)]
    pub certificate: CertificateControl,
    /// Cost centre charged for scrap and samples of this material's lots (default: the
    /// request's).
    #[serde(default)]
    pub cost_center: Option<String>,
}

/// Quantity bucket of a inspection decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Bucket {
    Unrestricted,
    Scrap,
    Sample,
    Blocked,
    Reserves,
    OtherMaterial,
    Return,
    Other1,
    Other2,
    /// Quantity that left the lot's stock outside the inspection decision (a physical-inventory
    /// loss) when lots follow the stock (`QualityConfig::lots_follow_stock`).
    Difference,
    /// Quantity handed on to a successor lot when the goods moved to another stock (to or from
    /// a vendor or a customer, into or out of stock in transfer; QUA-084, QUA-085).
    Relocated,
}

/// Movement type used to post a bucket out of a lot's stock type, for one origin (or for all
/// origins when `origin` is empty). No row = the bucket is not allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionMovement {
    pub bucket: Bucket,
    #[serde(default)]
    pub origin: Option<LotOrigin>,
    /// Stock type of the lot (quality, unrestricted).
    pub from: StockType,
    pub movement: String,
}

/// Quality block of a vendor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorBlock {
    /// New purchase orders refused.
    #[serde(default)]
    pub orders: bool,
    /// Receipts refused.
    #[serde(default)]
    pub receipts: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityConfig {
    /// Document type of records without value (decision, certificate, notification); default
    /// the goods-issue type.
    #[serde(default)]
    pub doc_type: Option<String>,
    #[serde(default)]
    pub setup: Vec<InspectionSetup>,
    #[serde(default)]
    pub decision_movements: Vec<DecisionMovement>,
    /// Transfer posting unrestricted -> quality used by a recurring inspection.
    #[serde(default)]
    pub recurring_movement: Option<String>,
    /// Vendors with a quality block.
    #[serde(default)]
    pub vendor_blocks: BTreeMap<String, VendorBlock>,
    /// Released vendors per material: when a material is listed, orders from other vendors
    /// are refused.
    #[serde(default)]
    pub released_vendors: BTreeMap<String, BTreeSet<String>>,
    /// Account credited by recovery claims (with the cost centre that bore the cost).
    #[serde(default)]
    pub recovery_account: Option<String>,
    /// Document type of recovery debit notes (default "JE").
    #[serde(default)]
    pub recovery_doc_type: Option<String>,
    /// Movements of rework orders (issue of blocked stock, receipt of reworked goods).
    #[serde(default)]
    pub rework: Option<ReworkMovements>,
    /// Inspection lots on special stock (QUA-081, QUA-082): a receipt of an inspected material
    /// into vendor consignment, sales-order or project stock goes into the quality stock of that
    /// special stock with a lot of its own, decided bucket by bucket within it. Default
    /// (absent): on, the reference behaviour (owner rule 2026-12-14); `Some(false)`: such
    /// receipts are refused (QUA-D11). Read through `special_stock_lots()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub special_stock_lots: Option<bool>,
    /// Lots follow the stock (QUA-029, QUA-083): a transfer posting or a scrap / sample movement
    /// out of quality stock, and a physical-inventory difference on it, are posted and reduce
    /// (a count surplus opens) the lots of that stock. Default (absent): on, the reference
    /// behaviour (owner rule 2026-12-14); `Some(false)`: refused (QUA-D20, QUA-D11). Read through
    /// `lots_follow_stock()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lots_follow_stock: Option<bool>,
}

impl QualityConfig {
    /// Lots on special stock (QUA-D23): on unless switched off.
    pub fn special_stock_lots(&self) -> bool {
        self.special_stock_lots.unwrap_or(true)
    }

    /// Lots follow the stock (QUA-D24): on unless switched off.
    pub fn lots_follow_stock(&self) -> bool {
        self.lots_follow_stock.unwrap_or(true)
    }
}

impl QualityConfig {
    pub fn setup_for(&self, material: &str, plant: &str, origin: LotOrigin) -> Option<&InspectionSetup> {
        self.setup.iter().find(|s| s.material == material && s.plant == plant && s.origin == origin)
    }
    /// A material is quality-managed in a plant when it has any inspection set-up there.
    pub fn managed(&self, material: &str, plant: &str) -> bool {
        self.setup.iter().any(|s| s.material == material && s.plant == plant)
    }
    fn movement(&self, bucket: Bucket, origin: LotOrigin, from: StockType) -> Option<&str> {
        let rows = || self.decision_movements.iter().filter(|m| m.bucket == bucket && m.from == from);
        rows().find(|m| m.origin == Some(origin)).or_else(|| rows().find(|m| m.origin.is_none())).map(|m| m.movement.as_str())
    }
}

// ---------------------------------------------------------------- requests

/// Inspection decision code and valuation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Valuation {
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotPosting {
    pub date: Date,
    pub lot: ItemRef,
    pub bucket: Bucket,
    pub quantity: Decimal,
    /// Cost centre of scrap / sample (default: the set-up's).
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// Storage location of reserves / other buckets (transfer target).
    #[serde(default)]
    pub to_storage_location: Option<String>,
    /// Receiving material of the bucket "another material" (downgrade).
    #[serde(default)]
    pub to_material: Option<String>,
    /// Order charged with scrap / sample (default: the lot's production order, else the cost
    /// centre).
    #[serde(default)]
    pub order: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub date: Date,
    pub lot: ItemRef,
    pub code: String,
    pub valuation: Valuation,
    /// Change an earlier decision (kept as history; earlier stock postings stay).
    #[serde(default)]
    pub change: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Certificate {
    pub date: Date,
    /// The lot it is for, or the order line ("PO/item") before the receipt.
    #[serde(default)]
    pub lot: Option<ItemRef>,
    #[serde(default)]
    pub order_line: Option<String>,
    pub number: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurringLot {
    pub date: Date,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub storage_location: Option<String>,
    pub quantity: Decimal,
}

/// Source inspection at the vendor: an accepted quantity of an order line goes straight to
/// unrestricted stock at receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInspection {
    pub date: Date,
    pub order_line: String,
    pub quantity: Decimal,
}

/// Automatic decision: every open lot in quality stock without a decision, opened at least
/// `min_days` before `date`, not waiting for a certificate, is accepted and posted to
/// unrestricted stock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoDecision {
    pub date: Date,
    pub min_days: i64,
    pub code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationKind {
    /// Complaint against a vendor.
    Vendor,
    /// Internal problem (own production).
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub date: Date,
    pub kind: NotificationKind,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub lot: Option<ItemRef>,
    #[serde(default)]
    pub defect_quantity: Decimal,
    #[serde(default)]
    pub text: String,
    /// Quality order collecting the notification's costs and credited by its recoveries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
}

/// Recovery claim (debit note) on the vendor of a notification: vendor debited, the recovery
/// account credited with the cost centre that bore the cost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    pub date: Date,
    pub notification: String,
    pub amount: Decimal,
    pub cost_center: String,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityRequest {
    Post(LotPosting),
    Decide(Decision),
    Certificate(Certificate),
    Recurring(RecurringLot),
    Source(SourceInspection),
    AutoDecision(AutoDecision),
    Notification(Notification),
    Recovery(Recovery),
    /// Outbound inspection lot for a sales order item before its delivery.
    DeliveryLot(DeliveryLot),
    /// An outbound delivery created before its goods issue: opens a lot for each item of a
    /// material inspected before delivery (QUA-012).
    OutboundDelivery(OutboundDelivery),
    /// Inspection hours of a lot on its appraisal order.
    Appraisal(Appraisal),
    /// Hours spent on a notification, on the notification's order.
    NotificationCost(NotificationCost),
    /// Blocked stock issued to a rework order / reworked goods received from it.
    ReworkIssue(Rework),
    ReworkReceipt(Rework),
}

// ---------------------------------------------------------------- document record

/// Quality facts of one document. Lot references with an empty document mean this document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityRecord {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<QualityEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityEvent {
    /// A lot opened by this document; its number is (this document, `n`).
    Opened {
        n: u32,
        lot: Box<Lot>,
    },
    /// The opening of a lot taken back (reversal of the opening document).
    Cancelled {
        lot: ItemRef,
    },
    Posted {
        lot: ItemRef,
        bucket: Bucket,
        quantity: Decimal,
    },
    Decided {
        lot: ItemRef,
        code: String,
        valuation: Valuation,
        change: bool,
    },
    Certificate {
        lot: Option<ItemRef>,
        order_line: Option<String>,
        number: String,
    },
    /// Quantity of an order line accepted by source inspection (+) or used by a receipt (-).
    Source {
        order_line: String,
        quantity: Decimal,
    },
    Notification(Box<Notification>),
    Recovered {
        notification: String,
        amount: Decimal,
    },
    /// Inspection hours of a lot charged to an appraisal order (value in company currency).
    Appraised {
        lot: ItemRef,
        order: String,
        hours: Decimal,
        amount: Decimal,
    },
    /// Hours of a notification charged to its order.
    NotificationCost {
        notification: String,
        amount: Decimal,
    },
}

fn doc_type(cfg: &Config) -> String {
    cfg.quality.doc_type.clone().unwrap_or_else(|| DOC_GOODS_ISSUE.to_string())
}

fn record(cfg: &Config, date: Date, text: String, events: Vec<QualityEvent>) -> Draft {
    Draft {
        doc_type: doc_type(cfg),
        date,
        currency: cfg.local_currency.clone(),
        text,
        event: true,
        quality: Some(Box::new(QualityRecord { events })),
        ..Draft::default()
    }
}

fn push(d: &mut Draft, e: QualityEvent) {
    d.quality.get_or_insert_with(Default::default).events.push(e);
}

// ---------------------------------------------------------------- engine entry

pub(crate) fn post(cfg: &Config, st: &State, r: &QualityRequest) -> R<Draft> {
    match r {
        QualityRequest::Post(p) => post_bucket(cfg, st, p),
        QualityRequest::Decide(x) => decide(cfg, st, x),
        QualityRequest::Certificate(c) => certificate(cfg, st, c),
        QualityRequest::Recurring(x) => recurring(cfg, st, x),
        QualityRequest::Source(x) => source(cfg, st, x),
        QualityRequest::AutoDecision(x) => auto_decision(cfg, st, x),
        QualityRequest::Notification(n) => notification(cfg, st, n),
        QualityRequest::Recovery(x) => recovery(cfg, st, x),
        QualityRequest::DeliveryLot(x) => flows::delivery_lot(cfg, st, x),
        QualityRequest::OutboundDelivery(x) => outbound::outbound_delivery(cfg, st, x),
        QualityRequest::Appraisal(x) => orders::appraisal(cfg, st, x),
        QualityRequest::NotificationCost(x) => orders::notification_cost(cfg, st, x),
        QualityRequest::ReworkIssue(x) => orders::rework_issue(cfg, st, x),
        QualityRequest::ReworkReceipt(x) => orders::rework_receipt(cfg, st, x),
    }
}

fn lot<'a>(st: &'a State, id: &ItemRef) -> R<&'a Lot> {
    let l = st.quality.lots.get(id).ok_or_else(|| rule(format!("{}/{}", id.document, id.line), "unknown inspection lot"))?;
    if l.cancelled {
        return Err(rule(format!("{}/{}", id.document, id.line), "inspection lot cancelled"));
    }
    Ok(l)
}

fn lot_key(id: &ItemRef) -> String {
    format!("{}/{}", id.document, id.line)
}

/// Acceptance needs the certificate when the set-up says so.
fn certificate_ok(cfg: &Config, st: &State, id: &ItemRef, l: &Lot) -> R<()> {
    let ctl = cfg.quality.setup_for(&l.material, &l.plant, l.origin).map(|s| s.certificate).unwrap_or_default();
    if ctl == CertificateControl::BlocksDecision && !st.quality.has_certificate(id, l.order_line.as_deref()) {
        return Err(rule(lot_key(id), "certificate missing: the lot cannot be accepted"));
    }
    Ok(())
}

fn post_bucket(cfg: &Config, st: &State, p: &LotPosting) -> R<Draft> {
    if p.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let l = lot(st, &p.lot)?;
    let open = l.open();
    if p.quantity > open {
        return Err(rule(lot_key(&p.lot), "more than the lot's quantity still to be posted"));
    }
    if p.bucket == Bucket::Unrestricted {
        certificate_ok(cfg, st, &p.lot, l)?;
    }
    if p.bucket == Bucket::Difference {
        return Err(rule(lot_key(&p.lot), "a difference is posted by the physical inventory, not by the decision"));
    }
    if p.bucket == Bucket::Relocated {
        return Err(rule(lot_key(&p.lot), "a lot is handed on by the movement of its goods, not by the decision"));
    }
    if l.in_transfer.is_some() {
        return Err(rule(lot_key(&p.lot), "a lot in transfer is decided after its placement"));
    }
    // Lots on special stock: a special-stock bucket (consignment, non-valuated object stock) is
    // posted within that special stock; valuated sales-order / project stock is posted on its
    // valuation record below.
    if let Some(sp) = &l.special {
        if !sp.own_record() || p.bucket == Bucket::OtherMaterial {
            let mut d = special::post_bucket(cfg, st, l, p)?;
            push(&mut d, QualityEvent::Posted { lot: p.lot.clone(), bucket: p.bucket, quantity: p.quantity });
            return Ok(d);
        }
    }
    let stock_plant = l.stock_plant();
    let order_receipt = |action: ReceiptAction, t: Option<StockType>, receipt: Option<ItemRef>| -> R<Draft> {
        let key = l.order_line.clone().ok_or_else(|| rule(lot_key(&p.lot), "the lot has no order line"))?;
        let (po, item) = key.rsplit_once('/').ok_or_else(|| rule(key.clone(), "order line"))?;
        let item: u32 = item.parse().map_err(|_| rule(key.clone(), "order line"))?;
        let r = OrderReceipt {
            date: p.date,
            delivery_note: None,
            bill_of_lading: None,
            text: Some(format!("Inspection lot {}: {:?}", lot_key(&p.lot), p.bucket)),
            lines: vec![ReceiptLine {
                po: po.to_string(),
                item,
                quantity: p.quantity,
                unit: cfg.logistics.base_units.get(&l.material).cloned(),
                action,
                stock_type: t,
                storage_location: Some(l.storage_location.clone()).filter(|s| !s.is_empty()),
                delivery_completed: false,
                receipt,
                reason: p.reason.clone(),
            }],
        };
        crate::po_receipt::receipt(cfg, st, &r)
    };
    let mut d = match (l.stock, p.bucket) {
        (StockType::ReceiptBlocked, Bucket::Unrestricted) => order_receipt(ReceiptAction::ReleaseBlocked, Some(StockType::Unrestricted), None)?,
        (StockType::ReceiptBlocked, Bucket::Blocked) => order_receipt(ReceiptAction::ReleaseBlocked, Some(StockType::Blocked), None)?,
        (StockType::ReceiptBlocked, Bucket::Return) => order_receipt(ReceiptAction::ReturnBlocked, None, None)?,
        (StockType::ReceiptBlocked, _) => return Err(rule(lot_key(&p.lot), "receipt-blocked stock is released, moved to blocked stock or returned")),
        (t, Bucket::OtherMaterial) => {
            cfg.quality
                .movement(Bucket::OtherMaterial, l.origin, t)
                .ok_or_else(|| rule(lot_key(&p.lot), "no movement configured for this bucket"))?;
            flows::other_material(cfg, st, l, p)?
        }
        (t, Bucket::Return) => order_receipt(ReceiptAction::Return, Some(t), l.receipt.clone())?,
        (StockType::Unrestricted, Bucket::Unrestricted) => {
            record(cfg, p.date, format!("Inspection lot {}: accepted quantity", lot_key(&p.lot)), vec![])
        }
        (t, b) => {
            let mt = cfg.quality.movement(b, l.origin, t).ok_or_else(|| rule(lot_key(&p.lot), "no movement configured for this bucket"))?;
            let cc = p.cost_center.clone().or_else(|| cfg.quality.setup_for(&l.material, &l.plant, l.origin).and_then(|s| s.cost_center.clone()));
            let m = StockMovement {
                movement_type: mt.to_string(),
                date: p.date,
                material: l.material.clone(),
                plant: stock_plant.clone(),
                quantity: p.quantity,
                storage_location: Some(l.storage_location.clone()).filter(|s| !s.is_empty()),
                stock_type: t,
                to_storage_location: p.to_storage_location.clone(),
                to_stock_type: None,
                to_plant: None,
                value: None,
                cost_center: if matches!(b, Bucket::Scrap | Bucket::Sample) { cc } else { None },
                account: None,
                reason: p.reason.clone(),
            };
            let mut d = crate::stock_types::movement(cfg, st, &m)?;
            if let (Bucket::Scrap | Bucket::Sample, Some(o)) = (b, p.order.as_ref().or(l.order.as_ref())) {
                orders::charge_order(&mut d, o);
            }
            d
        }
    };
    // A bucket posting takes the quantity out of the lot's stock type.
    if l.stock != StockType::Unrestricted {
        let back = d
            .logistics
            .as_ref()
            .is_some_and(|r| r.stock.iter().any(|b| b.key.material == l.material && b.key.stock_type == l.stock && b.quantity > Decimal::ZERO));
        if back {
            return Err(rule(lot_key(&p.lot), "the bucket's movement must take the quantity out of the lot's stock type"));
        }
    }
    push(&mut d, QualityEvent::Posted { lot: p.lot.clone(), bucket: p.bucket, quantity: p.quantity });
    Ok(d)
}

fn decide(cfg: &Config, st: &State, x: &Decision) -> R<Draft> {
    let l = lot(st, &x.lot)?;
    if !l.decisions.is_empty() && !x.change {
        return Err(rule(lot_key(&x.lot), "the lot has a decision: change it"));
    }
    if l.decisions.is_empty() && x.change {
        return Err(rule(lot_key(&x.lot), "no decision to change"));
    }
    if x.valuation == Valuation::Accepted {
        certificate_ok(cfg, st, &x.lot, l)?;
    }
    if x.code.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "decision code" });
    }
    Ok(record(
        cfg,
        x.date,
        format!("Inspection decision {} for lot {}", x.code, lot_key(&x.lot)),
        vec![QualityEvent::Decided { lot: x.lot.clone(), code: x.code.clone(), valuation: x.valuation, change: x.change }],
    ))
}

fn certificate(cfg: &Config, st: &State, c: &Certificate) -> R<Draft> {
    match (&c.lot, &c.order_line) {
        (Some(id), None) => {
            lot(st, id)?;
        }
        (None, Some(k)) => {
            st.logistics.order_line(k).ok_or_else(|| Rejection::UnknownOrderLine(k.clone()))?;
        }
        _ => return Err(rule(c.number.clone(), "a certificate is for one lot or one order line")),
    }
    if c.number.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "certificate number" });
    }
    Ok(record(
        cfg,
        c.date,
        format!("Certificate {}", c.number),
        vec![QualityEvent::Certificate { lot: c.lot.clone(), order_line: c.order_line.clone(), number: c.number.clone() }],
    ))
}

fn recurring(cfg: &Config, st: &State, x: &RecurringLot) -> R<Draft> {
    if cfg.quality.setup_for(&x.material, &x.plant, LotOrigin::Recurring).is_none() {
        return Err(rule(x.material.clone(), "material has no recurring-inspection set-up in this plant"));
    }
    let mt = recurring_movement(cfg).ok_or_else(|| rule(x.material.clone(), "no recurring-inspection movement configured"))?;
    let m = StockMovement {
        movement_type: mt,
        date: x.date,
        material: x.material.clone(),
        plant: x.plant.clone(),
        quantity: x.quantity,
        storage_location: x.storage_location.clone(),
        stock_type: StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: Some(StockType::Quality),
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    };
    let mut d = crate::stock_types::movement(cfg, st, &m)?;
    let into_quality =
        d.logistics.as_ref().is_some_and(|r| r.stock.iter().any(|b| b.key.stock_type == StockType::Quality && b.quantity > Decimal::ZERO));
    if !into_quality {
        return Err(rule(x.material.clone(), "the recurring-inspection movement must move stock into quality inspection"));
    }
    push(
        &mut d,
        QualityEvent::Opened {
            n: 1,
            lot: Box::new(Lot::new(
                LotOrigin::Recurring,
                &x.material,
                &x.plant,
                x.storage_location.as_deref().unwrap_or(""),
                StockType::Quality,
                x.quantity,
                x.date,
            )),
        },
    );
    Ok(d)
}

/// Movement that puts stock under recurring inspection (unrestricted to quality): the explicit
/// setting, else the reverse of the movement that accepts a recurring lot (the bucket
/// "unrestricted" out of quality stock): the one transfer posting that moves the other way.
fn recurring_movement(cfg: &Config) -> Option<String> {
    if let Some(m) = cfg.quality.recurring_movement.as_ref().filter(|m| !m.trim().is_empty()) {
        return Some(m.clone());
    }
    let accept = cfg.quality.movement(Bucket::Unrestricted, LotOrigin::Recurring, StockType::Quality)?;
    let tp = cfg.logistics.transfer_postings.get(accept)?;
    let (from, to) = (tp.from?, tp.to?);
    let mut mirror = cfg.logistics.transfer_postings.iter().filter(|(_, t)| t.from == Some(to) && t.to == Some(from));
    match (mirror.next(), mirror.next()) {
        (Some((m, _)), None) => Some(m.clone()),
        _ => None,
    }
}

fn source(cfg: &Config, st: &State, x: &SourceInspection) -> R<Draft> {
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    st.logistics.order_line(&x.order_line).ok_or_else(|| Rejection::UnknownOrderLine(x.order_line.clone()))?;
    Ok(record(
        cfg,
        x.date,
        format!("Source inspection accepted for {}", x.order_line),
        vec![QualityEvent::Source { order_line: x.order_line.clone(), quantity: x.quantity }],
    ))
}

fn auto_decision(cfg: &Config, st: &State, x: &AutoDecision) -> R<Draft> {
    let mut rec = LogisticsRecord::default();
    let mut events = Vec::new();
    for (id, l) in &st.quality.lots {
        if l.cancelled || !l.decisions.is_empty() || l.stock != StockType::Quality || l.open() <= Decimal::ZERO {
            continue;
        }
        // A lot in a special-stock bucket is decided by hand (its buckets post within it).
        if l.special.as_ref().is_some_and(|x| !x.own_record()) || l.in_transfer.is_some() {
            continue;
        }
        if l.opened.days_until(x.date) < x.min_days || certificate_ok(cfg, st, id, l).is_err() {
            continue;
        }
        let Some(mt) = cfg.quality.movement(Bucket::Unrestricted, l.origin, StockType::Quality) else { continue };
        if !cfg.logistics.transfer_postings.contains_key(mt) {
            continue;
        }
        let m = StockMovement {
            movement_type: mt.to_string(),
            date: x.date,
            material: l.material.clone(),
            plant: l.stock_plant(),
            quantity: l.open(),
            storage_location: Some(l.storage_location.clone()).filter(|s| !s.is_empty()),
            stock_type: StockType::Quality,
            to_storage_location: None,
            to_stock_type: None,
            to_plant: None,
            value: None,
            cost_center: None,
            account: None,
            reason: None,
        };
        let d = crate::stock_types::movement(cfg, st, &m)?;
        for b in d.logistics.map(|r| r.stock).unwrap_or_default() {
            rec.bucket(b.key, b.quantity);
        }
        events.push(QualityEvent::Decided { lot: id.clone(), code: x.code.clone(), valuation: Valuation::Accepted, change: false });
        events.push(QualityEvent::Posted { lot: id.clone(), bucket: Bucket::Unrestricted, quantity: l.open() });
    }
    if events.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    let mut d = record(cfg, x.date, format!("Automatic inspection decision {}", x.code), events);
    d.event = false;
    d.material_movement = true;
    d.logistics = Some(Box::new(rec));
    Ok(d)
}

fn notification(cfg: &Config, st: &State, n: &Notification) -> R<Draft> {
    if n.id.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "notification" });
    }
    if st.quality.notifications.contains_key(&n.id) {
        return Err(rule(n.id.clone(), "notification exists"));
    }
    if let Some(id) = &n.lot {
        lot(st, id)?;
    }
    if n.kind == NotificationKind::Vendor {
        let v = n.vendor.as_deref().ok_or(Rejection::HeaderFieldRequired { field: "vendor" })?;
        if !cfg.partners.get(v).is_some_and(|p| p.kind == AccountKind::Vendor) {
            return Err(Rejection::PartnerRequired(v.to_string()));
        }
    }
    Ok(record(cfg, n.date, format!("Quality notification {}", n.id), vec![QualityEvent::Notification(Box::new(n.clone()))]))
}

fn recovery(cfg: &Config, st: &State, x: &Recovery) -> R<Draft> {
    if x.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let n = st.quality.notifications.get(&x.notification).ok_or_else(|| rule(x.notification.clone(), "unknown notification"))?;
    let vendor = match (n.kind, &n.vendor) {
        (NotificationKind::Vendor, Some(v)) => v.clone(),
        _ => return Err(rule(x.notification.clone(), "recovery needs a vendor notification")),
    };
    let vacc = cfg.partners.get(&vendor).and_then(|p| p.account.clone()).ok_or_else(|| Rejection::PartnerRequired(vendor.clone()))?;
    let racc = cfg.quality.recovery_account.clone().ok_or_else(|| rule(x.notification.clone(), "no recovery account configured"))?;
    account(cfg, &racc)?;
    if x.cost_center.trim().is_empty() && n.order.is_none() {
        return Err(Rejection::HeaderFieldRequired { field: "cost centre" });
    }
    let g = translate(cfg, x.amount, &cfg.local_currency, &cfg.group_currency, x.date)?;
    let mut v = new_line(LineRole::Vendor, vacc);
    v.partner = Some(vendor);
    (v.doc, v.local, v.group) = (x.amount, x.amount, g);
    v.text = Some(format!("Recovery claim {}", x.notification));
    let mut c = new_line(LineRole::Entered, racc);
    // The notification's order bore the cost and takes the credit; else the cost centre.
    match &n.order {
        Some(o) => c.controlling = Some(crate::controlling::ControllingAssign::order(o)),
        None => c.cost_center = Some(x.cost_center.clone()),
    }
    (c.doc, c.local, c.group) = (-x.amount, -x.amount, -g);
    Ok(Draft {
        doc_type: cfg.quality.recovery_doc_type.clone().unwrap_or_else(|| "JE".to_string()),
        date: x.date,
        currency: cfg.local_currency.clone(),
        text: x.text.clone().unwrap_or_else(|| format!("Recovery claim on notification {}", x.notification)),
        lines: vec![v, c],
        quality: Some(Box::new(QualityRecord { events: vec![QualityEvent::Recovered { notification: x.notification.clone(), amount: x.amount }] })),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- routing and hooks

fn setup_line(st: &State, key: &str) -> Option<(String, String, String)> {
    let (o, l) = st.logistics.order_line(key)?;
    let m = l.material.clone()?;
    Some((m, l.plant.clone(), o.vendor.clone()))
}

/// Lot origin of a receipt against an order line. A stock transport line is a transfer when
/// the receiving plant has a set-up for that origin; otherwise it keeps the purchase-receipt
/// set-up it used before transfer lots existed (QUA-D12).
fn line_origin(cfg: &Config, st: &State, key: &str, m: &str, plant: &str) -> LotOrigin {
    match st.logistics.order_line(key) {
        Some((_, l))
            if l.category == crate::logistics::ItemCategory::StockTransport && cfg.quality.setup_for(m, plant, LotOrigin::Transfer).is_some() =>
        {
            LotOrigin::Transfer
        }
        _ => LotOrigin::PurchaseReceipt,
    }
}

/// Receipts of inspection-relevant materials go to quality-inspection stock (unless skipped,
/// covered by source inspection or set up without quality stock); receipts that need a
/// certificate first, and receipts from vendors with a quality block, are refused.
pub(crate) fn route(cfg: &Config, st: &State, req: &Request) -> R<Option<Request>> {
    if let Some(document) = crate::engine::reversed_document(req) {
        lots_untouched(st, document)?;
    }
    if cfg.quality.setup.is_empty() && cfg.quality.vendor_blocks.is_empty() && cfg.quality.released_vendors.is_empty() {
        return Ok(None);
    }
    match req {
        Request::Logistics(LogisticsRequest::PurchaseOrder(o)) => {
            if cfg.quality.vendor_blocks.get(&o.vendor).is_some_and(|b| b.orders) {
                return Err(rule(o.vendor.clone(), "vendor blocked for quality reasons: no new orders"));
            }
            for l in &o.lines {
                if let Some(m) = &l.material {
                    if cfg.quality.released_vendors.get(m).is_some_and(|v| !v.contains(&o.vendor)) {
                        return Err(rule(m.clone(), "vendor not released for this material"));
                    }
                }
            }
            Ok(None)
        }
        Request::Logistics(LogisticsRequest::Receipt(r)) => {
            let mut out = (**r).clone();
            let mut changed = false;
            let mut source_left: BTreeMap<String, Decimal> = BTreeMap::new();
            for rl in &mut out.lines {
                let key = format!("{}/{}", rl.po, rl.item);
                let Some((m, plant, vendor)) = setup_line(st, &key) else { continue };
                let plant = special::setup_plant(cfg, &plant).to_string();
                let inbound = rl.action == ReceiptAction::Receipt || rl.action == ReceiptAction::ReceiptBlocked;
                if inbound && cfg.quality.vendor_blocks.get(&vendor).is_some_and(|b| b.receipts) {
                    return Err(rule(vendor, "vendor blocked for quality reasons: no receipts"));
                }
                let Some(s) = cfg.quality.setup_for(&m, &plant, line_origin(cfg, st, &key, &m, &plant)) else { continue };
                if rl.action != ReceiptAction::Receipt {
                    continue;
                }
                if s.certificate == CertificateControl::BlocksReceipt && !st.quality.certificates_for_line.contains(&key) {
                    return Err(rule(key, "certificate missing: receipt refused"));
                }
                let left = source_left.entry(key.clone()).or_insert_with(|| st.quality.source.get(&key).copied().unwrap_or_default());
                if *left > Decimal::ZERO {
                    continue;
                }
                // An empty stock type is the order line's own (blocked, quality, ...): only a
                // receipt that would land in unrestricted stock is re-routed to quality stock.
                let line_type = st.logistics.order_line(&key).map(|(_, l)| l.stock_type).unwrap_or(StockType::Unrestricted);
                if s.post_to_quality && !s.skip && rl.stock_type.unwrap_or(line_type) == StockType::Unrestricted {
                    rl.stock_type = Some(StockType::Quality);
                    changed = true;
                }
            }
            Ok(changed.then(|| Request::Logistics(LogisticsRequest::Receipt(Box::new(out)))))
        }
        Request::Logistics(LogisticsRequest::StockMovement(x)) => {
            let receipt = cfg.movement_types.get(&x.movement_type).is_some_and(|t| t.kind == MovementKind::Receipt);
            let Some(s) = cfg.quality.setup_for(&x.material, &x.plant, LotOrigin::OtherReceipt) else { return Ok(None) };
            if receipt && s.post_to_quality && !s.skip && x.stock_type == StockType::Unrestricted {
                let mut m = (**x).clone();
                m.stock_type = StockType::Quality;
                return Ok(Some(Request::Logistics(LogisticsRequest::StockMovement(Box::new(m)))));
            }
            Ok(None)
        }
        Request::Logistics(r) => flows::route(cfg, st, r),
        _ => Ok(None),
    }
}

/// A receipt whose inspection lot has postings or a decision is not reversed. Checked before the
/// request is built, so this rule, not a stock shortage of the lot's bucket, explains the refusal.
fn lots_untouched(st: &State, document: &str) -> R<()> {
    let Some(orig) = st.documents.get(document) else { return Ok(()) };
    let Some(q) = &orig.quality else { return Ok(()) };
    for e in &q.events {
        if let QualityEvent::Opened { n, .. } = e {
            let id = ItemRef { document: orig.number.clone(), line: *n };
            if !untouched(st, &orig.number, q, &id) {
                return Err(rule(lot_key(&id), "the inspection lot has postings or a decision: reverse those first"));
            }
        }
    }
    Ok(())
}

/// A lot opened by document `number` is untouched when its postings and decisions are only the
/// ones that document wrote itself (the acceptance of a skip lot at receipt): reversing the
/// document takes those back with the lot.
fn untouched(st: &State, number: &str, q: &QualityRecord, id: &ItemRef) -> bool {
    let Some(l) = st.quality.lots.get(id) else { return true };
    let own = |x: &ItemRef| x.line == id.line && (x.document.is_empty() || x.document == number);
    let mut posted = l.posted.clone();
    let mut decisions = l.decisions.len();
    for e in &q.events {
        match e {
            QualityEvent::Posted { lot, bucket, quantity } if own(lot) => {
                let v = posted.entry(*bucket).or_default();
                match v.checked_sub(*quantity) {
                    Some(x) => *v = x,
                    None => return false,
                }
            }
            QualityEvent::Decided { lot, .. } if own(lot) => decisions = decisions.saturating_sub(1),
            _ => {}
        }
    }
    decisions == 0 && posted.values().all(Decimal::is_zero)
}

/// Lots opened by a document (own numbering).
fn opened_lines(q: &QualityRecord) -> BTreeSet<u32> {
    q.events.iter().filter_map(|e| if let QualityEvent::Opened { n, .. } = e { Some(*n) } else { None }).collect()
}

fn gate(reason: &'static str, m: &str) -> Rejection {
    rule(m.to_string(), reason)
}

/// After the request is built: open lots for receipts, refuse stock movements of quality-managed
/// materials that bypass the lot, mirror the lots on reversal, and key the invoice quality block
/// to the lots of the invoiced order lines.
pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    match req {
        Request::Logistics(LogisticsRequest::Receipt(r)) => receipt_lots(cfg, st, r, d),
        Request::Logistics(LogisticsRequest::StockMovement(x)) => {
            if !cfg.quality.managed(&x.material, special::setup_plant(cfg, &x.plant)) {
                return Ok(());
            }
            let receipt = cfg.movement_types.get(&x.movement_type).is_some_and(|t| t.kind == MovementKind::Receipt);
            let tp = cfg.logistics.transfer_postings.get(&x.movement_type);
            let touches = x.stock_type == StockType::Quality
                || x.to_stock_type == Some(StockType::Quality)
                || tp.is_some_and(|t| t.from == Some(StockType::Quality) || t.to == Some(StockType::Quality));
            if receipt && x.stock_type == StockType::Quality {
                let q = d
                    .logistics
                    .as_ref()
                    .map(|r| r.stock.iter().filter(|b| b.key.stock_type == StockType::Quality).map(|b| b.quantity).sum())
                    .unwrap_or(Decimal::ZERO);
                let mut lot = Lot::new(
                    LotOrigin::OtherReceipt,
                    &x.material,
                    special::setup_plant(cfg, &x.plant),
                    x.storage_location.as_deref().unwrap_or(""),
                    StockType::Quality,
                    q,
                    x.date,
                );
                // A receipt on a sales-order or project valuation record: the lot sits there.
                lot.special = special::object_of(cfg, &x.plant);
                push(d, QualityEvent::Opened { n: 1, lot: Box::new(lot) });
                return Ok(());
            }
            if touches {
                if cfg.quality.lots_follow_stock() {
                    return follow::stock_movement(cfg, st, x, d);
                }
                return Err(gate("quality stock of an inspection-relevant material moves only through its inspection lot", &x.material));
            }
            Ok(())
        }
        _ if crate::engine::reversed_document(req).is_some() => {
            let Some(orig) = crate::engine::reversed_document(req).and_then(|n| st.documents.get(n)) else { return Ok(()) };
            let Some(q) = &orig.quality else { return Ok(()) };
            let mut events = Vec::new();
            let opened = opened_lines(q);
            for e in &q.events {
                let own = |id: &ItemRef| if id.document.is_empty() { ItemRef { document: orig.number.clone(), line: id.line } } else { id.clone() };
                match e {
                    QualityEvent::Opened { n, .. } => {
                        let id = ItemRef { document: orig.number.clone(), line: *n };
                        if !untouched(st, &orig.number, q, &id) {
                            return Err(rule(lot_key(&id), "the inspection lot has postings or a decision: reverse those first"));
                        }
                        events.push(QualityEvent::Cancelled { lot: id });
                    }
                    // The automatic acceptance of a skip lot opened by this document goes with the
                    // lot's cancellation (a cancelled lot keeps its history but counts no more).
                    QualityEvent::Decided { lot, .. } if lot.document.is_empty() && opened.contains(&lot.line) => {}
                    QualityEvent::Posted { lot, bucket, quantity } => {
                        events.push(QualityEvent::Posted { lot: own(lot), bucket: *bucket, quantity: -*quantity })
                    }
                    QualityEvent::Source { order_line, quantity } => {
                        events.push(QualityEvent::Source { order_line: order_line.clone(), quantity: -*quantity })
                    }
                    QualityEvent::Recovered { notification, amount } => {
                        events.push(QualityEvent::Recovered { notification: notification.clone(), amount: -*amount })
                    }
                    QualityEvent::Appraised { lot, order, hours, amount } => {
                        events.push(QualityEvent::Appraised { lot: own(lot), order: order.clone(), hours: -*hours, amount: -*amount })
                    }
                    QualityEvent::NotificationCost { notification, amount } => {
                        events.push(QualityEvent::NotificationCost { notification: notification.clone(), amount: -*amount })
                    }
                    QualityEvent::Cancelled { .. } => return Err(rule(orig.number.clone(), "a lot cancellation is not reversed")),
                    QualityEvent::Decided { .. } | QualityEvent::Certificate { .. } | QualityEvent::Notification(_) => {
                        return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a quality record is changed, not reversed" })
                    }
                }
            }
            if !events.is_empty() {
                d.quality = Some(Box::new(QualityRecord { events }));
            }
            Ok(())
        }
        Request::Logistics(LogisticsRequest::Invoice(_)) => invoice_block(cfg, st, d),
        Request::Logistics(
            r @ (LogisticsRequest::Special(_)
            | LogisticsRequest::SpecialSettlement(_)
            | LogisticsRequest::SubcontractAdjustment(_)
            | LogisticsRequest::TwoStep(_)
            | LogisticsRequest::MaterialTransfer(_)
            | LogisticsRequest::TransportIssue(_)
            | LogisticsRequest::CountPost(_)),
        ) => {
            if cfg.quality.setup.is_empty() {
                return Ok(());
            }
            flows::movement_hook(cfg, st, r, d)
        }
        Request::Sales(r) => {
            if cfg.quality.setup.is_empty() {
                return Ok(());
            }
            flows::sales_hook(cfg, st, r, d)
        }
        Request::Controlling(r) => orders::controlling_hook(cfg, st, r, d),
        Request::Planning(crate::planning::PlanningRequest::Production(_)) => orders::planning_hook(cfg, st, d),
        _ => Ok(()),
    }
}

fn receipt_lots(cfg: &Config, st: &State, r: &OrderReceipt, d: &mut Draft) -> R<()> {
    let Some(rec) = d.logistics.as_ref() else { return Ok(()) };
    let mut events = Vec::new();
    let mut source_left: BTreeMap<String, Decimal> = BTreeMap::new();
    for (i, rl) in r.lines.iter().enumerate() {
        let n = u32::try_from(i + 1).map_err(|_| Rejection::Overflow)?;
        let key = format!("{}/{}", rl.po, rl.item);
        let Some((m, line_plant, _)) = setup_line(st, &key) else { continue };
        let plant = special::setup_plant(cfg, &line_plant).to_string();
        if !cfg.quality.managed(&m, &plant) {
            continue;
        }
        match rl.action {
            ReceiptAction::Receipt | ReceiptAction::ReceiptBlocked => {}
            // A value correction moves no stock: no inspection lot.
            ReceiptAction::ValueIncrease | ReceiptAction::ValueDecrease => continue,
            ReceiptAction::Return | ReceiptAction::Cancel | ReceiptAction::ReleaseBlocked | ReceiptAction::ReturnBlocked => {
                // Returns and cancellations of an inspection-relevant material go through the lot
                // (or the reversal of the receipt), except from unrestricted stock of lots
                // already posted.
                let t = rl.stock_type.unwrap_or(StockType::Unrestricted);
                if rl.action == ReceiptAction::Cancel && cancel_free(st, rl) {
                    continue;
                }
                if rl.action != ReceiptAction::Return || t != StockType::Unrestricted {
                    return Err(gate("returns from inspection stock of an inspection-relevant material go through the inspection lot", &m));
                }
                continue;
            }
        }
        let origin = line_origin(cfg, st, &key, &m, &plant);
        let Some(s) = cfg.quality.setup_for(&m, &plant, origin) else { continue };
        let left = source_left.entry(key.clone()).or_insert_with(|| st.quality.source.get(&key).copied().unwrap_or_default());
        let blocked = rec.lines.iter().find(|x| x.key == key).map(|x| x.blocked).unwrap_or_default();
        let delta = rec.receipts.iter().find(|x| x.receipt.document.is_empty() && x.receipt.line == n && x.key == key);
        let (q, t, sloc, receipt) = match delta {
            Some(x) => (x.quantity, x.stock_type, x.storage_location.clone(), Some(x.receipt.clone())),
            None if blocked > Decimal::ZERO => (
                blocked,
                StockType::ReceiptBlocked,
                rl.storage_location
                    .clone()
                    .or_else(|| st.logistics.order_line(&key).and_then(|(_, l)| l.storage_location.clone()))
                    .unwrap_or_default(),
                None,
            ),
            None => continue,
        };
        if q <= Decimal::ZERO {
            continue;
        }
        if *left > Decimal::ZERO && t != StockType::ReceiptBlocked {
            let used = q.min(*left);
            *left -= used;
            events.push(QualityEvent::Source { order_line: key.clone(), quantity: -used });
            if used == q {
                continue;
            }
            return Err(rule(key, "receipt exceeds the quantity accepted by source inspection: receive the rest separately"));
        }
        let mut lot = Lot::new(origin, &m, &plant, &sloc, t, q, r.date);
        // A receipt for sales-order or project stock: the lot sits in that object's stock.
        lot.special = special::object_of(cfg, &line_plant);
        // A transfer lot does not block the carrier's freight invoice of the transport line.
        if origin == LotOrigin::PurchaseReceipt {
            lot.order_line = Some(key.clone());
        }
        lot.receipt = receipt;
        if s.skip && t == StockType::Unrestricted {
            events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
            let id = ItemRef { document: String::new(), line: n };
            events.push(QualityEvent::Decided { lot: id.clone(), code: "SKIP".into(), valuation: Valuation::Accepted, change: false });
            events.push(QualityEvent::Posted { lot: id, bucket: Bucket::Unrestricted, quantity: q });
            continue;
        }
        events.push(QualityEvent::Opened { n, lot: Box::new(lot) });
    }
    for e in events {
        push(d, e);
    }
    Ok(())
}

/// A cancellation of a receipt goes past the lots when the receipt went to unrestricted stock
/// and has no inspection left to do: no lot (covered by source inspection) or only lots fully
/// posted out (a skip lot, accepted at receipt).
fn cancel_free(st: &State, rl: &ReceiptLine) -> bool {
    let Some(want) = &rl.receipt else { return false };
    if !st.logistics.receipts.get(want).is_some_and(|it| it.stock_type == StockType::Unrestricted) {
        return false;
    }
    st.quality.lots.values().filter(|l| !l.cancelled && l.receipt.as_ref() == Some(want)).all(|l| l.stock == StockType::Unrestricted && l.complete())
}

/// Does an order line need the quality block? Quality-managed lines: when they have open lots in
/// quality or receipt-blocked stock; other lines keep the materials rule.
fn line_needs_block(cfg: &Config, st: &State, key: &str) -> Option<bool> {
    let (_, l) = st.logistics.order_line(key)?;
    let m = l.material.as_ref()?;
    if !cfg.quality.managed(m, special::setup_plant(cfg, &l.plant)) {
        return None;
    }
    Some(
        st.quality
            .lots
            .values()
            .any(|x| !x.cancelled && x.order_line.as_deref() == Some(key) && x.stock != StockType::Unrestricted && x.open() > Decimal::ZERO),
    )
}

fn invoice_block(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(idx) = d.logistics.as_ref().and_then(|r| r.invoice.clone()) else { return Ok(()) };
    let verdicts: Vec<Option<bool>> = idx.keys.iter().map(|k| line_needs_block(cfg, st, k)).collect();
    if verdicts.iter().all(Option::is_none) {
        return Ok(());
    }
    let managed_need = verdicts.contains(&Some(true));
    // Lines outside quality management keep whatever the materials rule decided; when every
    // line is managed, the lots decide alone.
    let all_managed = verdicts.iter().all(Option::is_some);
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Vendor) {
        let has = l.payment_block.contains(&BlockReason::Quality);
        if managed_need && !has {
            l.payment_block.push(BlockReason::Quality);
        } else if !managed_need && all_managed && has {
            l.payment_block.retain(|b| *b != BlockReason::Quality);
        }
    }
    Ok(())
}

/// Quality blocks of order invoices whose order lines have no open inspection lot any more, as
/// change requests (lines outside quality management follow the materials release rule).
pub fn release_proposals(cfg: &Config, st: &State, date: Date, user: &str) -> Vec<Request> {
    let mut out = Vec::new();
    for (doc, idx) in &st.logistics.invoices {
        if st.reversed.contains(doc) {
            continue;
        }
        let Some(d) = st.documents.get(doc) else { continue };
        let Some(vl) = d.lines.iter().find(|l| l.role == LineRole::Vendor) else { continue };
        let item = ItemRef { document: doc.clone(), line: vl.no };
        if !st.open.contains(&item) || !st.blocks_of(&item).contains(&BlockReason::Quality) {
            continue;
        }
        let verdicts: Vec<Option<bool>> = idx.keys.iter().map(|k| line_needs_block(cfg, st, k)).collect();
        if verdicts.iter().all(|v| *v == Some(false)) {
            out.push(Request::ChangeItem(ChangeItem {
                date,
                item,
                release: vec![BlockReason::Quality],
                block: vec![],
                baseline: None,
                user: user.to_string(),
            }));
        }
    }
    out
}

// ---------------------------------------------------------------- state and audit

pub(crate) fn apply(s: &mut QualityState, d: &Document) {
    if let Some(q) = &d.quality {
        s.apply(&d.number, d.date, q);
    }
}

/// Re-derive the lots from the documents; quality and receipt-blocked stock of a quality-managed
/// material equals the open quantity of its lots in that stock type.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = QualityState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            apply(&mut s, d);
        }
    }
    if s != st.quality {
        return Err("quality state differs from the documents".into());
    }
    let mut open: BTreeMap<(String, String, StockType), Decimal> = BTreeMap::new();
    for (id, l) in &s.lots {
        if l.cancelled {
            continue;
        }
        let o = l.open();
        if o < Decimal::ZERO {
            return Err(format!("inspection lot {} posted more than its quantity", lot_key(id)));
        }
        for (b, q) in &l.posted {
            if *q < Decimal::ZERO {
                return Err(format!("inspection lot {} has a negative {b:?} posting", lot_key(id)));
            }
        }
        if l.stock != StockType::Unrestricted && l.special.is_none() && l.in_transfer.is_none() {
            *open.entry((l.material.clone(), l.plant.clone(), l.stock)).or_default() += o;
        }
    }
    let plants: BTreeSet<(String, String)> = cfg.quality.setup.iter().map(|x| (x.material.clone(), x.plant.clone())).collect();
    for (m, p) in plants {
        for t in [StockType::Quality, StockType::ReceiptBlocked] {
            let stock = st.logistics.of_type(st, &m, &p, t);
            let lots = open.get(&(m.clone(), p.clone(), t)).copied().unwrap_or_default();
            if stock != lots {
                return Err(format!("{m}/{p}: {t:?} stock {stock} but open inspection lots {lots}"));
            }
        }
    }
    special::audit(cfg, st, &s)?;
    for (id, n) in &s.notifications {
        if n.recovered < Decimal::ZERO {
            return Err(format!("notification {id}: negative recovery"));
        }
    }
    Ok(())
}
