//! Reversal of an invoice against order lines (MAT-137): the value difference each goods line
//! of the invoice put on stock and price differences is split again by the stock on hand at
//! reversal, as for a plain vendor invoice (`invoice_reversal`), instead of mirroring the stock
//! share the invoice took. Covers invoices with several lines, credit memos and subsequent
//! debits and credits.
//!
//! The quantity a line's difference belongs to is the quantity on its GR/IR line (invoice,
//! credit memo); a subsequent debit or credit has none and relates to the quantity invoiced on
//! the order line up to and including the original document. Lines of the same material and
//! plant are taken in document order, each seeing the corrections of the lines before it.
//!
//! When no later document moved the stock (quantity or value) of a line's material and plant,
//! the reversal mirrors the invoice for that record: the stock is exactly as the invoice left
//! it, so taking back what the invoice gave restores the state it was posted on. Re-splitting
//! it would see the stock after the invoice instead of before it and could differ (two lines on
//! one record whose stock the first line drove to zero).

use crate::engine::{decimals, determine, new_line, standard_price};
use crate::invoice_reversal::Resplit;
use crate::logistics::{Amt, R};
use crate::model::*;
use crate::state::State;
use crate::valuation::{by_coverage, class_for};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn plain(d: Decimal) -> Decimal {
    if d.is_zero() {
        Decimal::ZERO
    } else {
        d
    }
}

fn amt(l: &Line) -> Amt {
    Amt { doc: l.doc, local: l.local, group: l.group }
}

/// Quantity invoiced on an order line by the documents up to and including `upto`.
fn invoiced_upto(st: &State, key: &str, upto: &str) -> Decimal {
    let mut q = Decimal::ZERO;
    for n in &st.order {
        if let Some(rec) = st.documents.get(n).and_then(|d| d.logistics.as_deref()) {
            q += rec.lines.iter().filter(|l| l.key == key).map(|l| l.invoiced).sum::<Decimal>();
        }
        if n == upto {
            break;
        }
    }
    q
}

/// A document after `orig` moved the stock (quantity or value) of the record.
pub(crate) fn moved_since(st: &State, orig: &str, m: &str, p: &str) -> bool {
    st.order
        .iter()
        .skip_while(|n| n.as_str() != orig)
        .skip(1)
        .filter_map(|n| st.documents.get(n))
        .any(|d| d.stock.iter().any(|s| s.material == m && s.plant == p))
}

/// None when the document is not an order invoice whose goods lines can be split again.
pub(crate) fn resplit(cfg: &Config, st: &State, orig: &Document) -> R<Option<Vec<Resplit>>> {
    if orig.stock.iter().any(|s| !s.quantity.is_zero()) {
        return Ok(None);
    }
    // Order line keys of the stock and price-difference lines, in document order.
    let mut keys: Vec<String> = Vec::new();
    for l in orig.lines.iter().filter(|l| matches!(l.role, LineRole::Stock | LineRole::PriceDifference)) {
        match &l.po {
            Some(k) if !keys.contains(k) => keys.push(k.clone()),
            Some(_) => {}
            // A material line of the invoice (no order line): keep the mirror.
            None => {}
        }
    }
    let (dd, dl, dg) = (decimals(cfg, &orig.currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut pending: BTreeMap<(String, String), Amt> = BTreeMap::new();
    let mut out = Vec::new();
    for key in keys {
        let k = key.as_str();
        let of_key = |role: LineRole| orig.lines.iter().filter(move |l| l.role == role && l.po.as_deref() == Some(k));
        let Some(first) = of_key(LineRole::Stock).chain(of_key(LineRole::PriceDifference)).next() else { continue };
        let (Some(m), Some(p)) = (first.material.clone(), first.plant.clone()) else { continue };
        // Layered materials (FIFO, LIFO): the mirror restores the invoice's layers exactly.
        if super::layers::layered(cfg, &m) {
            continue;
        }
        // Nothing moved since the invoice: the mirror restores the stock exactly.
        if !moved_since(st, &orig.number, &m, &p) {
            continue;
        }
        let stock_share = of_key(LineRole::Stock).fold(Amt::default(), |a, l| a + amt(l));
        let difference = stock_share + of_key(LineRole::PriceDifference).fold(Amt::default(), |a, l| a + amt(l));
        let grir_q: Decimal = of_key(LineRole::GrIr).filter_map(|l| l.quantity).map(|q| q.abs()).sum();
        let q = if grir_q > Decimal::ZERO { grir_q } else { invoiced_upto(st, &key, &orig.number).abs() };
        if q <= Decimal::ZERO {
            continue;
        }
        let mut have = st.stock_of(&m, &p);
        if let Some(x) = pending.get(&(m.clone(), p.clone())) {
            have.local += x.local;
            have.group += x.group;
        }
        let standard = standard_price(cfg, st, &m, &p)?.is_some();
        let wanted = by_coverage(-difference, &have, q, standard, dd, dl, dg)?;
        let e = pending.entry((m.clone(), p.clone())).or_default();
        *e = *e + wanted;
        let a = wanted + stock_share;
        let a = Amt { doc: plain(a.doc), local: plain(a.local), group: plain(a.group) };
        if a.is_zero() {
            continue;
        }
        let class = class_for(cfg, &m, Some(&p))?;
        let tag = |mut l: Line, v: Amt| {
            l.material = Some(m.clone());
            l.plant = Some(p.clone());
            l.po = Some(key.clone());
            (l.doc, l.local, l.group) = (v.doc, v.local, v.group);
            l
        };
        out.push(Resplit {
            stock: tag(new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?), a),
            price_difference: tag(new_line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?), -a),
            delta: StockDelta { material: m.clone(), plant: p.clone(), quantity: Decimal::ZERO, local: a.local, group: a.group },
        });
    }
    Ok(Some(out))
}
