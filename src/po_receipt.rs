//! Purchase orders and goods movements against order lines: receipt (valuated, account-
//! assigned, non-valuated, free of charge, returns item), receipt into and release from
//! receipt-blocked stock, return to vendor, cancellation of a receipt; planned delivery costs
//! accrued at receipt. Cases MAT-015..MAT-030 in the materials spec.

use crate::engine::{
    account, decimals, determine, determine_mod, div, engine_message, material, mul, new_line, round_to, share, standard_price, Draft,
};
use crate::logistics::*;
use crate::model::*;
use crate::state::{State, StockBalance};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Add, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiptAction {
    /// Goods receipt (for a returns item: the goods leave to the vendor).
    #[default]
    Receipt,
    /// Receipt into receipt-blocked stock: quantity only, no value, no liability.
    ReceiptBlocked,
    /// Release from receipt-blocked stock: now the receipt is posted.
    ReleaseBlocked,
    /// Return from receipt-blocked stock to the vendor: nothing to post.
    ReturnBlocked,
    /// Return delivery to the vendor.
    Return,
    /// Cancel (part of) one receipt at its own values, also after invoicing.
    Cancel,
    /// Value correction of one receipt for a higher content: the quantity is the increase of
    /// the content quantity; no stock quantity moves (MAT-162, `receipt_value`).
    ValueIncrease,
    /// Value correction of one receipt for a lower content (MAT-162).
    ValueDecrease,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptLine {
    pub po: String,
    pub item: u32,
    pub quantity: Decimal,
    /// Unit of `quantity`; empty = the order unit.
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub action: ReceiptAction,
    /// Stock type received into / returned from; default the order line's.
    #[serde(default)]
    pub stock_type: Option<StockType>,
    #[serde(default)]
    pub storage_location: Option<String>,
    /// Set "delivery completed" on the order line.
    #[serde(default)]
    pub delivery_completed: bool,
    /// Receipt returned or cancelled (default: the latest).
    #[serde(default)]
    pub receipt: Option<ItemRef>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderReceipt {
    pub date: Date,
    #[serde(default)]
    pub delivery_note: Option<String>,
    #[serde(default)]
    pub bill_of_lading: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    pub lines: Vec<ReceiptLine>,
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

// ---------------------------------------------------------------- purchase order

pub(crate) fn purchase_order(cfg: &Config, st: &State, o: &PurchaseOrder) -> R<Draft> {
    if o.po.trim().is_empty() || o.po.contains('/') {
        return Err(Rejection::HeaderFieldRequired { field: "order number" });
    }
    decimals(cfg, &o.currency)?;
    if account(cfg, &o.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: o.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if o.vendor.trim().is_empty() {
        return Err(Rejection::PartnerRequired(o.vendor_account.clone()));
    }
    if o.fixed_rate.is_some_and(|r| r <= Decimal::ZERO) {
        return Err(Rejection::NotPositive("rate"));
    }
    if let Some(t) = &o.terms {
        crate::terms::check_kind(cfg, t, AccountKind::Vendor)?;
    }
    if o.lines.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let mut items = BTreeSet::new();
    for l in &o.lines {
        let key = line_key(&o.po, l.item);
        if l.item == 0 || !items.insert(l.item) {
            return Err(rule(&key, "item number missing or used twice"));
        }
        check_line(cfg, &key, l)?;
    }
    // A change keeps what movements already rely on.
    if let Some(old) = st.logistics.orders.get(&o.po) {
        let moved = |key: &str| st.logistics.lines.contains_key(key) || st.open_receipts.contains_key(key);
        let any = old.lines.iter().any(|l| moved(&line_key(&o.po, l.item)));
        if any && (old.vendor != o.vendor || old.currency != o.currency || old.fixed_rate != o.fixed_rate) {
            return Err(rule(&o.po, "vendor, currency and fixed rate cannot change after movements"));
        }
        for ol in &old.lines {
            let key = line_key(&o.po, ol.item);
            if !moved(&key) {
                continue;
            }
            let Some(nl) = o.lines.iter().find(|l| l.item == ol.item) else {
                return Err(rule(&key, "a line with movements cannot be removed"));
            };
            let same = nl.material == ol.material
                && nl.plant == ol.plant
                && nl.unit == ol.unit
                && nl.account_assignment.is_some() == ol.account_assignment.is_some()
                && nl.gr_non_valuated == ol.gr_non_valuated
                && nl.gr_based == ol.gr_based
                && nl.free_of_charge == ol.free_of_charge
                && nl.returns_item == ol.returns_item
                && nl.goods_receipt == ol.goods_receipt
                && nl.limit.is_some() == ol.limit.is_some()
                && nl.category == ol.category;
            if !same {
                return Err(rule(&key, "material, plant, unit and line kind cannot change after movements"));
            }
        }
    }
    let rec = LogisticsRecord { order: Some(o.clone()), ..Default::default() };
    Ok(Draft {
        doc_type: cfg.logistics.order_doc_type(),
        date: o.date,
        currency: o.currency.clone(),
        text: format!("Purchase order {} {}", o.po, o.vendor),
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

fn check_line(cfg: &Config, key: &str, l: &OrderLine) -> R<()> {
    if l.plant.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "plant" });
    }
    if let Some(m) = &l.material {
        material(cfg, m)?;
    } else if l.account_assignment.is_none() {
        return Err(rule(key, "a line without material needs an account assignment"));
    }
    if l.limit.is_some() {
        if l.account_assignment.is_none() || l.goods_receipt {
            return Err(rule(key, "a limit item is account-assigned and has no goods receipt"));
        }
    } else if l.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let consignment = l.category == ItemCategory::Consignment;
    // An account-assigned consignment line (sales-order or project stock that is not valuated,
    // a cost centre) is withdrawn at its receipt (PLN-082, `object_procurement`).
    if consignment
        && (l.material.is_none()
            || l.gr_non_valuated
            || !l.price.is_zero()
            || !l.goods_receipt
            || l.free_of_charge
            || l.returns_item
            || l.gr_based
            || !l.conditions.is_empty())
    {
        return Err(rule(key, "a consignment line is a stock line without price, delivery costs or invoice"));
    }
    if l.price < Decimal::ZERO
        || (l.price.is_zero()
            && !l.free_of_charge
            && l.limit.is_none()
            && !matches!(l.category, ItemCategory::StockTransport | ItemCategory::Consignment))
    {
        return Err(Rejection::NotPositive("price"));
    }
    if l.price_unit.is_some_and(|p| p <= Decimal::ZERO) {
        return Err(Rejection::NotPositive("price unit"));
    }
    if l.gr_non_valuated && l.account_assignment.is_none() {
        return Err(rule(key, "a non-valuated receipt needs an account assignment"));
    }
    if l.gr_non_valuated && !l.goods_receipt {
        return Err(rule(key, "a non-valuated receipt needs a goods receipt"));
    }
    if (l.free_of_charge || l.returns_item) && l.account_assignment.is_some() {
        return Err(rule(key, "free-of-charge and returns items are stock lines"));
    }
    if l.free_of_charge && l.returns_item {
        return Err(rule(key, "an item is either free of charge or a returns item"));
    }
    if (l.free_of_charge || l.returns_item) && !l.conditions.is_empty() {
        return Err(rule(key, "no delivery costs on free-of-charge or returns items"));
    }
    if l.gr_based && !l.goods_receipt {
        return Err(rule(key, "receipt-based verification needs a goods receipt"));
    }
    // Subcontracting and stock transport may be account-assigned: non-valuated sales-order or
    // project stock consumes the part at its receipt (PLN-082, `object_procurement`).
    if l.category == ItemCategory::Subcontracting
        && (l.material.is_none() || l.gr_non_valuated || l.components.is_empty() || l.returns_item || l.free_of_charge)
    {
        return Err(rule(key, "a subcontract line is a material line with its components"));
    }
    if l.category != ItemCategory::Subcontracting && !l.components.is_empty() {
        return Err(rule(key, "components belong to subcontract lines"));
    }
    let transport = l.category == ItemCategory::StockTransport;
    let supplying = l.supplying_plant.as_deref().filter(|x| !x.is_empty());
    if transport
        && (l.material.is_none()
            || l.gr_non_valuated
            || l.returns_item
            || l.free_of_charge
            || l.gr_based
            || supplying.is_none_or(|x| crate::valuation::real_plant(x) == crate::valuation::real_plant(&l.plant)))
    {
        return Err(rule(key, "a stock transport line is a stock line with another supplying plant"));
    }
    if !transport && supplying.is_some() {
        return Err(rule(key, "a supplying plant belongs to stock transport lines"));
    }
    if l.stock_type == StockType::ReceiptBlocked {
        return Err(rule(key, "receipt-blocked stock is chosen per receipt"));
    }
    if let Some(aa) = &l.account_assignment {
        if let Some(a) = &aa.account {
            let acc = account(cfg, a)?;
            if acc.automatic_only || acc.kind != AccountKind::Gl {
                return Err(Rejection::AutomaticOnly(a.clone()));
            }
        }
    }
    for c in &l.conditions {
        if !cfg.logistics.conditions.contains_key(&c.condition) {
            return Err(Rejection::UnknownCondition(c.condition.clone()));
        }
        if c.rate <= Decimal::ZERO {
            return Err(Rejection::NotPositive("condition rate"));
        }
        if let Some(cur) = &c.currency {
            decimals(cfg, cur)?;
        }
    }
    // Units must convert.
    let m = l.material.as_deref();
    to_base(cfg, m, l.unit.as_deref(), Decimal::ONE)?;
    from_base(cfg, m, l.price_uom.as_deref(), Decimal::ONE)?;
    Ok(())
}

// ---------------------------------------------------------------- receipts

/// Everything a receipt document collects.
#[derive(Default)]
pub(crate) struct Out {
    pub lines: Vec<Line>,
    pub stock: Vec<StockDelta>,
    pub grir: Vec<GrirDelta>,
    pub rec: LogisticsRecord,
    pub messages: Vec<crate::rules::Message>,
    /// Stock changes already in this document, per (material, plant).
    pub pending: BTreeMap<(String, String), StockBalance>,
}

impl Out {
    pub fn have(&self, st: &State, m: &str, p: &str) -> StockBalance {
        let mut h = st.stock_of(m, p);
        if let Some(x) = self.pending.get(&(m.to_string(), p.to_string())) {
            h.quantity += x.quantity;
            h.local += x.local;
            h.group += x.group;
        }
        h
    }
    pub fn stock_delta(&mut self, m: &str, p: &str, q: Decimal, a: Amt) {
        if q.is_zero() && a.local.is_zero() && a.group.is_zero() {
            return;
        }
        let e = self.pending.entry((m.to_string(), p.to_string())).or_default();
        e.quantity += q;
        e.local += a.local;
        e.group += a.group;
        self.stock.push(StockDelta { material: m.to_string(), plant: p.to_string(), quantity: q, local: a.local, group: a.group });
    }
    pub fn push(&mut self, l: Line) {
        if !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) {
            self.lines.push(l);
        }
    }
}

/// An order line, its order and key, as used by receipts and invoices.
pub(crate) struct Ctx<'a> {
    pub cfg: &'a Config,
    pub st: &'a State,
    pub order: &'a PurchaseOrder,
    pub line: &'a OrderLine,
    pub key: String,
}

impl Ctx<'_> {
    pub fn class(&self) -> R<Option<String>> {
        Ok(match &self.line.material {
            Some(m) => Some(crate::valuation::class_for(self.cfg, m, Some(&self.line.plant))?),
            None => None,
        })
    }
    pub fn mk(&self, role: LineRole, account: String, a: Amt) -> Line {
        let mut x = new_line(role, account);
        (x.doc, x.local, x.group) = (a.doc, a.local, a.group);
        x.po = Some(self.key.clone());
        x.material = self.line.material.clone();
        x.plant = Some(self.line.plant.clone());
        x
    }
    pub fn stock_line(&self, a: Amt, q: Decimal) -> R<Line> {
        let mut x = self.mk(LineRole::Stock, determine(self.cfg, AutoKey::Stock, self.class()?.as_deref())?, a);
        x.quantity = Some(q);
        Ok(x)
    }
    pub fn grir_line(&self, a: Amt, q: Decimal) -> R<Line> {
        let mut x = self.mk(LineRole::GrIr, determine(self.cfg, AutoKey::GrIr, self.class()?.as_deref())?, a);
        x.quantity = Some(q);
        Ok(x)
    }
    pub fn pd_line(&self, a: Amt) -> R<Line> {
        Ok(self.mk(LineRole::PriceDifference, determine(self.cfg, AutoKey::PriceDifference, self.class()?.as_deref())?, a))
    }
    /// The account-assignment line (cost charged to the order line's object).
    pub fn object_line(&self, a: Amt) -> R<Line> {
        let aa = self.line.account_assignment.clone().unwrap_or_default();
        let acc = match &aa.account {
            Some(x) => x.clone(),
            None => determine(self.cfg, AutoKey::Consumption, self.class()?.as_deref())?,
        };
        let mut x = self.mk(LineRole::AccountAssignment, acc, a);
        x.cost_center = aa.cost_center.clone();
        // A production order as the object: the cost goes to the order (external operation).
        if let Some(o) = aa.object.as_ref().filter(|o| self.st.controlling.production.contains_key(*o)) {
            x.controlling = Some(crate::controlling::ControllingAssign::order(o));
        } else if let Some(o) =
            aa.object.as_ref().filter(|o| aa.cost_center.is_none() && crate::planning::convert::is_sales_order_item(self.cfg, self.st, o))
        {
            // A sales-order item (non-valuated sales-order stock, PLN-082): the cost goes to the
            // item's profitability segment.
            x.controlling = Some(crate::controlling::ControllingAssign::market(&[(crate::materials_assign::SALES_ORDER_CHARACTERISTIC, o)]));
        }
        x.assignment = aa.object.clone();
        Ok(x)
    }
    pub fn cost_line(&self, condition: &str, a: Amt) -> R<Line> {
        let c = self.cfg.logistics.conditions.get(condition).ok_or_else(|| Rejection::UnknownCondition(condition.to_string()))?;
        let mut x = self.mk(LineRole::DeliveryCost, c.clearing_account.clone(), a);
        x.text = Some(condition.to_string());
        Ok(x)
    }
    pub fn free_offset_line(&self, a: Amt) -> R<Line> {
        let modifier = self.cfg.logistics.free_of_charge_modifier.clone().unwrap_or_else(|| "FOC".to_string());
        let acc = determine_mod(self.cfg, AutoKey::Offsetting, self.class()?.as_deref(), Some(&modifier))?;
        Ok(self.mk(LineRole::Offsetting, acc, a))
    }
    pub fn standard(&self) -> R<Option<Decimal>> {
        match &self.line.material {
            Some(m) => standard_price(self.cfg, self.st, m, &self.line.plant),
            None => Ok(None),
        }
    }
    pub fn grir_delta(&self, receipt: bool, q: Decimal, a: Amt) -> GrirDelta {
        GrirDelta {
            receipt,
            po: self.key.clone(),
            currency: self.order.currency.clone(),
            material: self.line.material.clone().unwrap_or_default(),
            plant: self.line.plant.clone(),
            quantity: q,
            doc: a.doc,
            local: a.local,
            group: a.group,
        }
    }
    pub fn money(&self, date: Date, doc_type: &str) -> R<Money<'_>> {
        Money::new(self.cfg, doc_type, &self.order.currency, date, self.order.fixed_rate)
    }
    pub fn mat(&self) -> R<&str> {
        self.line.material.as_deref().ok_or_else(|| rule(&self.key, "no material"))
    }
}

pub(crate) fn find<'a>(cfg: &'a Config, st: &'a State, po: &str, item: u32) -> R<Ctx<'a>> {
    let key = line_key(po, item);
    let (order, line) = st.logistics.order_line(&key).ok_or_else(|| Rejection::UnknownOrderLine(key.clone()))?;
    Ok(Ctx { cfg, st, order, line, key })
}

/// Value of a delivery-cost condition for a received base quantity (condition currency).
pub(crate) fn condition_value(cx: &Ctx, c: &DeliveryCost, q: Decimal, dd: u32) -> R<(String, Decimal)> {
    // A percentage is of the goods value, so it is in the order currency.
    let cur = match c.basis {
        CostBasis::Percent | CostBasis::PerMille => cx.order.currency.clone(),
        _ => c.currency.clone().unwrap_or_else(|| cx.order.currency.clone()),
    };
    let dp = decimals(cx.cfg, &cur)?;
    let ordered = ordered_base(cx.cfg, cx.line)?;
    let bases = |qq: Decimal| -> R<crate::pricing_bases::Bases> {
        match cx.line.material.as_deref() {
            Some(m) => crate::pricing_bases::Bases::of(cx.cfg, m, qq, None, c.distance, None),
            None => Ok(crate::pricing_bases::Bases { quantity: qq, distance: c.distance.unwrap_or_default(), ..Default::default() }),
        }
    };
    // The scale is reached by the order line (ordered quantity and its value).
    let rate = match &c.grid {
        Some(g) if !g.steps.is_empty() => {
            let mut b = bases(ordered)?;
            b.value = line_value(cx.cfg, cx.line, ordered, dd)?;
            g.rate(c.rate, b.get(g.first), b.get(g.second))
        }
        _ => c.rate,
    };
    let of_order = |total: Decimal| -> R<Decimal> {
        if ordered.is_zero() {
            Ok(Decimal::ZERO)
        } else {
            share(total, q, ordered, dp)
        }
    };
    let v = match c.basis {
        CostBasis::Percent => round_to(mul(line_value(cx.cfg, cx.line, q, dd)?, rate)? / Decimal::ONE_HUNDRED, dp),
        CostBasis::PerMille => round_to(mul(line_value(cx.cfg, cx.line, q, dd)?, rate)? / Decimal::ONE_THOUSAND, dp),
        CostBasis::Fixed => of_order(rate)?,
        CostBasis::PerUnit => {
            let qo = from_base(cx.cfg, cx.line.material.as_deref(), cx.line.unit.as_deref(), q)?;
            round_to(mul(qo, rate)?, dp)
        }
        CostBasis::GrossWeight => round_to(mul(bases(q)?.gross_weight, rate)?, dp),
        CostBasis::NetWeight => round_to(mul(bases(q)?.net_weight, rate)?, dp),
        CostBasis::Volume => round_to(mul(bases(q)?.volume, rate)?, dp),
        CostBasis::Distance => of_order(mul(c.distance.unwrap_or_default(), rate)?)?,
        CostBasis::ShippingUnits => of_order(mul(bases(ordered)?.shipping_units, rate)?)?,
    };
    Ok((cur, v))
}

pub(crate) fn condition_vendor(cx: &Ctx, c: &DeliveryCost) -> String {
    c.vendor.clone().unwrap_or_else(|| cx.order.vendor.clone())
}

pub(crate) fn cond_account(cfg: &Config, c: &str) -> R<String> {
    Ok(cfg.logistics.conditions.get(c).ok_or_else(|| Rejection::UnknownCondition(c.to_string()))?.clearing_account.clone())
}

/// Stock value taken out for an outbound movement with external value `e` (returns,
/// cancellations, returns items): everything if all goes; standard price proportionally;
/// moving price the external value if stock can carry it, else what stock has.
fn outbound_value(have: &StockBalance, q: Decimal, e: Amt, standard: bool, m: &Money) -> R<Amt> {
    let pick = |v: Decimal, ext: Decimal, dp: u32| -> R<Decimal> {
        Ok(if q == have.quantity {
            v
        } else if standard {
            share(v, q, have.quantity, dp)?
        } else if v >= ext {
            ext
        } else {
            v
        })
    };
    let l = pick(have.local, e.local, m.dl)?;
    let g = pick(have.group, e.group, m.dg)?;
    let d = if e.local.is_zero() { m.local(l)?.doc } else { round_to(crate::engine::div(mul(e.doc, l)?, e.local)?, m.dd) };
    Ok(Amt { doc: d, local: l, group: g })
}

/// Receipt value of returning `q` of a position: the uninvoiced part at the open value, the
/// rest at the average invoiced value (received minus open).
pub(crate) fn return_value(m: &Money, received_q: Decimal, received: Amt, open_q: Decimal, open: Amt, q: Decimal) -> R<Amt> {
    let uninvoiced = open_q.max(Decimal::ZERO);
    let p1 = q.min(uninvoiced);
    let mut e = if p1.is_zero() { Amt::default() } else { m.part(open, p1, open_q)? };
    let p2 = q - p1;
    if !p2.is_zero() {
        let invoiced_q = received_q - open_q;
        if invoiced_q <= Decimal::ZERO {
            return Err(Rejection::GrirHistoryInconsistent("return beyond received".into()));
        }
        e = e.add(m.part(received.sub(open), p2, invoiced_q)?);
    }
    Ok(e)
}

pub(crate) fn receipt(cfg: &Config, st: &State, r: &OrderReceipt) -> R<Draft> {
    if r.lines.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let mut out = Out::default();
    let mut currency: Option<String> = None;
    let mut seen = BTreeSet::new();
    for (i, rl) in r.lines.iter().enumerate() {
        let cx = find(cfg, st, &rl.po, rl.item)?;
        if !seen.insert(cx.key.clone()) {
            return Err(rule(&cx.key, "order line twice in one receipt"));
        }
        match &currency {
            Some(c) if *c != cx.order.currency => return Err(rule(&cx.key, "orders of one receipt must share their currency")),
            _ => currency = Some(cx.order.currency.clone()),
        }
        if !cx.line.goods_receipt {
            return Err(rule(&cx.key, "no goods receipt for this line"));
        }
        if rl.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let q = to_base(cfg, cx.line.material.as_deref(), rl.unit.as_deref().or(cx.line.unit.as_deref()), rl.quantity)?;
        if q <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let id = ItemRef { document: String::new(), line: u32::try_from(i + 1).map_err(|_| Rejection::Overflow)? };
        let status = st.logistics.line(&cx.key);
        let sloc = rl.storage_location.clone().or_else(|| cx.line.storage_location.clone()).unwrap_or_default();
        if cx.line.category == ItemCategory::Subcontracting && rl.action != ReceiptAction::Receipt {
            return Err(rule(&cx.key, "a subcontract receipt is corrected by reversing its document"));
        }
        if cx.line.category == ItemCategory::StockTransport && rl.action != ReceiptAction::Receipt {
            return Err(rule(&cx.key, "a transport order receipt is corrected by reversing its document"));
        }
        if cx.line.category == ItemCategory::Consignment
            && (rl.action != ReceiptAction::Receipt || rl.stock_type.unwrap_or(cx.line.stock_type) == StockType::ReceiptBlocked)
        {
            return Err(rule(&cx.key, "a consignment receipt goes into the vendor's stock and is corrected by reversing its document"));
        }
        match rl.action {
            ReceiptAction::Receipt => {
                over_delivery(&cx, &status, q)?;
                let t = rl.stock_type.unwrap_or(cx.line.stock_type);
                if t == StockType::ReceiptBlocked {
                    into_blocked(&cx, &mut out, q, &sloc);
                } else if cx.line.returns_item {
                    returns_item_out(&cx, &mut out, r, q, id, t, &sloc)?;
                } else {
                    post_receipt(&cx, &mut out, r, Inbound { q, id, t, sloc: &sloc })?;
                }
                completion(&cx, &status, &mut out, q, rl.delivery_completed)?;
            }
            ReceiptAction::ReceiptBlocked => {
                if cx.line.returns_item {
                    return Err(rule(&cx.key, "a returns item has no receipt-blocked stock"));
                }
                over_delivery(&cx, &status, q)?;
                into_blocked(&cx, &mut out, q, &sloc);
            }
            ReceiptAction::ReleaseBlocked | ReceiptAction::ReturnBlocked => {
                if q > status.blocked {
                    return Err(Rejection::ReturnExceedsReceived { po: cx.key.clone(), received: status.blocked, requested: q });
                }
                out.rec.with_line(&cx.key, |l| l.blocked -= q);
                if let Some(m) = &cx.line.material {
                    out.rec.bucket(StockKey::new(m, &cx.line.plant, &sloc, StockType::ReceiptBlocked), -q);
                }
                if rl.action == ReceiptAction::ReleaseBlocked {
                    let t = rl.stock_type.unwrap_or(cx.line.stock_type);
                    if t == StockType::ReceiptBlocked {
                        return Err(rule(&cx.key, "release into a valuated stock type"));
                    }
                    post_receipt(&cx, &mut out, r, Inbound { q, id, t, sloc: &sloc })?;
                    completion(&cx, &status, &mut out, q, rl.delivery_completed)?;
                }
            }
            ReceiptAction::Return => {
                if cx.line.returns_item {
                    return Err(rule(&cx.key, "cancel the returns delivery instead"));
                }
                let t = rl.stock_type.unwrap_or(StockType::Unrestricted);
                if t == StockType::ReceiptBlocked {
                    return Err(rule(&cx.key, "use the return from receipt-blocked stock"));
                }
                return_to_vendor(&cx, &mut out, r, rl, q, t, &sloc)?;
            }
            ReceiptAction::Cancel => cancel(&cx, &mut out, r, rl, q)?,
            ReceiptAction::ValueIncrease | ReceiptAction::ValueDecrease => {
                crate::receipt_value::adjust(&cx, &mut out, r, rl, q, rl.action == ReceiptAction::ValueIncrease)?
            }
        }
    }
    let currency = currency.unwrap_or_else(|| cfg.local_currency.clone());
    let material_movement = !out.stock.is_empty() || !out.rec.stock.is_empty();
    Ok(Draft {
        doc_type: DOC_GOODS_RECEIPT.to_string(),
        date: r.date,
        currency,
        text: r.text.clone().unwrap_or_else(|| format!("Goods movement for order {}", r.lines.first().map(|l| l.po.clone()).unwrap_or_default())),
        reference: r.delivery_note.clone(),
        lines: out.lines,
        stock: out.stock,
        grir: out.grir,
        material_movement,
        messages: out.messages,
        logistics: Some(Box::new(out.rec)),
        ..Draft::default()
    })
}

/// Over-delivery tolerance: received (incl. receipt-blocked) may exceed the ordered quantity
/// only within the line's tolerance (none = not at all), unless unlimited.
fn over_delivery(cx: &Ctx, s: &LineStatus, q: Decimal) -> R<()> {
    if cx.line.unlimited_over {
        return Ok(());
    }
    let ordered = ordered_base(cx.cfg, cx.line)?;
    let pct = cx.line.over_tolerance_pct.unwrap_or(Decimal::ZERO);
    let limit = ordered.checked_add(div(mul(ordered, pct)?, Decimal::ONE_HUNDRED)?).ok_or(Rejection::Overflow)?;
    if s.received + s.blocked + q > limit {
        return Err(Rejection::OverDelivery { key: cx.key.clone(), ordered, limit, requested: s.received + s.blocked + q });
    }
    Ok(())
}

/// Delivery completed: by the receipt's flag, or automatically once the received quantity
/// reaches the ordered quantity less the under-delivery tolerance. A receipt on a completed
/// line is allowed with a warning.
fn completion(cx: &Ctx, s: &LineStatus, out: &mut Out, q: Decimal, flag: bool) -> R<()> {
    let done = s.completed > 0 || cx.line.delivery_completed;
    if done {
        out.messages.push(engine_message("MAT-022", format!("order line {} is marked delivery completed", cx.key)));
        return Ok(());
    }
    let ordered = ordered_base(cx.cfg, cx.line)?;
    let pct = cx.line.under_tolerance_pct.unwrap_or(Decimal::ZERO);
    let threshold = ordered.checked_sub(div(mul(ordered, pct)?, Decimal::ONE_HUNDRED)?).ok_or(Rejection::Overflow)?;
    if flag || s.received + q >= threshold {
        out.rec.with_line(&cx.key, |l| l.completed += 1);
    }
    Ok(())
}

fn into_blocked(cx: &Ctx, out: &mut Out, q: Decimal, sloc: &str) {
    out.rec.with_line(&cx.key, |l| l.blocked += q);
    if let Some(m) = &cx.line.material {
        out.rec.bucket(StockKey::new(m, &cx.line.plant, sloc, StockType::ReceiptBlocked), q);
    }
}

pub(crate) struct Inbound<'a> {
    pub q: Decimal,
    pub id: ItemRef,
    pub t: StockType,
    pub sloc: &'a str,
}

/// Valuated (or quantity-only) receipt of `q` base units for an order line.
fn post_receipt(cx: &Ctx, out: &mut Out, r: &OrderReceipt, x: Inbound) -> R<()> {
    let m = cx.money(r.date, DOC_GOODS_RECEIPT)?;
    let q = x.q;
    let mut rd = ReceiptDelta {
        receipt: x.id.clone(),
        key: cx.key.clone(),
        date: r.date,
        delivery_note: r.delivery_note.clone(),
        bill_of_lading: r.bill_of_lading.clone(),
        storage_location: x.sloc.to_string(),
        stock_type: x.t,
        quantity: q,
        value: Amt::default(),
        costs: vec![],
        invoiced: Decimal::ZERO,
        cleared: Amt::default(),
    };
    out.rec.with_line(&cx.key, |l| {
        l.received += q;
        if x.t == StockType::Quality {
            l.quality += q;
        }
    });
    // Consignment into sales-order or project stock: withdrawn at the receipt (PLN-082).
    if crate::object_procurement::consignment_withdrawn(cx.line) {
        return crate::object_procurement::consignment_receipt(cx, out, &m, q, x.sloc, x.t, rd);
    }
    // Consignment: into the vendor's consignment stock, quantity only (MAT-062).
    if cx.line.category == ItemCategory::Consignment {
        let mat = cx.mat()?;
        let key = StockKey {
            special: crate::special_stock::SpecialKind::Consignment.code().to_string(),
            owner: cx.order.vendor.clone(),
            ..StockKey::new(mat, &cx.line.plant, x.sloc, x.t)
        };
        out.rec.bucket(key, q);
        out.rec.receipts.push(rd);
        return Ok(());
    }
    // Stock transport order: the value came with the issue (stock in transit).
    if cx.line.category == ItemCategory::StockTransport {
        return crate::stock_transfer::transport_receipt(cx, out, &m, q, x.sloc, x.t, rd);
    }
    // Non-valuated receipt: quantity only.
    if cx.line.gr_non_valuated {
        out.rec.receipts.push(rd);
        return Ok(());
    }
    // Free of charge: valued at the material's price against "other receipts".
    if cx.line.free_of_charge {
        let mat = cx.mat()?;
        let have = out.have(cx.st, mat, &cx.line.plant);
        let v = match cx.standard()? {
            Some(p) => m.local(mul(p, q)?)?,
            None if have.quantity > Decimal::ZERO => {
                let l = share(have.local, q, have.quantity, m.dl)?;
                let mut a = m.local(l)?;
                a.group = share(have.group, q, have.quantity, m.dg)?;
                a
            }
            None if cx.line.price > Decimal::ZERO => m.doc(line_value(cx.cfg, cx.line, q, m.dd)?)?,
            None => return Err(Rejection::NotPositive("valuation price of a free-of-charge item")),
        };
        out.push(cx.stock_line(v, q)?);
        out.push(cx.free_offset_line(v.neg())?);
        out.stock_delta(mat, &cx.line.plant, q, v);
        out.rec.bucket(StockKey::new(mat, &cx.line.plant, x.sloc, x.t), q);
        rd.value = v;
        out.rec.receipts.push(rd);
        return Ok(());
    }
    // Goods value: a part already invoiced takes the invoice values (it settles the GR/IR
    // debit the invoice left), the rest the order price.
    let open = cx.st.open_receipts.get(&cx.key);
    let (cq, ca) = match open {
        Some(o) if o.quantity < Decimal::ZERO => {
            let owed = -o.quantity;
            let c = q.min(owed);
            (c, m.part(Amt { doc: -o.doc, local: -o.local, group: -o.group }, c, owed)?)
        }
        _ => (Decimal::ZERO, Amt::default()),
    };
    let goods = ca.add(m.doc(line_value(cx.cfg, cx.line, q - cq, m.dd)?)?);
    if goods.doc <= Decimal::ZERO {
        return Err(Rejection::NotPositive("value"));
    }
    // Planned delivery costs accrued on their own clearing accounts.
    let mut costs = Amt::default();
    let mut cost_lines = Vec::new();
    for c in &cx.line.conditions {
        let (cur, v) = condition_value(cx, c, q, m.dd)?;
        let a = m.in_currency(&cur, v)?;
        if a.is_zero() {
            continue;
        }
        costs = costs.add(a);
        cost_lines.push(cx.cost_line(&c.condition, a.neg())?);
        out.rec.costs.push(CostDelta {
            key: cx.key.clone(),
            condition: c.condition.clone(),
            vendor: condition_vendor(cx, c),
            account: cond_account(cx.cfg, &c.condition)?,
            received: q,
            received_value: a,
            invoiced: Decimal::ZERO,
            open: a,
        });
        rd.costs.push((c.condition.clone(), a));
    }
    let external = goods.add(costs);
    if cx.line.is_stock() {
        let mat = cx.mat()?.to_string();
        // Subcontracting: the part also takes the components it consumed.
        let external = external.add(crate::special_stock::consume_components(cx, out, &m, q)?);
        let s = match cx.standard()? {
            Some(p) => m.local(mul(p, q)?)?,
            None => external,
        };
        out.push(cx.stock_line(s, q)?);
        out.push(cx.grir_line(goods.neg(), q)?);
        for l in cost_lines {
            out.push(l);
        }
        out.push(cx.pd_line(external.sub(s))?);
        out.stock_delta(&mat, &cx.line.plant, q, s);
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, x.sloc, x.t), q);
    } else {
        // Account-assigned subcontracting (non-valuated object stock, PLN-082): the object also
        // takes the components the part consumed.
        let external = external.add(crate::special_stock::consume_components(cx, out, &m, q)?);
        out.push(cx.object_line(external)?);
        out.push(cx.grir_line(goods.neg(), q)?);
        for l in cost_lines {
            out.push(l);
        }
    }
    out.grir.push(cx.grir_delta(true, q, goods));
    rd.value = goods;
    out.rec.receipts.push(rd);
    Ok(())
}

/// Returns item: the "receipt" sends goods to the vendor at the order price; GR/IR becomes a
/// debit that the vendor's credit memo clears.
fn returns_item_out(cx: &Ctx, out: &mut Out, r: &OrderReceipt, q: Decimal, id: ItemRef, t: StockType, sloc: &str) -> R<()> {
    let m = cx.money(r.date, DOC_GOODS_RECEIPT)?;
    let mat = cx.mat()?.to_string();
    let have = out.have(cx.st, &mat, &cx.line.plant);
    if q > have.quantity {
        return Err(Rejection::InsufficientStock { material: mat, plant: cx.line.plant.clone(), available: have.quantity, requested: q });
    }
    let e = m.doc(line_value(cx.cfg, cx.line, q, m.dd)?)?;
    let s = outbound_value(&have, q, e, cx.standard()?.is_some(), &m)?;
    out.push(cx.grir_line(e, q)?);
    out.push(cx.stock_line(s.neg(), q)?);
    out.push(cx.pd_line(s.sub(e))?);
    out.stock_delta(&mat, &cx.line.plant, -q, s.neg());
    out.rec.bucket(StockKey::new(&mat, &cx.line.plant, sloc, t), -q);
    out.grir.push(cx.grir_delta(true, -q, e.neg()));
    out.rec.with_line(&cx.key, |l| l.received += q);
    out.rec.receipts.push(ReceiptDelta {
        receipt: id,
        key: cx.key.clone(),
        date: r.date,
        delivery_note: r.delivery_note.clone(),
        bill_of_lading: r.bill_of_lading.clone(),
        storage_location: sloc.to_string(),
        stock_type: t,
        quantity: q,
        value: e,
        costs: vec![],
        invoiced: Decimal::ZERO,
        cleared: Amt::default(),
    });
    Ok(())
}

fn receipt_delta_out(id: &ItemRef, it: &ReceiptItem, q: Decimal, value: Amt, costs: Vec<(String, Amt)>) -> ReceiptDelta {
    ReceiptDelta {
        receipt: id.clone(),
        key: it.key.clone(),
        date: it.date,
        delivery_note: None,
        bill_of_lading: None,
        storage_location: it.storage_location.clone(),
        stock_type: it.stock_type,
        quantity: -q,
        value: value.neg(),
        costs: costs.into_iter().map(|(c, a)| (c, a.neg())).collect(),
        invoiced: Decimal::ZERO,
        cleared: Amt::default(),
    }
}

/// Reduce receipt items newest first by `q` (their values proportionally).
fn reduce_lifo(cx: &Ctx, out: &mut Out, m: &Money, q: Decimal) -> R<()> {
    let mut left = q;
    let items = cx.st.logistics.receipts_of(&cx.key);
    for (id, it) in items.iter().rev() {
        if left.is_zero() {
            break;
        }
        let take = left.min(it.quantity);
        if take <= Decimal::ZERO {
            continue;
        }
        let v = m.part(it.value, take, it.quantity)?;
        let costs = it.costs.iter().map(|(c, a)| Ok((c.clone(), m.part(*a, take, it.quantity)?))).collect::<R<Vec<_>>>()?;
        out.rec.receipts.push(receipt_delta_out(id, it, take, v, costs));
        left -= take;
    }
    if !left.is_zero() {
        return Err(Rejection::ReturnExceedsReceived { po: cx.key.clone(), received: q - left, requested: q });
    }
    Ok(())
}

pub(crate) fn latest_receipt<'a>(cx: &'a Ctx, wanted: Option<&ItemRef>) -> R<(ItemRef, &'a ReceiptItem)> {
    let s = &cx.st.logistics;
    match wanted {
        Some(w) => {
            let it = s.receipts.get(w).ok_or_else(|| Rejection::UnknownReceipt(w.clone()))?;
            if it.key != cx.key {
                return Err(Rejection::UnknownReceipt(w.clone()));
            }
            Ok((w.clone(), it))
        }
        None => s
            .receipts_of(&cx.key)
            .into_iter()
            .rev()
            .find(|(_, r)| r.quantity > Decimal::ZERO)
            .map(|(i, r)| (i.clone(), r))
            .ok_or_else(|| Rejection::NoOpenGoodsReceipt(cx.key.clone())),
    }
}

/// Return delivery to the vendor from a valuated stock type.
fn return_to_vendor(cx: &Ctx, out: &mut Out, r: &OrderReceipt, rl: &ReceiptLine, q: Decimal, t: StockType, sloc: &str) -> R<()> {
    let m = cx.money(r.date, DOC_GOODS_RECEIPT)?;
    let status = cx.st.logistics.line(&cx.key);
    if q > status.received {
        return Err(Rejection::ReturnExceedsReceived { po: cx.key.clone(), received: status.received, requested: q });
    }
    out.rec.with_line(&cx.key, |l| {
        l.received -= q;
        if t == StockType::Quality {
            l.quality -= q.min(status.quality);
        }
    });
    if cx.line.gr_non_valuated {
        return reduce_lifo(cx, out, &m, q);
    }
    if cx.line.free_of_charge {
        let mat = cx.mat()?.to_string();
        let have = out.have(cx.st, &mat, &cx.line.plant);
        if q > have.quantity {
            return Err(Rejection::InsufficientStock { material: mat, plant: cx.line.plant.clone(), available: have.quantity, requested: q });
        }
        let l = if q == have.quantity { have.local } else { share(have.local, q, have.quantity, m.dl)? };
        let g = if q == have.quantity { have.group } else { share(have.group, q, have.quantity, m.dg)? };
        let v = Amt { doc: m.local(l)?.doc, local: l, group: g };
        out.push(cx.stock_line(v.neg(), q)?);
        out.push(cx.free_offset_line(v)?);
        out.stock_delta(&mat, &cx.line.plant, -q, v.neg());
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, sloc, t), -q);
        return reduce_lifo(cx, out, &m, q);
    }
    // GR/IR value of the returned quantity, and the delivery costs that go back with it.
    let mut costs: Vec<(String, Amt)> = Vec::new();
    let e = if cx.line.gr_based {
        let (id, it) = latest_receipt(cx, rl.receipt.as_ref())?;
        if q > it.quantity {
            return Err(Rejection::ReturnExceedsReceived { po: cx.key.clone(), received: it.quantity, requested: q });
        }
        let e = return_value(&m, it.quantity, it.value, it.open_quantity(), it.open_value(), q)?;
        for (c, a) in &it.costs {
            costs.push((c.clone(), m.part(*a, q, it.quantity)?));
        }
        out.rec.receipts.push(receipt_delta_out(&id, it, q, e, costs.clone()));
        e
    } else {
        let o = cx.st.open_receipts.get(&cx.key).ok_or_else(|| Rejection::NoOpenGoodsReceipt(cx.key.clone()))?;
        let e = return_value(
            &m,
            o.received_quantity,
            Amt { doc: o.received_doc, local: o.received_local, group: o.received_group },
            o.quantity,
            Amt { doc: o.doc, local: o.local, group: o.group },
            q,
        )?;
        for ((k, c), co) in &cx.st.logistics.costs {
            if *k == cx.key {
                costs.push((c.clone(), return_value(&m, co.received, co.received_value, co.open_quantity(), co.open, q)?));
            }
        }
        reduce_lifo(cx, out, &m, q)?;
        e
    };
    outbound(cx, out, &m, Outbound { q, e, costs, t, sloc })
}

pub(crate) struct Outbound<'a> {
    q: Decimal,
    e: Amt,
    costs: Vec<(String, Amt)>,
    t: StockType,
    sloc: &'a str,
}

/// Lines of a return or cancellation: GR/IR and cost clearings debited, stock (or the
/// object) credited; GR/IR and cost positions reduced.
fn outbound(cx: &Ctx, out: &mut Out, m: &Money, x: Outbound) -> R<()> {
    let q = x.q;
    let total = x.costs.iter().fold(x.e, |a, (_, c)| a.add(*c));
    out.push(cx.grir_line(x.e, q)?);
    for (c, a) in &x.costs {
        let co = cx.st.logistics.costs.get(&(cx.key.clone(), c.clone()));
        out.push(cx.cost_line(c, *a)?);
        out.rec.costs.push(CostDelta {
            key: cx.key.clone(),
            condition: c.clone(),
            vendor: co.map(|x| x.vendor.clone()).unwrap_or_else(|| cx.order.vendor.clone()),
            account: cond_account(cx.cfg, c)?,
            received: -q,
            received_value: a.neg(),
            invoiced: Decimal::ZERO,
            open: a.neg(),
        });
    }
    if cx.line.is_stock() {
        let mat = cx.mat()?.to_string();
        let have = out.have(cx.st, &mat, &cx.line.plant);
        if q > have.quantity {
            return Err(Rejection::InsufficientStock { material: mat, plant: cx.line.plant.clone(), available: have.quantity, requested: q });
        }
        let s = outbound_value(&have, q, total, cx.standard()?.is_some(), m)?;
        out.push(cx.stock_line(s.neg(), q)?);
        out.push(cx.pd_line(s.sub(total))?);
        out.stock_delta(&mat, &cx.line.plant, -q, s.neg());
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, x.sloc, x.t), -q);
    } else {
        out.push(cx.object_line(total.neg())?);
    }
    out.grir.push(cx.grir_delta(true, -q, x.e.neg()));
    Ok(())
}

/// Cancel (part of) one receipt at its own values. Allowed after invoicing (the GR/IR then
/// shows invoiced-not-received until a credit memo), except for receipt-based verification.
fn cancel(cx: &Ctx, out: &mut Out, r: &OrderReceipt, rl: &ReceiptLine, q: Decimal) -> R<()> {
    let m = cx.money(r.date, DOC_GOODS_RECEIPT)?;
    let want = rl.receipt.as_ref().ok_or(Rejection::HeaderFieldRequired { field: "receipt" })?;
    let (id, it) = latest_receipt(cx, Some(want))?;
    if q > it.quantity {
        return Err(Rejection::ReturnExceedsReceived { po: cx.key.clone(), received: it.quantity, requested: q });
    }
    if cx.line.gr_based && !it.invoiced.is_zero() {
        return Err(rule(&cx.key, "receipt-based verification: an invoiced receipt is returned, not cancelled"));
    }
    let e = m.part(it.value, q, it.quantity)?;
    let costs = it.costs.iter().map(|(c, a)| Ok((c.clone(), m.part(*a, q, it.quantity)?))).collect::<R<Vec<_>>>()?;
    out.rec.receipts.push(receipt_delta_out(&id, it, q, e, costs.clone()));
    let status = cx.st.logistics.line(&cx.key);
    out.rec.with_line(&cx.key, |l| {
        l.received -= q;
        if it.stock_type == StockType::Quality {
            l.quality -= q.min(status.quality);
        }
    });
    let (t, sloc) = (it.stock_type, it.storage_location.as_str());
    if cx.line.gr_non_valuated {
        return Ok(());
    }
    let mat = cx.line.material.clone().unwrap_or_default();
    if cx.line.free_of_charge {
        let have = out.have(cx.st, &mat, &cx.line.plant);
        let s = outbound_value(&have, q, e, cx.standard()?.is_some(), &m)?;
        out.push(cx.stock_line(s.neg(), q)?);
        out.push(cx.free_offset_line(e)?);
        out.push(cx.pd_line(s.sub(e))?);
        out.stock_delta(&mat, &cx.line.plant, -q, s.neg());
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, sloc, t), -q);
        return Ok(());
    }
    if cx.line.returns_item {
        // The returned goods come back into stock at the value they left with.
        let s = match cx.standard()? {
            Some(p) => m.local(mul(p, q)?)?,
            None => e,
        };
        out.push(cx.stock_line(s, q)?);
        out.push(cx.grir_line(e.neg(), q)?);
        out.push(cx.pd_line(e.sub(s))?);
        out.stock_delta(&mat, &cx.line.plant, q, s);
        out.rec.bucket(StockKey::new(&mat, &cx.line.plant, sloc, t), q);
        out.grir.push(cx.grir_delta(true, q, e));
        return Ok(());
    }
    outbound(cx, out, &m, Outbound { q, e, costs, t, sloc })
}
