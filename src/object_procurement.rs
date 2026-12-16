//! Special procurement into sales-order and project stock (PLN-082, build decision 39).
//!
//! Non-valuated sales-order or project stock carries quantity only: what is procured for it is
//! consumed by the object, the project element or the sales-order item's profitability segment, on
//! the material's consumption element (the order line's account assignment, set when the
//! requisition is converted). Each kind of special procurement charges the object when the
//! material reaches it:
//! - subcontracting: the receipt charges the subcontractor's fee and the components it
//!   consumed (taken out of the stock provided to the vendor at their plant value) to the
//!   object, against GR/IR and the component stock;
//! - stock transfer: the issue moves the value from the supplying plant into the receiving
//!   plant as for every transport order; the receipt takes it out of the receiving plant at its
//!   value and charges the object (a one-step issue does both at once); planned delivery costs
//!   go to the object as well;
//! - consignment: the vendor's goods are withdrawn at the receipt: the object is charged at the
//!   consignment price against the consignment liability, settled with the vendor like any
//!   withdrawal (an account-assigned consignment item is consumed at once in the reference).
//!
//! Consignment into valuated sales-order or project stock: the receipt withdraws the goods into
//! the object's valuation record (stock at its standard or at the consignment price, the
//! difference to price differences) against the consignment liability; the vendor's own
//! consignment stock cannot be assigned to a customer object, so the liability arises at the
//! receipt.

use crate::engine::{decimals, mul, round_to};
use crate::logistics::*;
use crate::inventory_state::{SettleKind, Withdrawal, WithdrawalDelta};
use crate::model::*;
use crate::po_receipt::{Ctx, Out};
use crate::state::State;
use crate::valuation;
use rust_decimal::Decimal;

/// A consignment line whose receipt is a withdrawal: account-assigned (non-valuated object
/// stock, a cost centre) or for a valuated sales-order or project stock.
pub(crate) fn consignment_withdrawn(l: &OrderLine) -> bool {
    l.category == ItemCategory::Consignment && (l.account_assignment.is_some() || l.plant.contains('|'))
}

/// Receipt of a consignment line into object stock: withdrawal at the consignment price.
pub(crate) fn consignment_receipt(cx: &Ctx, out: &mut Out, m: &Money, q: Decimal, sloc: &str, t: StockType, mut rd: ReceiptDelta) -> R<()> {
    let mat = cx.mat()?.to_string();
    let plant = valuation::real_plant(&cx.line.plant).to_string();
    let (price, cur) = crate::special_stock::special_price(cx.cfg, &cx.order.vendor, &mat, &plant, m.date, false)?;
    let dc = decimals(cx.cfg, &cur)?;
    let a = m.in_currency(&cur, round_to(mul(price, q)?, dc))?;
    if a.doc <= Decimal::ZERO {
        return Err(Rejection::NotPositive("value"));
    }
    let liab = cx.cfg.inventory.consignment_liability_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "liability account" })?;
    if cx.line.is_stock() {
        // Valuated object stock: into the object's valuation record.
        let s = match cx.standard()? {
            Some(p) => m.local(mul(p, q)?)?,
            None => a,
        };
        out.push(cx.stock_line(s, q)?);
        out.push(cx.pd_line(a - s)?);
        out.stock_delta(&mat, &cx.line.plant, q, s);
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, sloc, t), q);
    } else {
        // Non-valuated object stock: consumed by the object.
        out.push(cx.object_line(a)?);
    }
    let mut l = cx.mk(LineRole::SpecialLiability, liab.clone(), -a);
    l.quantity = Some(q);
    l.assignment = Some(cx.order.vendor.clone());
    out.push(l);
    let w = Withdrawal {
        vendor: cx.order.vendor.clone(),
        kind: SettleKind::Consignment,
        material: mat,
        plant: cx.line.plant.clone(),
        quantity: q,
        date: m.date,
        account: liab,
        currency: m.cur.clone(),
        amount: a,
    };
    let mm = out.rec.inventory.get_or_insert_with(Default::default);
    mm.withdrawals.push(WithdrawalDelta { id: rd.receipt.clone(), add: true, entry: w });
    rd.value = a;
    out.rec.receipts.push(rd);
    Ok(())
}

/// Receipt of an account-assigned stock transport line: the quantity in transit is consumed by
/// the object at the receiving plant's value (the issue brought the value there).
pub(crate) fn transport_consumption(cx: &Ctx, out: &mut Out, m: &Money, q: Decimal) -> R<()> {
    let mat = cx.mat()?.to_string();
    let plant = cx.line.plant.clone();
    let have = out.have(cx.st, &mat, &plant);
    if q > have.quantity {
        return Err(Rejection::InsufficientStock { material: mat, plant, available: have.quantity, requested: q });
    }
    let (l, g) = valuation::take(&have, q, m.dl, m.dg)?;
    let mut a = m.local(l)?;
    a.group = g;
    out.push(cx.stock_line(-a, q)?);
    out.push(cx.object_line(a)?);
    out.stock_delta(&mat, &plant, -q, -a);
    Ok(())
}

/// One-step issue of an account-assigned stock transport line: what the transfer brought into
/// the receiving plant (`d`, the transfer document) is consumed by the object at once.
pub(crate) fn transport_one_step(cfg: &Config, st: &State, po: &str, item: u32, q: Decimal, d: &mut crate::engine::Draft) -> R<()> {
    let cx = crate::po_receipt::find(cfg, st, po, item)?;
    let mat = cx.mat()?.to_string();
    let plant = cx.line.plant.clone();
    let mut s = Amt::default();
    for x in d.stock.iter().filter(|x| x.material == mat && x.plant == plant) {
        s = s + Amt { doc: x.local, local: x.local, group: x.group };
    }
    let mut credit = cx.stock_line(-s, q)?;
    credit.po = Some(cx.key.clone());
    for l in [credit, cx.object_line(s)?] {
        if !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) {
            d.lines.push(l);
        }
    }
    d.stock.push(valuation::delta(&mat, &plant, -q, -s));
    Ok(())
}
