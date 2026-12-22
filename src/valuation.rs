//! Valuation records and valuation refinements (the materials spec packages 8, 11, 13 and the
//! valuation side of package 6).
//!
//! A valuation record is a (material, key) pair of `State::stock`. The key is the plant, or the
//! plant with a suffix for a record of its own:
//! * `P1|SO|<order item>` valuated sales-order stock, `P1|PRJ|<project>` valuated project stock;
//! * `P1#<valuation type>` split valuation (origin, grade, batch).
//!
//! Everything that works per (material, plant) works per record; `class_for` gives the
//! record's valuation category and `price_control` its price control.

use crate::engine::{decimals, determine, div, material, mul, new_line, round_to, share, standard_price, Draft};
use crate::logistics::{Amt, R};
use crate::model::*;
use crate::state::{State, StockBalance};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub const SALES_ORDER: &str = "SO";
pub const PROJECT: &str = "PRJ";

/// Key of a separately valuated object stock (sales order item, project).
pub fn object_key(plant: &str, object: &str, owner: &str) -> String {
    format!("{plant}|{object}|{owner}")
}

/// Key of a valuation type (split or batch valuation).
pub fn type_key(plant: &str, valuation_type: &str) -> String {
    format!("{plant}#{valuation_type}")
}

/// The plant of a valuation key.
pub fn real_plant(key: &str) -> &str {
    key.split(['|', '#']).next().unwrap_or(key)
}

/// The valuation type of a key, if any.
pub fn valuation_type(key: &str) -> Option<&str> {
    key.split_once('#').map(|(_, t)| t)
}

/// Valuation category of a record: the sales-order / project class of the material, the class of
/// the valuation type, else the material's own class.
pub fn class_for(cfg: &Config, mat: &str, key: Option<&str>) -> R<String> {
    let class = plain_class_for(cfg, mat, key)?;
    // Plant grouping (MAT-006): the plant's grouping code refines account derivation.
    let plant = key.and_then(|k| k.split(['|', '#']).next()).unwrap_or_default();
    Ok(match cfg.inventory.valuation_groups.get(plant).filter(|g| !g.is_empty()) {
        Some(g) => format!("{class}{GROUP_MARK}{g}"),
        None => class,
    })
}

/// Separator between a valuation category and the plant's grouping code in account rules.
pub const GROUP_MARK: char = '@';

fn plain_class_for(cfg: &Config, mat: &str, key: Option<&str>) -> R<String> {
    let m = material(cfg, mat)?;
    if let Some(t) = key.and_then(valuation_type) {
        if let Some(Some(c)) = cfg.inventory.split.get(mat).and_then(|s| s.types.get(t)) {
            return Ok(c.clone());
        }
    }
    if let Some(k) = key {
        let mut parts = k.split('|');
        let _plant = parts.next();
        match parts.next() {
            Some(SALES_ORDER) => {
                if let Some(c) = cfg.inventory.sales_order_classes.get(mat) {
                    return Ok(c.clone());
                }
            }
            Some(PROJECT) => {
                if let Some(c) = cfg.inventory.project_classes.get(mat) {
                    return Ok(c.clone());
                }
            }
            _ => {}
        }
    }
    Ok(m.valuation_class.clone())
}

/// Price control of a record.
pub fn price_control(_cfg: &Config, st: &State, m: &Material, mat: &str, key: &str) -> PriceControl {
    st.logistics.inventory.price_controls.get(&crate::valuation_run::record_key(mat, key)).copied().unwrap_or(m.price_control)
}

/// Standard price of a record without its own price: the plant's.
pub(crate) fn inherited_price(_cfg: &Config, st: &State, mat: &str, key: &str) -> Option<Decimal> {
    let p = real_plant(key);
    if p == key {
        return None;
    }
    st.prices.get(&(mat.to_string(), p.to_string())).copied()
}

/// Value of `q` taken from a stock balance: proportional, the last unit takes the rest.
pub(crate) fn take(have: &StockBalance, q: Decimal, dl: u32, dg: u32) -> R<(Decimal, Decimal)> {
    if q == have.quantity {
        return Ok((have.local, have.group));
    }
    Ok((share(have.local, q, have.quantity, dl)?, share(have.group, q, have.quantity, dg)?))
}

/// Share of a value difference that stock takes: by coverage of `q` by the stock on hand,
/// never below zero stock value; standard price: none.
pub(crate) fn by_coverage(d: Amt, have: &StockBalance, q: Decimal, standard: bool, dd: u32, dl: u32, dg: u32) -> R<Amt> {
    let ratio = if standard || have.quantity <= Decimal::ZERO || q <= Decimal::ZERO {
        Decimal::ZERO
    } else if have.quantity >= q {
        Decimal::ONE
    } else {
        have.quantity / q
    };
    let mut s = Amt { doc: round_to(mul(d.doc, ratio)?, dd), local: round_to(mul(d.local, ratio)?, dl), group: round_to(mul(d.group, ratio)?, dg) };
    // A positive stock's value never goes below zero. When the stock takes no share (standard
    // price, no stock, negative stock) there is nothing to limit: a negative stock at standard
    // price is rightly worth less than zero.
    if !ratio.is_zero() && have.local + s.local < Decimal::ZERO {
        s.local = -have.local;
    }
    if !ratio.is_zero() && have.group + s.group < Decimal::ZERO {
        s.group = -have.group;
    }
    Ok(s)
}

/// Share of a value difference on `q` units of a record that the record's stock takes, in a
/// document of `doc_currency` (MAT-109, MNT-075, AST-B41): none at standard price; at moving
/// price by coverage of `q` by the stock on hand (`by_coverage`). The caller posts the rest to
/// price differences. One rule for every difference that follows the goods (production order
/// variances, actual costing).
pub(crate) fn variance_to_stock(cfg: &Config, st: &State, mat: &str, key: &str, d: Amt, q: Decimal, doc_currency: &str) -> R<Amt> {
    let standard = standard_price(cfg, st, mat, key)?.is_some();
    let have = st.stock_of(mat, key);
    by_coverage(d, &have, q, standard, decimals(cfg, doc_currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?)
}

pub(crate) fn stock_line(cfg: &Config, mat: &str, key: &str, q: Decimal, a: Amt) -> R<Line> {
    let class = class_for(cfg, mat, Some(key))?;
    let mut l = new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?);
    l.material = Some(mat.to_string());
    l.plant = Some(key.to_string());
    l.quantity = Some(q);
    (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
    Ok(l)
}

pub(crate) fn pd_line(cfg: &Config, mat: &str, key: &str, a: Amt) -> R<Line> {
    let class = class_for(cfg, mat, Some(key))?;
    let mut l = new_line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?);
    l.material = Some(mat.to_string());
    l.plant = Some(key.to_string());
    (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
    Ok(l)
}

pub(crate) fn delta(mat: &str, key: &str, q: Decimal, a: Amt) -> StockDelta {
    StockDelta { material: mat.to_string(), plant: key.to_string(), quantity: q, local: a.local, group: a.group }
}

pub(crate) fn nonzero(lines: Vec<Line>) -> Vec<Line> {
    lines.into_iter().filter(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero())).collect()
}

/// Move value with the goods from one record to another (another material, valuation type,
/// object stock or plant): the issuing record gives its value; a moving-price receiver takes
/// it, a standard-price receiver takes its standard and the difference goes to its price
/// differences. Accounts by each record's class.
pub(crate) fn transfer_value(cfg: &Config, st: &State, from: (&str, &str), to: (&str, &str), q: Decimal, date: Date, text: String) -> R<Draft> {
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if from == to {
        return Err(Rejection::NothingToChange);
    }
    let (fm, fk) = from;
    let (tm, tk) = to;
    let have = st.stock_of(fm, fk);
    if q > have.quantity {
        return Err(Rejection::InsufficientStock { material: fm.to_string(), plant: fk.to_string(), available: have.quantity, requested: q });
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let (l, g) = take(&have, q, dl, dg)?;
    let v = Amt { doc: l, local: l, group: g };
    let s = match standard_price(cfg, st, tm, tk)? {
        Some(p) => {
            let sl = round_to(mul(p, q)?, dl);
            let sg = if v.local.is_zero() { v.group } else { share(v.group, sl, v.local, dg)? };
            Amt { doc: sl, local: sl, group: sg }
        }
        None => v,
    };
    let lines = nonzero(vec![stock_line(cfg, fm, fk, q, -v)?, stock_line(cfg, tm, tk, q, s)?, pd_line(cfg, tm, tk, v - s)?]);
    Ok(Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        lines,
        stock: vec![delta(fm, fk, -q, -v), delta(tm, tk, q, s)],
        material_movement: true,
        ..Draft::default()
    })
}

/// Value per unit at which a document issued a material (company and group currency): for
/// returns valued by reference to the original issue (SAL-097, SAL-104). Only the issues from
/// the returning record count (#323): a delivery that carries the material from two plants is
/// not averaged over both. Where the document issued nothing from that record, the issues
/// from its plant count, and where there are none either, all issues of the material.
pub fn issue_unit_value(st: &State, document: &str, mat: &str, key: &str) -> R<(Decimal, Decimal)> {
    let d = st.documents.get(document).ok_or_else(|| Rejection::DocumentNotFound(document.to_string()))?;
    let issues = |of: &dyn Fn(&str) -> bool| -> R<(Decimal, Decimal, Decimal)> {
        let (mut q, mut l, mut g) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for s in d.stock.iter().filter(|s| s.material == mat && s.quantity < Decimal::ZERO && of(&s.plant)) {
            q = q.checked_sub(s.quantity).ok_or(Rejection::Overflow)?;
            l = l.checked_sub(s.local).ok_or(Rejection::Overflow)?;
            g = g.checked_sub(s.group).ok_or(Rejection::Overflow)?;
        }
        // The periodic weighted average's true-up of the issue (MAT-188), without the units
        // returned in the issue's own period (MAT-200).
        let (sq, sl, sg) = crate::materials_ext::wavg::settled_issue(st, document, mat, of);
        Ok((
            q.checked_sub(sq).ok_or(Rejection::Overflow)?,
            l.checked_add(sl).ok_or(Rejection::Overflow)?,
            g.checked_add(sg).ok_or(Rejection::Overflow)?,
        ))
    };
    let mut found = issues(&|k| k == key)?;
    if found.0.is_zero() {
        found = issues(&|k| real_plant(k) == real_plant(key))?;
    }
    if found.0.is_zero() {
        found = issues(&|_| true)?;
    }
    let (q, l, g) = found;
    if q.is_zero() {
        return Err(Rejection::NothingToValue);
    }
    Ok((div(l, q)?, div(g, q)?))
}

/// Value of `q` units returned into record `key` at the original issue's unit value.
pub fn returned_value(cfg: &Config, st: &State, document: &str, mat: &str, key: &str, q: Decimal) -> R<(Decimal, Decimal)> {
    let (ul, ug) = issue_unit_value(st, document, mat, key)?;
    Ok((round_to(mul(ul, q)?, decimals(cfg, &cfg.local_currency)?), round_to(mul(ug, q)?, decimals(cfg, &cfg.group_currency)?)))
}

/// Split valuation (MAT-095, MAT-096): a split-valued material moves only with a valuation type
/// (a configured one, or any batch for batch valuation); a material without split valuation
/// never carries one.
pub(crate) fn check_split(cfg: &Config, d: &Draft) -> R<()> {
    let keys = d.stock.iter().map(|x| (&x.material, &x.plant));
    let lines = d.lines.iter().filter_map(|l| Some((l.material.as_ref()?, l.plant.as_ref()?)));
    for (m, k) in keys.chain(lines) {
        let t = valuation_type(k);
        match (cfg.inventory.split.get(m), t) {
            (None, None) => {}
            (None, Some(_)) => return Err(Rejection::StockRule { key: k.clone(), reason: "the material is not split-valued" }),
            (Some(_), None) => return Err(Rejection::StockRule { key: k.clone(), reason: "a split-valued material needs its valuation type" }),
            (Some(s), Some(t)) if !s.batch && !s.types.contains_key(t) => {
                return Err(Rejection::StockRule { key: k.clone(), reason: "unknown valuation type" })
            }
            _ => {}
        }
    }
    Ok(())
}

/// Summary over the valuation types of a material in a plant: quantity and value of all its
/// valuation records.
pub fn summary(st: &State, mat: &str, plant: &str) -> StockBalance {
    let mut b = StockBalance::default();
    for ((m, k), x) in &st.stock {
        if m == mat && real_plant(k) == plant && !k.contains('|') {
            b.quantity += x.quantity;
            b.local += x.local;
            b.group += x.group;
        }
    }
    b
}

/// Negative stock allowed for a material in the plant of a valuation key (MAT-047).
pub fn negative_allowed(cfg: &Config, mat: &str, key: &str) -> bool {
    let p = real_plant(key);
    cfg.inventory.negative_stock.iter().any(|n| n.plant == p && n.material.as_deref().is_none_or(|m| m == mat))
}

/// Current unit price of a record: the standard, else value / quantity (also of negative
/// stock), else the moving price the record kept when its stock ran out (or a price set
/// earlier).
pub(crate) fn unit_price(cfg: &Config, st: &State, mat: &str, key: &str, have: &StockBalance) -> R<Option<Decimal>> {
    if let Some(p) = standard_price(cfg, st, mat, key)? {
        return Ok(Some(p));
    }
    if !have.quantity.is_zero() {
        return Ok(Some(div(have.local, have.quantity)?));
    }
    match last_moving_price(st, mat, key)? {
        Some(p) => Ok(Some(p)),
        None => Ok(st.prices.get(&(mat.to_string(), key.to_string())).copied()),
    }
}

/// The moving price of a record after the last document that left it with stock (value /
/// quantity), or set by a later price change: the price the record keeps at zero stock.
/// Derived from the documents in posting order.
pub(crate) fn last_moving_price(st: &State, mat: &str, key: &str) -> R<Option<Decimal>> {
    let mut run = StockBalance::default();
    let mut price = None;
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let mut touched = false;
        for s in d.stock.iter().filter(|s| s.material == mat && s.plant == key) {
            run.quantity = run.quantity.checked_add(s.quantity).ok_or(Rejection::Overflow)?;
            run.local = run.local.checked_add(s.local).ok_or(Rejection::Overflow)?;
            touched = true;
        }
        if touched && run.quantity > Decimal::ZERO && run.local > Decimal::ZERO {
            price = Some(div(run.local, run.quantity)?);
        }
        if let Some(p) = d.price_changes.iter().rev().find(|p| p.material == mat && p.plant == key) {
            price = Some(p.price);
        }
    }
    Ok(price)
}

/// Receipt into negative stock, moving price (MAT-047): the quantity that clears the negative
/// stock takes the value it was issued at (current price); the rest of the receipt value of
/// that quantity goes to price differences. The stock deltas of one document are taken in
/// order: each reads the stock the deltas before it left, so a negative quantity is cleared
/// (and trued up) only once (#119).
pub(crate) fn negative_true_up(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut extra = Vec::new();
    let mut running: BTreeMap<(String, String), StockBalance> = BTreeMap::new();
    for i in 0..d.stock.len() {
        let Some(x) = d.stock.get(i).cloned() else { continue };
        let k = (x.material.clone(), x.plant.clone());
        let have = running.get(&k).cloned().unwrap_or_else(|| st.stock_of(&x.material, &x.plant));
        let mut taken = x.clone();
        if x.quantity > Decimal::ZERO
            && have.quantity < Decimal::ZERO
            && negative_allowed(cfg, &x.material, &x.plant)
            && standard_price(cfg, st, &x.material, &x.plant)?.is_none()
        {
            let covered = x.quantity.min(-have.quantity);
            let target_l = if covered == -have.quantity { -have.local } else { share(-have.local, covered, -have.quantity, dl)? };
            let target_g = if covered == -have.quantity { -have.group } else { share(-have.group, covered, -have.quantity, dg)? };
            let brought_l = if covered == x.quantity { x.local } else { share(x.local, covered, x.quantity, dl)? };
            let brought_g = if covered == x.quantity { x.group } else { share(x.group, covered, x.quantity, dg)? };
            let (diff_l, diff_g) = (brought_l - target_l, brought_g - target_g);
            if !(diff_l.is_zero() && diff_g.is_zero()) {
                let diff = Amt { doc: doc_of(cfg, d, &x.material, &x.plant, diff_l)?, local: diff_l, group: diff_g };
                taken.local -= diff.local;
                taken.group -= diff.group;
                if let Some(y) = d.stock.get_mut(i) {
                    y.local = taken.local;
                    y.group = taken.group;
                }
                let mut sl = stock_line(cfg, &x.material, &x.plant, Decimal::ZERO, -diff)?;
                sl.quantity = None;
                extra.push(sl);
                extra.push(pd_line(cfg, &x.material, &x.plant, diff)?);
            }
        }
        let mut next = have;
        next.quantity += taken.quantity;
        next.local += taken.local;
        next.group += taken.group;
        running.insert(k, next);
    }
    d.lines.extend(extra);
    Ok(())
}

/// Document-currency amount of a company-currency true-up (#120): in a company-currency
/// document the same; otherwise at the ratio the document's own stock lines of the record
/// carry (the rate the receipt was valued at), else translated at the document date.
fn doc_of(cfg: &Config, d: &Draft, mat: &str, key: &str, l: Decimal) -> R<Decimal> {
    if d.currency == cfg.local_currency {
        return Ok(l);
    }
    let (mut sd, mut sl) = (Decimal::ZERO, Decimal::ZERO);
    for x in d.lines.iter().filter(|x| x.role == LineRole::Stock && x.material.as_deref() == Some(mat) && x.plant.as_deref() == Some(key)) {
        sd = sd.checked_add(x.doc).ok_or(Rejection::Overflow)?;
        sl = sl.checked_add(x.local).ok_or(Rejection::Overflow)?;
    }
    let dd = decimals(cfg, &d.currency)?;
    if !sl.is_zero() && !sd.is_zero() {
        return share(l, sd, sl, dd);
    }
    Ok(crate::logistics::Money::new(cfg, &d.doc_type, &d.currency, d.date, None)?.local(l)?.doc)
}
