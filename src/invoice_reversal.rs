//! Reversal of a vendor invoice against a goods receipt (MAT-137): the price difference the
//! reversal takes back is split again by the stock on hand at reversal time, as a newly
//! valued invoice would be, instead of mirroring the stock share the invoice took.
//!
//! Example: 10 received at 1,000, invoiced at 10,400 (400 to stock), 5 issued, then the
//! invoice reversed. A mirror would take the whole 400 from the 5 left (price 960); the re-split
//! takes 200 from stock and 200 from price differences (price 1,000).

use crate::engine::{decimals, determine, new_line, standard_price, Draft};
use crate::logistics::{Amt, R};
use crate::model::*;
use crate::state::State;
use crate::valuation::{by_coverage, class_for};
use rust_decimal::Decimal;

/// Correction of the mirrored stock share of one material: a stock line, the opposite price
/// difference line and the stock value delta.
pub(crate) struct Resplit {
    pub stock: Line,
    pub price_difference: Line,
    pub delta: StockDelta,
}

/// The vendor invoice's material, plant and invoiced quantity, when the document is a plain
/// vendor invoice against a goods receipt: one GR/IR line with a positive quantity, and every
/// stock and price difference line on the same material and plant. Other documents of the
/// invoice type (order invoices with several lines, subsequent debits, revaluations) keep the
/// mirror.
fn invoice_material(orig: &Document) -> Option<(String, String, Decimal)> {
    if orig.doc_type != DOC_VENDOR_INVOICE || orig.logistics.is_some() {
        return None;
    }
    let mut grir = orig.lines.iter().filter(|l| l.role == LineRole::GrIr);
    let g = grir.next()?;
    if grir.next().is_some() {
        return None;
    }
    let (m, p, q) = (g.material.clone()?, g.plant.clone()?, g.quantity?);
    if q <= Decimal::ZERO {
        return None;
    }
    let same = orig
        .lines
        .iter()
        .filter(|l| matches!(l.role, LineRole::Stock | LineRole::PriceDifference))
        .all(|l| l.material.as_deref() == Some(m.as_str()) && l.plant.as_deref() == Some(p.as_str()));
    let stock_same = orig.stock.iter().all(|d| d.material == m && d.plant == p && d.quantity.is_zero());
    (same && stock_same).then_some((m, p, q))
}

fn plain(d: Decimal) -> Decimal {
    if d.is_zero() {
        Decimal::ZERO
    } else {
        d
    }
}

fn sum(orig: &Document, role: LineRole) -> Amt {
    orig.lines.iter().filter(|l| l.role == role).fold(Amt::default(), |a, l| a + Amt { doc: l.doc, local: l.local, group: l.group })
}

/// None when the document is not a plain vendor invoice (the caller mirrors as before);
/// otherwise the correction to add to the mirror (empty when the mirror already matches
/// today's coverage).
pub(crate) fn resplit(cfg: &Config, st: &State, orig: &Document) -> R<Option<Vec<Resplit>>> {
    // Invoices against order lines (several lines, credit memos, subsequent debits and
    // credits): split per order line (MAT-137).
    if orig.doc_type == DOC_VENDOR_INVOICE && orig.logistics.as_deref().is_some_and(|r| r.invoice.is_some()) {
        return crate::materials_ext::invrev::resplit(cfg, st, orig);
    }
    let Some((m, p, q)) = invoice_material(orig) else {
        return Ok(None);
    };
    // Layered materials (FIFO, LIFO): the mirror restores the invoice's layers exactly.
    if crate::materials_ext::layers::layered(cfg, &m) {
        return Ok(None);
    }
    // Nothing moved since the invoice: the mirror restores the stock exactly.
    if !crate::materials_ext::invrev::moved_since(st, &orig.number, &m, &p) {
        return Ok(None);
    }
    // The invoice's difference on the goods: its stock share plus its price difference share.
    let stock_share = sum(orig, LineRole::Stock);
    let difference = stock_share + sum(orig, LineRole::PriceDifference);
    let have = st.stock_of(&m, &p);
    let standard = standard_price(cfg, st, &m, &p)?.is_some();
    let (dd, dl, dg) = (decimals(cfg, &orig.currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    // What a new invoice taking the difference back would give to stock today.
    let wanted = by_coverage(-difference, &have, q, standard, dd, dl, dg)?;
    // The mirror gives -stock_share to stock; the correction moves it to `wanted`.
    let a = wanted + stock_share;
    // No negative zeros: they do not survive a JSON round trip (document hash).
    let a = Amt { doc: plain(a.doc), local: plain(a.local), group: plain(a.group) };
    if a.doc.is_zero() && a.local.is_zero() && a.group.is_zero() {
        return Ok(Some(Vec::new()));
    }
    let class = class_for(cfg, &m, Some(&p))?;
    let tag = |mut l: Line, v: Amt| {
        l.material = Some(m.clone());
        l.plant = Some(p.clone());
        l.po = orig.lines.iter().find(|x| x.role == LineRole::GrIr).and_then(|x| x.po.clone());
        (l.doc, l.local, l.group) = (v.doc, v.local, v.group);
        l
    };
    let stock = tag(new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?), a);
    let price_difference = tag(new_line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?), -a);
    let delta = StockDelta { material: m.clone(), plant: p.clone(), quantity: Decimal::ZERO, local: a.local, group: a.group };
    Ok(Some(vec![Resplit { stock, price_difference, delta }]))
}

/// Adds the re-split to a reversal draft whose lines and stock already mirror the invoice.
pub(crate) fn apply(d: &mut Draft, fix: Vec<Resplit>) {
    for r in fix {
        d.lines.push(r.stock);
        d.lines.push(r.price_difference);
        if !r.delta.local.is_zero() || !r.delta.group.is_zero() {
            d.stock.push(r.delta);
        }
    }
}
