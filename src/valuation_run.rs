//! Valuation refinements and periodic runs (the materials spec packages 8, 11, 12 and 13):
//! change of price control, release of planned standard prices, write-down allowance with
//! lowest-value and FIFO proposals, retroactive price revaluation of an order line,
//! evaluated receipt settlement (self-billing) and invoicing plans.
//!
//! Runs that create many documents (planned prices, proposals, self-billing, invoicing plan)
//! are pure functions that return requests; each request posts one document.

use crate::engine::{account, decimals, material, mul, new_line, round_to, share, standard_price, Draft};
use crate::inventory_state::{Change, InventoryRecord};
use crate::logistics::*;
use crate::model::*;
use crate::po_invoice::{InvoiceLine, OrderInvoice};
use crate::special_stock::rule;
use crate::state::State;
use crate::valuation::{by_coverage, nonzero, pd_line, stock_line};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Key of a per-record setting: `material@valuation key`.
pub fn record_key(mat: &str, key: &str) -> String {
    format!("{mat}@{key}")
}

fn draft(cfg: &Config, doc_type: &str, date: Date, text: String, lines: Vec<Line>, stock: Vec<StockDelta>, rec: InventoryRecord) -> Draft {
    Draft {
        doc_type: doc_type.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        material_movement: !stock.is_empty(),
        lines: nonzero(lines),
        stock,
        logistics: Some(Box::new(LogisticsRecord { inventory: Some(Box::new(rec)), ..LogisticsRecord::default() })),
        ..Draft::default()
    }
}

// ---------------------------------------------------------------- price control (MAT-090)

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceControlChange {
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub control: PriceControl,
    /// New standard price (moving -> standard); default the current moving price.
    #[serde(default)]
    pub price: Option<Decimal>,
}

/// Change of price control with stock on hand. To standard: the stock is revalued to the new
/// standard (difference to revaluation, as a price change). To moving: the standard becomes
/// the moving price; no posting.
pub(crate) fn price_control_change(cfg: &Config, st: &State, r: &PriceControlChange) -> R<Draft> {
    let m = material(cfg, &r.material)?;
    let key = record_key(&r.material, &r.plant);
    let now = crate::valuation::price_control(cfg, st, m, &r.material, &r.plant);
    if now == r.control {
        return Err(Rejection::NothingToChange);
    }
    let before = st.logistics.inventory.price_controls.get(&key).copied();
    let rec = InventoryRecord { price_controls: vec![Change { key, before, after: Some(r.control) }], ..InventoryRecord::default() };
    let text = format!("Price control {} {} to {:?}", r.material, r.plant, r.control);
    if r.control == PriceControl::Moving {
        return Ok(draft(cfg, DOC_PRICE_CHANGE, r.date, text, vec![], vec![], rec));
    }
    let have = st.stock_of(&r.material, &r.plant);
    let price = match r.price {
        Some(p) => p,
        None if have.quantity > Decimal::ZERO => round_to(have.local / have.quantity, decimals(cfg, &cfg.local_currency)?),
        None => return Err(Rejection::NoStandardPrice(r.material.clone())),
    };
    let mut d = crate::materials::price_change(cfg, st, &PriceChange { date: r.date, material: r.material.clone(), plant: r.plant.clone(), price })?;
    d.text = text;
    d.logistics = Some(Box::new(LogisticsRecord { inventory: Some(Box::new(rec)), ..LogisticsRecord::default() }));
    Ok(d)
}

// ---------------------------------------------------------------- planned prices (MAT-084)

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedPrice {
    pub material: String,
    pub plant: String,
    pub price: Decimal,
    pub valid_from: Date,
}

/// Release of planned standard prices at `date`: the latest planned price valid by then for
/// every standard-price record whose price differs, as price change requests.
pub fn release_planned_prices(cfg: &Config, st: &State, date: Date) -> R<Vec<Request>> {
    let mut latest: BTreeMap<(String, String), &PlannedPrice> = BTreeMap::new();
    for p in cfg.inventory.planned_prices.iter().filter(|p| p.valid_from <= date) {
        let e = latest.entry((p.material.clone(), p.plant.clone())).or_insert(p);
        if p.valid_from >= e.valid_from {
            *e = p;
        }
    }
    let mut out = Vec::new();
    for ((m, k), p) in latest {
        if let Some(now) = standard_price(cfg, st, &m, &k)? {
            if now != p.price {
                out.push(Request::PriceChange(PriceChange { date, material: m, plant: k, price: p.price }));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- write-down (MAT-092, MAT-093)

/// Write-down (positive) or write-back (negative) of a record's allowance: expense against an
/// allowance account; stock value and price stay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteDown {
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub amount: Decimal,
}

pub(crate) fn write_down(cfg: &Config, st: &State, r: &WriteDown) -> R<Draft> {
    if r.amount.is_zero() {
        return Err(Rejection::ZeroAmount { line: 1 });
    }
    material(cfg, &r.material)?;
    let expense = cfg.inventory.write_down_expense_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "write-down expense account" })?;
    let allowance =
        cfg.inventory.write_down_allowance_account.clone().ok_or(Rejection::HeaderFieldRequired { field: "write-down allowance account" })?;
    account(cfg, &expense)?;
    account(cfg, &allowance)?;
    let key = record_key(&r.material, &r.plant);
    let before = st.logistics.inventory.allowances.get(&key).copied();
    let have = before.unwrap_or_default();
    let money = Money::new(cfg, DOC_PRICE_CHANGE, &cfg.local_currency, r.date, None)?;
    let a = money.local(r.amount)?;
    let after = have + a;
    if after.local < Decimal::ZERO {
        return Err(rule(&r.material, "write-back beyond the allowance"));
    }
    let book = st.stock_of(&r.material, &r.plant);
    if after.local > book.local {
        return Err(rule(&r.material, "allowance above the stock value"));
    }
    // A write-back releases the allowance at the rate it was built.
    let after = if after.local.is_zero() { Amt::default() } else { after };
    let a = after - have;
    let mk = |role: LineRole, acc: &str, x: Amt| {
        let mut l = new_line(role, acc.to_string());
        l.material = Some(r.material.clone());
        l.plant = Some(r.plant.clone());
        (l.doc, l.local, l.group) = (x.local, x.local, x.group);
        l
    };
    let lines = vec![mk(LineRole::Offsetting, &expense, a), mk(LineRole::WriteDownAllowance, &allowance, -a)];
    let rec =
        InventoryRecord { allowances: vec![Change { key, before, after: (!after.local.is_zero()).then_some(after) }], ..InventoryRecord::default() };
    Ok(draft(cfg, DOC_PRICE_CHANGE, r.date, format!("Write-down {} {}", r.material, r.plant), lines, vec![], rec))
}

/// Lowest-value test: per record with a market (net realisable) price, the allowance needed
/// is book value - quantity x market price (never below zero); the proposal is the change
/// against the allowance held (a write-back when the reason has gone).
pub fn lowest_value_proposals(cfg: &Config, st: &State, date: Date, market: &BTreeMap<(String, String), Decimal>) -> R<Vec<WriteDown>> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut out = Vec::new();
    for ((m, k), price) in market {
        let b = st.stock_of(m, k);
        let nrv = round_to(mul(b.quantity, *price)?, dl);
        needed(st, date, m, k, (b.local - nrv).max(Decimal::ZERO), &mut out);
    }
    Ok(out)
}

fn needed(st: &State, date: Date, m: &str, k: &str, need: Decimal, out: &mut Vec<WriteDown>) {
    let held = st.logistics.inventory.allowances.get(&record_key(m, k)).map(|a| a.local).unwrap_or_default();
    if need != held {
        out.push(WriteDown { date, material: m.to_string(), plant: k.to_string(), amount: need - held });
    }
}

/// The order line a document's stock lines of a record belong to, when they all name one.
fn order_line_of(d: &Document, mat: &str, key: &str) -> Option<String> {
    let mut keys = d
        .lines
        .iter()
        .filter(|l| l.role == LineRole::Stock && l.material.as_deref() == Some(mat) && l.plant.as_deref() == Some(key))
        .map(|l| l.po.as_deref());
    let first = keys.next()??;
    keys.all(|k| k == Some(first)).then(|| first.to_string())
}

/// FIFO value of the quantity on hand: the latest receipts (positive stock changes, newest
/// first) at their own unit values (#320):
/// * a reversed document and the reversal itself are no layer;
/// * a value-only change (invoice, subsequent debit or credit, revaluation) of an order line
///   adds to the latest layer of the same order line, so the layer carries the actual cost.
pub fn fifo_value(cfg: &Config, st: &State, mat: &str, key: &str) -> R<Decimal> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    // (order line, quantity, value), oldest first.
    let mut layers: Vec<(Option<String>, Decimal, Decimal)> = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if st.reversed.contains(n) || d.reverses.is_some() {
            continue;
        }
        let mut mine = d.stock.iter().filter(|x| x.material == mat && x.plant == key).peekable();
        if mine.peek().is_none() {
            continue;
        }
        let line = order_line_of(d, mat, key);
        for x in mine {
            if x.quantity > Decimal::ZERO {
                layers.push((line.clone(), x.quantity, x.local));
            } else if x.quantity.is_zero() && line.is_some() {
                if let Some(l) = layers.iter_mut().rev().find(|l| l.0 == line) {
                    l.2 = l.2.checked_add(x.local).ok_or(Rejection::Overflow)?;
                }
            }
        }
    }
    let mut left = st.stock_of(mat, key).quantity;
    let mut v = Decimal::ZERO;
    for (_, q, value) in layers.iter().rev() {
        if left <= Decimal::ZERO {
            break;
        }
        let take = (*q).min(left);
        let add = if take == *q { *value } else { share(*value, take, *q, dl)? };
        v = v.checked_add(add).ok_or(Rejection::Overflow)?;
        left -= take;
    }
    Ok(v)
}

/// FIFO adjustment for the balance sheet: where FIFO values the stock below the book value,
/// the difference is the allowance needed.
pub fn fifo_proposals(cfg: &Config, st: &State, date: Date, materials: &[(String, String)]) -> R<Vec<WriteDown>> {
    let mut out = Vec::new();
    for (m, k) in materials {
        let b = st.stock_of(m, k);
        let f = fifo_value(cfg, st, m, k)?;
        needed(st, date, m, k, (b.local - f).max(Decimal::ZERO), &mut out);
    }
    Ok(out)
}

// ---------------------------------------------------------------- retroactive revaluation (MAT-102)

/// The order price of a line changed after receipt and invoice: the invoiced quantity is
/// revalued at the new price with the vendor; the difference follows the goods (stock by
/// coverage, else price differences). The difference is the new price x the invoiced
/// quantity less what has been settled so far: the invoiced value (invoices, subsequent
/// debits and credits, at whatever price they were posted) plus the revaluations already
/// posted (#121). GR/IR maintenance does not count as invoiced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revaluation {
    pub date: Date,
    pub po: String,
    pub item: u32,
    /// New price per base unit, order currency.
    pub price: Decimal,
    #[serde(default)]
    pub reference: Option<String>,
}

pub(crate) fn revaluation(cfg: &Config, st: &State, r: &Revaluation) -> R<Draft> {
    let key = format!("{}/{}", r.po, r.item);
    let (o, l) = st.logistics.order_line(&key).ok_or_else(|| Rejection::UnknownOrderLine(key.clone()))?;
    let m = l.material.clone().ok_or_else(|| rule(&key, "revaluation of material lines only"))?;
    if !l.is_stock() {
        return Err(rule(&key, "revaluation of stock lines only"));
    }
    let before = st.logistics.inventory.revalued.get(&key).copied();
    let status = st.logistics.line(&key);
    let q = status.invoiced;
    if q <= Decimal::ZERO {
        return Err(rule(&key, "nothing invoiced to revalue"));
    }
    let money = Money::new(cfg, DOC_VENDOR_INVOICE, &o.currency, r.date, o.fixed_rate)?;
    let settled = status.invoiced_amount.checked_add(revalued_amount(st, &key)?).ok_or(Rejection::Overflow)?;
    let target = round_to(mul(r.price, q)?, money.dd);
    let change = target.checked_sub(settled).ok_or(Rejection::Overflow)?;
    if change.is_zero() {
        return Err(Rejection::NothingToChange);
    }
    let diff = money.doc(change)?;
    let have = st.stock_of(&m, &l.plant);
    let standard = standard_price(cfg, st, &m, &l.plant)?.is_some();
    let s = by_coverage(diff, &have, q, standard, money.dd, money.dl, money.dg)?;
    let mut sl = stock_line(cfg, &m, &l.plant, Decimal::ZERO, s)?;
    sl.quantity = None;
    sl.po = Some(key.clone());
    let mut pl = pd_line(cfg, &m, &l.plant, diff - s)?;
    pl.po = Some(key.clone());
    let mut v = new_line(LineRole::Vendor, o.vendor_account.clone());
    v.partner = Some(o.vendor.clone());
    v.terms = o.terms.clone();
    (v.doc, v.local, v.group) = (-diff.doc, -diff.local, -diff.group);
    let stock = if s.local.is_zero() && s.group.is_zero() { vec![] } else { vec![crate::valuation::delta(&m, &l.plant, Decimal::ZERO, s)] };
    let rec = InventoryRecord { revalued: vec![Change { key: key.clone(), before, after: Some(r.price) }], ..InventoryRecord::default() };
    let mut d = draft(cfg, DOC_VENDOR_INVOICE, r.date, format!("Revaluation {key} to {}", r.price), vec![sl, pl, v], stock, rec);
    d.currency = o.currency.clone();
    d.reference = r.reference.clone();
    Ok(d)
}

/// Revaluations already posted for an order line, order currency (vendor side: + owed to the
/// vendor). Read from the documents, so a reversed revaluation drops out with its reversal.
fn revalued_amount(st: &State, key: &str) -> R<Decimal> {
    let mut sum = Decimal::ZERO;
    for d in st.documents.values() {
        let Some(mm) = d.logistics.as_ref().and_then(|x| x.inventory.as_ref()) else { continue };
        if !mm.revalued.iter().any(|c| c.key == key) {
            continue;
        }
        for l in d.lines.iter().filter(|l| l.role == LineRole::Vendor) {
            sum = sum.checked_sub(l.doc).ok_or(Rejection::Overflow)?;
        }
    }
    Ok(sum)
}

// ---------------------------------------------------------------- self-billing (MAT-131)

fn invoice_for(o: &PurchaseOrder, date: Date, lines: Vec<InvoiceLine>, reference: String) -> OrderInvoice {
    OrderInvoice {
        date,
        vendor: o.vendor.clone(),
        vendor_account: o.vendor_account.clone(),
        currency: o.currency.clone(),
        kind: crate::po_invoice::InvoiceKind::Invoice,
        gross: None,
        reference: Some(reference),
        terms: o.terms.clone(),
        text: None,
        translation_date: None,
        rate: None,
        lines,
        gl_lines: vec![],
        material_lines: vec![],
        delivery_note: None,
        unplanned_cost: None,
        manual_block: false,
        random: None,
        down_payments: vec![],
    }
}

fn inv_line(po: &str, item: u32, quantity: Decimal, amount: Decimal) -> InvoiceLine {
    InvoiceLine {
        po: po.to_string(),
        item,
        quantity,
        // The quantity is in base units (line status, plan amount / base-unit price): say so,
        // else the invoice reads it as order units (#124).
        unit: Some(String::new()),
        amount,
        receipt: None,
        condition: None,
        final_invoice: false,
        price_quantity: None,
        reduction: None,
        tax_code: None,
    }
}

/// Evaluated receipt settlement: for each order of a self-billing vendor, one invoice over
/// the received and not yet invoiced quantity of its lines at the order price (the receipt
/// is the vendor's bill). Zero-value lines (free of charge) are skipped.
pub fn self_billing(cfg: &Config, st: &State, date: Date, vendor: Option<&str>) -> R<Vec<OrderInvoice>> {
    let mut out = Vec::new();
    for o in st.logistics.orders.values() {
        if !cfg.inventory.self_billing_vendors.contains(&o.vendor) || vendor.is_some_and(|v| v != o.vendor) {
            continue;
        }
        let dd = decimals(cfg, &o.currency)?;
        let mut lines = Vec::new();
        for l in &o.lines {
            if l.free_of_charge
                || l.returns_item
                || matches!(l.category, ItemCategory::StockTransport | ItemCategory::Consignment)
                || !l.goods_receipt
            {
                continue;
            }
            let s = st.logistics.line(&format!("{}/{}", o.po, l.item));
            let open = s.received - s.invoiced;
            if open > Decimal::ZERO {
                lines.push(inv_line(&o.po, l.item, open, line_value(cfg, l, open, dd)?));
            }
        }
        if !lines.is_empty() {
            out.push(invoice_for(o, date, lines, format!("ERS {} {}", o.po, date)));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- invoicing plan (MAT-132)

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDate {
    pub date: Date,
    /// Amount in order currency.
    pub amount: Decimal,
}

/// Set (or replace) the invoicing plan of an order line (no ledger lines).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoicingPlan {
    pub date: Date,
    pub po: String,
    pub item: u32,
    pub plan: Vec<PlanDate>,
}

pub(crate) fn invoicing_plan(cfg: &Config, st: &State, r: &InvoicingPlan) -> R<Draft> {
    let key = format!("{}/{}", r.po, r.item);
    let (_, l) = st.logistics.order_line(&key).ok_or_else(|| Rejection::UnknownOrderLine(key.clone()))?;
    if l.goods_receipt {
        return Err(rule(&key, "an invoicing plan is for lines without goods receipt"));
    }
    if r.plan.iter().any(|p| p.amount <= Decimal::ZERO) {
        return Err(Rejection::NotPositive("plan amount"));
    }
    let total: Decimal = r.plan.iter().map(|p| p.amount).sum();
    let dd = decimals(cfg, &st.logistics.orders.get(&r.po).map(|o| o.currency.clone()).unwrap_or_default())?;
    if total > line_value(cfg, l, ordered_base(cfg, l)?, dd)? {
        return Err(rule(&key, "plan above the order value"));
    }
    let before = st.logistics.inventory.plans.get(&key).cloned();
    let rec = InventoryRecord { plans: vec![Change { key: key.clone(), before, after: Some(r.plan.clone()) }], ..InventoryRecord::default() };
    Ok(draft(cfg, DOC_CHANGE, r.date, format!("Invoicing plan {key}"), vec![], vec![], rec))
}

/// Invoices due under invoicing plans at `date`: per line, the planned amounts due by then
/// less what has been invoiced, at the order price for the quantity.
pub fn plan_due(cfg: &Config, st: &State, date: Date) -> R<Vec<OrderInvoice>> {
    let mut out = Vec::new();
    for (key, plan) in &st.logistics.inventory.plans {
        let Some((o, l)) = st.logistics.order_line(key) else { continue };
        let due: Decimal = plan.iter().filter(|p| p.date <= date).map(|p| p.amount).sum();
        let open = due - st.logistics.line(key).invoiced_amount;
        if open <= Decimal::ZERO {
            continue;
        }
        let unit = line_value(cfg, l, Decimal::ONE, 6)?;
        let q = if unit.is_zero() { Decimal::ZERO } else { round_to(crate::engine::div(open, unit)?, 3) };
        out.push(invoice_for(o, date, vec![inv_line(&o.po, l.item, q, open)], format!("Plan {key} {date}")));
    }
    Ok(out)
}
