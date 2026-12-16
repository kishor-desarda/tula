//! QUA-063: cost of quality by category, material and vendor for a period, re-derived from the
//! documents' quality records (nothing is stored for the report).

use super::{Bucket, LotOrigin, QualityEvent};
use crate::model::{Date, ItemRef, LineRole};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CostCategory {
    /// Inspection: samples used up in testing, inspection hours and outside tests charged to
    /// appraisal orders.
    Appraisal,
    /// Scrap of goods rejected before they reached a customer.
    InternalFailure,
    /// Scrap of goods a customer returned.
    ExternalFailure,
    /// Claims on vendors (a credit: negative amount).
    Recovery,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityCost {
    pub category: CostCategory,
    pub material: Option<String>,
    pub vendor: Option<String>,
    /// Company currency; costs positive, recoveries negative.
    pub amount: Decimal,
}

type Key = (CostCategory, Option<String>, Option<String>);

/// Cost of quality of the documents posted from `from` to `to` (both included).
pub fn cost_report(st: &State, from: Date, to: Date) -> Vec<QualityCost> {
    let mut out: BTreeMap<Key, Decimal> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date < from || d.date > to {
            continue;
        }
        let Some(q) = &d.quality else { continue };
        // Value of a bucket posting: what left the stock (one bucket per document). Stock the
        // company does not own (vendor consignment) leaves no stock line: its scrap and samples
        // cost what the withdrawal charged (the debit of the scrap / sample account).
        let stock_lines = d.lines.iter().any(|l| l.role == LineRole::Stock);
        let stock_value: Decimal = if stock_lines {
            -d.lines.iter().filter(|l| l.role == LineRole::Stock).map(|l| l.local).sum::<Decimal>()
        } else {
            d.lines.iter().filter(|l| l.role == LineRole::Offsetting).map(|l| l.local).sum::<Decimal>()
        };
        for e in &q.events {
            match e {
                QualityEvent::Posted { lot, bucket, .. } => {
                    let id = if lot.document.is_empty() { ItemRef { document: d.number.clone(), line: lot.line } } else { lot.clone() };
                    let Some(l) = st.quality.lots.get(&id) else { continue };
                    let category = match (bucket, l.origin) {
                        (Bucket::Sample, _) => CostCategory::Appraisal,
                        (Bucket::Scrap, LotOrigin::CustomerReturn) => CostCategory::ExternalFailure,
                        (Bucket::Scrap, _) => CostCategory::InternalFailure,
                        _ => continue,
                    };
                    // The vendor of the order line, or the vendor whose consignment stock it was.
                    let vendor =
                        l.order_line.as_deref().and_then(|k| st.logistics.order_line(k)).map(|(o, _)| o.vendor.clone()).or_else(|| {
                            l.special.as_ref().filter(|x| x.kind == crate::special_stock::SpecialKind::Consignment).map(|x| x.owner.clone())
                        });
                    *out.entry((category, Some(l.material.clone()), vendor)).or_default() += stock_value;
                }
                QualityEvent::Appraised { lot, amount, .. } => {
                    let id = if lot.document.is_empty() { ItemRef { document: d.number.clone(), line: lot.line } } else { lot.clone() };
                    let Some(l) = st.quality.lots.get(&id) else { continue };
                    let vendor = l.order_line.as_deref().and_then(|k| st.logistics.order_line(k)).map(|(o, _)| o.vendor.clone());
                    *out.entry((CostCategory::Appraisal, Some(l.material.clone()), vendor)).or_default() += *amount;
                }
                QualityEvent::NotificationCost { notification, amount } => {
                    let n = st.quality.notifications.get(notification);
                    let material = n.and_then(|n| n.lot.as_ref()).and_then(|id| st.quality.lots.get(id)).map(|l| l.material.clone());
                    *out.entry((CostCategory::InternalFailure, material, n.and_then(|n| n.vendor.clone()))).or_default() += *amount;
                }
                QualityEvent::Recovered { notification, amount } => {
                    let n = st.quality.notifications.get(notification);
                    let material = n.and_then(|n| n.lot.as_ref()).and_then(|id| st.quality.lots.get(id)).map(|l| l.material.clone());
                    *out.entry((CostCategory::Recovery, material, n.and_then(|n| n.vendor.clone()))).or_default() -= *amount;
                }
                _ => {}
            }
        }
    }
    out.into_iter()
        .filter(|(_, a)| !a.is_zero())
        .map(|((category, material, vendor), amount)| QualityCost { category, material, vendor, amount })
        .collect()
}
