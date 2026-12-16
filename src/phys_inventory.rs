//! Physical inventory (the materials spec package 9: MAT-076..MAT-079): count documents with a
//! frozen book quantity and an optional posting block, count entry and recount, posting of
//! differences within the user group's tolerance, inventory of special stocks, cycle counting
//! and sampled counts.
//!
//! The count document lives in `InventoryState::counts` (changed through `Change` records, so a
//! reversal restores the earlier version). Posting the differences is an ordinary goods
//! movement per item (gain / loss movement types, default 701 / 702) plus the bucket change;
//! vendor-owned and non-valuated stock changes quantity only.

use crate::engine::Draft;
use crate::inventory_state::{Change, InventoryRecord};
use crate::logistics::*;
use crate::model::*;
use crate::special_stock::rule;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One stock to count: a bucket (material, plant or valuation key, storage location, stock
/// type, special stock and owner).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountItem {
    pub key: StockKey,
    /// Book quantity frozen when the document was created (if the document freezes it).
    #[serde(default)]
    pub book: Option<Decimal>,
    #[serde(default)]
    pub counted: Option<Decimal>,
    #[serde(default)]
    pub count_date: Option<Date>,
    /// Recounts so far.
    #[serde(default)]
    pub recounts: u32,
    /// Difference posted (the item is closed).
    #[serde(default)]
    pub posted: bool,
    /// Not selected in a sampled inventory: never posted.
    #[serde(default)]
    pub skipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountDoc {
    pub date: Date,
    pub items: Vec<CountItem>,
    /// Movements of the counted stocks are refused until the differences are posted.
    #[serde(default)]
    pub posting_block: bool,
    #[serde(default)]
    pub freeze: bool,
}

impl CountDoc {
    pub fn open(&self) -> bool {
        self.items.iter().any(|i| !i.posted && !i.skipped)
    }
}

/// Create a count document (no ledger lines).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCount {
    pub date: Date,
    pub items: Vec<StockKey>,
    /// Freeze the book quantity now (default yes).
    #[serde(default = "yes")]
    pub freeze: bool,
    #[serde(default)]
    pub posting_block: bool,
}

fn yes() -> bool {
    true
}

/// Enter counted quantities (item number from 1); `recount` sets items back to uncounted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterCount {
    pub document: String,
    pub date: Date,
    #[serde(default)]
    pub counts: Vec<(u32, Decimal)>,
    #[serde(default)]
    pub recount: Vec<u32>,
    /// Sampled inventory: these items were not selected and are closed without posting.
    #[serde(default)]
    pub skip: Vec<u32>,
}

/// Post the differences of all counted, open items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostDifferences {
    pub document: String,
    /// Posting date; default the latest count date of the items posted.
    #[serde(default)]
    pub date: Option<Date>,
    /// Tolerance profile of the person posting (required when groups are configured).
    #[serde(default)]
    pub user_group: Option<String>,
}

/// Tolerance of a user group for inventory differences (per item).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountTolerance {
    #[serde(default)]
    pub max_value: Option<Decimal>,
    #[serde(default)]
    pub max_quantity: Option<Decimal>,
}

fn change(doc: &str, before: Option<CountDoc>, after: CountDoc) -> InventoryRecord {
    InventoryRecord { counts: vec![Change { key: doc.to_string(), before, after: Some(after) }], ..InventoryRecord::default() }
}

fn no_lines(cfg: &Config, date: Date, text: String, rec: InventoryRecord) -> Draft {
    Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        logistics: Some(Box::new(LogisticsRecord { inventory: Some(Box::new(rec)), ..LogisticsRecord::default() })),
        ..Draft::default()
    }
}

/// Book quantity of a bucket now.
pub fn book(st: &State, k: &StockKey) -> Decimal {
    st.logistics.bucket(st, k)
}

pub(crate) fn create(cfg: &Config, st: &State, r: &CreateCount) -> R<Draft> {
    if r.items.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    let mut items = Vec::new();
    for k in &r.items {
        crate::engine::material(cfg, &k.material)?;
        if items.iter().any(|i: &CountItem| i.key == *k) {
            return Err(rule(&k.material, "a stock is counted once per document"));
        }
        let open = st.logistics.inventory.counts.values().any(|d| d.items.iter().any(|i| i.key == *k && !i.posted && !i.skipped));
        if open {
            return Err(rule(&k.material, "the stock is already in an open count document"));
        }
        items.push(CountItem {
            key: k.clone(),
            book: r.freeze.then(|| book(st, k)),
            counted: None,
            count_date: None,
            recounts: 0,
            posted: false,
            skipped: false,
        });
    }
    let doc = CountDoc { date: r.date, items, posting_block: r.posting_block, freeze: r.freeze };
    Ok(no_lines(cfg, r.date, format!("Count document, {} items", r.items.len()), change("", None, doc)))
}

fn get<'a>(st: &'a State, id: &str) -> R<&'a CountDoc> {
    st.logistics.inventory.counts.get(id).ok_or_else(|| Rejection::DocumentNotFound(id.to_string()))
}

fn item_mut<'a>(d: &'a mut CountDoc, no: u32, id: &str) -> R<&'a mut CountItem> {
    let i = d.items.get_mut((no as usize).wrapping_sub(1)).ok_or_else(|| rule(id, "no such count item"))?;
    if i.posted || i.skipped {
        return Err(rule(id, "count item already closed"));
    }
    Ok(i)
}

pub(crate) fn enter(cfg: &Config, st: &State, r: &EnterCount) -> R<Draft> {
    let before = get(st, &r.document)?;
    let mut d = before.clone();
    for (no, q) in &r.counts {
        if *q < Decimal::ZERO {
            return Err(Rejection::NotPositive("counted quantity"));
        }
        let i = item_mut(&mut d, *no, &r.document)?;
        if i.counted.is_some() {
            return Err(rule(&r.document, "item already counted: recount it first"));
        }
        i.counted = Some(*q);
        i.count_date = Some(r.date);
    }
    for no in &r.recount {
        let i = item_mut(&mut d, *no, &r.document)?;
        if i.counted.is_none() {
            return Err(rule(&r.document, "only a counted item is recounted"));
        }
        i.counted = None;
        i.count_date = None;
        i.recounts += 1;
    }
    for no in &r.skip {
        item_mut(&mut d, *no, &r.document)?.skipped = true;
    }
    if d == *before {
        return Err(Rejection::NothingToChange);
    }
    Ok(no_lines(cfg, r.date, format!("Count {}", r.document), change(&r.document, Some(before.clone()), d)))
}

fn movement_type(gain: bool) -> &'static str {
    if gain {
        "PI_GAIN"
    } else {
        "PI_LOSS"
    }
}

pub(crate) fn post(cfg: &Config, st: &State, r: &PostDifferences) -> R<Draft> {
    let before = get(st, &r.document)?;
    let mut d = before.clone();
    let tol = match (&r.user_group, cfg.inventory.count_tolerances.is_empty()) {
        (Some(g), _) => Some(cfg.inventory.count_tolerances.get(g).ok_or_else(|| rule(g, "unknown tolerance profile"))?),
        (None, true) => None,
        (None, false) => return Err(Rejection::HeaderFieldRequired { field: "tolerance profile" }),
    };
    let ready: Vec<usize> = d.items.iter().enumerate().filter(|(_, i)| !i.posted && !i.skipped && i.counted.is_some()).map(|(n, _)| n).collect();
    if ready.is_empty() {
        return Err(rule(&r.document, "no counted item to post"));
    }
    let date = r.date.or_else(|| ready.iter().filter_map(|n| d.items.get(*n).and_then(|i| i.count_date)).max()).unwrap_or(d.date);
    let mut out = Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text: format!("Inventory differences {}", r.document),
        material_movement: true,
        ..Draft::default()
    };
    let mut rec = LogisticsRecord::default();
    // Stock left by the earlier items of this document, per (material, plant): each item is
    // valued and checked against it, so the item that empties the stock takes the rest.
    let mut left: BTreeMap<(String, String), crate::state::StockBalance> = BTreeMap::new();
    for n in ready {
        let Some(i) = d.items.get_mut(n) else { continue };
        let k = &i.key;
        let counted = i.counted.unwrap_or_default();
        let book_q = i.book.unwrap_or_else(|| book(st, k));
        let diff = counted - book_q;
        i.posted = true;
        if let Some(t) = tol.and_then(|t| t.max_quantity) {
            if diff.abs() > t {
                return Err(rule(&k.material, "difference above the user group's tolerance"));
            }
        }
        if diff.is_zero() {
            continue;
        }
        rec.bucket(k.clone(), diff);
        if !k.valuated() {
            continue;
        }
        let gm = GoodsMovement {
            movement_type: movement_type(diff > Decimal::ZERO).to_string(),
            date,
            material: k.material.clone(),
            plant: k.plant.clone(),
            quantity: diff.abs(),
            value: None,
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        };
        let have = left.get(&(k.material.clone(), k.plant.clone())).cloned();
        let x = crate::materials::movement_from(cfg, st, &gm, have)?;
        for s in &x.stock {
            let e = left.entry((s.material.clone(), s.plant.clone())).or_insert_with(|| st.stock_of(&s.material, &s.plant));
            e.quantity = e.quantity.checked_add(s.quantity).ok_or(Rejection::Overflow)?;
            e.local = e.local.checked_add(s.local).ok_or(Rejection::Overflow)?;
            e.group = e.group.checked_add(s.group).ok_or(Rejection::Overflow)?;
        }
        if let Some(t) = tol.and_then(|t| t.max_value) {
            let v: Decimal = x.lines.iter().filter(|l| l.role == LineRole::Stock).map(|l| l.local.abs()).sum();
            if v > t {
                return Err(rule(&k.material, "difference above the user group's tolerance"));
            }
        }
        out.lines.extend(x.lines);
        out.stock.extend(x.stock);
    }
    rec.inventory = Some(Box::new(change(&r.document, Some(before.clone()), d)));
    out.logistics = Some(Box::new(rec));
    Ok(out)
}

/// Stocks held by open count documents with a posting block.
fn blocked(st: &State) -> Vec<&StockKey> {
    st.logistics
        .inventory
        .counts
        .values()
        .filter(|d| d.posting_block)
        .flat_map(|d| d.items.iter().filter(|i| !i.posted && !i.skipped).map(|i| &i.key))
        .collect()
}

/// Posting block (MAT-076): no movement of a stock while it is being counted. The default
/// bucket moves when the plant quantity change of the record differs from the change of its
/// explicit valuated buckets. Reversals are movements too, except reversals of count
/// documents.
pub(crate) fn check_block(st: &State, req: &Request, d: &Draft) -> R<()> {
    if matches!(req, Request::Logistics(LogisticsRequest::CountPost(_) | LogisticsRequest::CountEnter(_) | LogisticsRequest::CountCreate(_))) {
        return Ok(());
    }
    if let Some(reversed) = crate::engine::reversed_document(req) {
        let counts =
            st.documents.get(reversed).and_then(|o| o.logistics.as_ref()).and_then(|l| l.inventory.as_ref()).is_some_and(|m| !m.counts.is_empty());
        if counts {
            return Ok(());
        }
    }
    let b = blocked(st);
    if b.is_empty() {
        return Ok(());
    }
    let buckets = d.logistics.as_ref().map(|r| r.stock.as_slice()).unwrap_or_default();
    for k in b {
        let hit_bucket = buckets.iter().any(|x| x.key == *k);
        let own = |m: &str, p: &str| m == k.material && p == k.plant;
        let hit_default = k.is_default() && {
            let plant_q: Decimal = d.stock.iter().filter(|x| own(&x.material, &x.plant)).map(|x| x.quantity).sum();
            let explicit_q: Decimal = buckets.iter().filter(|x| own(&x.key.material, &x.key.plant) && x.key.valuated()).map(|x| x.quantity).sum();
            plant_q != explicit_q
        };
        if hit_bucket || hit_default {
            return Err(rule(&k.material, "the stock is blocked by a count document"));
        }
    }
    Ok(())
}

/// Cycle counting (MAT-079): materials of a plant whose last posted count is older than their
/// interval (or never counted), as of `date`.
pub fn cycle_count_due(cfg: &Config, st: &State, plant: &str, date: Date) -> Vec<String> {
    let mut last: BTreeMap<&str, Date> = BTreeMap::new();
    for d in st.logistics.inventory.counts.values() {
        for i in d.items.iter().filter(|i| i.posted && i.key.plant == plant) {
            let c = i.count_date.unwrap_or(d.date);
            let e = last.entry(i.key.material.as_str()).or_insert(c);
            if c > *e {
                *e = c;
            }
        }
    }
    cfg.inventory
        .cycle_counting
        .iter()
        .filter(|(m, days)| last.get(m.as_str()).is_none_or(|c| date.day_number() - c.day_number() >= i64::from(**days)))
        .map(|(m, _)| m.clone())
        .collect()
}
