//! Valuation in the previous material period (MAT-083, MAT-106), with
//! back-posting allowed (on by default; off with
//! `materials_options.previous_period_valuation = Some(false)`).
//!
//! * A goods movement dated in the previous period is valued at the previous period's price
//!   (the standard price in force at its end; for a moving price, its closing value per unit).
//!   The stock still changes at today's price, as the current period's stock must; the
//!   difference between the two is the revaluation amount, posted in the same document to the
//!   revaluation account. Moving-price receipts carry their own value and are not changed.
//! * A price change dated in the previous period revalues the previous period's closing stock
//!   (quantity at the end of that period) in that period. The movements of the current period
//!   are brought to the new price by a second document dated in the current period
//!   (`CarryForward`), so each period's stock value is right. A price change is refused there
//!   when the current period already has a price change of its own.

use super::{standing, MaterialsRecord};
use crate::engine::{decimals, determine, fiscal, material, mul, new_line, round_to, rt_for, share, standard_price, translate_rt, Draft};
use crate::logistics::{LogisticsRequest, R};
use crate::model::*;
use crate::state::{State, StockBalance};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Second document of a price change dated in the previous period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarryForward {
    pub date: Date,
    pub material: String,
    pub plant: String,
}

/// The current-period part of a previous-period price change, still to be posted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub material: String,
    pub plant: String,
    pub price: Decimal,
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

/// End of the previous material period when `date` lies in it and the option is on.
fn previous_end(cfg: &Config, date: Date) -> R<Option<Date>> {
    if !cfg.materials_options.previous_period_valuation.unwrap_or(true) {
        return Ok(None);
    }
    let Some(mp) = &cfg.material_period else { return Ok(None) };
    let prev = if mp.period > 1 {
        (mp.fiscal_year, mp.period - 1)
    } else {
        let y = mp.fiscal_year.saturating_sub(1);
        (y, crate::gl::fiscal::last_period(cfg, y))
    };
    let (fy, p) = fiscal(cfg, date)?;
    let at = (fy, p.min(crate::gl::fiscal::last_period(cfg, fy)));
    if at != prev {
        return Ok(None);
    }
    Ok(crate::gl::fiscal::period_end(cfg, prev.0, prev.1))
}

/// Stock of a material and valuation key at the end of `end`, from the documents.
fn closing(st: &State, mat: &str, key: &str, end: Date) -> StockBalance {
    let mut b = StockBalance::default();
    for d in st.documents.values().filter(|d| d.date <= end) {
        for s in d.stock.iter().filter(|s| s.material == mat && s.plant == key) {
            b.quantity += s.quantity;
            b.local += s.local;
            b.group += s.group;
        }
    }
    b
}

/// Standard price in force at the end of `end`: the latest price change dated by then.
fn standard_at(cfg: &Config, st: &State, mat: &str, key: &str, end: Date) -> R<Option<Decimal>> {
    let mut best: Option<(Date, usize, Decimal)> = None;
    for (i, d) in standing(st).enumerate().filter(|(_, d)| d.date <= end) {
        for p in d.price_changes.iter().filter(|p| p.material == mat && p.plant == key) {
            if best.is_none_or(|(bd, bi, _)| (d.date, i) >= (bd, bi)) {
                best = Some((d.date, i, p.price));
            }
        }
    }
    Ok(match best {
        Some((_, _, p)) => Some(p),
        None => crate::valuation::inherited_price(cfg, st, mat, key).or(material(cfg, mat)?.standard_price),
    })
}

fn stock_pair(cfg: &Config, mat: &str, key: &str, l: Decimal, g: Decimal, text: &str) -> R<Vec<Line>> {
    if l.is_zero() && g.is_zero() {
        return Ok(vec![]);
    }
    let class = crate::valuation::class_for(cfg, mat, Some(key))?;
    let mk = |role: LineRole, acc: String, l: Decimal, g: Decimal| {
        let mut x = new_line(role, acc);
        x.material = Some(mat.to_string());
        x.plant = Some(key.to_string());
        x.text = Some(text.to_string());
        (x.doc, x.local, x.group) = (l, l, g);
        x
    };
    Ok(vec![
        mk(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?, l, g),
        mk(LineRole::Revaluation, determine(cfg, AutoKey::Revaluation, Some(&class))?, -l, -g),
    ])
}

/// Value of `local` at the group ratio of a balance (translated when it holds no value).
fn group_of(cfg: &Config, b: &StockBalance, local: Decimal, date: Date) -> R<Decimal> {
    if b.local.is_zero() {
        translate_rt(cfg, rt_for(cfg, DOC_PRICE_CHANGE), local, &cfg.local_currency, &cfg.group_currency, date)
    } else {
        share(b.group, local, b.local, decimals(cfg, &cfg.group_currency)?)
    }
}

pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    let Some(end) = previous_end(cfg, d.date)? else { return Ok(()) };
    match req {
        Request::PriceChange(r) => price_change(cfg, st, r, end, d),
        Request::GoodsMovement(_)
        | Request::Logistics(LogisticsRequest::StockMovement(_) | LogisticsRequest::Receipt(_) | LogisticsRequest::Assigned(_)) => {
            back_posting(cfg, st, end, d)
        }
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- price change (MAT-083)

fn price_change(cfg: &Config, st: &State, r: &PriceChange, end: Date, d: &mut Draft) -> R<()> {
    let (m, p) = (r.material.as_str(), r.plant.as_str());
    let changed_now = standing(st).any(|x| x.date > end && x.price_changes.iter().any(|c| c.material == m && c.plant == p));
    if changed_now {
        return Err(rule(m, "the price was changed in the current period: change it there"));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let c = closing(st, m, p, end);
    let new_l = if c.quantity.is_zero() { Decimal::ZERO } else { round_to(mul(c.quantity, r.price)?, dl) };
    let new_g = if c.quantity.is_zero() { Decimal::ZERO } else { group_of(cfg, &c, new_l, d.date)? };
    let (r1_l, r1_g) = (new_l - c.local, new_g - c.group);
    // This document revalues the previous period's closing quantity; the current period's
    // movements follow in the carry-forward. Today's stock must stay valid in between: never
    // worth less than zero with stock on hand, never a value on zero quantity (negative stock,
    // where allowed, is valued as it is).
    let have = st.stock_of(m, p);
    let (after_l, after_g) = (have.local + r1_l, have.group + r1_g);
    let invalid = if have.quantity > Decimal::ZERO {
        after_l < Decimal::ZERO || after_g < Decimal::ZERO
    } else {
        have.quantity.is_zero() && (!after_l.is_zero() || !after_g.is_zero())
    };
    if invalid {
        return Err(rule(m, "the previous-period revaluation would leave today's stock value invalid: change the price in the current period"));
    }
    // The whole change today (the price change's own draft) less the previous period's part.
    let (total_l, total_g) =
        d.stock.iter().filter(|s| s.material == m && s.plant == p).fold((Decimal::ZERO, Decimal::ZERO), |a, s| (a.0 + s.local, a.1 + s.group));
    let rest = (total_l - r1_l, total_g - r1_g);
    d.lines = stock_pair(cfg, m, p, r1_l, r1_g, "previous period")?;
    d.stock = if r1_l.is_zero() && r1_g.is_zero() {
        vec![]
    } else {
        vec![StockDelta { material: m.to_string(), plant: p.to_string(), quantity: Decimal::ZERO, local: r1_l, group: r1_g }]
    };
    d.text = format!("{} (previous period)", d.text);
    if !rest.0.is_zero() || !rest.1.is_zero() {
        let rec = d.materials.get_or_insert_with(Default::default);
        rec.carry_forward = Some(Pending { material: m.to_string(), plant: p.to_string(), price: r.price });
    }
    Ok(())
}

/// The document that carried forward the previous-period price change `doc`, if any.
pub(crate) fn carried_by(st: &State, doc: &str) -> Option<String> {
    standing(st).find(|d| d.materials.as_deref().is_some_and(|m| m.carried.as_deref() == Some(doc))).map(|d| d.number.clone())
}

pub(crate) fn carry_forward(cfg: &Config, st: &State, r: &CarryForward) -> R<Draft> {
    let (m, p) = (r.material.as_str(), r.plant.as_str());
    let pending = standing(st)
        .filter_map(|d| d.materials.as_deref().and_then(|x| x.carry_forward.as_ref()).map(|x| (d, x)))
        .filter(|(d, x)| x.material == m && x.plant == p && carried_by(st, &d.number).is_none())
        .last();
    let Some((orig, pend)) = pending else { return Err(Rejection::NothingToChange) };
    if r.date < orig.date || previous_end(cfg, r.date)?.is_some() {
        return Err(rule(m, "the carry-forward is dated in the current period"));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let have = st.stock_of(m, p);
    let target_l = if have.quantity.is_zero() { Decimal::ZERO } else { round_to(mul(have.quantity, pend.price)?, dl) };
    let target_g = if have.quantity.is_zero() { Decimal::ZERO } else { group_of(cfg, &have, target_l, r.date)? };
    let (l, g) = (target_l - have.local, target_g - have.group);
    let lines = stock_pair(cfg, m, p, l, g, "carried forward")?;
    let stock = if l.is_zero() && g.is_zero() {
        vec![]
    } else {
        vec![StockDelta { material: m.to_string(), plant: p.to_string(), quantity: Decimal::ZERO, local: l, group: g }]
    };
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Price change {m} {p} to {} carried forward", pend.price),
        lines,
        stock,
        material_movement: true,
        materials: Some(Box::new(MaterialsRecord { carried: Some(orig.number.clone()), ..MaterialsRecord::default() })),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- back-posting (MAT-106)

fn back_posting(cfg: &Config, st: &State, end: Date, d: &mut Draft) -> R<()> {
    let [sd] = d.stock.as_slice() else { return Ok(()) };
    if sd.quantity.is_zero() {
        return Ok(());
    }
    let (m, key, q) = (sd.material.clone(), sd.plant.clone(), sd.quantity);
    // Layered materials (FIFO, LIFO) have no period price: the layers value the movement.
    if super::layers::layered(cfg, &m) {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let standard = standard_price(cfg, st, &m, &key)?.is_some();
    // Value of the movement at the previous period's price.
    let (pl, pg) = if standard {
        let Some(price) = standard_at(cfg, st, &m, &key, end)? else { return Ok(()) };
        let l = round_to(mul(q, price)?, dl);
        let g = if sd.local.is_zero() { Decimal::ZERO } else { share(sd.group, l, sd.local, dg)? };
        (l, g)
    } else {
        // A moving-price receipt brings its own value.
        if q > Decimal::ZERO {
            return Ok(());
        }
        let c = closing(st, &m, &key, end);
        if c.quantity <= Decimal::ZERO {
            return Ok(());
        }
        (share(c.local, q, c.quantity, dl)?, share(c.group, q, c.quantity, dg)?)
    };
    let (rl, rg) = (sd.local - pl, sd.group - pg);
    if rl.is_zero() && rg.is_zero() {
        return Ok(());
    }
    let rd = if d.currency == cfg.local_currency {
        rl
    } else {
        translate_rt(cfg, rt_for(cfg, &d.doc_type), rl, &cfg.local_currency, &d.currency, d.date)?
    };
    // The line that takes the movement's value: its price difference, else its only
    // offsetting line; a receipt against GR/IR gets a price difference line.
    let mine = |l: &Line| l.material.as_deref().is_none_or(|x| x == m);
    let pd = d.lines.iter().position(|l| l.role == LineRole::PriceDifference && mine(l));
    let offsets: Vec<usize> = d
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.role, LineRole::Offsetting | LineRole::Consumption | LineRole::Entered | LineRole::AccountAssignment))
        .map(|(i, _)| i)
        .collect();
    let class = crate::valuation::class_for(cfg, &m, Some(&key))?;
    let at = match (pd, offsets.as_slice()) {
        (Some(i), _) => i,
        (None, [i]) => *i,
        (None, _) => {
            let Some(g) = d.lines.iter().find(|l| l.role == LineRole::GrIr) else { return Ok(()) };
            let mut x = new_line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?);
            x.material = Some(m.clone());
            x.plant = Some(key.clone());
            x.po = g.po.clone();
            d.lines.push(x);
            d.lines.len() - 1
        }
    };
    if let Some(l) = d.lines.get_mut(at) {
        l.doc += rd;
        l.local += rl;
        l.group += rg;
    }
    let mut x = new_line(LineRole::Revaluation, determine(cfg, AutoKey::Revaluation, Some(&class))?);
    x.material = Some(m.clone());
    x.plant = Some(key.clone());
    x.text = Some("previous-period price".to_string());
    (x.doc, x.local, x.group) = (-rd, -rl, -rg);
    d.lines.push(x);
    d.lines.retain(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()));
    Ok(())
}
