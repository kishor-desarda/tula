//! Asset reports (AST-110..114): values of an asset at a date, the asset history sheet,
//! depreciation forecast, income-tax block statement, book-tax differences, derived areas,
//! replacement values by index and the lease schedule. Pure reads of configuration and state.

use super::calc::{self, Exclude, ItYear, Pt};
use super::post::{totals, totals_of};
use super::*;

/// Values of an asset in an area at the end of a period: acquisition value, accumulated
/// depreciation planned up to then (posted or not), posted depreciation, net book value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    pub apc: Decimal,
    pub ordinary: Decimal,
    pub special: Decimal,
    pub unplanned: Decimal,
    pub posted_ordinary: Decimal,
    pub nbv: Decimal,
    pub quantity: Decimal,
    pub reserve: Decimal,
    pub deferred_grant: Decimal,
}

fn values_until(cfg: &Config, st: &State, asset: &str, aid: &str, until: Pt) -> R<Values> {
    let m = master(cfg, asset)?;
    let upto = calc::period_end(cfg, until.fy, until.p);
    let vals: Vec<&AssetValue> = entries(st, asset).iter().filter(|e| e.value.area == aid && e.date <= upto).map(|e| &e.value).collect();
    let t = totals_of(vals.into_iter());
    if m.group.contains_key(aid) {
        return Ok(Values { apc: t.apc(), nbv: t.apc(), quantity: t.quantity, ..Values::default() });
    }
    let sim = calc::simulate(cfg, st, asset, aid, &[], until, Exclude::default())?;
    let ordinary = sim.acc_o();
    let special = sim.acc_s();
    Ok(Values {
        apc: t.apc(),
        ordinary,
        special,
        unplanned: sim.unplanned,
        posted_ordinary: -t.posted_o,
        nbv: t.apc() - ordinary - special - sim.unplanned,
        quantity: t.quantity,
        reserve: -t.reserve,
        deferred_grant: -t.deferred,
    })
}

/// Values at the end of fiscal period `p` of `fy`.
pub fn values(cfg: &Config, st: &State, asset: &str, aid: &str, fy: i32, p: u32) -> R<Values> {
    if let Some(a) = cfg.assets.areas.get(aid) {
        if !a.derived.is_empty() {
            return derived(cfg, st, asset, aid, fy, p);
        }
    }
    values_until(cfg, st, asset, aid, Pt::end(fy, p))
}

/// Derived area: weighted sum of real areas (e.g. book minus tax, AST-012).
pub fn derived(cfg: &Config, st: &State, asset: &str, aid: &str, fy: i32, p: u32) -> R<Values> {
    let ar = area(cfg, aid)?;
    let mut out = Values::default();
    for (src, w) in &ar.derived {
        let v = values_until(cfg, st, asset, src, Pt::end(fy, p))?;
        let w = Decimal::from(*w);
        out.apc += v.apc * w;
        out.ordinary += v.ordinary * w;
        out.special += v.special * w;
        out.unplanned += v.unplanned * w;
        out.posted_ordinary += v.posted_ordinary * w;
        out.nbv += v.nbv * w;
    }
    // A mean of the areas (AST-118): divided and rounded to the area's currency.
    if let Some(n) = ar.derived_divisor {
        if n <= Decimal::ZERO {
            return fail(AssetError::Other(format!("area {aid}: divisor must be positive")));
        }
        let dp = super::post::dp_of(cfg, ar)?;
        let mean = |x: Decimal| -> R<Decimal> { Ok(crate::engine::round_to(crate::engine::div(x, n)?, dp)) };
        out = Values {
            apc: mean(out.apc)?,
            ordinary: mean(out.ordinary)?,
            special: mean(out.special)?,
            unplanned: mean(out.unplanned)?,
            posted_ordinary: mean(out.posted_ordinary)?,
            nbv: Decimal::ZERO,
            ..out
        };
        out.nbv = out.apc - out.ordinary - out.special - out.unplanned;
    }
    Ok(out)
}

/// One asset in the history sheet of a year (AST-111).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryRow {
    pub asset: String,
    pub opening_apc: Decimal,
    pub acquisitions: Decimal,
    pub retirements: Decimal,
    pub transfers: Decimal,
    pub post_capitalisation: Decimal,
    pub revaluation: Decimal,
    pub grants: Decimal,
    pub closing_apc: Decimal,
    pub opening_acc: Decimal,
    pub depreciation: Decimal,
    pub unplanned: Decimal,
    pub write_ups: Decimal,
    /// Accumulated depreciation leaving with retirements and transfers (positive = reduces).
    pub acc_retired: Decimal,
    pub closing_acc: Decimal,
    pub opening_nbv: Decimal,
    pub closing_nbv: Decimal,
}

impl HistoryRow {
    fn add(&mut self, o: &HistoryRow) {
        self.opening_apc += o.opening_apc;
        self.acquisitions += o.acquisitions;
        self.retirements += o.retirements;
        self.transfers += o.transfers;
        self.post_capitalisation += o.post_capitalisation;
        self.revaluation += o.revaluation;
        self.grants += o.grants;
        self.closing_apc += o.closing_apc;
        self.opening_acc += o.opening_acc;
        self.depreciation += o.depreciation;
        self.unplanned += o.unplanned;
        self.write_ups += o.write_ups;
        self.acc_retired += o.acc_retired;
        self.closing_acc += o.closing_acc;
        self.opening_nbv += o.opening_nbv;
        self.closing_nbv += o.closing_nbv;
    }
}

/// History sheet of a year up to period `p` with planned depreciation; the last row is the
/// total. Accumulated depreciation is positive.
pub fn history_sheet(cfg: &Config, st: &State, aid: &str, fy: i32, p: u32) -> R<Vec<HistoryRow>> {
    let mut rows = Vec::new();
    let mut total = HistoryRow { asset: "TOTAL".into(), ..HistoryRow::default() };
    for (asset, m) in &cfg.assets.assets {
        if !active(cfg, m, aid) || entries(st, asset).iter().all(|e| e.value.area != aid) {
            continue;
        }
        let ys = calc::year_start(cfg, fy);
        let mut r = HistoryRow { asset: asset.clone(), ..HistoryRow::default() };
        let open = values_until(cfg, st, asset, aid, Pt::start(fy, 1))?;
        let close = values_until(cfg, st, asset, aid, Pt::end(fy, p))?;
        r.opening_apc = open.apc;
        r.opening_acc = open.ordinary + open.special + open.unplanned;
        r.opening_nbv = open.nbv;
        r.closing_apc = close.apc;
        r.closing_acc = close.ordinary + close.special + close.unplanned;
        r.closing_nbv = close.nbv;
        let upto = calc::period_end(cfg, fy, p);
        let mut acc_moves = Decimal::ZERO;
        for e in entries(st, asset).iter().filter(|e| e.value.area == aid && e.date >= ys && e.date <= upto) {
            let v = &e.value;
            if v.kind.is_apc() {
                match v.column {
                    Column::Acquisition | Column::Opening => r.acquisitions += v.amount,
                    Column::PostCapitalisation => r.post_capitalisation += v.amount,
                    Column::Retirement => r.retirements += v.amount,
                    Column::Transfer | Column::TransferIn | Column::TransferOut => r.transfers += v.amount,
                    Column::Revaluation => r.revaluation += v.amount,
                    Column::Grant => r.grants += v.amount,
                    _ => r.acquisitions += v.amount,
                }
            }
            match v.kind {
                Kind::Unplanned => r.unplanned -= v.amount,
                Kind::WriteUp => r.write_ups += v.amount,
                Kind::Ordinary | Kind::Special if !v.expense => acc_moves -= v.amount,
                _ => {}
            }
        }
        r.acc_retired = -acc_moves;
        // Ordinary depreciation of the year: the change of accumulated depreciation not
        // explained by the other columns.
        r.depreciation = r.closing_acc - r.opening_acc - acc_moves - r.unplanned + r.write_ups;
        total.add(&r);
        rows.push(r);
    }
    rows.push(total);
    Ok(rows)
}

/// Planned depreciation per year from `from_fy` for `years` years (AST-112).
pub fn forecast(cfg: &Config, st: &State, asset: &str, aid: &str, from_fy: i32, years: i32) -> R<Vec<(i32, Decimal)>> {
    let mut out = Vec::new();
    let mut prev = calc::simulate(cfg, st, asset, aid, &[], Pt::start(from_fy, 1), Exclude::default())?;
    for y in from_fy..from_fy + years {
        let s = calc::simulate(cfg, st, asset, aid, &[], Pt::end(y, calc::calendar_periods(cfg, y)), Exclude::default())?;
        out.push((y, s.acc_o() + s.acc_s() - prev.acc_o() - prev.acc_s()));
        prev = s;
    }
    Ok(out)
}

/// Income-tax block statement (AST-091..093): the blocks are the income-tax keys (one rate,
/// one block); each year shows opening WDV, additions, proceeds, depreciation and closing.
pub fn tax_blocks(cfg: &Config, st: &State, aid: &str, until_fy: i32) -> R<BTreeMap<String, BTreeMap<i32, ItYear>>> {
    let ar = area(cfg, aid)?;
    let mut blocks: BTreeMap<String, (Decimal, Option<Decimal>, Vec<&AssetValue>)> = BTreeMap::new();
    for (asset, m) in &cfg.assets.assets {
        let Ok(t) = terms(cfg, m, aid) else { continue };
        let k = key(cfg, &t.key)?;
        let Method::IncomeTax(rate) = k.method else { continue };
        let add = t.special_key.as_deref().and_then(|s| cfg.assets.keys.get(s)).and_then(|k| match k.method {
            Method::IncomeTaxAdditional(a) => Some(a),
            _ => None,
        });
        let e = blocks.entry(t.key.clone()).or_insert((rate, None, Vec::new()));
        if add.is_some() {
            e.1 = add;
        }
        e.2.extend(entries(st, asset).iter().filter(|x| x.value.area == aid).map(|x| &x.value));
    }
    let mut out = BTreeMap::new();
    for (k, (rate, add, vals)) in blocks {
        out.insert(k, calc::it_years(cfg, ar, aid, &vals, until_fy, rate, add, true)?);
    }
    Ok(out)
}

/// Book minus tax net book value per asset at a period end (deferred-tax basis, AST-113).
pub fn temporary_differences(cfg: &Config, st: &State, book: &str, tax: &str, fy: i32, p: u32) -> R<BTreeMap<String, Decimal>> {
    let mut out = BTreeMap::new();
    for (asset, m) in &cfg.assets.assets {
        if !active(cfg, m, book) || !active(cfg, m, tax) || entries(st, asset).is_empty() {
            continue;
        }
        let b = values(cfg, st, asset, book, fy, p)?;
        let t = values(cfg, st, asset, tax, fy, p)?;
        out.insert(asset.clone(), b.nbv - t.nbv);
    }
    Ok(out)
}

/// Replacement value by index series (AST-114): acquisition value of each year's additions
/// times index(target year) / index(acquisition year).
pub fn replacement_value(cfg: &Config, st: &State, asset: &str, aid: &str, fy: i32) -> R<Decimal> {
    let ar = area(cfg, aid)?;
    let series = ar
        .index_series
        .as_ref()
        .and_then(|s| cfg.assets.indexes.get(s))
        .ok_or_else(|| Rejection::Asset(AssetError::Other(format!("area {aid} has no index series"))))?;
    let target = series.get(&fy).copied().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("no index for {fy}"))))?;
    let mut out = Decimal::ZERO;
    for e in entries(st, asset).iter().filter(|e| e.value.area == aid && e.value.kind.is_apc()) {
        let (vfy, _) = fiscal(cfg, e.value.orig_date.unwrap_or(e.value.value_date))?;
        let base = series.get(&vfy).copied().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("no index for {vfy}"))))?;
        out += crate::engine::div(e.value.amount * target, base)?;
    }
    Ok(crate::engine::round_to(out, crate::engine::decimals(cfg, &cfg.local_currency)?))
}

/// Gains and losses of retirements of a year per asset (AST-057).
pub fn gains_losses(cfg: &Config, st: &State, aid: &str, fy: i32) -> BTreeMap<String, Decimal> {
    let _ = cfg;
    let mut out = BTreeMap::new();
    for (asset, list) in &st.asset_entries {
        let x: Decimal =
            list.iter().filter(|e| e.value.area == aid && e.fiscal_year == fy && e.value.kind == Kind::GainLoss).map(|e| e.value.amount).sum();
        if !x.is_zero() {
            out.insert(asset.clone(), x);
        }
    }
    out
}

/// Register totals of an asset in an area (current values).
pub fn register(cfg: &Config, st: &State, asset: &str, aid: &str) -> R<post::Tot> {
    master(cfg, asset)?;
    Ok(totals(st, asset, aid, &[]))
}

/// Lease schedule of a right-of-use asset with what is paid (Ind AS 116).
pub fn lease(cfg: &Config, st: &State, asset: &str) -> R<(Decimal, Vec<(post::LeaseRow, bool)>)> {
    let m = master(cfg, asset)?;
    let l = m.lease.as_ref().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("asset {asset} has no lease"))))?;
    let (pv, rows) = post::lease_schedule(cfg, l)?;
    let paid = |i: usize| {
        let item = ItemRef { document: asset.to_string(), line: u32::try_from(i + 1).unwrap_or(u32::MAX) };
        entries(st, asset).iter().filter(|e| e.value.settles.as_ref() == Some(&item)).map(|e| e.value.quantity).sum::<Decimal>() > Decimal::ZERO
    };
    Ok((pv, rows.into_iter().enumerate().map(|(i, r)| (r, paid(i))).collect()))
}
