//! Actual costing with a actual-cost ledger (MAT-100, AST-B47): standard-price materials move at
//! standard during the period; at period close their price and exchange differences are
//! settled to consumption and closing stock, so that both carry the periodic actual price.
//!
//! * Option `materials_options.actual_costing`, off by default; plants and materials can be
//!   limited. Only records with standard price control are settled: a moving-price record
//!   already carries its differences by stock coverage.
//! * Actual-cost ledger (`ledger`): every stock movement of a record in a date range at standard
//!   (quantity x standard price in force), its posted value, and the price and exchange
//!   differences posted for the record. It is derived from the documents; nothing is stored
//!   besides the settlement documents.
//! * Single-level settlement (`ActualRun`, level `Single`, dated the last day of a period): per
//!   record the differences to distribute are those posted since the previous settlement
//!   (price differences and exchange differences of the record), those carried from it (not
//!   distributed, or closing stock left at standard), and those already sitting in stock (stock
//!   value above the standard value at the period end, plus what issues of the period took
//!   along at average value). They are spread over the cumulative quantity (beginning stock +
//!   receipts): the consumption's share and the closing stock's share. The periodic actual
//!   price is standard + differences / cumulative quantity.
//! * Multi-level settlement (level `Multi`): the consumption share of a transfer goes to the
//!   receiving record, and of an issue into a production order to the order: while the order
//!   is not delivered it stays there as work in process at actual (reference default; WIP
//!   account `wip_account`, else carried on the offset account), and once the order is
//!   delivered (or technically complete) it goes to the order's outputs (the product, and the
//!   co-products by their equivalence numbers). `undelivered_orders: Product` passes it to
//!   the product at once. Records are settled from the lowest level up; records in a cyclic
//!   structure (and those above them) are solved by iteration until no record's rolled-in
//!   amount changes by `cycles.threshold` or more, or `cycles.max_iterations` is reached; what
//!   the last pass still moves is not distributed (carried, or to consumption).
//!   `refuse_cycles` keeps the earlier refusal. A multi-level run after a single-level run of
//!   the same period posts only what changes.
//! * Company-level valuation (`materials_options.company_valuation`): the plants of the
//!   depreciation book are one record (key `*` + valuation suffix); transfers inside the area are
//!   not movements; the closing revaluation is spread over the plants by closing quantity.
//! * Posting (one document per run, dated at the period end): the differences taken over are
//!   credited to the offset account; the consumption's share (less what issues already took)
//!   is debited to the revaluation of consumption; the closing stock is revalued to the
//!   periodic actual price (stock line and value-only stock movement), unless the company keeps
//!   closing stock at standard (`keep_closing_stock_at_standard`): the closing share is then
//!   carried to the next period.
//! * Not distributed: differences of a record without cumulative quantity (or with negative
//!   stock) cannot be spread; they are carried to the next period (default, as the reference),
//!   or debited to the revaluation of consumption (`not_distributed_to_consumption`).
//! * Views: `periodic` (one period's settlement) and `cumulative` (fiscal year to date).
//! * A settlement is reversed only while it is the latest and the stock it revalued has not
//!   moved or been repriced since; a period is settled after the previous ones; a single-level
//!   run after a multi-level run of the period is refused.

use super::{standing, MaterialsRecord};
use crate::engine::{account, decimals, determine, div, fiscal, material, mul, new_line, round_to, share, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use crate::valuation::{class_for, real_plant};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActualCosting {
    /// Plants settled; empty = every plant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plants: Vec<String>,
    /// Materials settled; empty = every standard-price material.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<String>,
    /// Credited with the differences the settlement takes over from the price-difference
    /// accounts (profit and loss).
    pub offset_account: String,
    /// Debited with the consumption's share of the differences.
    pub consumption_account: String,
    /// Closing stock stays at standard; its share of the differences is carried forward.
    #[serde(default)]
    pub keep_closing_stock_at_standard: bool,
    /// Differences that cannot be distributed go to consumption instead of being carried.
    #[serde(default)]
    pub not_distributed_to_consumption: bool,
    /// Differences passed on to a production order that is not delivered yet (multi-level).
    #[serde(default)]
    pub undelivered_orders: UndeliveredOrders,
    /// Balance-sheet account of the differences kept in work in process at actual; none =
    /// they stay on the offset account and are carried with the order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wip_account: Option<String>,
    /// Iteration of cyclic structures in a multi-level run (none = the defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycles: Option<CycleSettings>,
    /// Refuse a multi-level run with a cyclic structure instead of iterating it.
    #[serde(default)]
    pub refuse_cycles: bool,
    /// Differences passed on to a moving-price record (multi-level).
    #[serde(default)]
    pub moving_price_receivers: MovingReceivers,
}

/// What happens to a consumption share passed on to a moving-price record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MovingReceivers {
    /// The sender keeps it in its consumption: only actual-costing records receive
    /// (reference).
    #[default]
    Sender,
    /// The receiver's stock takes it by coverage, the rest goes to its price differences.
    Coverage,
}

impl ActualCosting {
    fn covers(&self, mat: &str, key: &str) -> bool {
        let p = real_plant(key);
        (self.plants.is_empty() || self.plants.iter().any(|x| x == p)) && (self.materials.is_empty() || self.materials.iter().any(|x| x == mat))
    }
}

/// Where the differences of an order not yet delivered go (multi-level).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UndeliveredOrders {
    /// Kept in work in process at actual until the order is delivered (reference).
    #[default]
    Wip,
    /// Passed on to the order's product at once.
    Product,
}

/// Iteration of cyclic structures.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleSettings {
    /// The iteration stops when no record's rolled-in amount changes by this much or more
    /// (company and group currency); default one smallest unit of the company currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Decimal>,
    /// Most passes (default 100); what the last pass still moves is not distributed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
}

/// Default most passes of a cyclic structure.
pub const MAX_ITERATIONS: u32 = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Single,
    Multi,
}

/// Settlement of the period that ends on `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActualRun {
    pub date: Date,
    #[serde(default)]
    pub level: Level,
}

/// Kind of a material-ledger movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    Receipt,
    Consumption,
    /// Issue into a production order or transfer to another record (passed on multi-level).
    PassedOn,
    /// Value only (price difference on stock, revaluation, earlier settlement).
    Value,
}

/// One line of the actual-cost ledger of a record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    pub document: String,
    pub date: Date,
    pub category: Category,
    pub quantity: Decimal,
    /// Quantity x standard price in force (company currency).
    pub standard: Decimal,
    /// Posted stock value (company, group currency).
    pub value: (Decimal, Decimal),
    pub price_difference: (Decimal, Decimal),
    pub exchange_difference: (Decimal, Decimal),
    /// Receiving record of a passed-on issue (material, valuation key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<(String, String)>,
}

/// Settlement of one record (company, group currency amounts).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settled {
    pub material: String,
    pub plant: String,
    pub standard_price: Decimal,
    pub beginning_quantity: Decimal,
    pub receipt_quantity: Decimal,
    pub consumption_quantity: Decimal,
    pub closing_quantity: Decimal,
    pub price_differences: (Decimal, Decimal),
    pub exchange_differences: (Decimal, Decimal),
    /// Carried from the previous settlement (not distributed, closing stock at standard).
    pub carried_in: (Decimal, Decimal),
    /// Already in stock at the period end or taken along by the period's issues.
    pub in_stock: (Decimal, Decimal),
    /// Passed on from other records (multi-level).
    pub rolled_in: (Decimal, Decimal),
    /// Passed on to other records (multi-level).
    pub rolled_out: (Decimal, Decimal),
    /// Share of consumption (issues and transfers out, including what is passed on).
    pub consumption: (Decimal, Decimal),
    /// Share of closing stock.
    pub closing: (Decimal, Decimal),
    pub not_distributed: (Decimal, Decimal),
    /// Carried to the next period.
    pub carried_out: (Decimal, Decimal),
    /// Periodic actual price (company currency per base unit).
    pub periodic_price: Decimal,
    /// What this document posted: stock, revaluation of consumption, offset (debit +).
    pub posted_stock: (Decimal, Decimal),
    pub posted_consumption: (Decimal, Decimal),
    pub posted_offset: (Decimal, Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActualRecord {
    pub fiscal_year: i32,
    pub period: u32,
    pub level: Level,
    /// Documents dated from `from` to `to` were settled.
    pub from: Date,
    pub to: Date,
    pub records: Vec<Settled>,
    /// Work in process at actual per production order (multi-level).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wip: Vec<OrderWip>,
    /// Passes made over cyclic structures (0: none).
    #[serde(default)]
    pub iterations: u32,
    /// Differences passed on to moving-price records (`moving_price_receivers: Coverage`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<Moved>,
}

/// Differences a moving-price record received in a multi-level run (company, group currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub material: String,
    pub plant: String,
    /// Quantity the differences belong to (transferred, or delivered by the order).
    pub quantity: Decimal,
    /// Passed on in the period.
    pub amount: (Decimal, Decimal),
    /// What this document posted, and the part of it the stock took by coverage.
    pub posted: (Decimal, Decimal),
    pub to_stock: (Decimal, Decimal),
}

/// Differences of a production order in work in process at actual (company, group currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderWip {
    pub order: String,
    /// Kept from the previous period.
    pub carried_in: (Decimal, Decimal),
    /// Passed on to the order in this period.
    pub added: (Decimal, Decimal),
    /// Passed on to the order's outputs (the order counts as delivered).
    pub released: (Decimal, Decimal),
    /// Kept for the next period.
    pub kept: (Decimal, Decimal),
    /// What this document posted to the work-in-process (or offset) account (debit +).
    pub posted: (Decimal, Decimal),
}

type Key = (String, String);
type Pair = (Decimal, Decimal);

/// Receiver of a passed-on consumption share.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Record(Key),
    Order(String),
}

/// Record of a valuation key: the area record under company-level valuation.
fn mapped(cfg: &Config, key: &str) -> String {
    match &cfg.materials_options.company_valuation {
        Some(cv) if cv.covers(key) => super::area::area_key(key),
        _ => key.to_string(),
    }
}

fn is_area(key: &str) -> bool {
    key.starts_with('*')
}

/// Records settled: in scope of the option, valuated, standard price (`key` is a real key).
fn in_scope(cfg: &Config, st: &State, s: &ActualCosting, mat: &str, key: &str) -> bool {
    s.covers(mat, key)
        && !crate::materials_nonval::is_non_valuated(cfg, mat)
        && material(cfg, mat).is_ok_and(|m| crate::valuation::price_control(cfg, st, m, mat, key) == PriceControl::Standard)
}

/// A real valuation key of a record (an area record: one of its plants with stock or a price).
fn real_key(cfg: &Config, st: &State, k: &Key) -> Option<String> {
    if !is_area(&k.1) {
        return Some(k.1.clone());
    }
    st.stock.keys().chain(st.prices.keys()).find(|(m, x)| *m == k.0 && mapped(cfg, x) == k.1).map(|(_, x)| x.clone())
}

/// Outputs of a production order with their weights: the product, and with co-products of
/// a planning order the header material and the co-products by their equivalence numbers.
fn outputs(cfg: &Config, st: &State, order: &str) -> Vec<(Key, String, Decimal)> {
    let Ok(p) = crate::controlling::production::prod(st, order) else { return Vec::new() };
    let (mat, real) = (p.order.material.clone(), p.order.plant.clone());
    let head = ((mat.clone(), mapped(cfg, &real)), real.clone(), Decimal::ONE);
    let Some(plan) = st.planning.orders.get(order) else { return vec![head] };
    let co: Vec<_> = plan.outputs.iter().filter(|o| o.co_product).collect();
    if co.is_empty() || plan.equivalence <= Decimal::ZERO || co.iter().any(|o| o.equivalence <= Decimal::ZERO) {
        return vec![head];
    }
    let mut v = vec![(head.0, head.1, plan.equivalence)];
    for o in co {
        v.push(((o.material.clone(), mapped(cfg, &real)), real.clone(), o.equivalence));
    }
    v
}

/// Split `a` by weights (the last takes what rounding leaves).
fn split(a: Pair, outs: &[(Key, Decimal)], dl: u32, dg: u32) -> R<Vec<(Key, Pair)>> {
    let w: Decimal = outs.iter().map(|o| o.1).sum();
    let mut rest = a;
    let mut v = Vec::new();
    for (i, (k, x)) in outs.iter().enumerate() {
        let p = if i + 1 == outs.len() { rest } else { (share(a.0, *x, w, dl)?, share(a.1, *x, w, dg)?) };
        rest = minus(rest, p);
        v.push((k.clone(), p));
    }
    Ok(v)
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

fn z(x: Decimal) -> Decimal {
    if x.is_zero() {
        Decimal::ZERO
    } else {
        x
    }
}

fn zp(p: Pair) -> Pair {
    (z(p.0), z(p.1))
}

fn plus(a: Pair, b: Pair) -> Pair {
    (a.0 + b.0, a.1 + b.1)
}

fn minus(a: Pair, b: Pair) -> Pair {
    (a.0 - b.0, a.1 - b.1)
}

fn is_zero(p: Pair) -> bool {
    p.0.is_zero() && p.1.is_zero()
}

fn settings(cfg: &Config) -> R<&ActualCosting> {
    cfg.materials_options.actual_costing.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "actual costing settings" })
}

fn record_of(d: &Document) -> Option<&ActualRecord> {
    d.materials.as_deref().and_then(|m| m.actual.as_ref())
}

/// Settlement documents in posting order (not reversed, not reversals).
fn settlements(st: &State) -> impl Iterator<Item = (&Document, &ActualRecord)> {
    standing(st).filter_map(|d| record_of(d).map(|r| (d, r)))
}

fn period_start(cfg: &Config, fy: i32, p: u32) -> R<Date> {
    let prev = if p > 1 {
        crate::gl::fiscal::period_end(cfg, fy, p - 1)
    } else {
        let y = fy.saturating_sub(1);
        crate::gl::fiscal::period_end(cfg, y, crate::gl::fiscal::last_period(cfg, y))
    };
    prev.map(|d| d.add_days(1)).ok_or_else(|| rule("actual costing", "the fiscal calendar has no end for the previous period"))
}

/// Data of one record gathered from the documents.
#[derive(Clone, Debug, Default)]
struct Data {
    std: Decimal,
    bq: Decimal,
    end: (Decimal, Decimal, Decimal),
    rq: Decimal,
    cnq: Decimal,
    /// Differences issues took along: in total and per receiver (quantity, amounts).
    k: Pair,
    into: BTreeMap<Target, (Decimal, Pair)>,
    pd: Pair,
    ed: Pair,
    moves: Vec<Movement>,
    active: bool,
    /// Quantity and values at the period end per valuation key (the plants of an area record).
    parts: BTreeMap<String, (Decimal, Decimal, Decimal)>,
}

/// Receiver of an outflow of record `k` in `doc`: the only other record receiving in the
/// document (transfer), else the production order on its offsetting line.
fn into_of(cfg: &Config, st: &State, doc: &Document, k: &Key) -> Option<Target> {
    let inflows: BTreeSet<Key> =
        doc.stock.iter().filter(|y| y.quantity > Decimal::ZERO).map(|y| (y.material.clone(), mapped(cfg, &y.plant))).filter(|y| y != k).collect();
    if inflows.len() == 1 {
        return inflows.into_iter().next().map(Target::Record);
    }
    if !inflows.is_empty() {
        return None;
    }
    let order = doc.lines.iter().filter(|l| l.role == LineRole::Offsetting).find_map(|l| l.controlling.as_ref()?.order.clone())?;
    crate::controlling::production::prod(st, &order).ok()?;
    Some(Target::Order(order))
}

/// Gather the records in scope from the documents dated up to `to`; the window `from..=to`
/// gives the period's movements. Settlement documents of `skip` (and their reversals) are left
/// out; earlier ones count as value changes of stock.
fn scan(cfg: &Config, st: &State, s: &ActualCosting, from: Date, to: Date, skip: Option<(i32, u32)>) -> R<BTreeMap<Key, Data>> {
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let skipped = |d: &Document| record_of(d).is_some_and(|r| Some((r.fiscal_year, r.period)) == skip);
    let mut out: BTreeMap<Key, Data> = BTreeMap::new();
    let initial = |out: &BTreeMap<Key, Data>, mat: &str, key: &str| -> Decimal {
        let p = real_plant(key);
        if p != key && !is_area(key) {
            if let Some(d) = out.get(&(mat.to_string(), p.to_string())) {
                return d.std;
            }
        }
        material(cfg, mat).ok().and_then(|m| m.standard_price).unwrap_or_default()
    };
    for n in &st.order {
        let Some(doc) = st.documents.get(n) else { continue };
        if doc.date > to || skipped(doc) || doc.reverses.as_ref().and_then(|o| st.documents.get(o)).is_some_and(skipped) {
            continue;
        }
        let settlement = record_of(doc).is_some() || doc.reverses.as_ref().and_then(|o| st.documents.get(o)).is_some_and(|o| record_of(o).is_some());
        let window = doc.date >= from;
        // Stock changes per record; the plants of an area record are taken together, so a
        // transfer inside the area is no movement.
        let mut deltas: Vec<(Key, Decimal, Decimal, Decimal)> = Vec::new();
        for x in doc.stock.iter().filter(|x| in_scope(cfg, st, s, &x.material, &x.plant)) {
            let k = (x.material.clone(), mapped(cfg, &x.plant));
            if !out.contains_key(&k) {
                let std = initial(&out, &k.0, &k.1);
                out.insert(k.clone(), Data { std, ..Data::default() });
            }
            if let Some(e) = out.get_mut(&k) {
                let p = e.parts.entry(x.plant.clone()).or_default();
                (p.0, p.1, p.2) = (p.0 + x.quantity, p.1 + x.local, p.2 + x.group);
            }
            match deltas.iter_mut().find(|d| d.0 == k).filter(|_| is_area(&k.1)) {
                Some(d) => (d.1, d.2, d.3) = (d.1 + x.quantity, d.2 + x.local, d.3 + x.group),
                None => deltas.push((k, x.quantity, x.local, x.group)),
            }
        }
        for (k, q, vl, vg) in deltas {
            if is_area(&k.1) && q.is_zero() && vl.is_zero() && vg.is_zero() {
                continue;
            }
            let Some(e) = out.get_mut(&k) else { continue };
            e.end.0 += q;
            e.end.1 += vl;
            e.end.2 += vg;
            if !window {
                e.bq += q;
                continue;
            }
            let standard = round_to(mul(q, e.std)?, dl);
            let mut m = Movement {
                document: doc.number.clone(),
                date: doc.date,
                category: Category::Value,
                quantity: q,
                standard,
                value: (vl, vg),
                price_difference: (Decimal::ZERO, Decimal::ZERO),
                exchange_difference: (Decimal::ZERO, Decimal::ZERO),
                into: None,
            };
            if !settlement {
                e.active = true;
            }
            if q > Decimal::ZERO {
                e.rq += q;
                m.category = Category::Receipt;
            } else if q < Decimal::ZERO {
                e.cnq -= q;
                // Differences the issue took along: issued value above standard.
                let kl = standard - vl;
                let kg = if vl.is_zero() { Decimal::ZERO } else { share(vg, kl, vl, dg)? };
                e.k = plus(e.k, (kl, kg));
                m.category = Category::Consumption;
                if let Some(t) = into_of(cfg, st, doc, &k) {
                    let i = e.into.entry(t.clone()).or_default();
                    i.0 -= q;
                    i.1 = plus(i.1, (kl, kg));
                    m.category = Category::PassedOn;
                    m.into = match t {
                        Target::Record(r) => Some(r),
                        Target::Order(o) => outputs(cfg, st, &o).into_iter().next().map(|x| x.0),
                    };
                }
            }
            e.moves.push(m);
        }
        if doc.date >= from && !settlement {
            for l in doc.lines.iter().filter(|l| matches!(l.role, LineRole::PriceDifference | LineRole::ExchangeDifference)) {
                let (Some(mat), Some(key)) = (&l.material, &l.plant) else { continue };
                if !in_scope(cfg, st, s, mat, key) {
                    continue;
                }
                let k = (mat.clone(), mapped(cfg, key));
                if !out.contains_key(&k) {
                    let std = initial(&out, &k.0, &k.1);
                    out.insert(k.clone(), Data { std, ..Data::default() });
                }
                let Some(e) = out.get_mut(&k) else { continue };
                e.active = true;
                let a = (l.local, l.group);
                let mut m = Movement {
                    document: doc.number.clone(),
                    date: doc.date,
                    category: Category::Value,
                    quantity: Decimal::ZERO,
                    standard: Decimal::ZERO,
                    value: (Decimal::ZERO, Decimal::ZERO),
                    price_difference: (Decimal::ZERO, Decimal::ZERO),
                    exchange_difference: (Decimal::ZERO, Decimal::ZERO),
                    into: None,
                };
                if l.role == LineRole::PriceDifference {
                    e.pd = plus(e.pd, a);
                    m.price_difference = a;
                } else {
                    e.ed = plus(e.ed, a);
                    m.exchange_difference = a;
                }
                // Shown on the movement of the same document when there is one.
                match e.moves.iter_mut().rev().find(|x| x.document == doc.number && x.quantity != Decimal::ZERO) {
                    Some(x) => {
                        x.price_difference = plus(x.price_difference, m.price_difference);
                        x.exchange_difference = plus(x.exchange_difference, m.exchange_difference);
                    }
                    None => e.moves.push(m),
                }
            }
        }
        for p in &doc.price_changes {
            let k = (p.material.clone(), mapped(cfg, &p.plant));
            out.entry(k).or_default().std = p.price;
        }
    }
    // Records created only by a price change, outside the scope, are dropped.
    out.retain(|(m, k), _| real_key(cfg, st, &(m.clone(), k.clone())).is_some_and(|r| in_scope(cfg, st, s, m, &r)));
    Ok(out)
}

/// Actual-cost ledger of a record: every movement dated `from..=to` at standard with its price
/// and exchange differences.
pub fn ledger(cfg: &Config, st: &State, mat: &str, key: &str, from: Date, to: Date) -> R<Vec<Movement>> {
    let s = settings(cfg)?;
    Ok(scan(cfg, st, s, from, to, None)?.remove(&(mat.to_string(), key.to_string())).map(|d| d.moves).unwrap_or_default())
}

/// Settlement of the record in a period (the latest document of that period).
pub fn periodic(st: &State, mat: &str, key: &str, fiscal_year: i32, period: u32) -> Option<Settled> {
    settlements(st)
        .filter(|(_, r)| r.fiscal_year == fiscal_year && r.period == period)
        .filter_map(|(_, r)| r.records.iter().find(|x| x.material == mat && x.plant == key))
        .last()
        .cloned()
}

/// Cumulative view of a record over the fiscal year up to `period`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cumulative {
    pub beginning_quantity: Decimal,
    pub receipt_quantity: Decimal,
    pub consumption_quantity: Decimal,
    pub closing_quantity: Decimal,
    /// Differences of the year (price, exchange, passed on to the record) plus those carried
    /// into its first settled period.
    pub differences: (Decimal, Decimal),
    pub consumption: (Decimal, Decimal),
    pub standard_price: Decimal,
    /// Standard + differences / (beginning quantity + receipts).
    pub actual_price: Decimal,
}

pub fn cumulative(cfg: &Config, st: &State, mat: &str, key: &str, fiscal_year: i32, period: u32) -> R<Option<Cumulative>> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut c = Cumulative::default();
    let mut first = true;
    for p in 1..=period {
        let Some(x) = periodic(st, mat, key, fiscal_year, p) else { continue };
        if first {
            c.beginning_quantity = x.beginning_quantity;
            c.differences = plus(x.carried_in, x.in_stock);
            first = false;
        }
        c.receipt_quantity += x.receipt_quantity;
        c.consumption_quantity += x.consumption_quantity;
        c.closing_quantity = x.closing_quantity;
        c.differences = plus(c.differences, plus(plus(x.price_differences, x.exchange_differences), x.rolled_in));
        c.consumption = plus(c.consumption, x.consumption);
        c.standard_price = x.standard_price;
    }
    if first {
        return Ok(None);
    }
    let q = c.beginning_quantity + c.receipt_quantity;
    c.actual_price = if q > Decimal::ZERO { round_to(c.standard_price + div(c.differences.0, q)?, dl) } else { c.standard_price };
    Ok(Some(c))
}

/// Distribute the differences of one record. `rolled_in` comes from records settled before.
fn settle_one(
    cfg: &Config,
    s: &ActualCosting,
    k: &Key,
    d: &Data,
    carried: Pair,
    rolled_in: Pair,
    scope: Option<&BTreeSet<Target>>,
) -> R<(Settled, BTreeMap<Target, Pair>)> {
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let std = d.std;
    let eq = d.end.0;
    let cq = d.bq + d.rq;
    let std_end = round_to(mul(eq, std)?, dl);
    let de_l = d.end.1 - std_end;
    let de_g = if d.end.1.is_zero() { d.end.2 } else { share(d.end.2, de_l, d.end.1, dg)? };
    let de = (de_l, de_g);
    let in_stock = plus(de, d.k);
    let taken = plus(plus(plus(d.pd, d.ed), carried), rolled_in);
    let cd = plus(in_stock, taken);
    let mut x = Settled {
        material: k.0.clone(),
        plant: k.1.clone(),
        standard_price: std,
        beginning_quantity: d.bq,
        receipt_quantity: d.rq,
        consumption_quantity: d.cnq,
        closing_quantity: eq,
        price_differences: zp(d.pd),
        exchange_differences: zp(d.ed),
        carried_in: zp(carried),
        in_stock: zp(in_stock),
        rolled_in: zp(rolled_in),
        periodic_price: std,
        ..Settled::default()
    };
    let mut out = BTreeMap::new();
    if cq <= Decimal::ZERO || eq < Decimal::ZERO {
        // Nothing to spread over: what is in stock stays, the rest is not distributed.
        x.not_distributed = zp(taken);
        x.consumption = zp(d.k);
        x.closing = zp(de);
        if s.not_distributed_to_consumption {
            x.posted_consumption = zp(taken);
            x.consumption = zp(plus(d.k, taken));
        } else {
            x.carried_out = zp(taken);
        }
        x.posted_offset = zp(minus((Decimal::ZERO, Decimal::ZERO), minus(plus(plus(d.pd, d.ed), carried), x.carried_out)));
        return Ok((x, out));
    }
    let mut closing = (share(cd.0, eq, cq, dl)?, share(cd.1, eq, cq, dg)?);
    if !s.keep_closing_stock_at_standard {
        // Closing stock never below zero value.
        if std_end + closing.0 < Decimal::ZERO {
            closing.0 = -std_end;
        }
        let g_after = d.end.2 + closing.1 - de.1;
        if g_after < Decimal::ZERO {
            closing.1 -= g_after;
        }
    }
    let cons = minus(cd, closing);
    // Consumption shares passed on (multi-level), by quantity.
    let mut passed = (Decimal::ZERO, Decimal::ZERO);
    let mut passed_k = (Decimal::ZERO, Decimal::ZERO);
    if let Some(scope) = scope.filter(|_| d.cnq > Decimal::ZERO) {
        for (t, (q, kk)) in &d.into {
            if !scope.contains(t) {
                continue;
            }
            let c = (share(cons.0, *q, d.cnq, dl)?, share(cons.1, *q, d.cnq, dg)?);
            let r = minus(c, *kk);
            passed = plus(passed, c);
            passed_k = plus(passed_k, *kk);
            if !is_zero(r) {
                out.insert(t.clone(), zp(r));
            }
        }
    }
    x.consumption = zp(cons);
    x.closing = zp(closing);
    x.rolled_out = zp(minus(passed, passed_k));
    x.periodic_price = round_to(std + div(cd.0, cq)?, dl);
    let (stock, carried_out) = if s.keep_closing_stock_at_standard {
        (minus((Decimal::ZERO, Decimal::ZERO), de), closing)
    } else {
        (minus(closing, de), (Decimal::ZERO, Decimal::ZERO))
    };
    x.carried_out = zp(carried_out);
    x.posted_stock = zp(stock);
    x.posted_consumption = zp(minus(minus(cons, passed), minus(d.k, passed_k)));
    x.posted_offset = zp(minus(carried_out, plus(plus(d.pd, d.ed), carried)));
    Ok((x, out))
}

/// A production order receiving consumption shares in a multi-level run.
#[derive(Clone, Debug, Default)]
struct OrderInfo {
    /// The order counts as delivered (or `undelivered_orders: Product`): what it receives goes
    /// on to its outputs; else it stays in work in process.
    release: bool,
    /// Settled outputs and moving-price outputs (coverage) with their weights.
    outputs: Vec<(Key, Decimal)>,
}

/// Where the passed-on amounts of a pass went.
#[derive(Clone, Debug, Default)]
struct Routed {
    rolled: BTreeMap<Key, Pair>,
    /// Passed on to an order in the period (kept or released).
    added: BTreeMap<String, Pair>,
    /// Received by moving-price records (stock by coverage).
    moving: BTreeMap<Key, Pair>,
}

impl Routed {
    fn give(&mut self, keys: &BTreeSet<Key>, k: &Key, a: Pair) {
        let e = if keys.contains(k) { self.rolled.entry(k.clone()).or_default() } else { self.moving.entry(k.clone()).or_default() };
        *e = plus(*e, a);
    }

    fn route(&mut self, out: BTreeMap<Target, Pair>, keys: &BTreeSet<Key>, orders: &BTreeMap<String, OrderInfo>, dl: u32, dg: u32) -> R<()> {
        for (t, a) in out {
            match t {
                Target::Record(k) => self.give(keys, &k, a),
                Target::Order(o) => {
                    let Some(info) = orders.get(&o) else { continue };
                    let e = self.added.entry(o).or_default();
                    *e = plus(*e, a);
                    if info.release {
                        for (k, part) in split(a, &info.outputs, dl, dg)? {
                            self.give(keys, &k, part);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// A moving-price record that can take passed-on differences by coverage.
fn moving_receiver(cfg: &Config, st: &State, s: &ActualCosting, k: &Key) -> bool {
    s.moving_price_receivers == MovingReceivers::Coverage
        && !is_area(&k.1)
        && !crate::materials_nonval::is_non_valuated(cfg, &k.0)
        && material(cfg, &k.0).is_ok_and(|m| crate::valuation::price_control(cfg, st, m, &k.0, &k.1) == PriceControl::Moving)
}

pub(crate) fn run(cfg: &Config, st: &State, r: &ActualRun) -> R<Draft> {
    let s = settings(cfg)?;
    account(cfg, &s.offset_account)?;
    account(cfg, &s.consumption_account)?;
    if let Some(w) = &s.wip_account {
        account(cfg, w)?;
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let (fy, p) = fiscal(cfg, r.date)?;
    if crate::gl::fiscal::period_end(cfg, fy, p) != Some(r.date) {
        return Err(rule("actual costing", "the settlement is dated the last day of a period"));
    }
    // Order of periods and levels.
    let mut previous: Option<(i32, u32, Date)> = None;
    let mut baseline: BTreeMap<Key, (Pair, Pair, Pair)> = BTreeMap::new();
    let mut carried: BTreeMap<Key, Pair> = BTreeMap::new();
    let mut wip_carried: BTreeMap<String, Pair> = BTreeMap::new();
    let mut wip_baseline: BTreeMap<String, Pair> = BTreeMap::new();
    let mut moved_baseline: BTreeMap<Key, Pair> = BTreeMap::new();
    let mut done_level: Option<Level> = None;
    for (_, a) in settlements(st) {
        let at = (a.fiscal_year, a.period);
        if at > (fy, p) {
            return Err(rule("actual costing", "a later period is settled: reverse its settlement first"));
        }
        if at == (fy, p) {
            done_level = done_level.max(Some(a.level));
            for x in &a.records {
                let b = baseline.entry((x.material.clone(), x.plant.clone())).or_default();
                b.0 = plus(b.0, x.posted_stock);
                b.1 = plus(b.1, x.posted_consumption);
                b.2 = plus(b.2, x.posted_offset);
            }
            for w in &a.wip {
                let b = wip_baseline.entry(w.order.clone()).or_default();
                *b = plus(*b, w.posted);
            }
            for m in &a.moved {
                let b = moved_baseline.entry((m.material.clone(), m.plant.clone())).or_default();
                *b = plus(*b, m.posted);
            }
        } else if previous.is_none_or(|(y, q, _)| (y, q) <= at) {
            if previous.is_none_or(|(y, q, _)| (y, q) < at) {
                carried.clear();
                wip_carried.clear();
            }
            previous = Some((a.fiscal_year, a.period, a.to));
            for x in &a.records {
                carried.insert((x.material.clone(), x.plant.clone()), x.carried_out);
            }
            for w in &a.wip {
                wip_carried.insert(w.order.clone(), w.kept);
            }
        }
    }
    if done_level == Some(Level::Multi) && r.level == Level::Single {
        return Err(rule("actual costing", "the period is settled multi-level: reverse that settlement first"));
    }
    let from = match previous {
        Some((_, _, to)) => to.add_days(1),
        None => period_start(cfg, fy, p)?,
    };
    let mut data = scan(cfg, st, s, from, r.date, Some((fy, p)))?;
    let standard_of = |k: &Key| -> R<Option<Decimal>> {
        match real_key(cfg, st, k) {
            Some(x) => crate::engine::standard_price(cfg, st, &k.0, &x),
            None => Ok(None),
        }
    };
    // Records with differences carried but no movement since.
    for k in carried.iter().filter(|(_, c)| !is_zero(**c)).map(|(k, _)| k) {
        if !data.contains_key(k) && s.covers(&k.0, real_key(cfg, st, k).as_deref().unwrap_or(&k.1)) {
            if let Some(std) = standard_of(k)? {
                data.insert(k.clone(), Data { std, ..Data::default() });
            }
        }
    }
    let mut keys: BTreeSet<Key> = data.iter().filter(|(_, d)| d.active).map(|(k, _)| k.clone()).collect();
    keys.extend(carried.iter().filter(|(k, c)| !is_zero(**c) && data.contains_key(*k)).map(|(k, _)| k.clone()));
    keys.extend(baseline.keys().filter(|k| data.contains_key(*k)).cloned());
    let multi = r.level == Level::Multi;
    // Production orders receiving shares (multi-level) and the work in process they carry.
    let mut orders: BTreeMap<String, OrderInfo> = BTreeMap::new();
    if multi {
        let mut ids: BTreeSet<String> = wip_carried.iter().filter(|(_, c)| !is_zero(**c)).map(|(o, _)| o.clone()).collect();
        for k in &keys {
            for t in data.get(k).into_iter().flat_map(|d| d.into.keys()) {
                if let Target::Order(o) = t {
                    ids.insert(o.clone());
                }
            }
        }
        for o in ids {
            let Ok(po) = crate::controlling::production::prod(st, &o) else { continue };
            let release = s.undelivered_orders == UndeliveredOrders::Product || crate::controlling::production::delivered(po, st);
            let mut info = OrderInfo { release, outputs: Vec::new() };
            for (k, real, w) in outputs(cfg, st, &o) {
                if in_scope(cfg, st, s, &k.0, &real) {
                    if !data.contains_key(&k) {
                        if let Some(std) = standard_of(&k)? {
                            data.insert(k.clone(), Data { std, ..Data::default() });
                        }
                    }
                    if data.contains_key(&k) {
                        if release {
                            keys.insert(k.clone());
                        }
                        info.outputs.push((k, w));
                    }
                } else if moving_receiver(cfg, st, s, &k) {
                    info.outputs.push((k, w));
                }
            }
            if !info.outputs.is_empty() {
                orders.insert(o, info);
            }
        }
    }
    let receives = |t: &Target| match t {
        Target::Record(k) => keys.contains(k) || moving_receiver(cfg, st, s, k),
        Target::Order(o) => orders.contains_key(o),
    };
    let pass: BTreeSet<Target> =
        keys.iter().flat_map(|k| data.get(k).into_iter().flat_map(|d| d.into.keys())).filter(|t| receives(t)).cloned().collect();
    // Records a record passes on to (directly or through a delivered order).
    let next = |k: &Key| -> Vec<Key> {
        let mut v = Vec::new();
        for t in data.get(k).into_iter().flat_map(|d| d.into.keys()).filter(|t| pass.contains(*t)) {
            match t {
                Target::Record(x) => v.push(x.clone()),
                Target::Order(o) => {
                    if let Some(i) = orders.get(o).filter(|i| i.release) {
                        v.extend(i.outputs.iter().map(|x| x.0.clone()));
                    }
                }
            }
        }
        v.retain(|x| keys.contains(x));
        v
    };
    // Settlement order: a record after every record passing differences on to it; records in
    // cyclic structures (and above them) are left for the iteration.
    let mut order: Vec<Key> = Vec::new();
    let mut cyclic: Vec<Key> = Vec::new();
    if multi {
        let mut waiting: BTreeMap<Key, usize> = keys.iter().map(|k| (k.clone(), 0)).collect();
        for k in &keys {
            for t in next(k) {
                if let Some(n) = waiting.get_mut(&t) {
                    *n += 1;
                }
            }
        }
        let mut ready: Vec<Key> = waiting.iter().filter(|(_, n)| **n == 0).map(|(k, _)| k.clone()).collect();
        while let Some(k) = ready.pop() {
            for t in next(&k) {
                if let Some(n) = waiting.get_mut(&t) {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(t.clone());
                    }
                }
            }
            order.push(k);
        }
        cyclic = keys.iter().filter(|k| !order.contains(k)).cloned().collect();
        if !cyclic.is_empty() && s.refuse_cycles {
            return Err(rule("actual costing", "cyclic production or transfer structure in the period: settle single-level"));
        }
    } else {
        order = keys.iter().cloned().collect();
    }
    let scope = multi.then_some(&pass);
    let mut routed = Routed::default();
    // Work in process of delivered orders goes on to their outputs.
    for (o, info) in orders.iter().filter(|(_, i)| i.release) {
        let c = wip_carried.get(o).copied().unwrap_or_default();
        if !is_zero(c) {
            for (k, part) in split(c, &info.outputs, dl, dg)? {
                routed.give(&keys, &k, part);
            }
        }
    }
    let mut results: Vec<Settled> = Vec::new();
    for k in &order {
        let Some(d) = data.get(k) else { continue };
        let rin = routed.rolled.get(k).copied().unwrap_or_default();
        let (x, out) = settle_one(cfg, s, k, d, carried.get(k).copied().unwrap_or_default(), rin, scope)?;
        routed.route(out, &keys, &orders, dl, dg)?;
        results.push(x);
    }
    // Cyclic structures: passes over their records until the amounts rolled in settle down.
    let mut iterations = 0u32;
    if !cyclic.is_empty() {
        let cs = s.cycles.clone().unwrap_or_default();
        let threshold = cs.threshold.unwrap_or_else(|| Decimal::new(1, dl));
        let max = cs.max_iterations.unwrap_or(MAX_ITERATIONS).max(1);
        let base = routed.clone();
        let mut est: BTreeMap<Key, Pair> = cyclic.iter().map(|k| (k.clone(), base.rolled.get(k).copied().unwrap_or_default())).collect();
        loop {
            iterations += 1;
            let mut now = base.clone();
            let mut pass_results = Vec::new();
            for k in &cyclic {
                let Some(d) = data.get(k) else { continue };
                let rin = est.get(k).copied().unwrap_or_default();
                let (x, out) = settle_one(cfg, s, k, d, carried.get(k).copied().unwrap_or_default(), rin, scope)?;
                now.route(out, &keys, &orders, dl, dg)?;
                pass_results.push(x);
            }
            let diff = |k: &Key| minus(now.rolled.get(k).copied().unwrap_or_default(), est.get(k).copied().unwrap_or_default());
            let change = cyclic.iter().map(&diff).map(|a| a.0.abs().max(a.1.abs())).max().unwrap_or_default();
            if change < threshold || iterations >= max {
                // What the last pass still moves is not distributed.
                for x in &mut pass_results {
                    let res = zp(diff(&(x.material.clone(), x.plant.clone())));
                    if is_zero(res) {
                        continue;
                    }
                    x.not_distributed = zp(plus(x.not_distributed, res));
                    if s.not_distributed_to_consumption {
                        x.consumption = zp(plus(x.consumption, res));
                        x.posted_consumption = zp(plus(x.posted_consumption, res));
                    } else {
                        x.carried_out = zp(plus(x.carried_out, res));
                        x.posted_offset = zp(plus(x.posted_offset, res));
                    }
                }
                results.extend(pass_results);
                routed = now;
                break;
            }
            est = cyclic.iter().map(|k| (k.clone(), now.rolled.get(k).copied().unwrap_or_default())).collect();
        }
    }
    let mut records = Vec::new();
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    let tag = format!("ACT {fy}/{p:02}");
    let mk = |role: LineRole, acc: String, k: &Key, a: Pair| {
        let mut l = new_line(role, acc);
        l.material = Some(k.0.clone());
        l.plant = Some(k.1.clone());
        l.assignment = Some(tag.clone());
        (l.doc, l.local, l.group) = (a.0, a.0, a.1);
        l
    };
    let mut changed = false;
    for mut x in results {
        let k = (x.material.clone(), x.plant.clone());
        let Some(d) = data.get(&k) else { continue };
        let b = baseline.get(&k).copied().unwrap_or_default();
        let (ps, pc, po) = (zp(minus(x.posted_stock, b.0)), zp(minus(x.posted_consumption, b.1)), zp(minus(x.posted_offset, b.2)));
        (x.posted_stock, x.posted_consumption, x.posted_offset) = (ps, pc, po);
        if !is_zero(ps) {
            for (real, a) in stock_parts(d, &k, ps, dl, dg)? {
                if is_zero(a) {
                    continue;
                }
                let class = class_for(cfg, &k.0, Some(&real))?;
                lines.push(mk(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?, &(k.0.clone(), real.clone()), a));
                stock.push(StockDelta { material: k.0.clone(), plant: real, quantity: Decimal::ZERO, local: a.0, group: a.1 });
            }
        }
        if !is_zero(pc) {
            lines.push(mk(LineRole::Offsetting, s.consumption_account.clone(), &k, pc));
        }
        if !is_zero(po) {
            lines.push(mk(LineRole::Offsetting, s.offset_account.clone(), &k, po));
        }
        changed |= !is_zero(ps) || !is_zero(pc) || !is_zero(po);
        records.push(x);
    }
    // Work in process at actual per order.
    let mut wip = Vec::new();
    let ids: BTreeSet<String> = orders.keys().chain(wip_carried.keys()).chain(wip_baseline.keys()).cloned().collect();
    for o in ids {
        let c = wip_carried.get(&o).copied().unwrap_or_default();
        let a = routed.added.get(&o).copied().unwrap_or_default();
        let release = orders.get(&o).is_some_and(|i| i.release);
        let (released, kept) = if release { (plus(c, a), (Decimal::ZERO, Decimal::ZERO)) } else { ((Decimal::ZERO, Decimal::ZERO), plus(c, a)) };
        let posted = zp(minus(minus(kept, c), wip_baseline.get(&o).copied().unwrap_or_default()));
        if !is_zero(posted) {
            let mut l = new_line(LineRole::Offsetting, s.wip_account.clone().unwrap_or_else(|| s.offset_account.clone()));
            l.assignment = Some(tag.clone());
            l.text = Some(format!("Work in process at actual {o}"));
            (l.doc, l.local, l.group) = (posted.0, posted.0, posted.1);
            lines.push(l);
            changed = true;
        }
        if is_zero(c) && is_zero(a) && is_zero(posted) {
            continue;
        }
        wip.push(OrderWip { order: o, carried_in: zp(c), added: zp(a), released: zp(released), kept: zp(kept), posted });
    }
    // Moving-price receivers: their stock takes the differences by coverage, the rest goes to
    // their price differences (`valuation::variance_to_stock`, the rule of production variances).
    let mut moved = Vec::new();
    for (k, a) in &routed.moving {
        let delta = zp(minus(*a, moved_baseline.get(k).copied().unwrap_or_default()));
        let mut q = Decimal::ZERO;
        for sd in data.iter().filter(|(sk, _)| keys.contains(*sk)).map(|(_, d)| d) {
            q += sd.into.get(&Target::Record(k.clone())).map(|x| x.0).unwrap_or_default();
        }
        for (o, i) in &orders {
            if i.release && i.outputs.iter().any(|x| &x.0 == k) {
                q += received_from(st, o, &k.0);
            }
        }
        let mut m = Moved { material: k.0.clone(), plant: k.1.clone(), quantity: q, amount: zp(*a), ..Moved::default() };
        if !is_zero(delta) {
            let amt = crate::logistics::Amt { doc: delta.0, local: delta.0, group: delta.1 };
            let to_stock = crate::valuation::variance_to_stock(cfg, st, &k.0, &k.1, amt, q, &cfg.local_currency)?;
            let rest = amt - to_stock;
            if !to_stock.is_zero() {
                let mut l = crate::valuation::stock_line(cfg, &k.0, &k.1, Decimal::ZERO, to_stock)?;
                l.quantity = None;
                l.assignment = Some(tag.clone());
                lines.push(l);
                stock.push(crate::valuation::delta(&k.0, &k.1, Decimal::ZERO, to_stock));
            }
            if !rest.is_zero() {
                let class = class_for(cfg, &k.0, Some(&k.1))?;
                let mut l = mk(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?, k, (rest.local, rest.group));
                l.doc = rest.local;
                lines.push(l);
            }
            m.to_stock = zp((to_stock.local, to_stock.group));
            m.posted = delta;
            changed = true;
        }
        moved.push(m);
    }
    if !changed {
        return Err(Rejection::NothingToChange);
    }
    let rec = ActualRecord { fiscal_year: fy, period: p, level: r.level, from, to: r.date, records, wip, iterations, moved };
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Actual costing {} settlement {fy}/{p:02}", if multi { "multi-level" } else { "single-level" }),
        lines,
        stock,
        materials: Some(Box::new(MaterialsRecord { actual: Some(rec), ..MaterialsRecord::default() })),
        ..Draft::default()
    })
}

/// Quantity of `mat` an order delivered: the product's delivered quantity, a co-product's
/// received quantity.
fn received_from(st: &State, order: &str, mat: &str) -> Decimal {
    match crate::controlling::production::prod(st, order) {
        Ok(p) if p.order.material == mat => p.delivered,
        _ => st.planning.orders.get(order).and_then(|x| x.received.get(mat).copied()).unwrap_or_default(),
    }
}

/// The stock revaluation of a record per valuation key: an area record spreads it over its
/// plants by closing quantity (all of the value when nothing is left).
fn stock_parts(d: &Data, k: &Key, a: Pair, dl: u32, dg: u32) -> R<Vec<(String, Pair)>> {
    if !is_area(&k.1) {
        return Ok(vec![(k.1.clone(), a)]);
    }
    let parts: Vec<(&String, &(Decimal, Decimal, Decimal))> =
        d.parts.iter().filter(|(_, p)| !(p.0.is_zero() && p.1.is_zero() && p.2.is_zero())).collect();
    let q: Decimal = parts.iter().map(|(_, p)| p.0).sum();
    let mut out = Vec::new();
    let mut rest = a;
    for (i, (key, x)) in parts.iter().enumerate() {
        let v = if i + 1 == parts.len() {
            rest
        } else if q > Decimal::ZERO {
            (share(a.0, x.0, q, dl)?, share(a.1, x.0, q, dg)?)
        } else {
            (-x.1, -x.2)
        };
        rest = minus(rest, v);
        out.push(((*key).clone(), v));
    }
    if parts.is_empty() {
        return Err(rule(&k.0, "actual costing: no plant of the depreciation book holds the record"));
    }
    Ok(out)
}

/// A settlement is reversed only while no later settlement stands, and while the stock it
/// revalued has not moved or been repriced since (later movements took part of the revaluation
/// along; a price change took it into the new standard value).
pub(crate) fn reversal_allowed(st: &State, orig: &Document) -> R<()> {
    let Some(rec) = record_of(orig) else { return Ok(()) };
    let revalued: BTreeSet<(&str, &str)> = rec
        .records
        .iter()
        .filter(|x| !(x.posted_stock.0.is_zero() && x.posted_stock.1.is_zero()))
        .map(|x| (x.material.as_str(), x.plant.as_str()))
        .collect();
    let touched = |d: &Document| {
        d.price_changes.iter().any(|p| revalued.contains(&(p.material.as_str(), p.plant.as_str())))
            || d.stock.iter().any(|x| revalued.contains(&(x.material.as_str(), x.plant.as_str())))
    };
    if standing(st).skip_while(|d| d.number != orig.number).skip(1).any(touched) {
        return Err(Rejection::ReversalBlocked {
            document: orig.number.clone(),
            reason: "the stock the settlement revalued has moved or been repriced since",
        });
    }
    let mut after = false;
    for (d, _) in settlements(st) {
        if after {
            return Err(Rejection::ReversalBlocked {
                document: orig.number.clone(),
                reason: "a later actual-costing settlement stands: reverse it first",
            });
        }
        after = d.number == orig.number;
    }
    Ok(())
}

/// The reversal of a settlement mirrors it exactly: no standard-price adjustment of the stock.
pub(crate) fn reversal(orig: &Document, d: &mut Draft) {
    if record_of(orig).is_none() {
        return;
    }
    d.lines.retain(|l| l.assignment.as_deref().is_some_and(|a| a.starts_with("ACT ")));
    d.stock = orig.stock.iter().map(|x| StockDelta { quantity: z(-x.quantity), local: z(-x.local), group: z(-x.group), ..x.clone() }).collect();
}
