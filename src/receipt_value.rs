//! Value correction of an order receipt for a changed content (the materials spec MAT-162).
//!
//! Materials bought by their content (an active ingredient, a proportion of the batch) are
//! received by the delivered quantity; when the content of the received batch is known (or
//! corrected) later, the receipt is revalued: the order price times the change of the content
//! quantity moves between stock and GR/IR, with no change of the stock quantity or of the
//! received quantity of the order line. The receipt's GR/IR value changes with it, so the
//! invoice clears the corrected value. Stock takes the change by coverage of the receipt's
//! quantity by the stock on hand (moving price), the rest goes to price differences (all of it
//! at standard price). An account-assigned order line charges its object instead. The
//! correction is undone by reversing its document.
//!
//! Requested as an order-receipt line with action `ValueIncrease` or `ValueDecrease`: the
//! quantity is the change of the content quantity in the order unit, and `receipt` names the
//! receipt corrected.

use crate::logistics::{line_value, Amt, ItemCategory, ReceiptDelta, R};
use crate::model::*;
use crate::po_receipt::{latest_receipt, Ctx, OrderReceipt, Out, ReceiptLine};
use rust_decimal::Decimal;
use std::ops::{Neg, Sub};

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

/// Post the value correction of one receipt by `q` (content quantity, base unit).
pub(crate) fn adjust(cx: &Ctx, out: &mut Out, r: &OrderReceipt, rl: &ReceiptLine, q: Decimal, up: bool) -> R<()> {
    let want = rl.receipt.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "receipt" })?;
    let (id, it) = latest_receipt(cx, Some(want))?;
    if cx.line.gr_non_valuated || cx.line.free_of_charge || cx.line.returns_item {
        return Err(rule(&cx.key, "only a valuated receipt at the order price is revalued by its content"));
    }
    if matches!(cx.line.category, ItemCategory::Subcontracting | ItemCategory::StockTransport) {
        return Err(rule(&cx.key, "a subcontract or transport receipt is corrected by reversing its document"));
    }
    if it.quantity <= Decimal::ZERO {
        return Err(Rejection::NoOpenGoodsReceipt(cx.key.clone()));
    }
    let m = cx.money(r.date, DOC_GOODS_RECEIPT)?;
    let mut v = m.doc(line_value(cx.cfg, cx.line, q, m.dd)?)?;
    if !up {
        v = v.neg();
        // The receipt's value never goes below zero.
        if it.value.doc + v.doc < Decimal::ZERO {
            return Err(Rejection::NotPositive("receipt value after the correction"));
        }
    }
    if cx.line.is_stock() {
        let mat = cx.mat()?.to_string();
        let have = out.have(cx.st, &mat, &cx.line.plant);
        let standard = cx.standard()?.is_some();
        let s: Amt = crate::valuation::by_coverage(v, &have, it.quantity, standard, m.dd, m.dl, m.dg)?;
        let mut sl = cx.stock_line(s, Decimal::ZERO)?;
        sl.quantity = None;
        out.push(sl);
        let mut gl = cx.grir_line(v.neg(), Decimal::ZERO)?;
        gl.quantity = None;
        out.push(gl);
        out.push(cx.pd_line(v.sub(s))?);
        out.stock_delta(&mat, &cx.line.plant, Decimal::ZERO, s);
    } else {
        out.push(cx.object_line(v)?);
        let mut gl = cx.grir_line(v.neg(), Decimal::ZERO)?;
        gl.quantity = None;
        out.push(gl);
    }
    out.grir.push(cx.grir_delta(true, Decimal::ZERO, v));
    out.rec.receipts.push(ReceiptDelta {
        receipt: id,
        key: cx.key.clone(),
        date: it.date,
        delivery_note: None,
        bill_of_lading: None,
        storage_location: it.storage_location.clone(),
        stock_type: it.stock_type,
        quantity: Decimal::ZERO,
        value: v,
        costs: vec![],
        invoiced: Decimal::ZERO,
        cleared: Amt::default(),
    });
    Ok(())
}
