//! Live cost-flow valuation with cost layers (the materials spec MAT-093, MAT-094, MAT-166 to
//! MAT-180): FIFO and LIFO perpetual valuation of moving-price materials, next to the moving
//! average and the standard price. IAS 2 allows FIFO as a cost formula for
//! interchangeable items; LIFO is not allowed under IAS 2 but is used under other frameworks
//! (US GAAP, tax valuations), so it is offered as a configurable method like the rest.
//!
//! * Option `materials_options.cost_flow`, off by default: every material keeps the moving
//!   average or standard price, exactly as before. With the option, a method is set per
//!   valuation category and may be overridden per material (`MovingAverage` takes a material of a
//!   FIFO class back to the moving average).
//! * Each valuation record (material, valuation key) of a FIFO or LIFO material holds cost
//!   layers. Every receipt (a stock increase of a movement: order receipt, receipt without
//!   order, production receipt, customer return, transfer in, physical inventory gain) opens a
//!   layer with its quantity and its value in company and group currency. The layers of a
//!   record always add up to the record's stock (quantity and both values), so the stock
//!   accounts keep equalling the stock value.
//! * Every issue (a stock decrease: consumption, scrapping, delivery, production issue,
//!   transfer out, physical inventory loss, return to the vendor) takes its quantity from the
//!   oldest layers (FIFO) or the newest (LIFO), each layer at its own value per unit; the
//!   last unit of a layer takes the layer's rest, so no residue is left. The module that built
//!   the posting valued the issue at the moving average; the difference to the layer value
//!   is moved in the same document between the record's stock line and the line that took
//!   the issue's value (the consumption, offsetting or cost line; for a transfer the
//!   receiving record, at a standard-price receiver its price difference; else a price
//!   difference line). Cost objects, profit centres and segments are derived from those lines
//!   afterwards, so they see the layer value.
//! * A return to the vendor takes the layers of its own order first (the original layer),
//!   the rest by the method. A transfer to another record of a layered material (plant to
//!   plant, material to material) brings the layers it took, each keeping its receipt date.
//!   A customer return valued at the original issue (by reference) opens a layer at that
//!   cost.
//! * A value change without quantity: a difference of an invoice (or credit memo, subsequent
//!   debit or credit) against an order goes to the layers of that order's receipts for the
//!   part of the invoiced quantity still on hand in them (invoiced quantity covered by their
//!   remaining quantity; for a subsequent debit or credit, remaining / received quantity); the
//!   part whose goods were consumed goes to price differences (default) or, by setting, to
//!   the consumption account of the valuation category. Any other value change (material debit or
//!   credit) is spread over all layers by quantity; without stock it goes to price
//!   differences.
//! * Layers are ordered by receipt date, then posting order: a back-dated receipt queues by
//!   its date. Issues are costed when posted (perpetual); a back-dated issue does not re-cost
//!   issues posted before it. A back-posting into the previous material period takes the
//!   layers as they are; the previous-period price (MAT-106) does not apply to layered
//!   materials.
//! * Negative stock is refused for layered materials, even where the plant allows negative
//!   stock (an issue needs layers to take its cost from).
//! * A price change is refused (a layered material has no price to set); the standard price,
//!   company-level valuation and layered methods exclude each other.
//! * A material switched to a layered method with stock on hand gets one opening layer (its
//!   stock at its value) with the first movement after the switch.
//! * What a document did to the layers is stored on it (`MaterialsRecord::layers`, one event
//!   per layer touched); the state's layers are the sum of the events of all documents, and
//!   `check::audit` re-derives them. A reversal posts the exact mirror of the events: it
//!   restores the layers it took (at their place in the queue) and removes the ones it
//!   opened. It is refused when a later document consumed or revalued a layer of the
//!   document (reverse that one first); an invoice reversal of a layered material mirrors
//!   the invoice instead of re-splitting it by today's coverage (MAT-137 keeps applying to
//!   the moving average).
//! * Specific identification (`SpecificLot`, `SpecificSerial`; MAT-096, MAT-190 to MAT-199):
//!   the material must be batch-valued, so every lot or serial number is a valuation record
//!   of its own (`P1#<lot>`) and every movement names it (a movement without it is refused);
//!   its layers are the lot's receipts, taken oldest first. Each issue thus costs exactly the
//!   lot or serial number it names; invoice differences, returns to the vendor, transfers,
//!   customer returns and reversals work as for FIFO. A serial number holds at most one unit
//!   and moves in whole units.
//! * A delivery whose cost of sales is deferred (revenue recognition) records the layer value
//!   as the deferred cost of its items, so the release moves exactly what the delivery
//!   deferred.
//! * The periodic weighted average (`PeriodicAverage`) keeps no layers: `materials_ext::wavg`.
//! * The periodic LIFO reserve (MAT-094, `materials_ext::lifo`) and the FIFO balance-sheet comparison
//!   (MAT-093) stay available: they read the book value, which for a layered material is the
//!   value of its layers.

use crate::engine::{decimals, determine, div, mul, new_line, round_to, share, standard_price, Draft};
use crate::logistics::{flip, Amt, R};
use crate::model::*;
use crate::state::State;
use crate::valuation::{class_for, pd_line, real_plant, stock_line};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Valuation record: material and valuation key (plant, with a suffix for split or object
/// stock).
pub type RecordKey = (String, String);

/// Valuation method of a material.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostFlow {
    /// Moving average (perpetual weighted average) or standard price, by the price control.
    #[default]
    MovingAverage,
    /// First in, first out: issues take the oldest layers.
    Fifo,
    /// Last in, first out: issues take the newest layers.
    Lifo,
    /// Periodic weighted average (`materials_ext::wavg`): issues post at the moving average and are
    /// trued up to the period's average at the period close.
    PeriodicAverage,
    /// Specific identification by lot: every lot (batch) is a valuation type of its own
    /// (batch valuation) and every movement names it; its receipts keep their own cost.
    SpecificLot,
    /// Specific identification by serial number: as by lot, each serial number one unit.
    SpecificSerial,
}

/// Where the part of an invoice difference whose goods were already consumed goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsumedDifference {
    /// Price differences of the valuation category (the reference's treatment of the part of a
    /// difference not covered by stock).
    #[default]
    PriceDifference,
    /// Consumption account of the valuation category.
    Consumption,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostFlowSettings {
    /// Method per valuation category.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<String, CostFlow>,
    /// Method per material (overrides its valuation category).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub materials: BTreeMap<String, CostFlow>,
    #[serde(default)]
    pub consumed_difference: ConsumedDifference,
    /// First day of the periodic weighted average per material or valuation category (the
    /// material's own entry first; `materials_ext::wavg`). The first settlement of a valuation record
    /// needs every earlier period with issues settled; issues dated before this day were
    /// valued by the method before and need no settlement. Absent: every issue counts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub periodic_start: BTreeMap<String, Date>,
}

/// Place of a layer in the queue: receipt date, then the position of the receiving document
/// in the posting order and the receipt within it. The opening layer of a record switched to
/// a layered method with stock on hand comes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LayerId {
    pub date: Date,
    pub seq: u64,
    pub n: u32,
}

/// A cost layer: what is left of one receipt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    /// Order line of the receipt (receipts against an order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po: Option<String>,
    /// Quantity received into the layer.
    pub received: Decimal,
    pub quantity: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

/// Change of one layer by one document (quantity and values signed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerEvent {
    pub material: String,
    pub key: String,
    pub layer: LayerId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po: Option<String>,
    pub received: Decimal,
    pub quantity: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    /// The stock on hand when the record was switched to a layered method (no movement of
    /// the document).
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub opening: bool,
}

/// Layers per valuation record (from the documents' events).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerState {
    pub records: BTreeMap<RecordKey, BTreeMap<LayerId, Layer>>,
}

impl LayerState {
    pub fn apply(&mut self, d: &Document) {
        let Some(rec) = d.materials.as_deref() else { return };
        for e in &rec.layers {
            self.event(e);
        }
    }

    fn event(&mut self, e: &LayerEvent) {
        let key = (e.material.clone(), e.key.clone());
        let r = self.records.entry(key.clone()).or_default();
        let l = r.entry(e.layer).or_insert_with(|| Layer { po: e.po.clone(), received: e.received, ..Layer::default() });
        l.quantity += e.quantity;
        l.local += e.local;
        l.group += e.group;
        if l.quantity.is_zero() && l.local.is_zero() && l.group.is_zero() {
            r.remove(&e.layer);
        }
        if r.is_empty() {
            self.records.remove(&key);
        }
    }

    /// Layers of a record, oldest first.
    pub fn of(&self, mat: &str, key: &str) -> Option<&BTreeMap<LayerId, Layer>> {
        self.records.get(&(mat.to_string(), key.to_string()))
    }
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

/// Without a negative zero (it would not survive a JSON round trip of the document).
fn z(x: Decimal) -> Decimal {
    if x.is_zero() {
        Decimal::ZERO
    } else {
        x
    }
}

/// Method of a material: its own, else its valuation category's, else the moving average.
pub fn method(cfg: &Config, mat: &str) -> CostFlow {
    let Some(s) = &cfg.materials_options.cost_flow else { return CostFlow::MovingAverage };
    if let Some(m) = s.materials.get(mat) {
        return *m;
    }
    cfg.materials.get(mat).and_then(|m| s.classes.get(&m.valuation_class)).copied().unwrap_or_default()
}

/// The material keeps cost layers (FIFO, LIFO or specific identification, valuated).
pub fn layered(cfg: &Config, mat: &str) -> bool {
    matches!(method(cfg, mat), CostFlow::Fifo | CostFlow::Lifo | CostFlow::SpecificLot | CostFlow::SpecificSerial)
        && !crate::materials_nonval::is_non_valuated(cfg, mat)
}

/// Specific identification (by lot or serial number).
pub fn specific(cfg: &Config, mat: &str) -> bool {
    matches!(method(cfg, mat), CostFlow::SpecificLot | CostFlow::SpecificSerial)
}

fn guard(cfg: &Config, st: &State, mat: &str, key: &str) -> R<()> {
    if standard_price(cfg, st, mat, key)?.is_some() {
        return Err(rule(mat, "a cost-flow method needs moving price control"));
    }
    if cfg.materials_options.company_valuation.as_ref().is_some_and(|cv| cv.covers(key)) {
        return Err(rule(mat, "cost layers are kept per plant: company-level valuation does not apply"));
    }
    if specific(cfg, mat) {
        if !cfg.inventory.split.get(mat).is_some_and(|s| s.batch) {
            return Err(rule(mat, "specific identification needs batch valuation: every lot or serial number its own valuation type"));
        }
        if crate::valuation::valuation_type(key).is_none() {
            return Err(rule(key, "specific identification: name the lot or serial number"));
        }
    }
    Ok(())
}

fn total(ls: &BTreeMap<LayerId, Layer>) -> (Decimal, Decimal, Decimal) {
    ls.values().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.quantity, a.1 + l.local, a.2 + l.group))
}

/// What an issue took from one layer.
#[derive(Clone)]
struct Part {
    date: Date,
    quantity: Decimal,
    local: Decimal,
    group: Decimal,
}

/// The receiving record of a transfer: another record's receipt of the same quantity with a
/// stock line in the draft.
fn receiver_of(d: &Draft, i: usize) -> Option<usize> {
    let x = d.stock.get(i)?;
    d.stock.iter().enumerate().position(|(j, y)| {
        j != i
            && y.quantity == -x.quantity
            && (y.material != x.material || y.plant != x.plant)
            && d.lines.iter().any(|l| l.role == LineRole::Stock && is_record(l, &y.material, &y.plant))
    })
}

/// Working copy of the layers a draft touches and the events it records.
struct Work {
    layers: BTreeMap<RecordKey, BTreeMap<LayerId, Layer>>,
    events: Vec<LayerEvent>,
    seq: u64,
    n: u32,
}

impl Work {
    fn next(&mut self, date: Date) -> LayerId {
        let id = LayerId { date, seq: self.seq, n: self.n };
        self.n = self.n.saturating_add(1);
        id
    }

    fn layers(&mut self, key: &RecordKey) -> R<&mut BTreeMap<LayerId, Layer>> {
        self.layers.get_mut(key).ok_or_else(|| Rejection::Internal(format!("cost layers of {key:?} not loaded")))
    }

    /// Record a change of a layer (already applied to the working copy).
    fn record(&mut self, key: &RecordKey, id: LayerId, meta: &Layer, (q, l, g): (Decimal, Decimal, Decimal), opening: bool) {
        self.events.push(LayerEvent {
            material: key.0.clone(),
            key: key.1.clone(),
            layer: id,
            po: meta.po.clone(),
            received: meta.received,
            quantity: z(q),
            local: z(l),
            group: z(g),
            opening,
        });
    }

    /// Open a layer for a receipt (dated `date`: the document's, or a transferred layer's).
    fn open(&mut self, key: &RecordKey, date: Date, po: Option<String>, q: Decimal, l: Decimal, g: Decimal) -> R<()> {
        let id = self.next(date);
        let layer = Layer { po, received: q, quantity: q, local: l, group: g };
        self.record(key, id, &layer, (q, l, g), false);
        self.layers(key)?.insert(id, layer);
        Ok(())
    }

    /// Take `q` from the layers in the method's order (the order's own layers first when
    /// `prefer` names one). None when the layers hold less than `q`.
    fn take(&mut self, key: &RecordKey, q: Decimal, lifo: bool, prefer: Option<&str>, dl: u32, dg: u32) -> R<Option<Vec<Part>>> {
        let ls = self.layers(key)?;
        let have: Decimal = ls.values().map(|l| l.quantity).sum();
        if q > have {
            return Ok(None);
        }
        let mut order: Vec<LayerId> = ls.keys().copied().collect();
        if lifo {
            order.reverse();
        }
        if let Some(po) = prefer {
            let (own, rest): (Vec<LayerId>, Vec<LayerId>) = order.into_iter().partition(|id| ls.get(id).is_some_and(|l| l.po.as_deref() == Some(po)));
            order = own.into_iter().chain(rest).collect();
        }
        let mut left = q;
        let mut taken = Vec::new();
        for id in order {
            if left <= Decimal::ZERO {
                break;
            }
            let Some(l) = ls.get_mut(&id) else { continue };
            if l.quantity <= Decimal::ZERO {
                continue;
            }
            let tq = left.min(l.quantity);
            let (tl, tg) =
                if tq == l.quantity { (l.local, l.group) } else { (share(l.local, tq, l.quantity, dl)?, share(l.group, tq, l.quantity, dg)?) };
            l.quantity -= tq;
            l.local -= tl;
            l.group -= tg;
            let meta = l.clone();
            if l.quantity.is_zero() && l.local.is_zero() && l.group.is_zero() {
                ls.remove(&id);
            }
            left -= tq;
            taken.push((id, meta, tq, tl, tg));
        }
        let mut parts = Vec::new();
        for (id, meta, tq, tl, tg) in taken {
            self.record(key, id, &meta, (flip(tq), flip(tl), flip(tg)), false);
            parts.push(Part { date: id.date, quantity: tq, local: tl, group: tg });
        }
        Ok(Some(parts))
    }

    /// Spread a value over the layers `ids` by their quantity (the last takes the rest).
    fn spread(&mut self, key: &RecordKey, ids: &[LayerId], l: Decimal, g: Decimal, dl: u32, dg: u32) -> R<()> {
        if l.is_zero() && g.is_zero() {
            return Ok(());
        }
        let ls = self.layers(key)?;
        let whole: Decimal = ids.iter().filter_map(|id| ls.get(id)).map(|x| x.quantity).sum();
        if whole <= Decimal::ZERO {
            return Err(Rejection::Internal(format!("no layer of {key:?} to take a value")));
        }
        let (mut rl, mut rg) = (l, g);
        let mut parts = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let Some(x) = ls.get_mut(id) else { continue };
            let (pl, pg) = if i + 1 == ids.len() { (rl, rg) } else { (share(l, x.quantity, whole, dl)?, share(g, x.quantity, whole, dg)?) };
            rl -= pl;
            rg -= pg;
            x.local += pl;
            x.group += pg;
            parts.push((*id, x.clone(), pl, pg));
        }
        for (id, meta, pl, pg) in parts {
            if !(pl.is_zero() && pg.is_zero()) {
                self.record(key, id, &meta, (Decimal::ZERO, pl, pg), false);
            }
        }
        Ok(())
    }
}

fn bump(l: &mut Line, a: Amt) {
    l.doc = z(l.doc + a.doc);
    l.local = z(l.local + a.local);
    l.group = z(l.group + a.group);
}

fn is_record(l: &Line, mat: &str, key: &str) -> bool {
    l.material.as_deref() == Some(mat) && l.plant.as_deref() == Some(key)
}

/// Lines that may take the value of an issue (never partner, tax, GR/IR or stock lines).
pub(super) fn takes_value(role: LineRole) -> bool {
    matches!(
        role,
        LineRole::Offsetting
            | LineRole::Consumption
            | LineRole::Entered
            | LineRole::AccountAssignment
            | LineRole::PriceDifference
            | LineRole::Revaluation
            | LineRole::Controlling
    )
}

/// Index of the stock line of a record (the one with `value` first), added when missing.
fn stock_line_of(cfg: &Config, d: &mut Draft, mat: &str, key: &str, value: Decimal) -> R<usize> {
    let pos = d.lines.iter().position(|l| l.role == LineRole::Stock && is_record(l, mat, key) && l.local == value);
    if let Some(i) = pos.or_else(|| d.lines.iter().position(|l| l.role == LineRole::Stock && is_record(l, mat, key))) {
        return Ok(i);
    }
    let mut l = stock_line(cfg, mat, key, Decimal::ZERO, Amt::default())?;
    l.quantity = None;
    l.text = Some("Cost layers".to_string());
    d.lines.push(l);
    Ok(d.lines.len() - 1)
}

/// Index of the price-difference line of a record, added when missing.
fn pd_line_of(cfg: &Config, d: &mut Draft, mat: &str, key: &str) -> R<usize> {
    if let Some(i) = d.lines.iter().position(|l| l.role == LineRole::PriceDifference && is_record(l, mat, key)) {
        return Ok(i);
    }
    let mut l = pd_line(cfg, mat, key, Amt::default())?;
    l.text = Some("Cost layers".to_string());
    d.lines.push(l);
    Ok(d.lines.len() - 1)
}

/// An issue's value changed by `a` (stock side, negative = more value leaves the stock):
/// the record's stock line takes `a`, the line that took the issue's value `-a`.
fn adjust_issue(cfg: &Config, st: &State, d: &mut Draft, i: usize, old: Decimal, a: Amt) -> R<()> {
    let Some(x) = d.stock.get(i).cloned() else { return Ok(()) };
    let (mat, key) = (x.material.as_str(), x.plant.as_str());
    let si = stock_line_of(cfg, d, mat, key, old)?;
    if let Some(l) = d.lines.get_mut(si) {
        bump(l, a);
    }
    let mine = |l: &Line| l.material.as_deref() == Some(mat);
    // 1. A line that took exactly the issue's value.
    let exact = d.lines.iter().enumerate().position(|(j, l)| j != si && takes_value(l.role) && mine(l) && l.local == -old);
    if let Some(j) = exact {
        if let Some(l) = d.lines.get_mut(j) {
            bump(l, -a);
        }
        return Ok(());
    }
    // 2. A transfer: the receiving record of the same quantity takes the value with the goods
    //    (a standard-price receiver: its price difference).
    if let Some((j, y)) = receiver_of(d, i).and_then(|j| d.stock.get(j).cloned().map(|y| (j, y))) {
        if standard_price(cfg, st, &y.material, &y.plant)?.is_some() {
            let p = pd_line_of(cfg, d, &y.material, &y.plant)?;
            if let Some(l) = d.lines.get_mut(p) {
                bump(l, -a);
            }
        } else {
            let r = stock_line_of(cfg, d, &y.material, &y.plant, y.local)?;
            if let Some(l) = d.lines.get_mut(r) {
                bump(l, -a);
            }
            if let Some(s) = d.stock.get_mut(j) {
                s.local = z(s.local - a.local);
                s.group = z(s.group - a.group);
            }
        }
        return Ok(());
    }
    // 3. The largest line of the material that takes values; else a price difference.
    let big =
        d.lines.iter().enumerate().filter(|(j, l)| *j != si && takes_value(l.role) && mine(l)).max_by_key(|(_, l)| l.local.abs()).map(|(j, _)| j);
    let j = match big {
        Some(j) => j,
        None => pd_line_of(cfg, d, mat, key)?,
    };
    if let Some(l) = d.lines.get_mut(j) {
        bump(l, -a);
    }
    Ok(())
}

/// Cost layers of the records a draft moves (not reversals: `reversal`).
pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    let Some(settings) = &cfg.materials_options.cost_flow else { return Ok(()) };
    if let Request::PriceChange(r) = req {
        if layered(cfg, &r.material) {
            return Err(rule(&r.material, "a cost-flow material has no price to change: post a value change"));
        }
    }
    let keys: BTreeSet<RecordKey> = d.stock.iter().filter(|x| layered(cfg, &x.material)).map(|x| (x.material.clone(), x.plant.clone())).collect();
    if keys.is_empty() {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let dd = decimals(cfg, &d.currency)?;
    let local_doc = d.currency == cfg.local_currency;
    let mut w = Work { layers: BTreeMap::new(), events: Vec::new(), seq: st.order.len() as u64, n: 0 };
    for key in &keys {
        guard(cfg, st, &key.0, &key.1)?;
        let have = st.stock_of(&key.0, &key.1);
        let ls = st.cost_layers.records.get(key).cloned().unwrap_or_default();
        w.layers.insert(key.clone(), ls);
        let empty = w.layers.get(key).is_none_or(BTreeMap::is_empty);
        if empty && !(have.quantity.is_zero() && have.local.is_zero() && have.group.is_zero()) {
            // Switched to a layered method with stock on hand: one opening layer.
            if have.quantity <= Decimal::ZERO {
                return Err(rule(&key.0, "stock without quantity cannot open cost layers"));
            }
            let id = w.next(Date { y: 1, m: 1, d: 1 });
            let layer = Layer { po: None, received: have.quantity, quantity: have.quantity, local: have.local, group: have.group };
            w.record(key, id, &layer, (have.quantity, have.local, have.group), true);
            w.layers(key)?.insert(id, layer);
        }
    }
    let grir = d.grir.clone();
    let same_plant = |g: &GrirDelta, x: &StockDelta| g.material == x.material && real_plant(&g.plant) == real_plant(&x.plant);
    // Layers taken by a transfer, for its receiving record: (record, quantity, parts).
    let mut carried: Vec<(RecordKey, Decimal, Vec<Part>)> = Vec::new();
    // 1. Issues.
    for i in 0..d.stock.len() {
        let Some(x) = d.stock.get(i).cloned() else { continue };
        let key = (x.material.clone(), x.plant.clone());
        if x.quantity >= Decimal::ZERO || !keys.contains(&key) {
            continue;
        }
        let q = -x.quantity;
        let prefer = grir.iter().find(|g| g.receipt && g.quantity < Decimal::ZERO && same_plant(g, &x)).map(|g| g.po.clone());
        let lifo = method(cfg, &x.material) == CostFlow::Lifo;
        let Some(parts) = w.take(&key, q, lifo, prefer.as_deref(), dl, dg)? else {
            let available = w.layers.get(&key).map(|ls| total(ls).0).unwrap_or_default();
            return Err(Rejection::InsufficientStock { material: x.material.clone(), plant: x.plant.clone(), available, requested: q });
        };
        let (vl, vg) = parts.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, p| (a.0 + p.local, a.1 + p.group));
        if let Some(y) = receiver_of(d, i).and_then(|j| d.stock.get(j)) {
            carried.push(((y.material.clone(), y.plant.clone()), y.quantity, parts));
        }
        let (al, ag) = (z(-vl - x.local), z(-vg - x.group));
        if al.is_zero() && ag.is_zero() {
            continue;
        }
        if let Some(s) = d.stock.get_mut(i) {
            s.local = z(-vl);
            s.group = z(-vg);
        }
        let a = Amt { doc: if local_doc { al } else { Decimal::ZERO }, local: al, group: ag };
        adjust_issue(cfg, st, d, i, x.local, a)?;
    }
    // 2. Value changes without quantity.
    let mut zeroed: Vec<usize> = Vec::new();
    for key in &keys {
        let idx: Vec<usize> = d
            .stock
            .iter()
            .enumerate()
            .filter(|(_, x)| x.quantity.is_zero() && x.material == key.0 && x.plant == key.1 && !(x.local.is_zero() && x.group.is_zero()))
            .map(|(i, _)| i)
            .collect();
        let Some(&first) = idx.first() else { continue };
        let (s0l, s0g) = idx.iter().filter_map(|i| d.stock.get(*i)).fold((Decimal::ZERO, Decimal::ZERO), |a, x| (a.0 + x.local, a.1 + x.group));
        let Some(sample) = d.stock.get(first).cloned() else { continue };
        let orders: BTreeSet<String> = grir.iter().filter(|g| !g.receipt && same_plant(g, &sample)).map(|g| g.po.clone()).collect();
        let stock_doc: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Stock && is_record(l, &key.0, &key.1)).map(|l| l.doc).sum();
        let s0 = Amt { doc: if local_doc { s0l } else { stock_doc }, local: s0l, group: s0g };
        let ls = w.layers(key)?.clone();
        // The layers that take the value, and the stock share they take.
        let (targets, s1) = if orders.is_empty() {
            let ids: Vec<LayerId> = ls.iter().filter(|(_, l)| l.quantity > Decimal::ZERO).map(|(id, _)| *id).collect();
            let s1 = if ids.is_empty() { Amt::default() } else { s0 };
            (ids, s1)
        } else {
            let ids: Vec<LayerId> = ls
                .iter()
                .filter(|(_, l)| l.quantity > Decimal::ZERO && l.po.as_ref().is_some_and(|p| orders.contains(p)))
                .map(|(id, _)| *id)
                .collect();
            let rem: Decimal = ids.iter().filter_map(|id| ls.get(id)).map(|l| l.quantity).sum();
            let received: Decimal = ids.iter().filter_map(|id| ls.get(id)).map(|l| l.received).sum();
            let invoiced: Decimal =
                grir.iter().filter(|g| !g.receipt && same_plant(g, &sample) && orders.contains(&g.po)).map(|g| g.quantity.abs()).sum();
            let ratio = if ids.is_empty() {
                Decimal::ZERO
            } else if invoiced > Decimal::ZERO {
                if rem >= invoiced {
                    Decimal::ONE
                } else {
                    div(rem, invoiced)?
                }
            } else if received > Decimal::ZERO {
                div(rem, received)?
            } else {
                Decimal::ZERO
            };
            // The whole difference: the stock share plus the price differences of the record.
            let pd = d
                .lines
                .iter()
                .filter(|l| l.role == LineRole::PriceDifference && is_record(l, &key.0, &key.1))
                .fold(Amt::default(), |a, l| a + Amt { doc: l.doc, local: l.local, group: l.group });
            let whole = s0 + pd;
            let mut s1 = Amt {
                doc: round_to(mul(whole.doc, ratio)?, dd),
                local: round_to(mul(whole.local, ratio)?, dl),
                group: round_to(mul(whole.group, ratio)?, dg),
            };
            // The layers' value never goes below zero.
            let (tl, tg) = ids.iter().filter_map(|id| ls.get(id)).fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.local, a.1 + l.group));
            if tl + s1.local < Decimal::ZERO {
                s1.local = -tl;
            }
            if tg + s1.group < Decimal::ZERO {
                s1.group = -tg;
            }
            if settings.consumed_difference == ConsumedDifference::Consumption {
                // The consumed part to consumption: the record's price differences are
                // replaced by a consumption line of the whole difference less the stock share.
                for (j, l) in d.lines.iter_mut().enumerate() {
                    if l.role == LineRole::PriceDifference && is_record(l, &key.0, &key.1) {
                        (l.doc, l.local, l.group) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
                        zeroed.push(j);
                    }
                }
                let rest = whole - s0;
                if !rest.is_zero() {
                    let class = class_for(cfg, &key.0, Some(&key.1))?;
                    let mut c = new_line(LineRole::Consumption, determine(cfg, AutoKey::Consumption, Some(&class))?);
                    c.material = Some(key.0.clone());
                    c.plant = Some(key.1.clone());
                    c.text = Some("Cost layers: difference on consumed goods".to_string());
                    (c.doc, c.local, c.group) = (z(rest.doc), z(rest.local), z(rest.group));
                    d.lines.push(c);
                }
            }
            (ids, s1)
        };
        let a = s1 - s0;
        if !a.is_zero() {
            // The stock line takes the change, the consumed part goes to price differences
            // (or to the consumption line added above).
            let si = stock_line_of(cfg, d, &key.0, &key.1, s0l)?;
            if let Some(l) = d.lines.get_mut(si) {
                bump(l, a);
            }
            zeroed.push(si);
            let to = if settings.consumed_difference == ConsumedDifference::Consumption && !orders.is_empty() {
                d.lines.iter().rposition(|l| l.role == LineRole::Consumption && is_record(l, &key.0, &key.1))
            } else {
                None
            };
            let j = match to {
                Some(j) => j,
                None => pd_line_of(cfg, d, &key.0, &key.1)?,
            };
            if let Some(l) = d.lines.get_mut(j) {
                bump(l, -a);
            }
            zeroed.retain(|x| *x != j);
            if let Some(s) = d.stock.get_mut(first) {
                s.local = z(s.local + a.local);
                s.group = z(s.group + a.group);
            }
        }
        w.spread(key, &targets, s1.local, s1.group, dl, dg)?;
    }
    zeroed.sort_unstable();
    zeroed.dedup();
    for j in zeroed.into_iter().rev() {
        if d.lines.get(j).is_some_and(|l| l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) {
            d.lines.remove(j);
        }
    }
    d.stock.retain(|x| !(x.quantity.is_zero() && x.local.is_zero() && x.group.is_zero()));
    // 3. Receipts.
    for i in 0..d.stock.len() {
        let Some(x) = d.stock.get(i).cloned() else { continue };
        let key = (x.material.clone(), x.plant.clone());
        if x.quantity <= Decimal::ZERO || !keys.contains(&key) {
            continue;
        }
        // A transfer brings the layers it took, each with its receipt date, when they make up
        // the value received (a moving-price receiver of the same value).
        if let Some(c) = carried.iter().position(|(k, q, _)| *k == key && *q == x.quantity) {
            let (_, _, parts) = carried.remove(c);
            let (pl, pg) = parts.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, p| (a.0 + p.local, a.1 + p.group));
            if (pl, pg) == (x.local, x.group) {
                for p in parts {
                    w.open(&key, p.date, None, p.quantity, p.local, p.group)?;
                }
                continue;
            }
        }
        let po = grir.iter().find(|g| g.receipt && g.quantity > Decimal::ZERO && same_plant(g, &x)).map(|g| g.po.clone());
        w.open(&key, d.date, po, x.quantity, x.local, x.group)?;
    }
    // The layers still add up to the stock the document leaves.
    for key in &keys {
        let have = st.stock_of(&key.0, &key.1);
        let moved = d
            .stock
            .iter()
            .filter(|x| x.material == key.0 && x.plant == key.1)
            .fold((have.quantity, have.local, have.group), |a, x| (a.0 + x.quantity, a.1 + x.local, a.2 + x.group));
        let ls = w.layers.get(key).cloned().unwrap_or_default();
        if total(&ls) != moved {
            return Err(Rejection::Internal(format!("cost layers of {} {} differ from the stock the document leaves", key.0, key.1)));
        }
        if ls.values().any(|l| l.quantity <= Decimal::ZERO) {
            return Err(rule(&key.0, "a cost layer would keep a value without quantity"));
        }
        if method(cfg, &key.0) == CostFlow::SpecificSerial
            && (moved.0 > Decimal::ONE || d.stock.iter().any(|x| x.material == key.0 && x.plant == key.1 && !x.quantity.fract().is_zero()))
        {
            return Err(rule(&key.1, "a serial number is one unit"));
        }
    }
    deferred_cost(cfg, st, d);
    if !w.events.is_empty() {
        d.materials.get_or_insert_with(Default::default).layers.extend(w.events);
    }
    Ok(())
}

/// A delivery whose cost of sales is deferred (revenue recognition) records the deferred cost
/// of each item for the revenue schedule: it follows the layer value of the delivery's lines
/// on the deferred cost account, so the release later moves exactly what was deferred.
fn deferred_cost(cfg: &Config, st: &State, d: &mut Draft) {
    let Some(acc) = cfg.sales.revenue.as_ref().and_then(|r| r.deferred_cost_account.as_deref()) else { return };
    let mut by_mat: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for l in d.lines.iter().filter(|l| l.role == LineRole::Offsetting && l.account == acc) {
        if let Some(m) = &l.material {
            let e = by_mat.entry(m.clone()).or_default();
            *e = (e.0 + l.local, e.1 + l.group);
        }
    }
    let Some(crate::sales::SalesRecord::Delivery(rec)) = d.sales.as_mut() else { return };
    let Some(os) = st.sales.orders.get(&rec.order) else { return };
    for (m, (nl, ng)) in by_mat {
        let idx: Vec<usize> = rec
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| os.items.get(&i.item).is_some_and(|x| x.material == m) && !(i.deferred_cost.0.is_zero() && i.deferred_cost.1.is_zero()))
            .map(|(j, _)| j)
            .collect();
        let (ol, og) = idx
            .iter()
            .filter_map(|j| rec.items.get(*j))
            .fold((Decimal::ZERO, Decimal::ZERO), |a, i| (a.0 + i.deferred_cost.0, a.1 + i.deferred_cost.1));
        let (cl, cg) = (nl - ol, ng - og);
        if cl.is_zero() && cg.is_zero() {
            continue;
        }
        // One item per material and plant in a delivery: the first item of the material takes
        // the change.
        if let Some(i) = idx.first().and_then(|j| rec.items.get_mut(*j)) {
            i.deferred_cost = (z(i.deferred_cost.0 + cl), z(i.deferred_cost.1 + cg));
        }
    }
}

/// A reversal mirrors the original's layer events exactly, while the layers can take them.
pub(crate) fn reversal(cfg: &Config, st: &State, orig: &Document, d: &mut Draft) -> R<()> {
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason });
    let no_events = Vec::new();
    let layer_events = orig.materials.as_deref().map_or(&no_events, |m| &m.layers);
    // A movement posted before its material kept layers cannot be taken out of them.
    for x in &d.stock {
        let key = (x.material.clone(), x.plant.clone());
        let covered = layer_events.iter().any(|e| e.material == key.0 && e.key == key.1);
        if !covered && layered(cfg, &x.material) && st.cost_layers.records.contains_key(&key) {
            return blocked("the document was posted before its material kept cost layers");
        }
    }
    let Some(rec) = orig.materials.as_deref() else { return Ok(()) };
    if rec.layers.is_empty() {
        return Ok(());
    }
    let events: Vec<LayerEvent> =
        rec.layers.iter().map(|e| LayerEvent { quantity: flip(e.quantity), local: flip(e.local), group: flip(e.group), ..e.clone() }).collect();
    let mut part = LayerState::default();
    for e in &events {
        let key = (e.material.clone(), e.key.clone());
        if let (false, Some(ls)) = (part.records.contains_key(&key), st.cost_layers.records.get(&key)) {
            part.records.insert(key, ls.clone());
        }
    }
    let touched: BTreeSet<RecordKey> = events.iter().map(|e| (e.material.clone(), e.key.clone())).collect();
    for e in &events {
        part.event(e);
    }
    for ls in part.records.values() {
        for l in ls.values() {
            if l.quantity < Decimal::ZERO {
                return blocked("a cost layer of this document was consumed since: reverse the later movements first");
            }
            if l.quantity.is_zero() {
                return blocked("a cost layer of this document was revalued since: reverse that first");
            }
        }
    }
    // The reversal's stock movements must be the mirror the events describe.
    for key in &touched {
        let ev = events
            .iter()
            .filter(|e| !e.opening && e.material == key.0 && e.key == key.1)
            .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, e| (a.0 + e.quantity, a.1 + e.local, a.2 + e.group));
        let mv = d
            .stock
            .iter()
            .filter(|x| x.material == key.0 && x.plant == key.1)
            .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, x| (a.0 + x.quantity, a.1 + x.local, a.2 + x.group));
        if ev != mv {
            return blocked("the reversal would not mirror the document's cost layers: reverse the later movements first");
        }
    }
    d.materials.get_or_insert_with(Default::default).layers = events;
    Ok(())
}

/// `check::audit`: the layers re-derived from the documents equal the state's, every
/// document's events match its stock movements, and each record's layers add up to its stock.
pub fn audit(_cfg: &Config, st: &State) -> Result<(), String> {
    let mut derived = LayerState::default();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if let Some(rec) = d.materials.as_deref() {
            let mut net: BTreeMap<RecordKey, (Decimal, Decimal, Decimal)> = BTreeMap::new();
            for e in &rec.layers {
                let x = net.entry((e.material.clone(), e.key.clone())).or_default();
                if !e.opening {
                    x.0 += e.quantity;
                    x.1 += e.local;
                    x.2 += e.group;
                }
            }
            for (key, ev) in net {
                let mv = d
                    .stock
                    .iter()
                    .filter(|x| x.material == key.0 && x.plant == key.1)
                    .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, x| (a.0 + x.quantity, a.1 + x.local, a.2 + x.group));
                if ev != mv {
                    return Err(format!("document {n}: cost layer events of {} {} differ from its stock movements", key.0, key.1));
                }
            }
        }
        derived.apply(d);
    }
    if derived != st.cost_layers {
        return Err("cost layers differ from the documents".into());
    }
    for ((m, k), ls) in &st.cost_layers.records {
        let have = st.stock_of(m, k);
        if total(ls) != (have.quantity, have.local, have.group) {
            return Err(format!("cost layers of {m} {k} do not add up to its stock"));
        }
        if ls.values().any(|l| l.quantity <= Decimal::ZERO) {
            return Err(format!("cost layers of {m} {k}: a layer without quantity"));
        }
    }
    Ok(())
}

/// Layers of a record, oldest first: (place, layer).
pub fn layers_of(st: &State, mat: &str, key: &str) -> Vec<(LayerId, Layer)> {
    st.cost_layers.of(mat, key).map(|ls| ls.iter().map(|(id, l)| (*id, l.clone())).collect()).unwrap_or_default()
}
