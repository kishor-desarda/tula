//! Company-level valuation (MAT-097): the stock of a material is valued once for the company
//! instead of once per plant, as standard practice allows with its valuation level.
//!
//! * Option `materials_options.company_valuation`, off by default: every plant keeps its own
//!   valuation record (price and value), as before.
//! * With the option, the plants listed (empty = every plant) form one depreciation book.
//!   Quantities stay per plant (storage locations, stock types and every logistics check work
//!   as before); the value is held by the area: after every posting the value of the area's
//!   records of a material (same valuation type or object stock) is spread over them by
//!   quantity, so each plant carries the company price. An issue from any plant is then valued
//!   at the company's moving average, and a transfer between plants of the area moves the
//!   company price with the goods (no price difference).
//! * The spread changes no account unless the plants use different stock accounts (valuation
//!   grouping): it is a set of value-only stock movements between the records in the document,
//!   and a stock line per account whose share changed.
//! * A price change names one plant and sets the price of every record of the area (the
//!   records known from stock or earlier prices, and the plants listed), each revalued as a
//!   price change of its own in the same document.

use crate::engine::{decimals, determine, new_line, share, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::{State, StockBalance};
use crate::valuation::{class_for, real_plant};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyValuation {
    /// Plants valued together; empty = every plant of the company.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plants: Vec<String>,
}

impl CompanyValuation {
    pub fn covers(&self, key: &str) -> bool {
        let p = real_plant(key);
        self.plants.is_empty() || self.plants.iter().any(|x| x == p)
    }
}

/// The part of a valuation key after the plant (valuation type, object stock).
fn suffix(key: &str) -> &str {
    &key[real_plant(key).len()..]
}

/// Key of the area record of a valuation key: the plant replaced by `*`.
pub fn area_key(key: &str) -> String {
    format!("*{}", suffix(key))
}

fn z(x: Decimal) -> Decimal {
    if x.is_zero() {
        Decimal::ZERO
    } else {
        x
    }
}

/// Stock of the area record of a material (all plants of the area together).
pub fn area_stock(cfg: &Config, st: &State, mat: &str, key: &str) -> StockBalance {
    let mut b = StockBalance::default();
    let Some(cv) = &cfg.materials_options.company_valuation else { return st.stock_of(mat, key) };
    let suf = suffix(key);
    for ((m, k), s) in &st.stock {
        if m == mat && cv.covers(k) && suffix(k) == suf {
            b.quantity += s.quantity;
            b.local += s.local;
            b.group += s.group;
        }
    }
    b
}

/// Records of the area of (`mat`, `key`) known from stock and prices.
fn records(st: &State, cv: &CompanyValuation, mat: &str, key: &str) -> BTreeSet<String> {
    let suf = suffix(key);
    let mut out: BTreeSet<String> =
        st.stock.keys().chain(st.prices.keys()).filter(|(m, k)| m == mat && cv.covers(k) && suffix(k) == suf).map(|(_, k)| k.clone()).collect();
    for p in &cv.plants {
        out.insert(format!("{p}{suf}"));
    }
    out
}

/// A price change sets the price of every record of the area (MAT-097).
pub(crate) fn price_change(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    let (Some(cv), Request::PriceChange(r)) = (&cfg.materials_options.company_valuation, req) else { return Ok(()) };
    if !cv.covers(&r.plant) {
        return Ok(());
    }
    for k in records(st, cv, &r.material, &r.plant) {
        if k == r.plant {
            continue;
        }
        let x = crate::materials::price_change(cfg, st, &PriceChange { plant: k, ..r.clone() })?;
        d.lines.extend(x.lines);
        d.stock.extend(x.stock);
        d.price_changes.extend(x.price_changes);
    }
    Ok(())
}

/// Spread the value of every area touched by the draft over its records by quantity.
pub(crate) fn hook(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(cv) = &cfg.materials_options.company_valuation else { return Ok(()) };
    let groups: BTreeSet<(String, String)> =
        d.stock.iter().filter(|x| cv.covers(&x.plant)).map(|x| (x.material.clone(), suffix(&x.plant).to_string())).collect();
    if groups.is_empty() {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut add = Vec::new();
    // Per stock account: net change and a record for the line's material and plant.
    let mut by_account: BTreeMap<String, (Decimal, Decimal, String, String)> = BTreeMap::new();
    for (mat, suf) in groups {
        if crate::materials_nonval::is_non_valuated(cfg, &mat) {
            continue;
        }
        let mut recs: BTreeMap<String, StockBalance> = BTreeMap::new();
        for ((m, k), b) in &st.stock {
            if *m == mat && cv.covers(k) && suffix(k) == suf {
                recs.insert(k.clone(), b.clone());
            }
        }
        for x in d.stock.iter().filter(|x| x.material == mat && cv.covers(&x.plant) && suffix(&x.plant) == suf) {
            let e = recs.entry(x.plant.clone()).or_default();
            e.quantity += x.quantity;
            e.local += x.local;
            e.group += x.group;
        }
        if recs.len() < 2 || recs.values().any(|b| b.quantity < Decimal::ZERO) {
            continue;
        }
        let tq: Decimal = recs.values().map(|b| b.quantity).sum();
        let tl: Decimal = recs.values().map(|b| b.local).sum();
        let tg: Decimal = recs.values().map(|b| b.group).sum();
        if tq <= Decimal::ZERO {
            continue;
        }
        // The last record with stock takes what rounding leaves.
        let last = recs.iter().filter(|(_, b)| b.quantity > Decimal::ZERO).map(|(k, _)| k.clone()).next_back();
        let (mut rl, mut rg) = (tl, tg);
        let mut targets = Vec::new();
        for (k, b) in &recs {
            if b.quantity.is_zero() || Some(k) == last.as_ref() {
                continue;
            }
            let (l, g) = (share(tl, b.quantity, tq, dl)?, share(tg, b.quantity, tq, dg)?);
            rl -= l;
            rg -= g;
            targets.push((k.clone(), l, g));
        }
        if let Some(k) = last {
            targets.push((k, rl, rg));
        }
        for (k, b) in &recs {
            let (l, g) = targets.iter().find(|(t, _, _)| t == k).map_or((Decimal::ZERO, Decimal::ZERO), |(_, l, g)| (*l, *g));
            let (al, ag) = (z(l - b.local), z(g - b.group));
            if al.is_zero() && ag.is_zero() {
                continue;
            }
            add.push(StockDelta { material: mat.clone(), plant: k.clone(), quantity: Decimal::ZERO, local: al, group: ag });
            let class = class_for(cfg, &mat, Some(k))?;
            let acc = determine(cfg, AutoKey::Stock, Some(&class))?;
            let e = by_account.entry(acc).or_insert((Decimal::ZERO, Decimal::ZERO, mat.clone(), k.clone()));
            e.0 += al;
            e.1 += ag;
        }
    }
    for (acc, (l, g, mat, k)) in by_account {
        let (l, g) = (z(l), z(g));
        if l.is_zero() && g.is_zero() {
            continue;
        }
        let mut x = new_line(LineRole::Stock, acc);
        x.material = Some(mat);
        x.plant = Some(k);
        x.text = Some("Company-level valuation".to_string());
        (x.doc, x.local, x.group) = if d.currency == cfg.local_currency { (l, l, g) } else { (Decimal::ZERO, l, g) };
        d.lines.push(x);
    }
    d.stock.extend(add);
    Ok(())
}
