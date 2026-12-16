//! Parallel valuation (MAT-099): next to the legal valuation every stock movement carries its
//! value in the group view (profit of affiliated suppliers eliminated) and in the profit-centre
//! view (internal transfer prices between profit centres), in company and group currency.
//!
//! * Option `materials_options.parallel_valuation`, off by default.
//! * The legal value is the posted stock value; the ledger is unchanged. The two other views
//!   are kept per movement on the document (`MaterialsRecord::parallel`, one entry per
//!   valuation record) and added up by `views`.
//! * Inflows: a receipt from an affiliated supplier (the order's vendor has a group cost for
//!   the material) is worth quantity x group cost in the group view; a transfer between
//!   records of one material passes on the views' values of what left the sender, and in the
//!   profit-centre view, when the plants belong to different profit centres and a transfer
//!   price is set, quantity x transfer price. Everything else follows the legal value.
//! * Outflows take each view's average value of the record (the whole value with the last
//!   unit). Value-only changes (price differences, revaluations) follow the legal value.
//! * Group-currency amounts of a view follow the legal movement's ratio between the currencies.
//! * A reversal carries the original's views negated; what the reversal adds beyond the
//!   mirror (standard-price adjustment) follows the legal value.
//! * Posting the views (`posting`, off by default; `MaterialsRequest::Views`, dated at a
//!   period end): per record the difference of the group view to the legal value is posted
//!   to the group stock-adjustment account against the group offset account (elimination of
//!   inter-company profit in inventory), one line pair per affiliated trading partner; the
//!   profit-centre view likewise to its accounts with the record's profit centre. Each run
//!   posts the change since the last run. With `ledger_group` the document goes to that ledger
//!   group only (a group without the main ledger keeps it out of the statutory books); the
//!   consolidation reads it back (`consol::measured`), so the group's elimination of
//!   unrealised profit in stock equals the posted group view.
//! * The group-view difference of a record is attributed to trading partners: a receipt
//!   from an affiliated supplier to its trading partner (the company the vendor maps to in
//!   `gl.trading_partners`, else the vendor), a transfer in proportion to what left the
//!   sender, every other change in proportion to the record's balances.

use super::MaterialsRecord;
use crate::engine::{decimals, mul, round_to, share, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelSettings {
    /// Cost to the group of materials bought from affiliated suppliers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_costs: Vec<GroupCost>,
    /// Transfer prices between profit centres.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfer_prices: Vec<TransferPrice>,
    /// Posting of the group and profit-centre views (none = views kept on the documents only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting: Option<ViewPosting>,
}

/// Accounts and ledger set of the posted views.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewPosting {
    /// Ledger set the view documents are posted to; none = all ledgers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_group: Option<String>,
    /// Group view: stock adjustment (balance sheet) and its offset (elimination of
    /// inter-company profit in inventory).
    pub group_stock_account: String,
    pub group_offset_account: String,
    /// Profit-centre view (both or none; none = not posted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center_stock_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center_offset_account: Option<String>,
}

/// Posting of the views up to `date` (the document's date).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRun {
    pub date: Date,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum View {
    Group,
    ProfitCenter,
}

/// One posted view difference: the target (view - legal value) of a record and partner, and
/// what this document posted towards it (company, group currency; debit +).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewEntry {
    pub material: String,
    pub plant: String,
    pub view: View,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    pub target: (Decimal, Decimal),
    pub posted: (Decimal, Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRecord {
    pub date: Date,
    pub entries: Vec<ViewEntry>,
}

/// Group cost per base unit (company currency) of a material bought from an affiliated
/// supplier, valid from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCost {
    pub vendor: String,
    pub material: String,
    pub unit_cost: Decimal,
    pub from: Date,
}

/// Transfer price per base unit (company currency) of a material moved between plants of
/// different profit centres, valid from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPrice {
    pub material: String,
    pub unit_price: Decimal,
    pub from: Date,
}

/// Values of one valuation record in a document: (company, group currency) per view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelValue {
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub legal: (Decimal, Decimal),
    pub group: (Decimal, Decimal),
    pub profit_center: (Decimal, Decimal),
    /// Trading partner of an affiliated supplier's receipt (group view below legal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
}

impl ParallelValue {
    fn negated(&self) -> Self {
        let n = |(a, b): (Decimal, Decimal)| (z(-a), z(-b));
        Self { quantity: z(-self.quantity), legal: n(self.legal), group: n(self.group), profit_center: n(self.profit_center), ..self.clone() }
    }
}

fn z(x: Decimal) -> Decimal {
    if x.is_zero() {
        Decimal::ZERO
    } else {
        x
    }
}

fn add(a: &mut (Decimal, Decimal), b: (Decimal, Decimal)) {
    a.0 += b.0;
    a.1 += b.1;
}

/// The three views of a record over all documents: quantity, legal, group and profit-centre
/// value. Documents without parallel values count with their legal value in every view.
pub fn views(st: &State, mat: &str, key: &str) -> ParallelValue {
    let mut out = ParallelValue { material: mat.to_string(), plant: key.to_string(), ..ParallelValue::default() };
    for d in st.documents.values() {
        let entry = d.materials.as_deref().and_then(|m| m.parallel.iter().find(|p| p.material == mat && p.plant == key));
        match entry {
            Some(p) => {
                out.quantity += p.quantity;
                add(&mut out.legal, p.legal);
                add(&mut out.group, p.group);
                add(&mut out.profit_center, p.profit_center);
            }
            None => {
                for x in d.stock.iter().filter(|x| x.material == mat && x.plant == key) {
                    out.quantity += x.quantity;
                    add(&mut out.legal, (x.local, x.group));
                    add(&mut out.group, (x.local, x.group));
                    add(&mut out.profit_center, (x.local, x.group));
                }
            }
        }
    }
    out
}

/// Legal totals of the draft per record.
fn legal_totals(d: &Draft) -> BTreeMap<(String, String), (Decimal, Decimal, Decimal)> {
    let mut m: BTreeMap<(String, String), (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for x in &d.stock {
        let e = m.entry((x.material.clone(), x.plant.clone())).or_default();
        e.0 += x.quantity;
        e.1 += x.local;
        e.2 += x.group;
    }
    m
}

/// Group-currency amount of a view value at the ratio of the legal movement.
fn group_of(legal: (Decimal, Decimal), local: Decimal, dg: u32) -> R<Decimal> {
    if legal.0.is_zero() {
        Ok(legal.1)
    } else {
        share(legal.1, local, legal.0, dg)
    }
}

fn profit_center(cfg: &Config, mat: &str, key: &str) -> Option<String> {
    crate::dims::derive::material_profit_center(cfg, mat, Some(crate::valuation::real_plant(key)))
}

fn vendor_of(st: &State, po: &str) -> Option<String> {
    let order = po.split('/').next().unwrap_or(po);
    st.logistics.orders.get(order).map(|o| o.vendor.clone())
}

/// Take `q` from a view balance: average value, all of it with the last unit.
fn take(have: (Decimal, Decimal), q: Decimal, whole: Decimal, dl: u32, dg: u32) -> R<(Decimal, Decimal)> {
    if q >= whole {
        return Ok(have);
    }
    Ok((share(have.0, q, whole, dl)?, share(have.1, q, whole, dg)?))
}

type Pair = (Decimal, Decimal);
/// Quantity sent, group and profit-centre values taken, sender's profit centre.
type Sent = (Decimal, Pair, Pair, Option<String>);
/// Quantity still to receive and the values left to pass on.
type Left = (Decimal, Pair, Pair);

pub(crate) fn hook(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(ps) = &cfg.materials_options.parallel_valuation else { return Ok(()) };
    if d.stock.is_empty() {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let totals = legal_totals(d);
    let mut out: Vec<ParallelValue> = Vec::new();
    // Outflows first: what leaves each record in every view.
    let mut sent: BTreeMap<String, Sent> = BTreeMap::new();
    for ((mat, key), (q, l, g)) in &totals {
        let mut v = ParallelValue {
            material: mat.clone(),
            plant: key.clone(),
            quantity: *q,
            legal: (*l, *g),
            group: (*l, *g),
            profit_center: (*l, *g),
            partner: None,
        };
        if *q < Decimal::ZERO {
            let have = views(st, mat, key);
            if have.quantity > Decimal::ZERO {
                let tg = take(have.group, -*q, have.quantity, dl, dg)?;
                let tp = take(have.profit_center, -*q, have.quantity, dl, dg)?;
                v.group = (z(-tg.0), z(-tg.1));
                v.profit_center = (z(-tp.0), z(-tp.1));
                // Value-only parts of the same record in the draft follow the legal value.
                let lt = take(have.legal, -*q, have.quantity, dl, dg)?;
                let extra = (*l + lt.0, *g + lt.1);
                add(&mut v.group, extra);
                add(&mut v.profit_center, extra);
            }
            let e = sent.entry(mat.clone()).or_insert((Decimal::ZERO, (Decimal::ZERO, Decimal::ZERO), (Decimal::ZERO, Decimal::ZERO), None));
            e.0 += -*q;
            add(&mut e.1, (-v.group.0, -v.group.1));
            add(&mut e.2, (-v.profit_center.0, -v.profit_center.1));
            if e.3.is_none() {
                e.3 = profit_center(cfg, mat, key);
            }
        }
        out.push(v);
    }
    // Inflows.
    let received: BTreeMap<String, Decimal> = totals.iter().filter(|(_, t)| t.0 > Decimal::ZERO).fold(BTreeMap::new(), |mut m, ((mat, _), t)| {
        *m.entry(mat.clone()).or_default() += t.0;
        m
    });
    let mut left: BTreeMap<String, Left> = sent.iter().map(|(m, s)| (m.clone(), (received.get(m).copied().unwrap_or_default(), s.1, s.2))).collect();
    let vendor = d.grir.iter().find(|g| g.receipt && g.quantity > Decimal::ZERO).and_then(|g| vendor_of(st, &g.po));
    for v in out.iter_mut().filter(|v| v.quantity > Decimal::ZERO) {
        let (mat, q, legal) = (v.material.clone(), v.quantity, v.legal);
        if let Some(s) = sent.get(&mat) {
            // Transfer between records of the material.
            let Some(rest) = left.get_mut(&mat) else { continue };
            let gv = take(rest.1, q, rest.0, dl, dg)?;
            let pv = take(rest.2, q, rest.0, dl, dg)?;
            rest.0 -= q;
            rest.1 = (rest.1 .0 - gv.0, rest.1 .1 - gv.1);
            rest.2 = (rest.2 .0 - pv.0, rest.2 .1 - pv.1);
            v.group = gv;
            v.profit_center = pv;
            let to_pc = profit_center(cfg, &mat, &v.plant);
            if to_pc != s.3 {
                if let Some(tp) = ps.transfer_prices.iter().filter(|t| t.material == mat && t.from <= d.date).max_by_key(|t| t.from) {
                    let l = round_to(mul(q, tp.unit_price)?, dl);
                    v.profit_center = (l, group_of(legal, l, dg)?);
                }
            }
        } else if let Some(gc) = vendor
            .as_ref()
            .and_then(|vn| ps.group_costs.iter().filter(|c| &c.vendor == vn && c.material == mat && c.from <= d.date).max_by_key(|c| c.from))
        {
            let l = round_to(mul(q, gc.unit_cost)?, dl);
            v.group = (l, group_of(legal, l, dg)?);
            v.partner = Some(cfg.gl.trading_partners.get(&gc.vendor).cloned().unwrap_or_else(|| gc.vendor.clone()));
        }
    }
    for v in &mut out {
        v.group = (z(v.group.0), z(v.group.1));
        v.profit_center = (z(v.profit_center.0), z(v.profit_center.1));
    }
    if out.iter().all(|v| v.group == v.legal && v.profit_center == v.legal) {
        return Ok(());
    }
    d.materials.get_or_insert_with(Box::default).parallel = out;
    Ok(())
}

/// A reversal carries the original's views negated; the rest follows the legal value.
pub(crate) fn reversal(cfg: &Config, orig: &Document, d: &mut Draft) {
    if cfg.materials_options.parallel_valuation.is_none() {
        return;
    }
    let Some(rec) = orig.materials.as_deref().filter(|m| !m.parallel.is_empty()) else { return };
    let totals = legal_totals(d);
    let mut out = Vec::new();
    for ((mat, key), (q, l, g)) in &totals {
        let mut v = match rec.parallel.iter().find(|p| &p.material == mat && &p.plant == key) {
            Some(p) => p.negated(),
            None => ParallelValue { material: mat.clone(), plant: key.clone(), ..ParallelValue::default() },
        };
        let extra = (*l - v.legal.0, *g - v.legal.1);
        v.quantity = *q;
        v.legal = (*l, *g);
        add(&mut v.group, extra);
        add(&mut v.profit_center, extra);
        v.group = (z(v.group.0), z(v.group.1));
        v.profit_center = (z(v.profit_center.0), z(v.profit_center.1));
        out.push(v);
    }
    d.materials.get_or_insert_with(Box::<MaterialsRecord>::default).parallel = out;
}

/// The views add up to the posted stock: quantity and legal value per record, nothing left at
/// zero quantity (part of `check::audit` when the option is set).
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    if cfg.materials_options.parallel_valuation.is_none() {
        return Ok(());
    }
    for ((mat, key), b) in &st.stock {
        let v = views(st, mat, key);
        if v.quantity != b.quantity || v.legal != (b.local, b.group) {
            return Err(format!("parallel valuation {mat}/{key}: views {v:?} but stock {b:?}"));
        }
        if b.quantity.is_zero() && (v.group != (Decimal::ZERO, Decimal::ZERO) || v.profit_center != (Decimal::ZERO, Decimal::ZERO)) {
            return Err(format!("parallel valuation {mat}/{key}: value left with zero quantity: {v:?}"));
        }
    }
    Ok(())
}

type Split = BTreeMap<Option<String>, Pair>;

fn sum_of(m: &Split) -> Pair {
    m.values().fold((Decimal::ZERO, Decimal::ZERO), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// Split `d` in proportion to `w` (the last partner takes what rounding leaves; nothing to
/// go by: no partner).
fn prop(d: Pair, w: &Split, dl: u32, dg: u32) -> R<Split> {
    let t = sum_of(w);
    let mut out = Split::new();
    if t.0.is_zero() || w.is_empty() {
        out.insert(None, d);
        return Ok(out);
    }
    let mut rest = d;
    let n = w.len();
    for (i, (p, x)) in w.iter().enumerate() {
        let part = if i + 1 == n {
            rest
        } else {
            let g = if t.1.is_zero() { share(d.1, x.0, t.0, dg)? } else { share(d.1, x.1, t.1, dg)? };
            (share(d.0, x.0, t.0, dl)?, g)
        };
        rest = (rest.0 - part.0, rest.1 - part.1);
        out.insert(p.clone(), part);
    }
    Ok(out)
}

fn add_split(to: &mut Split, from: &Split) {
    for (p, x) in from {
        add(to.entry(p.clone()).or_default(), *x);
    }
}

/// Group-view difference of every record (legal value - group value, company and group
/// currency) per trading partner, from the documents dated up to `upto`.
pub fn group_differences(cfg: &Config, st: &State, upto: Date) -> R<BTreeMap<(String, String), Split>> {
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut bal: BTreeMap<(String, String), Split> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n).filter(|d| d.date <= upto) else { continue };
        let Some(rec) = d.materials.as_deref().filter(|m| !m.parallel.is_empty()) else { continue };
        let inflow = |mat: &str| rec.parallel.iter().any(|p| p.material == mat && p.quantity > Decimal::ZERO);
        // What left each material's records in this document, per partner.
        let mut taken: BTreeMap<String, Split> = BTreeMap::new();
        for p in rec.parallel.iter().filter(|p| p.quantity < Decimal::ZERO) {
            let k = (p.material.clone(), p.plant.clone());
            let diff = (p.legal.0 - p.group.0, p.legal.1 - p.group.1);
            let parts = prop(diff, bal.get(&k).unwrap_or(&Split::new()), dl, dg)?;
            add_split(bal.entry(k).or_default(), &parts);
            if inflow(&p.material) {
                let neg: Split = parts.into_iter().map(|(q, x)| (q, (-x.0, -x.1))).collect();
                add_split(taken.entry(p.material.clone()).or_default(), &neg);
            }
        }
        for p in rec.parallel.iter().filter(|p| p.quantity >= Decimal::ZERO) {
            let k = (p.material.clone(), p.plant.clone());
            let diff = (p.legal.0 - p.group.0, p.legal.1 - p.group.1);
            let parts = if p.partner.is_some() {
                [(p.partner.clone(), diff)].into_iter().collect()
            } else if let Some(t) = taken.get(&p.material).filter(|_| p.quantity > Decimal::ZERO) {
                prop(diff, t, dl, dg)?
            } else {
                prop(diff, bal.get(&k).unwrap_or(&Split::new()), dl, dg)?
            };
            add_split(bal.entry(k).or_default(), &parts);
        }
    }
    for m in bal.values_mut() {
        m.retain(|_, x| !(x.0.is_zero() && x.1.is_zero()));
    }
    bal.retain(|_, m| !m.is_empty());
    Ok(bal)
}

/// Profit-centre view difference of every record (profit-centre value - legal value) from
/// the documents dated up to `upto`.
fn profit_center_differences(st: &State, upto: Date) -> BTreeMap<(String, String), Pair> {
    let mut out: BTreeMap<(String, String), Pair> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= upto) {
        for p in d.materials.as_deref().map(|m| m.parallel.as_slice()).unwrap_or_default() {
            add(out.entry((p.material.clone(), p.plant.clone())).or_default(), (p.profit_center.0 - p.legal.0, p.profit_center.1 - p.legal.1));
        }
    }
    out.retain(|_, x| !(x.0.is_zero() && x.1.is_zero()));
    out
}

fn view_record(d: &Document) -> Option<&ViewRecord> {
    d.materials.as_deref().and_then(|m| m.views.as_ref())
}

/// View documents of every ledger that stand (not reversed, not reversals).
fn standing_views(st: &State) -> Vec<&Document> {
    let all = crate::dims::ledgers::all_docs(st);
    let reversed: std::collections::BTreeSet<&str> = all.iter().filter_map(|d| d.reverses.as_deref()).collect();
    all.into_iter().filter(|d| d.reverses.is_none() && !reversed.contains(d.number.as_str()) && view_record(d).is_some()).collect()
}

/// Post the group and profit-centre views up to the run's date (the change since the last run).
pub(crate) fn post_views(cfg: &Config, st: &State, r: &ViewRun) -> R<Draft> {
    let vp = cfg
        .materials_options
        .parallel_valuation
        .as_ref()
        .and_then(|p| p.posting.as_ref())
        .ok_or(Rejection::HeaderFieldRequired { field: "posting of the parallel valuation views" })?;
    for a in [&vp.group_stock_account, &vp.group_offset_account] {
        crate::engine::account(cfg, a)?;
    }
    let pc_accounts = vp.profit_center_stock_account.as_ref().zip(vp.profit_center_offset_account.as_ref());
    if let Some((a, b)) = pc_accounts {
        crate::engine::account(cfg, a)?;
        crate::engine::account(cfg, b)?;
    }
    // Targets: (record, view, partner) -> view - legal.
    type Slot = (String, String, View, Option<String>);
    let mut target: BTreeMap<Slot, Pair> = BTreeMap::new();
    for ((m, k), parts) in group_differences(cfg, st, r.date)? {
        for (p, x) in parts {
            target.insert((m.clone(), k.clone(), View::Group, p), (-x.0, -x.1));
        }
    }
    if pc_accounts.is_some() {
        for ((m, k), x) in profit_center_differences(st, r.date) {
            target.insert((m, k, View::ProfitCenter, None), x);
        }
    }
    let mut posted: BTreeMap<Slot, Pair> = BTreeMap::new();
    for d in standing_views(st) {
        if d.date > r.date {
            return Err(Rejection::StockRule { key: d.number.clone(), reason: "parallel valuation: the views are posted at a later date already" });
        }
        for e in view_record(d).map(|v| v.entries.as_slice()).unwrap_or_default() {
            add(posted.entry((e.material.clone(), e.plant.clone(), e.view, e.partner.clone())).or_default(), e.posted);
        }
    }
    let slots: std::collections::BTreeSet<Slot> = target.keys().chain(posted.keys()).cloned().collect();
    let mut lines = Vec::new();
    let mut entries = Vec::new();
    for slot in slots {
        let t = target.get(&slot).copied().unwrap_or_default();
        let b = posted.get(&slot).copied().unwrap_or_default();
        let delta = (z(t.0 - b.0), z(t.1 - b.1));
        if delta.0.is_zero() && delta.1.is_zero() {
            continue;
        }
        let (m, k, view, partner) = slot;
        let (stock_acc, offset_acc, pc) = match view {
            View::Group => (vp.group_stock_account.clone(), vp.group_offset_account.clone(), None),
            View::ProfitCenter => {
                let Some((a, o)) = pc_accounts else { continue };
                (a.clone(), o.clone(), profit_center(cfg, &m, &k))
            }
        };
        for (acc, sign) in [(stock_acc, Decimal::ONE), (offset_acc, -Decimal::ONE)] {
            let mut l = crate::engine::new_line(LineRole::Entered, acc);
            (l.doc, l.local, l.group) = (z(delta.0 * sign), z(delta.0 * sign), z(delta.1 * sign));
            l.material = Some(m.clone());
            l.plant = Some(k.clone());
            l.trading_partner = partner.clone();
            l.profit_center = pc.clone();
            l.text = Some(match view {
                View::Group => "Group valuation".to_string(),
                View::ProfitCenter => "Profit-centre valuation".to_string(),
            });
            lines.push(l);
        }
        entries.push(ViewEntry { material: m, plant: k, view, partner, target: (z(t.0), z(t.1)), posted: delta });
    }
    if entries.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    let dims = match &vp.ledger_group {
        None => None,
        Some(g) => {
            let ls = cfg.dims.ledgers.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "parallel ledgers" })?;
            let members = ls.groups.get(g).ok_or(Rejection::HeaderFieldRequired { field: "ledger set of the parallel valuation" })?;
            Some(Box::new(crate::dims::DocDims { ledger_group: Some(g.clone()), not_leading: !members.contains(&ls.leading) }))
        }
    };
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: "Parallel valuation: group and profit-centre views".to_string(),
        lines,
        dims,
        materials: Some(Box::new(MaterialsRecord { views: Some(ViewRecord { date: r.date, entries }), ..MaterialsRecord::default() })),
        ..Draft::default()
    })
}
