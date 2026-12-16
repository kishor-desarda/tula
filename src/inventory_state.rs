//! Shared data of the second materials half (packages 6-13 of the materials spec): its configuration
//! (`Config::mm`), the record a document carries (`LogisticsRecord::mm`), the state derived
//! from it (`LogisticsState::mm`), the reversal mirror and the audit. Design:
//! the materials design spec.
//!
//! Every map in the state changes through a `Change` (key, value before, value after), so a
//! reversal is the same record with before and after swapped, and the audit re-derives the
//! state from the documents alone.

use crate::logistics::Amt;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- configuration

/// Price of vendor-owned stock (consignment, pipeline) for withdrawals: per vendor and
/// material, optionally per plant, valid from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialPrice {
    pub vendor: String,
    pub material: String,
    #[serde(default)]
    pub plant: Option<String>,
    pub price: Decimal,
    /// Default the company currency.
    #[serde(default)]
    pub currency: Option<String>,
    pub valid_from: Date,
    /// Pipeline price (else consignment).
    #[serde(default)]
    pub pipeline: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryConfig {
    #[serde(default)]
    pub special_prices: Vec<SpecialPrice>,
    /// Purchasing price records and vendor rebate arrangements (MAT-154..MAT-157).
    #[serde(default)]
    pub purchasing: crate::purchasing::PurchasingConfig,
    /// Liability for consignment withdrawals (settled with the vendor).
    #[serde(default)]
    pub consignment_liability_account: Option<String>,
    /// Liability for pipeline withdrawals.
    #[serde(default)]
    pub pipeline_liability_account: Option<String>,
    /// Valuation category of a material's sales-order stock (default its own class).
    #[serde(default)]
    pub sales_order_classes: BTreeMap<String, String>,
    /// Valuation category of a material's project stock (default its own class).
    #[serde(default)]
    pub project_classes: BTreeMap<String, String>,
    /// Sales-order and project stock without own value (cost stays on the object). Default:
    /// valuated, with its own valuation record.
    #[serde(default)]
    pub non_valuated_object_stock: bool,
    /// Split-valued materials: stock is kept per valuation type (key `plant#type`).
    #[serde(default)]
    pub split: BTreeMap<String, SplitValuation>,
    /// Inventory difference tolerance per user group.
    #[serde(default)]
    pub count_tolerances: BTreeMap<String, crate::phys_inventory::CountTolerance>,
    /// Cycle counting: material -> days between counts.
    #[serde(default)]
    pub cycle_counting: BTreeMap<String, u32>,
    /// Negative stock allowed: per plant, optionally only for one material.
    #[serde(default)]
    pub negative_stock: Vec<NegativeStock>,
    /// Planned standard prices, released by `valuation_run::release_planned_prices`.
    #[serde(default)]
    pub planned_prices: Vec<crate::valuation_run::PlannedPrice>,
    #[serde(default)]
    pub write_down_expense_account: Option<String>,
    #[serde(default)]
    pub write_down_allowance_account: Option<String>,
    /// Vendors settled by evaluated receipt settlement (self-billing).
    #[serde(default)]
    pub self_billing_vendors: std::collections::BTreeSet<String>,
    /// Plant grouping: plant -> grouping code (MAT-006). Account rules for a valuation category
    /// written `<class>@<group>` apply to the plants of that group; without such a rule the
    /// plain class rule applies.
    #[serde(default)]
    pub valuation_groups: BTreeMap<String, String>,
    /// Non-valuated materials: quantity only, expensed when bought (MAT-008).
    #[serde(default)]
    pub non_valuated: std::collections::BTreeSet<String>,
    /// Accounts of the extended GR/IR regrouping (MAT-152, MAT-153).
    #[serde(default)]
    pub regroup: Option<crate::materials_regroup::RegroupSettings>,
    /// Returnable packaging tied to a product: product -> packaging (MAT-032).
    #[serde(default)]
    pub tied_empties: BTreeMap<String, crate::materials_empties::TiedEmpties>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegativeStock {
    pub plant: String,
    #[serde(default)]
    pub material: Option<String>,
}

/// Valuation types of a split-valued material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitValuation {
    /// Valuation type -> its valuation category (empty = the material's class).
    #[serde(default)]
    pub types: BTreeMap<String, Option<String>>,
    /// Batch valuation: every batch is a valuation type of its own (any name allowed).
    #[serde(default)]
    pub batch: bool,
}

// ---------------------------------------------------------------- records

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SettleKind {
    #[default]
    Consignment,
    Pipeline,
}

/// A withdrawal from vendor-owned stock: owed to the vendor, settled later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    pub vendor: String,
    pub kind: SettleKind,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub date: Date,
    /// Liability account.
    pub account: String,
    /// Currency of the price.
    pub currency: String,
    pub amount: Amt,
}

/// Add or remove an open withdrawal. Document "" = the document carrying the record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawalDelta {
    pub id: ItemRef,
    pub add: bool,
    pub entry: Withdrawal,
}

/// A keyed value replaced: `before` -> `after` (None = absent). Key "" = this document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Change<T> {
    pub key: String,
    #[serde(default)]
    pub before: Option<T>,
    #[serde(default)]
    pub after: Option<T>,
}

impl<T: Clone> Change<T> {
    fn swapped(&self, doc: &Document) -> Self {
        Change { key: self_or(&self.key, doc), before: self.after.clone(), after: self.before.clone() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryRecord {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawals: Vec<WithdrawalDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counts: Vec<Change<crate::phys_inventory::CountDoc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub price_controls: Vec<Change<PriceControl>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowances: Vec<Change<Amt>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revalued: Vec<Change<Decimal>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<Change<Vec<crate::valuation_run::PlanDate>>>,
    /// Agreements, release links and rebate status (purchasing).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub purchasing: Vec<Change<crate::purchasing::Entry>>,
}

impl InventoryRecord {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

// ---------------------------------------------------------------- state

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InventoryState {
    /// Open withdrawals from consignment and pipeline stock, by (document, number).
    pub withdrawals: BTreeMap<ItemRef, Withdrawal>,
    /// Physical inventory documents by document number.
    pub counts: BTreeMap<String, crate::phys_inventory::CountDoc>,
    /// Price control changed by request (`material@key`).
    pub price_controls: BTreeMap<String, PriceControl>,
    /// Write-down allowance per record (`material@key`).
    pub allowances: BTreeMap<String, Amt>,
    /// Price after retroactive revaluation per order line.
    pub revalued: BTreeMap<String, Decimal>,
    /// Invoicing plans per order line.
    pub plans: BTreeMap<String, Vec<crate::valuation_run::PlanDate>>,
    /// Agreements, release links and rebate status (`crate::purchasing`).
    pub purchasing: BTreeMap<String, crate::purchasing::Entry>,
}

fn self_or(id: &str, doc: &Document) -> String {
    if id.is_empty() {
        doc.number.clone()
    } else {
        id.to_string()
    }
}

fn resolve(r: &ItemRef, doc: &Document) -> ItemRef {
    if r.document.is_empty() {
        ItemRef { document: doc.number.clone(), line: r.line }
    } else {
        r.clone()
    }
}

fn put<T: Clone>(map: &mut BTreeMap<String, T>, c: &Change<T>, doc: &Document) {
    let k = self_or(&c.key, doc);
    match &c.after {
        Some(v) => {
            map.insert(k, v.clone());
        }
        None => {
            map.remove(&k);
        }
    }
}

/// Apply a document's record (also used by the audit to re-derive the state).
pub fn apply(s: &mut InventoryState, rec: &InventoryRecord, d: &Document) {
    for w in &rec.withdrawals {
        let id = resolve(&w.id, d);
        if w.add {
            s.withdrawals.insert(id, w.entry.clone());
        } else {
            s.withdrawals.remove(&id);
        }
    }
    for c in &rec.counts {
        put(&mut s.counts, c, d);
    }
    for c in &rec.price_controls {
        put(&mut s.price_controls, c, d);
    }
    for c in &rec.allowances {
        put(&mut s.allowances, c, d);
    }
    for c in &rec.revalued {
        put(&mut s.revalued, c, d);
    }
    for c in &rec.plans {
        put(&mut s.plans, c, d);
    }
    for c in &rec.purchasing {
        put(&mut s.purchasing, c, d);
    }
}

/// The record of a reversal of `orig`.
pub fn mirror(orig: &Document, rec: &InventoryRecord) -> InventoryRecord {
    InventoryRecord {
        withdrawals: rec.withdrawals.iter().map(|w| WithdrawalDelta { id: resolve(&w.id, orig), add: !w.add, entry: w.entry.clone() }).collect(),
        counts: rec.counts.iter().map(|c| c.swapped(orig)).collect(),
        price_controls: rec.price_controls.iter().map(|c| c.swapped(orig)).collect(),
        allowances: rec.allowances.iter().map(|c| c.swapped(orig)).collect(),
        revalued: rec.revalued.iter().map(|c| c.swapped(orig)).collect(),
        plans: rec.plans.iter().map(|c| c.swapped(orig)).collect(),
        purchasing: rec.purchasing.iter().map(|c| c.swapped(orig)).collect(),
    }
}

/// Checks before a reversal: what the original added must still be there.
pub fn check_reversal(st: &State, m: &InventoryRecord, doc: &str) -> Result<(), Rejection> {
    let s = &st.logistics.inventory;
    for w in &m.withdrawals {
        if !w.add && !s.withdrawals.contains_key(&w.id) {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "withdrawal already settled: reverse the settlement first" });
        }
        if w.add && s.withdrawals.contains_key(&w.id) {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "withdrawal still open" });
        }
    }
    // A keyed value is restored only if nothing changed it since.
    for c in &m.counts {
        if s.counts.get(&c.key) != c.before.as_ref() {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "the count document changed later: reverse that first" });
        }
    }
    let later = || Rejection::ReversalBlocked { document: doc.to_string(), reason: "changed again later: reverse that first" };
    if m.price_controls.iter().any(|c| s.price_controls.get(&c.key) != c.before.as_ref())
        || m.allowances.iter().any(|c| s.allowances.get(&c.key) != c.before.as_ref())
        || m.revalued.iter().any(|c| s.revalued.get(&c.key) != c.before.as_ref())
        || m.plans.iter().any(|c| s.plans.get(&c.key) != c.before.as_ref())
        || m.purchasing.iter().any(|c| s.purchasing.get(&c.key) != c.before.as_ref())
    {
        return Err(later());
    }
    Ok(())
}

/// Invariants of the second half (the state itself is compared by `logistics::audit`).
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let s = &st.logistics.inventory;
    // Liability accounts equal the open withdrawals.
    let mut expect: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for a in [&cfg.inventory.consignment_liability_account, &cfg.inventory.pipeline_liability_account].into_iter().flatten() {
        expect.entry(a.clone()).or_default();
    }
    for w in s.withdrawals.values() {
        let e = expect.entry(w.account.clone()).or_default();
        e.0 -= w.amount.local;
        e.1 -= w.amount.group;
    }
    for (acc, e) in &expect {
        let b = st.balance(acc);
        if (b.local, b.group) != *e {
            return Err(format!("liability account {acc}: ledger {b:?} but open withdrawals {e:?}"));
        }
    }
    // The allowance account equals the write-down allowances held.
    if let Some(acc) = &cfg.inventory.write_down_allowance_account {
        let (l, g) = s.allowances.values().fold((Decimal::ZERO, Decimal::ZERO), |(l, g), a| (l - a.local, g - a.group));
        let b = st.balance(acc);
        if (b.local, b.group) != (l, g) {
            return Err(format!("allowance account {acc}: ledger {b:?} but allowances {:?}", (l, g)));
        }
    }
    // Quantity-only buckets (vendor-owned, non-valuated object stock) never negative: covered
    // by the bucket audit of the first half (every bucket >= 0).
    Ok(())
}
