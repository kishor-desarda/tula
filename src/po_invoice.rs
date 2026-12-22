//! Invoice verification against order lines: one invoice over several orders and receipts,
//! credit memos and subsequent debits/credits, delivery-cost lines, G/L and material lines,
//! unplanned delivery costs, header total with small differences, invoice reduction, the
//! net cash-discount method, down payments, prepayment, parked and held invoices, duplicate
//! check, tolerance keys, stochastic and manual blocks and the release of blocks.
//! Cases MAT-108..MAT-146 in the materials spec.

use crate::engine::{
    account, check_scale, decimals, determine, determine_side, div, engine_message, mul, new_line, round_to, share, standard_price, Draft,
};
use crate::logistics::*;
use crate::model::*;
use crate::po_receipt::{find, Ctx, Out};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ops::{Add, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvoiceKind {
    #[default]
    Invoice,
    /// Reduces the invoiced quantity.
    CreditMemo,
    /// Value only, upward.
    SubsequentDebit,
    /// Value only, downward.
    SubsequentCredit,
}

/// The vendor billed more than is owed: the line carries the correct quantity and amount,
/// this the vendor's figures; the difference goes to the reduction account and a credit
/// memo to the vendor follows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reduction {
    #[serde(default)]
    pub vendor_quantity: Option<Decimal>,
    pub vendor_amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLine {
    pub po: String,
    pub item: u32,
    pub quantity: Decimal,
    /// Unit of `quantity`; empty = the order unit, "" = the base unit.
    #[serde(default)]
    pub unit: Option<String>,
    /// Positive, order currency.
    pub amount: Decimal,
    /// Receipt cleared (receipt-based verification); default the oldest open ones.
    #[serde(default)]
    pub receipt: Option<ItemRef>,
    /// Delivery-cost condition billed by this line (planned delivery costs).
    #[serde(default)]
    pub condition: Option<String>,
    /// No more invoices expected for the line.
    #[serde(default)]
    pub final_invoice: bool,
    /// Quantity billed in the order price unit (order-price-quantity check).
    #[serde(default)]
    pub price_quantity: Option<Decimal>,
    #[serde(default)]
    pub reduction: Option<Reduction>,
    /// Tax code of the line (default: the delivery cost's code for a cost line, else the
    /// order line's code); taxed by the tax module.
    #[serde(default)]
    pub tax_code: Option<String>,
}

/// Direct G/L line in an invoice; positive = same direction as the goods (debit for an
/// invoice).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlLine {
    pub account: String,
    pub amount: Decimal,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub assignment: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub tax_code: Option<String>,
}

/// Direct material line: changes the material's value like a material debit/credit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialLine {
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderInvoice {
    pub date: Date,
    pub vendor: String,
    pub vendor_account: String,
    pub currency: String,
    #[serde(default)]
    pub kind: InvoiceKind,
    /// Header total as billed; checked against the lines (small differences).
    #[serde(default)]
    pub gross: Option<Decimal>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub terms: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Date of the exchange rate (default the posting date).
    #[serde(default)]
    pub translation_date: Option<Date>,
    /// Typed rate (1 invoice currency = rate company currency); default the order's fixed
    /// rate, else the table.
    #[serde(default)]
    pub rate: Option<Decimal>,
    #[serde(default)]
    pub lines: Vec<InvoiceLine>,
    #[serde(default)]
    pub gl_lines: Vec<GlLine>,
    #[serde(default)]
    pub material_lines: Vec<MaterialLine>,
    /// Add every open receipt with this delivery note or bill of lading.
    #[serde(default)]
    pub delivery_note: Option<String>,
    /// Delivery costs the order did not foresee.
    #[serde(default)]
    pub unplanned_cost: Option<Decimal>,
    #[serde(default)]
    pub manual_block: bool,
    /// Draw (0..9999) for the stochastic block; default derived from the invoice.
    #[serde(default)]
    pub random: Option<u32>,
    /// Down payments (vendor debit items assigned to an order of this invoice) cleared here.
    #[serde(default)]
    pub down_payments: Vec<ItemRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkInvoice {
    pub invoice: OrderInvoice,
    /// Saved incomplete (held): not checked at all.
    #[serde(default)]
    pub held: bool,
    /// Post the vendor liability now (against the prepayment clearing account).
    #[serde(default)]
    pub prepayment: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostParked {
    pub id: String,
    pub date: Date,
    /// Completed version of the invoice; default as parked.
    #[serde(default)]
    pub invoice: Option<Box<OrderInvoice>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteParked {
    pub id: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReductionCreditMemo {
    pub date: Date,
    /// The invoice that was reduced.
    pub invoice: String,
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

// ---------------------------------------------------------------- tolerances

fn tolerance(cfg: &Config, key: ToleranceKey) -> Option<&Tolerance> {
    cfg.tolerances.iter().find(|t| t.key == key)
}

/// True if a signed variance breaks an active limit; `pct: None` = no base (breaks any
/// active percentage limit unless the variance is zero).
fn exceeds(t: &Tolerance, abs: Decimal, pct: Option<Decimal>) -> bool {
    let abs_hit = t.upper_abs.is_some_and(|u| abs > u) || t.lower_abs.is_some_and(|l| abs < -l);
    let pct_hit = match pct {
        Some(p) => t.upper_pct.is_some_and(|u| p > u) || t.lower_pct.is_some_and(|l| p < -l),
        None => !abs.is_zero() && (t.upper_pct.is_some() || t.lower_pct.is_some()),
    };
    abs_hit || pct_hit
}

fn pct_of(part: Decimal, base: Decimal) -> R<Option<Decimal>> {
    Ok(if base.is_zero() { None } else { Some(div(mul(part, Decimal::ONE_HUNDRED)?, base)?) })
}

// ---------------------------------------------------------------- building blocks

/// Which way a line goes, in the orientation of an ordinary invoice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Invoice,
    Credit,
    SubDebit,
    SubCredit,
}

impl Op {
    fn of(k: InvoiceKind) -> Self {
        match k {
            InvoiceKind::Invoice => Op::Invoice,
            InvoiceKind::CreditMemo => Op::Credit,
            InvoiceKind::SubsequentDebit => Op::SubDebit,
            InvoiceKind::SubsequentCredit => Op::SubCredit,
        }
    }
    /// +1 when the vendor is credited (invoice, subsequent debit).
    fn k(self) -> Decimal {
        match self {
            Op::Invoice | Op::SubDebit => Decimal::ONE,
            Op::Credit | Op::SubCredit => Decimal::NEGATIVE_ONE,
        }
    }
}

struct Inv<'a> {
    cfg: &'a Config,
    st: &'a State,
    r: &'a OrderInvoice,
    m: Money<'a>,
    out: Out,
    blocks: BTreeSet<BlockReason>,
    keys: Vec<String>,
}

/// Distribute a value difference of an order line: stock lines by the stock still on hand
/// (`cover` = the quantity the difference belongs to; never driving stock value below zero;
/// standard price: all to price differences), account-assigned lines to their object.
fn distribute(inv: &mut Inv, cx: &Ctx, diff: Amt, cover: Decimal) -> R<()> {
    if diff.is_zero() {
        return Ok(());
    }
    if !cx.line.is_stock() {
        let l = cx.object_line(diff)?;
        inv.out.push(l);
        return Ok(());
    }
    let mat = cx.mat()?.to_string();
    let have = inv.out.have(inv.st, &mat, &cx.line.plant);
    let standard = cx.standard()?.is_some();
    let s = stock_part(&inv.m, diff, &have, cover, standard)?;
    if !s.is_zero() {
        let mut x = cx.stock_line(s, Decimal::ZERO)?;
        x.quantity = None;
        inv.out.push(x);
        inv.out.stock_delta(&mat, &cx.line.plant, Decimal::ZERO, s);
    }
    let p = cx.pd_line(diff.sub(s))?;
    inv.out.push(p);
    Ok(())
}

fn stock_part(m: &Money, d: Amt, have: &crate::state::StockBalance, q: Decimal, standard: bool) -> R<Amt> {
    let ratio = if standard || have.quantity <= Decimal::ZERO || q <= Decimal::ZERO {
        Decimal::ZERO
    } else if have.quantity >= q {
        Decimal::ONE
    } else {
        div(have.quantity, q)?
    };
    let mut s =
        Amt { doc: round_to(mul(d.doc, ratio)?, m.dd), local: round_to(mul(d.local, ratio)?, m.dl), group: round_to(mul(d.group, ratio)?, m.dg) };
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

/// Split a difference into its price part (at the invoice rate) and, if the company posts
/// exchange differences separately, the exchange part.
fn split_fx(inv: &Inv, diff: Amt) -> R<(Amt, Amt)> {
    if !inv.cfg.exchange_difference_separate {
        return Ok((diff, Amt::default()));
    }
    let price = inv.m.doc(diff.doc)?;
    Ok((price, Amt { doc: Decimal::ZERO, local: diff.local - price.local, group: diff.group - price.group }))
}

fn fx_line(inv: &mut Inv, cx: &Ctx, fx: Amt) -> R<()> {
    if fx.local.is_zero() && fx.group.is_zero() {
        return Ok(());
    }
    let class = cx.class()?;
    let l = cx.mk(LineRole::ExchangeDifference, determine(inv.cfg, AutoKey::ExchangeDifference, class.as_deref())?, fx);
    inv.out.push(l);
    Ok(())
}

fn open_of(st: &State, key: &str, sign: Decimal) -> (Decimal, Amt, Decimal, Amt) {
    match st.open_receipts.get(key) {
        Some(o) => (
            o.quantity * sign,
            Amt { doc: o.doc, local: o.local, group: o.group }.times(sign),
            o.received_quantity * sign,
            Amt { doc: o.received_doc, local: o.received_local, group: o.received_group }.times(sign),
        ),
        None => (Decimal::ZERO, Amt::default(), Decimal::ZERO, Amt::default()),
    }
}

/// One goods line of the invoice. `a` is the line's own amount (tolerances), `extra` the
/// share of unplanned costs less discount it carries into valuation.
struct GoodsIn<'a> {
    cx: Ctx<'a>,
    il: &'a InvoiceLine,
    q: Decimal,
    a: Decimal,
    extra: Decimal,
    op: Op,
}

fn goods_line(inv: &mut Inv, g: GoodsIn) -> R<()> {
    let GoodsIn { cx, il, q, a, extra, op } = g;
    let line = cx.line;
    let status = inv.st.logistics.line(&cx.key);
    // Returns items run the other way: the invoice credits us.
    let sign = if line.returns_item { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    if line.free_of_charge {
        return Err(rule(&cx.key, "a free-of-charge item is not invoiced"));
    }
    if line.category == ItemCategory::Consignment {
        return Err(rule(&cx.key, "a consignment line is settled by its withdrawals, not invoiced"));
    }
    if op == Op::Invoice && status.final_invoice > 0 {
        return Err(rule(&cx.key, "final invoice already posted"));
    }
    if line.returns_item && line.gr_based {
        return Err(rule(&cx.key, "returns items are matched per line"));
    }
    let av = inv.m.doc(a + extra)?;
    let k = op.k();
    let valuated = line.goods_receipt && !line.gr_non_valuated;
    let mut rec_inv = Decimal::ZERO;
    let mut rec_amount = k * sign * a;
    match op {
        Op::Invoice | Op::Credit if !valuated => {
            // No GR/IR: the whole amount to the object; quantities checked against what was
            // received (or ordered, without receipt).
            let base = if line.goods_receipt { status.received } else { ordered_base(inv.cfg, line)? };
            if op == Op::Invoice {
                let excess = (status.invoiced + q - base).max(Decimal::ZERO).min(q);
                if line.gr_based && excess > Decimal::ZERO {
                    return Err(Rejection::GrBasedQuantityExceeded { po: cx.key.clone(), received: base - status.invoiced, invoiced: q });
                }
                if excess > Decimal::ZERO && line.limit.is_none() {
                    let ev = inv.m.doc(share(a, excess, q, inv.m.dd)?)?;
                    quantity_block(inv, &status, excess, ev.local, base)?;
                }
                rec_inv = q;
            } else {
                if q > status.invoiced {
                    return Err(Rejection::CreditExceedsInvoiced { po: cx.key.clone(), invoiced: status.invoiced, requested: q });
                }
                rec_inv = -q;
            }
            distribute(inv, &cx, av.times(k * sign), q)?;
        }
        Op::Invoice => {
            let (oq, oa, _, _) = open_of(inv.st, &cx.key, sign);
            let (matched, c, close_q) = if line.gr_based {
                let (mut c, n) = allocate_receipts(inv, &cx, q, il.receipt.as_ref(), il.final_invoice)?;
                // Clearing the line's whole open quantity clears its open value exactly, in every
                // currency: receipt-level shares can drift a minor unit from the line over several
                // partial invoices. The difference goes to the last receipt cleared.
                if oq > Decimal::ZERO && n == oq && c != oa {
                    let d = oa.sub(c);
                    if let Some(last) = inv.out.rec.receipts.last_mut() {
                        last.cleared = last.cleared.add(d);
                    }
                    c = oa;
                }
                (q, c, n)
            } else {
                let matched = q.min(oq.max(Decimal::ZERO));
                if il.final_invoice && oq > Decimal::ZERO && matched < oq {
                    // Final invoice: the whole open GR/IR of the line is cleared.
                    (matched, oa, oq)
                } else {
                    (matched, if matched.is_zero() { Amt::default() } else { inv.m.part(oa, matched, oq)? }, matched)
                }
            };
            let excess = q - matched;
            let ex = if excess.is_zero() { Amt::default() } else { inv.m.doc(share(a + extra, excess, q, inv.m.dd)?)? };
            let diff = av.sub(ex).sub(c);
            // Tolerances on the line's own amount.
            let own_matched = a - if excess.is_zero() { Decimal::ZERO } else { share(a, excess, q, inv.m.dd)? };
            let pd = own_matched - c.doc;
            if !matched.is_zero() {
                let key = if line.estimated_price { ToleranceKey::EstimatedPrice } else { ToleranceKey::PriceVariance };
                let key = if tolerance(inv.cfg, key).is_some() { key } else { ToleranceKey::PriceVariance };
                if let Some(t) = tolerance(inv.cfg, key) {
                    if exceeds(t, inv.m.doc(pd)?.local, pct_of(pd, c.doc)?) {
                        inv.blocks.insert(BlockReason::Price);
                    }
                }
            }
            if excess > Decimal::ZERO {
                let ev = inv.m.doc(share(a, excess, q, inv.m.dd)?)?;
                quantity_block(inv, &status, excess, ev.local, oq.max(Decimal::ZERO))?;
            }
            let (price, fx) = split_fx(inv, diff)?;
            let gl = cx.grir_line(c.add(ex).times(sign), q)?;
            inv.out.push(gl);
            distribute(inv, &cx, price.times(sign), matched.max(close_q))?;
            fx_line(inv, &cx, fx.times(sign))?;
            inv.out.grir.push(cx.grir_delta(false, -(close_q + excess) * sign, c.add(ex).times(sign).neg()));
            rec_inv = q;
        }
        Op::Credit => {
            if q > status.invoiced {
                return Err(Rejection::CreditExceedsInvoiced { po: cx.key.clone(), invoiced: status.invoiced, requested: q });
            }
            let (oq, oa, rq, ra) = open_of(inv.st, &cx.key, sign);
            let e = if status.final_invoice > 0 {
                Amt::default()
            } else if line.gr_based {
                credit_receipts(inv, &cx, q, il.receipt.as_ref())?
            } else {
                let ahead = (-oq).max(Decimal::ZERO);
                let pa = q.min(ahead);
                let mut e = if pa.is_zero() { Amt::default() } else { inv.m.part(oa.neg(), pa, ahead)? };
                let rest = q - pa;
                if !rest.is_zero() {
                    if rq <= Decimal::ZERO {
                        return Err(Rejection::GrirHistoryInconsistent(cx.key.clone()));
                    }
                    e = e.add(inv.m.part(ra, rest, rq)?);
                }
                e
            };
            let diff = e.sub(av);
            if status.final_invoice == 0 {
                let gl = cx.grir_line(e.neg().times(sign), q)?;
                inv.out.push(gl);
                inv.out.grir.push(cx.grir_delta(false, q * sign, e.times(sign)));
            }
            let (price, fx) = split_fx(inv, diff)?;
            distribute(inv, &cx, price.times(sign), q)?;
            fx_line(inv, &cx, fx.times(sign))?;
            rec_inv = -q;
        }
        Op::SubDebit | Op::SubCredit => {
            let cost = av.times(k);
            let mut g = Amt::default();
            if valuated && status.final_invoice == 0 {
                let (oq, oa, _, _) = open_of(inv.st, &cx.key, sign);
                let ahead = (-oq).max(Decimal::ZERO);
                let na = q.min(ahead);
                if !na.is_zero() {
                    g = inv.m.part(cost, na, q)?;
                    for (x, open) in [(&mut g.doc, oa.doc), (&mut g.local, oa.local), (&mut g.group, oa.group)] {
                        if open <= Decimal::ZERO && *x < open {
                            *x = open;
                        }
                    }
                }
            }
            if !g.is_zero() {
                let gl = cx.grir_line(g.times(sign), Decimal::ZERO)?;
                inv.out.push(gl);
                inv.out.grir.push(cx.grir_delta(false, Decimal::ZERO, g.times(sign).neg()));
            }
            distribute(inv, &cx, cost.sub(g).times(sign), q)?;
            rec_amount = k * sign * a;
        }
    }
    // Further checks that block payment (invoices only).
    if op == Op::Invoice {
        line_checks(inv, &cx, il, q, a, &status)?;
    }
    let fin = i32::from(op == Op::Invoice && il.final_invoice);
    inv.out.rec.with_line(&cx.key, |l| {
        l.invoiced += rec_inv;
        l.invoiced_amount += rec_amount;
        l.final_invoice += fin;
    });
    if !inv.keys.contains(&cx.key) {
        inv.keys.push(cx.key.clone());
    }
    Ok(())
}

/// Quantity variance: zero receipt uses its own key when configured.
fn quantity_block(inv: &mut Inv, status: &LineStatus, excess: Decimal, value_local: Decimal, received: Decimal) -> R<()> {
    let zero = status.received.is_zero();
    let t = if zero { tolerance(inv.cfg, ToleranceKey::QuantityNoReceipt) } else { None };
    let (t, pct) = match t {
        Some(t) => (Some(t), None),
        None => (tolerance(inv.cfg, ToleranceKey::QuantityVariance), pct_of(excess, received)?),
    };
    if let Some(t) = t {
        if exceeds(t, value_local, pct) {
            inv.blocks.insert(BlockReason::Quantity);
        }
    }
    Ok(())
}

/// Receipts as earlier lines of the same invoice leave them: two lines on one receipt (or on
/// the oldest open ones) share what is open instead of each invoicing all of it
///.
fn with_earlier_lines(inv: &Inv, items: Vec<(ItemRef, ReceiptItem)>) -> Vec<(ItemRef, ReceiptItem)> {
    items
        .into_iter()
        .map(|(id, mut it)| {
            for d in inv.out.rec.receipts.iter().filter(|d| d.receipt == id) {
                it.invoiced += d.invoiced;
                it.cleared = it.cleared.add(d.cleared);
            }
            (id, it)
        })
        .collect()
}

/// Receipt-based verification: clear `q` from the named receipt or the oldest open ones,
/// each at its own value. Returns the cleared value and the GR/IR quantity closed.
fn allocate_receipts(inv: &mut Inv, cx: &Ctx, q: Decimal, wanted: Option<&ItemRef>, fin: bool) -> R<(Amt, Decimal)> {
    let s = &inv.st.logistics;
    let items: Vec<(ItemRef, ReceiptItem)> = match wanted {
        Some(w) => {
            let it = s.receipts.get(w).filter(|r| r.key == cx.key).ok_or_else(|| Rejection::UnknownReceipt(w.clone()))?;
            vec![(w.clone(), it.clone())]
        }
        None => s.receipts_of(&cx.key).into_iter().map(|(i, r)| (i.clone(), r.clone())).collect(),
    };
    let items = with_earlier_lines(inv, items);
    let open: Decimal = items.iter().map(|(_, r)| r.open_quantity().max(Decimal::ZERO)).sum();
    if q > open {
        return Err(Rejection::GrBasedQuantityExceeded { po: cx.key.clone(), received: open, invoiced: q });
    }
    let mut left = q;
    let mut c = Amt::default();
    let mut closed = Decimal::ZERO;
    for (id, it) in &items {
        let oq = it.open_quantity();
        if oq <= Decimal::ZERO {
            continue;
        }
        let take = left.min(oq);
        // A final invoice also closes what is left of the receipts.
        let (cq, cv) = if fin || take == oq { (oq, it.open_value()) } else { (take, inv.m.part(it.open_value(), take, oq)?) };
        if take.is_zero() && !fin {
            continue;
        }
        c = c.add(cv);
        closed += cq;
        left -= take;
        inv.out.rec.receipts.push(ReceiptDelta {
            receipt: id.clone(),
            key: cx.key.clone(),
            date: it.date,
            delivery_note: None,
            bill_of_lading: None,
            storage_location: it.storage_location.clone(),
            stock_type: it.stock_type,
            quantity: Decimal::ZERO,
            value: Amt::default(),
            costs: vec![],
            invoiced: cq,
            cleared: cv,
        });
    }
    Ok((c, closed))
}

/// Credit memo under receipt-based verification: give back the named receipt's (or the
/// newest invoiced receipts') invoiced value.
fn credit_receipts(inv: &mut Inv, cx: &Ctx, q: Decimal, wanted: Option<&ItemRef>) -> R<Amt> {
    let s = &inv.st.logistics;
    let items: Vec<(ItemRef, ReceiptItem)> = match wanted {
        Some(w) => vec![(w.clone(), s.receipts.get(w).filter(|r| r.key == cx.key).ok_or_else(|| Rejection::UnknownReceipt(w.clone()))?.clone())],
        None => s.receipts_of(&cx.key).into_iter().map(|(i, r)| (i.clone(), r.clone())).collect(),
    };
    let mut items = with_earlier_lines(inv, items);
    items.reverse();
    let mut left = q;
    let mut e = Amt::default();
    for (id, it) in &items {
        if left.is_zero() {
            break;
        }
        if it.invoiced <= Decimal::ZERO {
            continue;
        }
        let take = left.min(it.invoiced);
        let v = inv.m.part(it.cleared, take, it.invoiced)?;
        e = e.add(v);
        left -= take;
        inv.out.rec.receipts.push(ReceiptDelta {
            receipt: id.clone(),
            key: cx.key.clone(),
            date: it.date,
            delivery_note: None,
            bill_of_lading: None,
            storage_location: it.storage_location.clone(),
            stock_type: it.stock_type,
            quantity: Decimal::ZERO,
            value: Amt::default(),
            costs: vec![],
            invoiced: -take,
            cleared: v.neg(),
        });
    }
    if !left.is_zero() {
        return Err(Rejection::CreditExceedsInvoiced { po: cx.key.clone(), invoiced: q - left, requested: q });
    }
    Ok(e)
}

/// Date, amount, order-price-quantity, quality and limit checks of an invoice line.
fn line_checks(inv: &mut Inv, cx: &Ctx, il: &InvoiceLine, q: Decimal, a: Decimal, status: &LineStatus) -> R<()> {
    let line = cx.line;
    let local = inv.m.doc(a)?.local;
    if let (Some(due), Some(t)) = (line.delivery_date, tolerance(inv.cfg, ToleranceKey::DateVariance)) {
        let days = inv.r.date.days_until(due);
        if days > 0 && exceeds(t, mul(local, Decimal::from(days))?, None) {
            inv.blocks.insert(BlockReason::Date);
        }
    }
    if let Some(t) = tolerance(inv.cfg, ToleranceKey::ItemAmountWithOrder) {
        if exceeds(t, local, None) {
            inv.blocks.insert(BlockReason::Amount);
        }
    }
    if let (Some(pq), Some(pu), Some(t)) = (il.price_quantity, line.price_uom.as_deref(), tolerance(inv.cfg, ToleranceKey::OrderPriceQuantity)) {
        let expected = from_base(inv.cfg, line.material.as_deref(), Some(pu), q)?;
        if exceeds(t, Decimal::ZERO, pct_of(pq - expected, expected)?) {
            inv.blocks.insert(BlockReason::OrderPriceQuantity);
        }
    }
    if let Some(m) = &line.material {
        if status.quality > Decimal::ZERO && inv.st.logistics.of_type(inv.st, m, &line.plant, StockType::Quality) > Decimal::ZERO {
            inv.blocks.insert(BlockReason::Quality);
        }
    }
    if let Some(limit) = line.limit {
        let total = status.invoiced_amount + a;
        if total > limit {
            let over = total - limit;
            let blocked = match tolerance(inv.cfg, ToleranceKey::LimitAmount) {
                Some(t) => exceeds(t, inv.m.doc(over)?.local, pct_of(over, limit)?),
                None => true,
            };
            if blocked {
                inv.blocks.insert(BlockReason::Amount);
            }
        }
    }
    if let Some((from, to)) = cx.order.validity {
        let days = if inv.r.date < from {
            inv.r.date.days_until(from)
        } else if inv.r.date > to {
            to.days_until(inv.r.date)
        } else {
            0
        };
        if days > 0 {
            let blocked = match tolerance(inv.cfg, ToleranceKey::LimitTime) {
                Some(t) => exceeds(t, Decimal::from(days), None),
                None => true,
            };
            if blocked {
                inv.blocks.insert(BlockReason::Date);
            }
        }
    }
    Ok(())
}

/// A planned delivery cost line: clears the condition's clearing account like GR/IR.
fn cost_line(inv: &mut Inv, g: GoodsIn, condition: &str) -> R<()> {
    let GoodsIn { cx, q, a, extra, op, .. } = g;
    let ck = (cx.key.clone(), condition.to_string());
    let pos = inv.st.logistics.costs.get(&ck).cloned();
    let planned = cx.line.conditions.iter().find(|c| c.condition == condition);
    if pos.is_none() && planned.is_none() {
        return Err(Rejection::UnknownCondition(condition.to_string()));
    }
    let vendor = match (&pos, planned) {
        (Some(p), _) => p.vendor.clone(),
        (None, Some(c)) => c.vendor.clone().unwrap_or_else(|| cx.order.vendor.clone()),
        (None, None) => cx.order.vendor.clone(),
    };
    if vendor != inv.r.vendor {
        return Err(rule(&cx.key, "the delivery cost is billed by another vendor"));
    }
    let acc = inv.cfg.logistics.conditions.get(condition).ok_or_else(|| Rejection::UnknownCondition(condition.to_string()))?.clearing_account.clone();
    let p = pos.unwrap_or_default();
    let av = inv.m.doc(a + extra)?;
    let mut delta = CostDelta {
        key: cx.key.clone(),
        condition: condition.to_string(),
        vendor,
        account: acc,
        received: Decimal::ZERO,
        received_value: Amt::default(),
        invoiced: Decimal::ZERO,
        open: Amt::default(),
    };
    match op {
        Op::Invoice => {
            let oq = p.open_quantity();
            let matched = q.min(oq.max(Decimal::ZERO));
            let c = if matched.is_zero() { Amt::default() } else { inv.m.part(p.open, matched, oq)? };
            let excess = q - matched;
            let ex = if excess.is_zero() { Amt::default() } else { inv.m.doc(share(a + extra, excess, q, inv.m.dd)?)? };
            let own = a - if excess.is_zero() { Decimal::ZERO } else { share(a, excess, q, inv.m.dd)? };
            let pd = own - c.doc;
            if let Some(t) = tolerance(inv.cfg, ToleranceKey::DeliveryCostVariance) {
                if !matched.is_zero() && exceeds(t, inv.m.doc(pd)?.local, pct_of(pd, c.doc)?) {
                    inv.blocks.insert(BlockReason::Price);
                }
            }
            let l = cx.cost_line(condition, c.add(ex))?;
            inv.out.push(l);
            distribute(inv, &cx, av.sub(ex).sub(c), matched)?;
            delta.invoiced = q;
            delta.open = c.add(ex).neg();
        }
        Op::Credit => {
            if q > p.invoiced {
                return Err(Rejection::CreditExceedsInvoiced { po: cx.key.clone(), invoiced: p.invoiced, requested: q });
            }
            let e = if p.received.is_zero() { av } else { inv.m.part(p.received_value, q, p.received)? };
            let l = cx.cost_line(condition, e.neg())?;
            inv.out.push(l);
            distribute(inv, &cx, e.sub(av), q)?;
            delta.invoiced = -q;
            delta.open = e;
        }
        Op::SubDebit | Op::SubCredit => distribute(inv, &cx, av.times(op.k()), q)?,
    }
    if !(delta.invoiced.is_zero() && delta.open.is_zero()) {
        inv.out.rec.costs.push(delta);
    }
    if !inv.keys.contains(&cx.key) {
        inv.keys.push(cx.key.clone());
    }
    Ok(())
}

// ---------------------------------------------------------------- the invoice

#[derive(Default)]
pub(crate) struct Opts {
    /// Prepaid vendor item and amount (posting a parked prepayment).
    prepaid: Option<(ItemRef, Amt)>,
    /// Parked invoice being posted (excluded from the duplicate check).
    park_id: Option<String>,
}

pub(crate) fn invoice(cfg: &Config, st: &State, r: &OrderInvoice) -> R<Draft> {
    build(cfg, st, r, Opts::default())
}

/// Lines from receipts selected by delivery note or bill of lading (receipt-based lines of
/// this vendor with an open quantity), at their open values.
fn selected_lines(st: &State, r: &OrderInvoice) -> Vec<InvoiceLine> {
    let Some(note) = r.delivery_note.as_ref().filter(|n| !n.trim().is_empty()) else { return vec![] };
    let s = &st.logistics;
    let mut out = Vec::new();
    for (id, it) in &s.receipts {
        let hit = it.delivery_note.as_ref() == Some(note) || it.bill_of_lading.as_ref() == Some(note);
        if !hit || it.open_quantity() <= Decimal::ZERO {
            continue;
        }
        let Some((o, l)) = s.order_line(&it.key) else { continue };
        if o.vendor != r.vendor || !l.gr_based {
            continue;
        }
        out.push(InvoiceLine {
            po: o.po.clone(),
            item: l.item,
            quantity: it.open_quantity(),
            unit: Some(String::new()),
            amount: it.open_value().doc,
            receipt: Some(id.clone()),
            condition: None,
            final_invoice: false,
            price_quantity: None,
            reduction: None,
            tax_code: None,
        });
    }
    out
}

fn build(cfg: &Config, st: &State, r: &OrderInvoice, opts: Opts) -> R<Draft> {
    if account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if r.vendor.trim().is_empty() {
        return Err(Rejection::PartnerRequired(r.vendor_account.clone()));
    }
    let dd = decimals(cfg, &r.currency)?;
    // Amounts beyond the largest line amount are refused before they are summed, so the sums
    // of the invoice cannot overflow.
    let amounts = r.lines.iter().map(|l| l.amount).chain(r.gl_lines.iter().map(|l| l.amount)).chain(r.material_lines.iter().map(|l| l.amount));
    if amounts.chain(r.gross).chain(r.unplanned_cost).any(|a| a.abs() > crate::engine::MAX_AMOUNT) {
        return Err(Rejection::Overflow);
    }
    let mut lines: Vec<InvoiceLine> = r.lines.clone();
    lines.extend(selected_lines(st, r));
    if lines.is_empty() && r.gl_lines.is_empty() && r.material_lines.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let op = Op::of(r.kind);
    let k = op.k();
    // Rate: typed, else the orders' common fixed rate, else the table at the translation date.
    let mut fixed: Option<Option<Decimal>> = None;
    let mut ctxs = Vec::with_capacity(lines.len());
    for il in &lines {
        let cx = find(cfg, st, &il.po, il.item)?;
        if cx.order.currency != r.currency {
            return Err(rule(&cx.key, "invoice currency differs from the order currency"));
        }
        if il.condition.is_none() && cx.order.vendor != r.vendor {
            return Err(rule(&cx.key, "the order belongs to another vendor"));
        }
        if il.amount < Decimal::ZERO || (il.amount.is_zero() && op != Op::Credit) {
            return Err(Rejection::NotPositive("amount"));
        }
        if il.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        check_scale(cfg, &r.currency, il.amount)?;
        fixed = match fixed {
            None => Some(cx.order.fixed_rate),
            Some(f) if f == cx.order.fixed_rate => Some(f),
            Some(_) => Some(None),
        };
        ctxs.push(cx);
    }
    let rate = r.rate.or(fixed.flatten());
    if rate.is_some_and(|x| x <= Decimal::ZERO) {
        return Err(Rejection::NotPositive("rate"));
    }
    let m = Money::new(cfg, DOC_VENDOR_INVOICE, &r.currency, r.translation_date.unwrap_or(r.date), rate)?;
    let mut inv = Inv { cfg, st, r, m, out: Out::default(), blocks: BTreeSet::new(), keys: Vec::new() };

    // Vendor-side weights of the lines (returns items count against the vendor).
    let sign_of = |cx: &Ctx, il: &InvoiceLine| if cx.line.returns_item && il.condition.is_none() { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    let billed = |il: &InvoiceLine| il.reduction.as_ref().map_or(il.amount, |x| x.vendor_amount);
    let mut total = Decimal::ZERO;
    let mut reduction = Decimal::ZERO;
    for (cx, il) in ctxs.iter().zip(&lines) {
        total += sign_of(cx, il) * billed(il);
        if let Some(x) = &il.reduction {
            if op != Op::Invoice || x.vendor_amount <= il.amount {
                return Err(rule(&cx.key, "a reduction lowers what an invoice bills"));
            }
            reduction += x.vendor_amount - il.amount;
        }
    }
    for g in &r.gl_lines {
        check_scale(cfg, &r.currency, g.amount)?;
        total += g.amount;
    }
    for x in &r.material_lines {
        check_scale(cfg, &r.currency, x.amount)?;
        total += x.amount;
    }
    let unplanned = r.unplanned_cost.unwrap_or_default();
    if unplanned < Decimal::ZERO {
        return Err(Rejection::NotPositive("unplanned delivery cost"));
    }
    check_scale(cfg, &r.currency, unplanned)?;
    total += unplanned;
    // Tax of the lines by the tax module (input tax, non-deductible tax into the cost, MAT-122):
    // the header total includes it.
    let signs: Vec<Decimal> = ctxs.iter().zip(&lines).map(|(cx, il)| sign_of(cx, il)).collect();
    let tax = invoice_tax(&inv, &ctxs, &lines, k, &signs)?;
    total += k * tax.total_doc;
    let gross = r.gross.unwrap_or(total);
    check_scale(cfg, &r.currency, gross)?;
    if gross.is_zero() {
        return Err(Rejection::NotPositive("invoice amount"));
    }

    // Unplanned delivery costs: own account, or spread over the goods lines.
    let goods_w: Vec<Decimal> = ctxs
        .iter()
        .zip(&lines)
        .map(|(cx, il)| if il.condition.is_none() && sign_of(cx, il) > Decimal::ZERO { il.amount } else { Decimal::ZERO })
        .collect();
    let mut extra: Vec<Decimal> = vec![Decimal::ZERO; lines.len()];
    let mut unplanned_line = None;
    if !unplanned.is_zero() {
        match &cfg.logistics.unplanned_cost_account {
            Some(acc) => unplanned_line = Some((acc.clone(), unplanned)),
            None => {
                if goods_w.iter().all(|w| w.is_zero()) {
                    return Err(Rejection::HeaderFieldRequired { field: "goods line for unplanned delivery costs" });
                }
                for (e, a) in extra.iter_mut().zip(allocate(unplanned, &goods_w, dd)?) {
                    *e += a;
                }
            }
        }
    }
    // Net cash-discount method: the discount is taken off the cost at once and held on the
    // discount clearing account until payment.
    let terms = r
        .terms
        .clone()
        .or_else(|| ctxs.first().and_then(|c| c.order.terms.clone()))
        .or_else(|| cfg.partners.get(&r.vendor).and_then(|p| p.payment_terms.clone()));
    let mut discount = Decimal::ZERO;
    let mut gl_extra = vec![Decimal::ZERO; r.gl_lines.len()];
    let mut mat_extra = vec![Decimal::ZERO; r.material_lines.len()];
    if cfg.logistics.net_discount && op == Op::Invoice && opts.prepaid.is_none() {
        if let Some(t) = &terms {
            let pct = crate::terms::due_dates(cfg, t, r.date)?.discount1.map_or(Decimal::ZERO, |x| x.1);
            discount = round_to(gross * pct / Decimal::ONE_HUNDRED, dd);
        }
        if !discount.is_zero() {
            let mut w: Vec<Decimal> =
                ctxs.iter().zip(&lines).map(|(cx, il)| if sign_of(cx, il) > Decimal::ZERO { il.amount } else { Decimal::ZERO }).collect();
            w.extend(r.gl_lines.iter().map(|g| g.amount.max(Decimal::ZERO)));
            w.extend(r.material_lines.iter().map(|x| x.amount.max(Decimal::ZERO)));
            let parts = allocate(discount, &w, dd)?;
            let n = lines.len();
            let g = r.gl_lines.len();
            for (i, p) in parts.into_iter().enumerate() {
                if i < n {
                    if let Some(e) = extra.get_mut(i) {
                        *e -= p;
                    }
                } else if i < n + g {
                    if let Some(e) = gl_extra.get_mut(i - n) {
                        *e -= p;
                    }
                } else if let Some(e) = mat_extra.get_mut(i - n - g) {
                    *e -= p;
                }
            }
        }
    }

    // The lines.
    for (i, ((cx, il), x)) in ctxs.into_iter().zip(&lines).zip(extra).enumerate() {
        let unit = il.unit.as_deref().or(cx.line.unit.as_deref());
        let q = to_base(cfg, cx.line.material.as_deref(), unit, il.quantity)?;
        if q <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let g = GoodsIn { cx, il, q, a: il.amount, extra: x, op };
        match &il.condition {
            Some(c) => cost_line(&mut inv, g, c)?,
            None => goods_line(&mut inv, g)?,
        }
        // Non-deductible tax goes where the line's value goes: stock as far as it is still on
        // hand (moving price), else price differences; account-assigned lines to their object.
        if let Some(d) = tax.distributed.get(i).copied().filter(|d| !d.is_zero()) {
            let cx = find(cfg, st, &il.po, il.item)?;
            distribute(&mut inv, &cx, d, q)?;
        }
    }
    let an = tolerance(cfg, ToleranceKey::ItemAmountWithoutOrder);
    for (gi, (g, x)) in r.gl_lines.iter().zip(gl_extra).enumerate() {
        let acc = account(cfg, &g.account)?;
        if acc.automatic_only {
            return Err(Rejection::AutomaticOnly(g.account.clone()));
        }
        if acc.kind != AccountKind::Gl {
            return Err(Rejection::PartnerRequired(g.account.clone()));
        }
        let a = inv.m.doc(k * (g.amount + x))?;
        if let Some(t) = an {
            if exceeds(t, inv.m.doc(g.amount)?.local.abs(), None) {
                inv.blocks.insert(BlockReason::Amount);
            }
        }
        let mut l = new_line(LineRole::Entered, g.account.clone());
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        if let Some(d) = tax.gl_distributed.get(gi) {
            (l.doc, l.local, l.group) = (l.doc + d.doc, l.local + d.local, l.group + d.group);
        }
        l.tax_code = g.tax_code.clone();
        l.cost_center = g.cost_center.clone();
        l.assignment = g.assignment.clone();
        l.text = g.text.clone();
        inv.out.push(l);
    }
    for (ml, x) in r.material_lines.iter().zip(mat_extra) {
        material_line(&mut inv, ml, k * (ml.amount + x))?;
    }
    if let Some((acc, u)) = unplanned_line {
        let a = inv.m.doc(k * u)?;
        let mut l = new_line(LineRole::UnplannedCost, acc);
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        inv.out.push(l);
    }
    for l in &tax.lines {
        inv.out.push(l.clone());
    }
    // Small differences: within the vendor's tolerance profile (else the small-difference key)
    // to the small-differences account. Above it, an invoice the vendor billed too high is
    // reduced automatically within the group's reduction limits (MAT-118); else refused.
    let small = gross - total;
    let mut small_line = None;
    if !small.is_zero() {
        let a = inv.m.doc(k * small)?;
        let group = match cfg.logistics.vendor_tolerance_groups.get(&r.vendor) {
            Some(g) => Some(cfg.logistics.vendor_tolerances.get(g).ok_or_else(|| Rejection::NoToleranceGroup(format!("vendor group '{g}'")))?),
            None => None,
        };
        let limit = match group {
            Some(g) => {
                if small > Decimal::ZERO {
                    g.small_upper
                } else {
                    g.small_lower
                }
            }
            None => tolerance(cfg, ToleranceKey::SmallDifference).and_then(|t| if small > Decimal::ZERO { t.upper_abs } else { t.lower_abs }),
        };
        let auto = match group {
            Some(g) if op == Op::Invoice && small > Decimal::ZERO => g.reduces(a.local, small, gross)?,
            _ => false,
        };
        match (limit, &cfg.logistics.small_difference_account) {
            (Some(lim), Some(acc)) if a.local.abs() <= lim => {
                let mut l = new_line(LineRole::SmallDifference, acc.clone());
                (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
                small_line = Some(l);
            }
            _ if auto => reduction += small,
            _ => return Err(Rejection::SmallDifferenceTooLarge { difference: small, limit: limit.unwrap_or_default() }),
        }
    }
    // Reduction, discount, small differences.
    if !reduction.is_zero() {
        let acc = cfg.logistics.reduction_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "invoice reduction account" })?;
        let a = inv.m.doc(reduction)?;
        let mut l = new_line(LineRole::InvoiceReduction, acc);
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        l.partner = Some(r.vendor.clone());
        inv.out.push(l);
        inv.out.rec.reductions.push(ReductionDelta {
            invoice: String::new(),
            add: true,
            entry: PendingReduction { vendor: r.vendor.clone(), vendor_account: r.vendor_account.clone(), currency: r.currency.clone(), amount: a },
        });
    }
    if !discount.is_zero() {
        let acc = cfg.logistics.discount_clearing_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "discount clearing account" })?;
        let a = inv.m.doc(discount)?;
        let mut l = new_line(LineRole::DiscountClearing, acc);
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        inv.out.push(l);
        inv.out.rec.discounts.push(DiscountDelta { item: ItemRef { document: String::new(), line: 0 }, amount: a });
    }
    if let Some(l) = small_line {
        inv.out.push(l);
    }

    // Header checks that block payment.
    let gross_amt = inv.m.doc(gross)?;
    if r.manual_block {
        inv.blocks.insert(BlockReason::Manual);
    }
    if op == Op::Invoice {
        if let Some(s) = &cfg.logistics.stochastic {
            if stochastic_hit(s, r, gross, gross_amt.local)? {
                inv.blocks.insert(BlockReason::Random);
            }
        }
    }
    duplicate_check(cfg, st, r, gross, opts.park_id.as_deref(), &mut inv.out.messages)?;

    // Vendor line(s): prepaid part, down payments, the open item.
    let mut vendor_doc = k * gross;
    let mut clears = Vec::new();
    let mut clears_own = Vec::new();
    let mut historic = Amt::default();
    if let Some((it, amt)) = &opts.prepaid {
        let acc = cfg.logistics.prepayment_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "prepayment account" })?;
        let mut l = new_line(LineRole::Prepayment, acc);
        (l.doc, l.local, l.group) = (-amt.doc, -amt.local, -amt.group);
        l.invoice_ref = Some(it.clone());
        inv.out.push(l);
        vendor_doc -= amt.doc;
        historic = historic.add(*amt);
    }
    if !r.down_payments.is_empty() {
        if op != Op::Invoice {
            return Err(Rejection::HeaderFieldRequired { field: "down payments are cleared by an invoice" });
        }
        let pos: BTreeSet<String> = lines.iter().map(|l| l.po.clone()).collect();
        for it in &r.down_payments {
            if !st.open.contains(it) {
                return Err(Rejection::ItemNotOpen(it.clone()));
            }
            let (d, l) = crate::terms::item_line(st, it)?;
            let linked = l.assignment.as_ref().is_some_and(|a| pos.contains(a))
                || l.po.as_ref().is_some_and(|p| pos.contains(p.split('/').next().unwrap_or(p)));
            if l.account != r.vendor_account
                || l.partner.as_deref() != Some(r.vendor.as_str())
                || d.currency != r.currency
                || l.doc <= Decimal::ZERO
                || !linked
            {
                return Err(Rejection::ItemMismatch { item: it.clone(), reason: "not a down payment of this vendor for these orders" });
            }
            let mut c = new_line(LineRole::Clearing, r.vendor_account.clone());
            c.partner = Some(r.vendor.clone());
            (c.doc, c.local, c.group) = (-l.doc, -l.local, -l.group);
            clears_own.push(inv.out.lines.len());
            inv.out.lines.push(c);
            clears.push(it.clone());
            vendor_doc -= l.doc;
            historic = historic.add(Amt { doc: l.doc, local: l.local, group: l.group });
        }
    }
    let mut a = Amt::default();
    if !vendor_doc.is_zero() {
        a = inv.m.doc(vendor_doc)?;
        let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
        v.partner = Some(r.vendor.clone());
        v.po = lines.first().map(|l| line_key(&l.po, l.item));
        (v.doc, v.local, v.group) = (-a.doc, -a.local, -a.group);
        v.payment_block = inv.blocks.iter().copied().collect();
        v.terms = terms.clone();
        inv.out.lines.push(v);
    } else if !inv.blocks.is_empty() {
        inv.out.messages.push(engine_message("MAT-111", "payment blocks not set: nothing left open on the vendor".to_string()));
    }
    if !historic.is_zero() {
        // Items taken at their historical values against an invoice at today's rate: the
        // difference is a realised exchange difference.
        let want = inv.m.doc(k * gross)?;
        let got = a.add(historic);
        let (fl, fg) = (got.local - want.local, got.group - want.group);
        if !fl.is_zero() || !fg.is_zero() {
            let mut x = new_line(LineRole::ExchangeRealised, determine_side(cfg, AutoKey::RealisedExchange, None, fl < Decimal::ZERO)?);
            (x.local, x.group) = (fl, fg);
            inv.out.lines.push(x);
        }
    }

    inv.out.rec.invoice =
        Some(InvoiceIndex { vendor: r.vendor.clone(), reference: r.reference.clone(), currency: r.currency.clone(), gross, keys: inv.keys.clone() });
    let kind = match r.kind {
        InvoiceKind::Invoice => "Invoice",
        InvoiceKind::CreditMemo => "Credit memo",
        InvoiceKind::SubsequentDebit => "Subsequent debit",
        InvoiceKind::SubsequentCredit => "Subsequent credit",
    };
    let material_movement = !inv.out.stock.is_empty();
    Ok(Draft {
        doc_type: DOC_VENDOR_INVOICE.to_string(),
        date: r.date,
        currency: r.currency.clone(),
        text: r.text.clone().unwrap_or_else(|| format!("{kind} {}", r.vendor)),
        reference: r.reference.clone(),
        lines: inv.out.lines,
        stock: inv.out.stock,
        grir: inv.out.grir,
        material_movement,
        messages: inv.out.messages,
        clears,
        clears_own,
        tax_data: (!tax.items.is_empty()).then(|| crate::tax::TaxData {
            tax_date: r.date,
            rate_date: None,
            business_place: cfg.tax.default_business_place.clone(),
            registration: crate::tax::registration(cfg, cfg.tax.default_business_place.as_deref()).map(|x| x.gstin.clone()),
            partner: Some(r.vendor.clone()),
            partner_gstin: cfg.tax.partners.get(&r.vendor).and_then(|p| p.gstin.clone()),
            place_of_supply: None,
            doc_kind: None,
            lut: None,
            original: None,
        }),
        tax_items: tax.items,
        clearing_date: if r.down_payments.is_empty() { None } else { Some(r.date) },
        logistics: Some(Box::new(inv.out.rec)),
        ..Draft::default()
    })
}

/// Material line: by stock coverage of its quantity, the rest to price differences.
fn material_line(inv: &mut Inv, ml: &MaterialLine, amount: Decimal) -> R<()> {
    if ml.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let class_s = crate::valuation::class_for(inv.cfg, &ml.material, Some(&ml.plant))?;
    let class = Some(class_s.as_str());
    let a = inv.m.doc(amount)?;
    let have = inv.out.have(inv.st, &ml.material, &ml.plant);
    let standard = standard_price(inv.cfg, inv.st, &ml.material, &ml.plant)?.is_some();
    let s = stock_part(&inv.m, a, &have, ml.quantity, standard)?;
    let mk = |role: LineRole, acc: String, v: Amt| {
        let mut l = new_line(role, acc);
        l.material = Some(ml.material.clone());
        l.plant = Some(ml.plant.clone());
        (l.doc, l.local, l.group) = (v.doc, v.local, v.group);
        l
    };
    inv.out.push(mk(LineRole::Stock, determine(inv.cfg, AutoKey::Stock, class)?, s));
    inv.out.push(mk(LineRole::PriceDifference, determine(inv.cfg, AutoKey::PriceDifference, class)?, a.sub(s)));
    inv.out.stock_delta(&ml.material, &ml.plant, Decimal::ZERO, s);
    Ok(())
}

/// Random block: probability `pct` from the threshold up, proportionally less below it. The
/// draw is the request's, or derived from the invoice itself (same invoice, same result).
fn stochastic_hit(s: &Stochastic, r: &OrderInvoice, gross: Decimal, local: Decimal) -> R<bool> {
    let p = if s.threshold.is_zero() || local >= s.threshold { s.pct } else { div(mul(s.pct, local)?, s.threshold)? };
    let draw = r.random.unwrap_or_else(|| {
        let h = Sha256::digest(format!("{}|{}|{}|{}", r.vendor, r.reference.clone().unwrap_or_default(), r.date, gross).as_bytes());
        let b: [u8; 4] =
            [h.first().copied().unwrap_or(0), h.get(1).copied().unwrap_or(0), h.get(2).copied().unwrap_or(0), h.get(3).copied().unwrap_or(0)];
        u32::from_be_bytes(b)
    }) % 10_000;
    Ok(Decimal::from(draw) < mul(p, Decimal::ONE_HUNDRED)?)
}

fn same_ref(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.trim().eq_ignore_ascii_case(y.trim()),
        _ => false,
    }
}

/// Same vendor, reference and currency (and amount unless ignored) as a posted invoice that
/// is not reversed, or as a parked one.
fn duplicate_check(
    cfg: &Config,
    st: &State,
    r: &OrderInvoice,
    gross: Decimal,
    park_id: Option<&str>,
    messages: &mut Vec<crate::rules::Message>,
) -> R<()> {
    let dc = &cfg.logistics.duplicate_check;
    if r.reference.as_deref().is_none_or(|x| x.trim().is_empty()) {
        return Ok(());
    }
    if let Some(rules) = &dc.rules {
        return duplicate_by_rules(st, rules, r, gross, park_id, messages);
    }
    if dc.off {
        return Ok(());
    }
    let s = &st.logistics;
    let hit = s
        .invoices
        .iter()
        .filter(|(d, _)| !st.reversed.contains(*d))
        .find(|(_, i)| {
            i.vendor == r.vendor && same_ref(&i.reference, &r.reference) && i.currency == r.currency && (dc.ignore_amount || i.gross == gross)
        })
        .map(|(d, _)| d.clone())
        .or_else(|| {
            s.parked
                .iter()
                .filter(|(id, _)| Some(id.as_str()) != park_id)
                .find(|(_, p)| {
                    let i = &p.invoice;
                    i.vendor == r.vendor
                        && same_ref(&i.reference, &r.reference)
                        && i.currency == r.currency
                        && (dc.ignore_amount || i.gross.is_none_or(|g| g == gross))
                })
                .map(|(id, _)| id.clone())
        });
    if let Some(d) = hit {
        if dc.warn_only {
            messages.push(engine_message("MAT-136", format!("possible duplicate of invoice {d}")));
        } else {
            return Err(Rejection::DuplicateInvoice(d));
        }
    }
    Ok(())
}

/// Duplicate check by the per-vendor rules (MAT-136): see `DuplicateRules`.
fn duplicate_by_rules(
    st: &State,
    rules: &DuplicateRules,
    r: &OrderInvoice,
    gross: Decimal,
    park_id: Option<&str>,
    messages: &mut Vec<crate::rules::Message>,
) -> R<()> {
    if r.kind == InvoiceKind::CreditMemo || !rules.vendors.contains(&r.vendor) {
        return Ok(());
    }
    let s = &st.logistics;
    let alike = |vendor: &str, reference: &Option<String>, currency: &str, date: Option<Date>| {
        vendor == r.vendor
            && same_ref(reference, &r.reference)
            && (!rules.currency || currency == r.currency)
            && (rules.ignore_date || date == Some(r.date))
    };
    let hit = s
        .invoices
        .iter()
        .filter(|(d, _)| !st.reversed.contains(*d))
        .find(|(d, i)| alike(&i.vendor, &i.reference, &i.currency, st.documents.get(*d).map(|x| x.date)) && (!rules.amount || i.gross == gross))
        .map(|(d, _)| d.clone())
        .or_else(|| {
            s.parked
                .iter()
                .filter(|(id, _)| Some(id.as_str()) != park_id)
                .find(|(_, p)| alike(&p.invoice.vendor, &p.invoice.reference, &p.invoice.currency, Some(p.invoice.date)))
                .map(|(id, _)| id.clone())
        });
    match hit {
        Some(d) if rules.error => Err(Rejection::DuplicateInvoice(d)),
        Some(d) => {
            messages.push(engine_message("MAT-136", format!("possible duplicate of invoice {d}")));
            Ok(())
        }
        None => Ok(()),
    }
}

// ---------------------------------------------------------------- parking, reduction

pub(crate) fn park(cfg: &Config, st: &State, p: &ParkInvoice) -> R<Draft> {
    let r = &p.invoice;
    let mut lines = Vec::new();
    let mut prepaid = None;
    let mut doc_type = cfg.logistics.order_doc_type();
    if !p.held {
        // Complete: it must be postable as it stands (checked, not posted).
        let d = build(cfg, st, r, Opts::default())?;
        if p.prepayment {
            if r.kind != InvoiceKind::Invoice {
                return Err(Rejection::HeaderFieldRequired { field: "a prepayment is an invoice" });
            }
            let acc = cfg.logistics.prepayment_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "prepayment account" })?;
            let v = d.lines.iter().find(|l| l.role == LineRole::Vendor).cloned().ok_or(Rejection::NothingToClear)?;
            let a = Amt { doc: -v.doc, local: -v.local, group: -v.group };
            let mut pl = new_line(LineRole::Prepayment, acc);
            (pl.doc, pl.local, pl.group) = (a.doc, a.local, a.group);
            let mut vl = v;
            vl.payment_block.clear();
            lines = vec![pl, vl];
            prepaid = Some((ItemRef { document: String::new(), line: 0 }, a));
            doc_type = DOC_VENDOR_INVOICE.to_string();
        }
    } else if p.prepayment {
        return Err(Rejection::HeaderFieldRequired { field: "a held invoice is not prepaid" });
    }
    let entry = ParkedInvoice { invoice: r.clone(), date: r.date, held: p.held, prepaid };
    let rec = LogisticsRecord { parked: vec![ParkDelta { id: String::new(), add: true, entry: Box::new(entry) }], ..Default::default() };
    Ok(Draft {
        doc_type,
        date: r.date,
        currency: r.currency.clone(),
        text: format!("{} invoice {}", if p.held { "Held" } else { "Parked" }, r.vendor),
        reference: r.reference.clone(),
        lines,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

pub(crate) fn post_parked(cfg: &Config, st: &State, p: &PostParked) -> R<Draft> {
    let entry = st.logistics.parked.get(&p.id).ok_or_else(|| Rejection::ParkedNotFound(p.id.clone()))?;
    let mut r = p.invoice.as_deref().cloned().unwrap_or_else(|| entry.invoice.clone());
    r.date = p.date;
    let mut d = build(cfg, st, &r, Opts { prepaid: entry.prepaid.clone(), park_id: Some(p.id.clone()) })?;
    if let Some(rec) = d.logistics.as_mut() {
        rec.parked.push(ParkDelta { id: p.id.clone(), add: false, entry: Box::new(entry.clone()) });
    }
    Ok(d)
}

pub(crate) fn delete_parked(cfg: &Config, st: &State, p: &DeleteParked) -> R<Draft> {
    let entry = st.logistics.parked.get(&p.id).ok_or_else(|| Rejection::ParkedNotFound(p.id.clone()))?;
    let r = &entry.invoice;
    let mut lines = Vec::new();
    let mut doc_type = cfg.logistics.order_doc_type();
    if let Some((it, a)) = &entry.prepaid {
        // The prepaid liability is taken back: the vendor owes it if it was paid.
        let acc = cfg.logistics.prepayment_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "prepayment account" })?;
        let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
        v.partner = Some(r.vendor.clone());
        (v.doc, v.local, v.group) = (a.doc, a.local, a.group);
        v.invoice_ref = Some(it.clone());
        let mut pl = new_line(LineRole::Prepayment, acc);
        (pl.doc, pl.local, pl.group) = (-a.doc, -a.local, -a.group);
        lines = vec![v, pl];
        doc_type = DOC_VENDOR_INVOICE.to_string();
    }
    let rec = LogisticsRecord { parked: vec![ParkDelta { id: p.id.clone(), add: false, entry: Box::new(entry.clone()) }], ..Default::default() };
    Ok(Draft {
        doc_type,
        date: p.date,
        currency: r.currency.clone(),
        text: format!("Parked invoice {} deleted", p.id),
        lines,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

/// The automatic credit memo of an invoice reduction: vendor debit, reduction account credit
/// at the invoice's values.
pub(crate) fn reduction_credit_memo(cfg: &Config, st: &State, x: &ReductionCreditMemo) -> R<Draft> {
    let p = st.logistics.reductions.get(&x.invoice).ok_or_else(|| Rejection::DocumentNotFound(x.invoice.clone()))?;
    let acc = cfg.logistics.reduction_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "invoice reduction account" })?;
    let inv = st.documents.get(&x.invoice).ok_or_else(|| Rejection::DocumentNotFound(x.invoice.clone()))?;
    let mut v = new_line(LineRole::Vendor, p.vendor_account.clone());
    v.partner = Some(p.vendor.clone());
    (v.doc, v.local, v.group) = (p.amount.doc, p.amount.local, p.amount.group);
    v.invoice_ref = inv.lines.iter().find(|l| l.role == LineRole::Vendor).map(|l| ItemRef { document: inv.number.clone(), line: l.no });
    let mut l = new_line(LineRole::InvoiceReduction, acc);
    (l.doc, l.local, l.group) = (-p.amount.doc, -p.amount.local, -p.amount.group);
    l.partner = Some(p.vendor.clone());
    let rec = LogisticsRecord { reductions: vec![ReductionDelta { invoice: x.invoice.clone(), add: false, entry: p.clone() }], ..Default::default() };
    Ok(Draft {
        doc_type: DOC_VENDOR_INVOICE.to_string(),
        date: x.date,
        currency: p.currency.clone(),
        text: format!("Invoice reduction for {}", x.invoice),
        reference: inv.reference.clone(),
        lines: vec![v, l],
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

/// Requests to post after a document (the credit memo of an invoice reduction).
pub fn follow_ups(st: &State, doc: &Document) -> Vec<Request> {
    if st.logistics.reductions.contains_key(&doc.number) {
        return vec![Request::Logistics(LogisticsRequest::ReductionCreditMemo(ReductionCreditMemo { date: doc.date, invoice: doc.number.clone() }))];
    }
    vec![]
}

// ---------------------------------------------------------------- release of blocks

/// Blocks of order invoices whose reason has gone (goods received, price corrected, planned
/// delivery date reached, quality inspection finished), as change requests. Manual, random
/// and amount blocks are released by a person.
pub fn release_proposals(cfg: &Config, st: &State, date: Date, user: &str) -> Vec<Request> {
    let s = &st.logistics;
    let mut out = Vec::new();
    for (doc, idx) in &s.invoices {
        if st.reversed.contains(doc) {
            continue;
        }
        let Some(d) = st.documents.get(doc) else { continue };
        let Some(vl) = d.lines.iter().find(|l| l.role == LineRole::Vendor) else { continue };
        let item = ItemRef { document: doc.clone(), line: vl.no };
        if !st.open.contains(&item) {
            continue;
        }
        let blocks = st.blocks_of(&item);
        let mut release = Vec::new();
        for b in blocks {
            let gone = match b {
                BlockReason::Quantity => idx.keys.iter().all(|k| quantity_ok(st, k)),
                BlockReason::Price => idx.keys.iter().all(|k| price_ok(cfg, st, k, &d.currency, date).unwrap_or(false)),
                BlockReason::Date => idx.keys.iter().all(|k| s.order_line(k).is_none_or(|(_, l)| l.delivery_date.is_none_or(|x| x <= date))),
                BlockReason::Quality => idx.keys.iter().all(|k| {
                    s.order_line(k).is_none_or(|(_, l)| l.material.as_ref().is_none_or(|m| s.of_type(st, m, &l.plant, StockType::Quality).is_zero()))
                }),
                _ => false,
            };
            if gone {
                release.push(*b);
            }
        }
        if !release.is_empty() {
            out.push(Request::ChangeItem(ChangeItem { date, item, release, block: vec![], baseline: None, user: user.to_string() }));
        }
    }
    out
}

fn quantity_ok(st: &State, key: &str) -> bool {
    let s = &st.logistics;
    let Some((_, l)) = s.order_line(key) else { return true };
    if l.goods_receipt && !l.gr_non_valuated {
        st.open_receipts.get(key).is_none_or(|o| o.quantity >= Decimal::ZERO)
    } else if l.goods_receipt {
        let x = s.line(key);
        x.invoiced <= x.received
    } else {
        true
    }
}

fn price_ok(cfg: &Config, st: &State, key: &str, cur: &str, date: Date) -> R<bool> {
    let s = &st.logistics;
    let Some((o, l)) = s.order_line(key) else { return Ok(true) };
    let x = s.line(key);
    if x.invoiced <= Decimal::ZERO {
        return Ok(true);
    }
    let m = Money::new(cfg, DOC_VENDOR_INVOICE, cur, date, o.fixed_rate)?;
    let expected = line_value(cfg, l, x.invoiced, m.dd)?;
    let sign = if l.returns_item { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    let diff = x.invoiced_amount * sign - expected;
    let key_t = if l.estimated_price && tolerance(cfg, ToleranceKey::EstimatedPrice).is_some() {
        ToleranceKey::EstimatedPrice
    } else {
        ToleranceKey::PriceVariance
    };
    Ok(match tolerance(cfg, key_t) {
        Some(t) => !exceeds(t, m.doc(diff)?.local, pct_of(diff, expected)?),
        None => true,
    })
}

// ---------------------------------------------------------------- net discount at payment

/// Net method at payment: the discount taken goes against the discount clearing account
/// instead of discount income; a discount not taken (paid late) is released from the
/// clearing account to "discount lost".
pub(crate) fn net_discount_at_clearing(cfg: &Config, st: &State, r: &Clearing, d: &mut Draft) -> R<()> {
    if !matches!(r.mode, ClearingMode::Full | ClearingMode::Residual) {
        return Ok(());
    }
    let net: Vec<(&ItemRef, Amt)> = r.items.iter().filter_map(|it| st.logistics.discounts.get(it).map(|a| (it, *a))).collect();
    if net.is_empty() {
        return Ok(());
    }
    let clearing_acc =
        cfg.logistics.discount_clearing_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "discount clearing account" })?;
    let lost_acc = cfg.logistics.discount_lost_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "discount lost account" })?;
    let dd = decimals(cfg, &r.currency)?;
    let m = Money::new(cfg, &r.doc_type, &r.currency, r.date, None)?;
    // The discount the clearing took on these items (same rule as the clearing).
    let refund = d.lines.iter().any(|l| l.role == LineRole::Payment && l.doc > Decimal::ZERO);
    let mut taken = Decimal::ZERO;
    if r.mode == ClearingMode::Full && !refund {
        let (_, pg) = crate::clearing::tolerance_groups(cfg, r.partner.as_deref(), r.user_group.as_deref())?;
        for (it, _) in &net {
            let pct = match r.discount_override.iter().find(|(x, _)| x == *it) {
                Some((_, p)) => *p,
                None => crate::terms::item_discount_pct(cfg, st, it, r.date, pg.grace_days)?,
            };
            let (_, l) = crate::terms::item_line(st, it)?;
            taken += round_to(div(mul(l.doc, pct)?, Decimal::ONE_HUNDRED)?, dd);
        }
    }
    let held = net.iter().fold(Amt::default(), |a, (_, x)| a.add(*x));
    let mut before = Amt::default();
    let mut after = Amt::default();
    if !taken.is_zero() {
        let pos = d.lines.iter().position(|l| l.role == LineRole::Discount).ok_or(Rejection::Internal("discount line missing".into()))?;
        if let Some(l) = d.lines.get_mut(pos) {
            before = Amt { doc: l.doc, local: l.local, group: l.group };
            let rest = m.doc(l.doc - taken)?;
            (l.doc, l.local, l.group) = (rest.doc, rest.local, rest.group);
            after = rest;
        }
        if after.is_zero() {
            d.lines.remove(pos);
        }
    }
    let mut c = new_line(LineRole::DiscountClearing, clearing_acc);
    (c.doc, c.local, c.group) = (-held.doc, -held.local, -held.group);
    let lost = after.sub(before).add(held.neg()).neg();
    d.lines.push(c);
    if !lost.is_zero() {
        let mut l = new_line(LineRole::DiscountLost, lost_acc);
        (l.doc, l.local, l.group) = (lost.doc, lost.local, lost.group);
        d.lines.push(l);
    }
    let rec = d.logistics.get_or_insert_with(Default::default);
    for (it, a) in net {
        rec.discounts.push(DiscountDelta { item: it.clone(), amount: a.neg() });
    }
    Ok(())
}

// ---------------------------------------------------------------- tax (tax module)

/// Tax of an order invoice: tax lines and items, and the non-deductible (distributed) tax per
/// goods / cost line and per G/L line.
#[derive(Default)]
struct InvoiceTax {
    lines: Vec<Line>,
    items: Vec<crate::tax::TaxItem>,
    distributed: Vec<Amt>,
    gl_distributed: Vec<Amt>,
    /// Tax in document currency, signed like the lines (k).
    total_doc: Decimal,
}

/// Code of an invoice line: typed, else the planned delivery cost's code (cost lines) or the
/// order line's code (goods lines).
fn line_code(cx: &Ctx, il: &InvoiceLine) -> Option<String> {
    il.tax_code.clone().or_else(|| match &il.condition {
        Some(c) => cx.line.conditions.iter().find(|x| x.condition == *c).and_then(|x| x.tax_code.clone()),
        None => cx.line.tax_code.clone(),
    })
}

/// Each taxed line's net amount (as billed, signed like its lines) is a base for the tax
/// module (`tax::apply_to_lines`): separate tax lines with items, non-deductible distributed
/// tax handed back per line.
fn invoice_tax(inv: &Inv, ctxs: &[Ctx], lines: &[InvoiceLine], k: Decimal, signs: &[Decimal]) -> R<InvoiceTax> {
    let (cfg, r) = (inv.cfg, inv.r);
    let mut base: Vec<Line> = Vec::new();
    for ((cx, il), sign) in ctxs.iter().zip(lines).zip(signs) {
        let a = inv.m.doc(k * *sign * il.amount)?;
        let mut l = new_line(LineRole::Entered, String::new());
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        l.tax_code = line_code(cx, il);
        base.push(l);
    }
    for g in &r.gl_lines {
        let a = inv.m.doc(k * g.amount)?;
        let mut l = new_line(LineRole::Entered, g.account.clone());
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        l.tax_code = g.tax_code.clone();
        base.push(l);
    }
    if base.iter().all(|l| l.tax_code.is_none()) {
        return Ok(InvoiceTax {
            distributed: vec![Amt::default(); lines.len()],
            gl_distributed: vec![Amt::default(); r.gl_lines.len()],
            ..Default::default()
        });
    }
    let before: Vec<Amt> = base.iter().map(|l| Amt { doc: l.doc, local: l.local, group: l.group }).collect();
    let ctx = crate::tax::TaxContext {
        currency: &r.currency,
        rt: inv.m.rt,
        translation_date: r.translation_date.unwrap_or(r.date),
        tax_date: r.date,
        rate_date: r.date,
        tax_factor: inv.m.rate,
        business_place: cfg.tax.default_business_place.clone(),
        doc_kind: None,
        down_payment: false,
        discount_pct: None,
    };
    let res = crate::tax::apply_to_lines(cfg, &ctx, &mut base, &[], &[], &[])?;
    let dist: Vec<Amt> =
        base.iter().zip(&before).map(|(l, b)| Amt { doc: l.doc - b.doc, local: l.local - b.local, group: l.group - b.group }).collect();
    let total_doc = res.lines.iter().map(|l| l.doc).sum::<Decimal>() + dist.iter().map(|d| d.doc).sum::<Decimal>();
    let (goods, gl) = dist.split_at(lines.len().min(dist.len()));
    Ok(InvoiceTax { lines: res.lines, items: res.items, distributed: goods.to_vec(), gl_distributed: gl.to_vec(), total_doc })
}
