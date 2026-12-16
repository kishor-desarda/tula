//! Special stocks (the materials spec package 6; the customer side of the sales spec WP7):
//! vendor consignment and pipeline (withdrawal and settlement liability), returnable packaging
//! from vendors, stock provided to a subcontractor and the subcontract receipt that consumes
//! it, customer consignment and returnable packaging at the customer, sales-order and project
//! stock.
//!
//! A special stock is a bucket of the first half (`StockKey::special` / `owner`). Vendor-owned
//! stock and non-valuated object stock carry quantity only; stock at a vendor or at a customer
//! stays inside plant stock and its value; valuated sales-order and project stock is a
//! valuation record of its own (`valuation::object_key`).

use crate::engine::{account, decimals, determine_mod, material, mul, new_line, round_to, share, standard_price, Draft};
use crate::inventory_state::{InventoryRecord, SettleKind, Withdrawal, WithdrawalDelta};
use crate::logistics::*;
use crate::model::*;
use crate::state::State;
use crate::valuation::{self, class_for, delta, nonzero, object_key, pd_line, stock_line};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SpecialKind {
    /// Vendor consignment: the vendor owns it until we withdraw it.
    Consignment,
    /// Pipeline (power, gas, water): no stock, withdrawn as used.
    Pipeline,
    /// Returnable transport packaging of a vendor: quantity only.
    PackagingFromVendor,
    /// Our stock provided to a subcontractor.
    AtVendor,
    /// Customer consignment: our stock at the customer's site.
    AtCustomer,
    /// Our returnable packaging at the customer.
    PackagingAtCustomer,
    /// Sales-order stock (owner = order item).
    SalesOrder,
    /// Project stock (owner = project or work breakdown element).
    Project,
}

pub const IN_TRANSFER: &str = "in_transfer";
pub const IN_TRANSIT: &str = "in_transit";

impl SpecialKind {
    pub fn code(self) -> &'static str {
        match self {
            SpecialKind::Consignment => "consignment",
            SpecialKind::Pipeline => "pipeline",
            SpecialKind::PackagingFromVendor => "packaging_from_vendor",
            SpecialKind::AtVendor => "at_vendor",
            SpecialKind::AtCustomer => "at_customer",
            SpecialKind::PackagingAtCustomer => "packaging_at_customer",
            SpecialKind::SalesOrder => "sales_order",
            SpecialKind::Project => "project",
        }
    }
    /// Our stock at a partner's site: inside plant stock and plant value.
    pub fn at_partner(self) -> bool {
        matches!(self, SpecialKind::AtVendor | SpecialKind::AtCustomer | SpecialKind::PackagingAtCustomer)
    }
    pub fn object(self) -> bool {
        matches!(self, SpecialKind::SalesOrder | SpecialKind::Project)
    }
}

/// A special-stock bucket lies inside plant stock and plant value.
pub fn in_plant_value(special: &str) -> bool {
    matches!(special, "" | "at_vendor" | "at_customer" | "packaging_at_customer" | IN_TRANSFER | IN_TRANSIT)
}

pub(crate) fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialAction {
    /// Into the special stock from outside (vendor, customer, production, initial entry).
    #[default]
    Receipt,
    /// Out of the special stock (withdrawal, consumption, sale, scrap, return to the vendor).
    Issue,
    /// Own stock -> special stock (provision, fill-up, assignment to an order).
    ToSpecial,
    /// Special stock -> own stock (withdrawal into own stock, return, pick-up).
    FromSpecial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialMovement {
    pub action: SpecialAction,
    pub special: SpecialKind,
    /// Vendor, customer, sales order item or project.
    pub owner: String,
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    /// Movement type for valued receipts and issues (offsetting account, required fields).
    #[serde(default)]
    pub movement_type: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    /// Stock type of the special stock and of the own-stock side.
    #[serde(default)]
    pub stock_type: StockType,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// Value of a valued receipt in company currency (default the current price).
    #[serde(default)]
    pub value: Option<Decimal>,
    /// Issue document whose value per unit a returned quantity takes (SAL-097, SAL-104).
    #[serde(default)]
    pub reference: Option<String>,
}

fn special_key(r: &SpecialMovement, sloc: &str) -> StockKey {
    StockKey { special: r.special.code().to_string(), owner: r.owner.clone(), ..StockKey::new(&r.material, &r.plant, sloc, r.stock_type) }
}

fn need(st: &State, key: &StockKey, q: Decimal) -> R<()> {
    let have = st.logistics.bucket(st, key);
    if q > have {
        return Err(Rejection::InsufficientStock { material: key.material.clone(), plant: key.plant.clone(), available: have, requested: q });
    }
    Ok(())
}

fn quantity_only(cfg: &Config, r: &SpecialMovement, doc_type: &str, moves: Vec<(StockKey, Decimal)>) -> Draft {
    let mut rec = LogisticsRecord::default();
    for (k, q) in moves {
        rec.bucket(k, q);
    }
    Draft {
        doc_type: doc_type.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("{:?} {} {} {} {}", r.action, r.special.code(), r.owner, r.material, r.plant),
        material_movement: true,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    }
}

fn goods_movement(r: &SpecialMovement, plant: &str, value: Option<Decimal>) -> R<GoodsMovement> {
    let mt = r.movement_type.clone().filter(|x| !x.is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "movement type" })?;
    Ok(GoodsMovement {
        movement_type: mt,
        date: r.date,
        material: r.material.clone(),
        plant: plant.to_string(),
        quantity: r.quantity,
        value,
        cost_center: r.cost_center.clone(),
        account: r.account.clone(),
        to_plant: None,
        reason: r.reason.clone(),
    })
}

fn expect_kind(cfg: &Config, r: &SpecialMovement, kind: MovementKind) -> R<()> {
    let mt = r.movement_type.as_deref().unwrap_or_default();
    let t = cfg.movement_types.get(mt).ok_or_else(|| Rejection::UnknownMovementType(mt.to_string()))?;
    if t.kind != kind {
        return Err(rule(mt, "movement type of the wrong kind for this special stock movement"));
    }
    Ok(())
}

/// Valued receipt or issue through the movement types (`materials::movement`) on `plant`
/// (a plant or a valuation key), with bucket changes.
fn valued(cfg: &Config, st: &State, r: &SpecialMovement, plant: &str, kind: MovementKind, moves: Vec<(StockKey, Decimal)>) -> R<Draft> {
    expect_kind(cfg, r, kind)?;
    let value = match (&r.reference, r.value, kind) {
        (Some(doc), None, MovementKind::Receipt) => Some(valuation::returned_value(cfg, st, doc, &r.material, plant, r.quantity)?.0),
        (_, v, _) => v,
    };
    let mut d = crate::materials::movement(cfg, st, &goods_movement(r, plant, value)?)?;
    // A return valued by reference to its issue, for the periodic weighted average (MAT-200).
    if let (Some(doc), None, MovementKind::Receipt) = (&r.reference, r.value, kind) {
        let refs = crate::materials_ext::wavg::returns_of(cfg, &d.stock, doc, &r.material);
        if !refs.is_empty() {
            d.materials.get_or_insert_with(Box::default).returned_from.extend(refs);
        }
    }
    let mut rec = LogisticsRecord::default();
    for (k, q) in moves {
        rec.bucket(k, q);
    }
    if !rec.is_empty() {
        d.logistics = Some(Box::new(rec));
    }
    d.text = format!("{:?} {} {} {}", r.action, r.special.code(), r.owner, d.text);
    Ok(d)
}

pub(crate) fn movement(cfg: &Config, st: &State, r: &SpecialMovement) -> R<Draft> {
    movement_with(cfg, st, r, !cfg.inventory.non_valuated_object_stock)
}

/// A special-stock movement where sales-order and project stock is valuated or not as given
/// (the project decides for its own stock, PROJ-032).
pub(crate) fn movement_with(cfg: &Config, st: &State, r: &SpecialMovement, object_valuated: bool) -> R<Draft> {
    use SpecialAction as A;
    use SpecialKind as K;
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    material(cfg, &r.material)?;
    if r.owner.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "special stock owner" });
    }
    if r.plant.contains(['|', '#']) || r.plant.trim().is_empty() {
        return Err(rule(&r.plant, "a plant, not a valuation key"));
    }
    if r.stock_type == StockType::ReceiptBlocked {
        return Err(rule(&r.material, "receipt-blocked stock moves only against its order"));
    }
    let q = r.quantity;
    let sloc = r.storage_location.clone().unwrap_or_default();
    let own = StockKey::new(&r.material, &r.plant, &sloc, r.stock_type);
    let sp = special_key(r, &sloc);
    let valuated_object = r.special.object() && object_valuated;
    let obj = |k: K| object_key(&r.plant, if k == K::SalesOrder { valuation::SALES_ORDER } else { valuation::PROJECT }, &r.owner);
    match (r.action, r.special) {
        (A::Receipt, K::Consignment | K::PackagingFromVendor) => Ok(quantity_only(cfg, r, DOC_GOODS_RECEIPT, vec![(sp, q)])),
        (A::Issue, K::PackagingFromVendor) => {
            need(st, &sp, q)?;
            Ok(quantity_only(cfg, r, DOC_GOODS_ISSUE, vec![(sp, -q)]))
        }
        (A::Issue, K::Consignment | K::Pipeline) => withdrawal(cfg, st, r, false),
        (A::FromSpecial, K::Consignment) => withdrawal(cfg, st, r, true),
        (A::ToSpecial, k) if k.at_partner() => {
            need(st, &own, q)?;
            Ok(quantity_only(cfg, r, DOC_GOODS_ISSUE, vec![(own, -q), (sp, q)]))
        }
        (A::FromSpecial, k) if k.at_partner() => {
            need(st, &sp, q)?;
            Ok(quantity_only(cfg, r, DOC_GOODS_ISSUE, vec![(sp, -q), (own, q)]))
        }
        (A::Issue, k) if k.at_partner() => {
            need(st, &sp, q)?;
            valued(cfg, st, r, &r.plant, MovementKind::Issue, vec![(sp, -q)])
        }
        (A::Receipt, k) if k.at_partner() => valued(cfg, st, r, &r.plant, MovementKind::Receipt, vec![(sp, q)]),
        (A::Receipt, k) if k.object() && valuated_object => valued(cfg, st, r, &obj(k), MovementKind::Receipt, vec![]),
        (A::Issue, k) if k.object() && valuated_object => {
            let mut d = valued(cfg, st, r, &obj(k), MovementKind::Issue, vec![])?;
            // Consumption from project stock is cost of that project element (when it is one).
            if k == K::Project && cfg.controlling.projects.contains_key(&r.owner) {
                for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting && l.cost_center.is_none()) {
                    l.controlling = Some(crate::controlling::ControllingAssign::wbs(&r.owner));
                }
            }
            Ok(d)
        }
        (A::Receipt, k) if k.object() => Ok(quantity_only(cfg, r, DOC_GOODS_RECEIPT, vec![(sp, q)])),
        (A::Issue, k) if k.object() => {
            need(st, &sp, q)?;
            Ok(quantity_only(cfg, r, DOC_GOODS_ISSUE, vec![(sp, -q)]))
        }
        (A::ToSpecial, k) if k.object() && valuated_object => {
            need(st, &own, q)?;
            let mut d = valuation::transfer_value(
                cfg,
                st,
                (&r.material, &r.plant),
                (&r.material, &obj(k)),
                q,
                r.date,
                format!("To {} stock {} {}", k.code(), r.owner, r.material),
            )?;
            let mut rec = LogisticsRecord::default();
            rec.bucket(own, -q);
            d.logistics = Some(Box::new(rec));
            Ok(d)
        }
        (A::FromSpecial, k) if k.object() && valuated_object => {
            let mut d = valuation::transfer_value(
                cfg,
                st,
                (&r.material, &obj(k)),
                (&r.material, &r.plant),
                q,
                r.date,
                format!("From {} stock {} {}", k.code(), r.owner, r.material),
            )?;
            let mut rec = LogisticsRecord::default();
            rec.bucket(own, q);
            d.logistics = Some(Box::new(rec));
            Ok(d)
        }
        _ => Err(rule(r.special.code(), "this movement does not exist for this special stock")),
    }
}

// ---------------------------------------------------------------- consignment and pipeline

/// Consignment or pipeline price of a vendor's material valid on a date.
pub fn special_price(cfg: &Config, vendor: &str, mat: &str, plant: &str, date: Date, pipeline: bool) -> R<(Decimal, String)> {
    cfg.inventory
        .special_prices
        .iter()
        .filter(|p| p.vendor == vendor && p.material == mat && p.pipeline == pipeline && p.valid_from <= date)
        .filter(|p| p.plant.as_deref().is_none_or(|x| x == plant))
        .max_by_key(|p| (p.valid_from, p.plant.is_some()))
        .map(|p| (p.price, p.currency.clone().unwrap_or_else(|| cfg.local_currency.clone())))
        .ok_or_else(|| rule(mat, "no consignment or pipeline price for this vendor and date"))
}

/// Withdrawal from vendor-owned stock: to consumption (`own` false) or into our own stock.
/// The liability to the vendor arises now, at the price valid today.
fn withdrawal(cfg: &Config, st: &State, r: &SpecialMovement, own: bool) -> R<Draft> {
    let pipeline = r.special == SpecialKind::Pipeline;
    let (m, p, q) = (r.material.as_str(), r.plant.as_str(), r.quantity);
    let (price, cur) = special_price(cfg, &r.owner, m, p, r.date, pipeline)?;
    let liab = if pipeline { &cfg.inventory.pipeline_liability_account } else { &cfg.inventory.consignment_liability_account };
    let liab = liab.clone().ok_or(Rejection::HeaderFieldRequired { field: "liability account" })?;
    let money = Money::new(cfg, DOC_GOODS_ISSUE, &cur, r.date, None)?;
    let a = money.doc(round_to(mul(price, q)?, money.dd))?;
    if a.doc <= Decimal::ZERO {
        return Err(Rejection::NotPositive("value"));
    }
    let class = class_for(cfg, m, Some(p))?;
    let mut lines = Vec::new();
    let mut rec = LogisticsRecord::default();
    let mut stock = Vec::new();
    if !pipeline {
        let sp = special_key(r, &r.storage_location.clone().unwrap_or_default());
        need(st, &sp, q)?;
        rec.bucket(sp, -q);
    }
    if own {
        let s = match standard_price(cfg, st, m, p)? {
            Some(sp) => money.local(mul(sp, q)?)?,
            None => a,
        };
        lines.push(stock_line(cfg, m, p, q, s)?);
        lines.push(pd_line(cfg, m, p, a - s)?);
        stock.push(delta(m, p, q, s));
        rec.bucket(StockKey::new(m, p, &r.storage_location.clone().unwrap_or_default(), r.stock_type), q);
    } else {
        let mt_id = r.movement_type.clone().filter(|x| !x.is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "movement type" })?;
        let mt = cfg.movement_types.get(&mt_id).ok_or_else(|| Rejection::UnknownMovementType(mt_id.clone()))?;
        if mt.kind != MovementKind::Issue {
            return Err(rule(&mt_id, "a withdrawal needs an issue movement type"));
        }
        let filled = |x: &Option<String>| x.as_deref().is_some_and(|v| !v.trim().is_empty());
        if mt.reason_required && !filled(&r.reason) {
            return Err(Rejection::HeaderFieldRequired { field: "reason" });
        }
        if mt.cost_center_required && !filled(&r.cost_center) {
            return Err(Rejection::HeaderFieldRequired { field: "cost center" });
        }
        let acc = match r.account.as_ref().filter(|x| !x.is_empty()) {
            Some(x) if mt.account_override_allowed => {
                let ac = account(cfg, x)?;
                if ac.automatic_only || ac.kind != AccountKind::Gl {
                    return Err(Rejection::AutomaticOnly(x.clone()));
                }
                x.clone()
            }
            Some(x) => return Err(Rejection::AccountOverrideNotAllowed(x.clone())),
            None => determine_mod(cfg, AutoKey::Offsetting, Some(&class), mt.modifier.as_deref())?,
        };
        let mut l = new_line(LineRole::Offsetting, acc);
        l.material = Some(m.to_string());
        l.plant = Some(p.to_string());
        l.quantity = Some(q);
        l.cost_center = r.cost_center.clone().filter(|x| !x.is_empty());
        l.text = r.reason.clone().filter(|x| !x.is_empty());
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        lines.push(l);
    }
    let mut l = new_line(LineRole::SpecialLiability, liab.clone());
    l.material = Some(m.to_string());
    l.plant = Some(p.to_string());
    l.quantity = Some(q);
    l.assignment = Some(r.owner.clone());
    (l.doc, l.local, l.group) = (-a.doc, -a.local, -a.group);
    lines.push(l);
    let w = Withdrawal {
        vendor: r.owner.clone(),
        kind: if pipeline { SettleKind::Pipeline } else { SettleKind::Consignment },
        material: m.to_string(),
        plant: p.to_string(),
        quantity: q,
        date: r.date,
        account: liab,
        currency: cur.clone(),
        amount: a,
    };
    rec.inventory = Some(Box::new(InventoryRecord {
        withdrawals: vec![WithdrawalDelta { id: ItemRef { document: String::new(), line: 1 }, add: true, entry: w }],
        ..Default::default()
    }));
    Ok(Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date: r.date,
        currency: cur,
        text: format!("Withdrawal {} {} {m} {p}", r.special.code(), r.owner),
        lines: nonzero(lines),
        material_movement: true,
        stock,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

/// Settlement of consignment / pipeline withdrawals with the vendor: liability Dr, vendor Cr.
/// Without an invoice amount the settlement is a self-billing document; with the vendor's
/// invoice amount the difference goes to price differences of the materials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialSettlement {
    pub date: Date,
    pub vendor: String,
    pub vendor_account: String,
    /// Withdrawals up to this date (default the settlement date).
    #[serde(default)]
    pub up_to: Option<Date>,
    /// Only consignment or only pipeline (default both, which must share a currency).
    #[serde(default)]
    pub kind: Option<SettleKind>,
    /// Vendor's invoice amount (settled through invoice verification); default the sum.
    #[serde(default)]
    pub invoice_amount: Option<Decimal>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub terms: Option<String>,
}

pub(crate) fn settlement(cfg: &Config, st: &State, r: &SpecialSettlement) -> R<Draft> {
    if account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if r.vendor.trim().is_empty() {
        return Err(Rejection::PartnerRequired(r.vendor_account.clone()));
    }
    let up_to = r.up_to.unwrap_or(r.date);
    let open: Vec<(&ItemRef, &Withdrawal)> = st
        .logistics
        .inventory
        .withdrawals
        .iter()
        .filter(|(_, w)| w.vendor == r.vendor && w.date <= up_to && r.kind.is_none_or(|k| k == w.kind))
        .collect();
    let Some((_, first)) = open.first() else { return Err(Rejection::NothingToClear) };
    let cur = first.currency.clone();
    if open.iter().any(|(_, w)| w.currency != cur) {
        return Err(rule(&r.vendor, "withdrawals in several currencies: settle each kind on its own"));
    }
    let money = Money::new(cfg, DOC_VENDOR_INVOICE, &cur, r.date, None)?;
    let mut total = Amt::default();
    let mut by_account: BTreeMap<String, Amt> = BTreeMap::new();
    let mut by_material: BTreeMap<(String, String), Amt> = BTreeMap::new();
    let mut rec = InventoryRecord::default();
    for (id, w) in &open {
        total = total + w.amount;
        let e = by_account.entry(w.account.clone()).or_default();
        *e = *e + w.amount;
        let e = by_material.entry((w.material.clone(), w.plant.clone())).or_default();
        *e = *e + w.amount;
        rec.withdrawals.push(WithdrawalDelta { id: (*id).clone(), add: false, entry: (*w).clone() });
    }
    let vendor_amt = match r.invoice_amount {
        Some(x) if x <= Decimal::ZERO => return Err(Rejection::NotPositive("amount")),
        Some(x) => {
            crate::engine::check_scale(cfg, &cur, x)?;
            money.doc(x)?
        }
        None => total,
    };
    let mut lines = Vec::new();
    for (acc, a) in &by_account {
        let mut l = new_line(LineRole::SpecialLiability, acc.clone());
        l.assignment = Some(r.vendor.clone());
        (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
        lines.push(l);
    }
    // Difference vendor - withdrawals: to price differences, shared by withdrawal value.
    let diff = vendor_amt - total;
    if !diff.is_zero() {
        let weights: Vec<Decimal> = by_material.values().map(|a| a.local).collect();
        let (dd, dl, dg) = (money.dd, money.dl, money.dg);
        let pd = allocate(diff.doc, &weights, dd)?;
        let pl = allocate(diff.local, &weights, dl)?;
        let pg = allocate(diff.group, &weights, dg)?;
        for (((m, p), d), (l, g)) in by_material.keys().zip(pd).zip(pl.into_iter().zip(pg)) {
            lines.push(pd_line(cfg, m, p, Amt { doc: d, local: l, group: g })?);
        }
    }
    let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
    v.partner = Some(r.vendor.clone());
    v.terms = r.terms.clone();
    (v.doc, v.local, v.group) = (-vendor_amt.doc, -vendor_amt.local, -vendor_amt.group);
    lines.push(v);
    let _ = decimals(cfg, &cur)?;
    let lrec = LogisticsRecord { inventory: Some(Box::new(rec)), ..Default::default() };
    Ok(Draft {
        doc_type: DOC_VENDOR_INVOICE.to_string(),
        date: r.date,
        currency: cur,
        text: format!("Settlement of special stock withdrawals {}", r.vendor),
        reference: r.reference.clone(),
        lines: nonzero(lines),
        logistics: Some(Box::new(lrec)),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- subcontracting

/// Component of a subcontract order line: quantity per base unit of the ordered part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub material: String,
    pub quantity: Decimal,
    /// Plant whose stock the subcontractor holds (default the line's plant).
    #[serde(default)]
    pub plant: Option<String>,
}

fn component_qty(cfg: &Config, per: Decimal, q: Decimal) -> R<Decimal> {
    Ok(round_to(mul(per, q)?, cfg.logistics.qdp()).normalize())
}

/// Receipt of `q` units of a subcontract line: the components leave the vendor's stock at
/// their plant value. Pushes the component lines and changes; returns their value, which the
/// received part takes on top of the service.
pub(crate) fn consume_components(cx: &crate::po_receipt::Ctx, out: &mut crate::po_receipt::Out, m: &Money, q: Decimal) -> R<Amt> {
    if cx.line.category != ItemCategory::Subcontracting {
        return Ok(Amt::default());
    }
    if cx.line.components.is_empty() {
        return Err(Rejection::OrderLineRule { key: cx.key.clone(), reason: "a subcontract line needs its components" });
    }
    let mut total = Amt::default();
    for c in &cx.line.components {
        let plant = c.plant.clone().unwrap_or_else(|| valuation::real_plant(&cx.line.plant).to_string());
        let cq = component_qty(cx.cfg, c.quantity, q)?;
        if cq.is_zero() {
            continue;
        }
        let have = out.have(cx.st, &c.material, &plant);
        if cq > have.quantity {
            return Err(Rejection::InsufficientStock { material: c.material.clone(), plant, available: have.quantity, requested: cq });
        }
        let (l, g) = valuation::take(&have, cq, m.dl, m.dg)?;
        let mut a = m.local(l)?;
        a.group = g;
        let key = StockKey {
            special: SpecialKind::AtVendor.code().to_string(),
            owner: cx.order.vendor.clone(),
            ..StockKey::new(&c.material, &plant, "", StockType::Unrestricted)
        };
        let at = cx.st.logistics.bucket(cx.st, &key) + out.rec.stock.iter().filter(|b| b.key == key).map(|b| b.quantity).sum::<Decimal>();
        if cq > at {
            return Err(Rejection::InsufficientStock {
                material: c.material.clone(),
                plant: format!("{plant} at {}", cx.order.vendor),
                available: at,
                requested: cq,
            });
        }
        let mut sl = stock_line(cx.cfg, &c.material, &plant, cq, -a)?;
        sl.po = Some(cx.key.clone());
        out.push(sl);
        out.stock_delta(&c.material, &plant, -cq, -a);
        out.rec.bucket(key, -cq);
        total = total + a;
    }
    Ok(total)
}

/// More (positive quantity) or less (negative) of a component consumed than planned for a
/// subcontract receipt: the component stock at the vendor changes at its plant value; the
/// part takes the difference by coverage of the received quantity (standard price: price
/// differences).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubcontractAdjustment {
    pub date: Date,
    pub po: String,
    pub item: u32,
    pub component: String,
    pub quantity: Decimal,
}

pub(crate) fn adjustment(cfg: &Config, st: &State, r: &SubcontractAdjustment) -> R<Draft> {
    let cx = crate::po_receipt::find(cfg, st, &r.po, r.item)?;
    if cx.line.category != ItemCategory::Subcontracting {
        return Err(Rejection::OrderLineRule { key: cx.key.clone(), reason: "not a subcontract line" });
    }
    let c = cx
        .line
        .components
        .iter()
        .find(|c| c.material == r.component)
        .ok_or_else(|| Rejection::OrderLineRule { key: cx.key.clone(), reason: "not a component of this line" })?;
    if r.quantity.is_zero() {
        return Err(Rejection::NotPositive("quantity"));
    }
    let received = st.logistics.line(&cx.key).received;
    if received <= Decimal::ZERO {
        return Err(Rejection::NoOpenGoodsReceipt(cx.key.clone()));
    }
    let part = cx.mat()?.to_string();
    let pplant = cx.line.plant.clone();
    let cplant = c.plant.clone().unwrap_or_else(|| valuation::real_plant(&pplant).to_string());
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let q = r.quantity.abs();
    let key = StockKey {
        special: SpecialKind::AtVendor.code().to_string(),
        owner: cx.order.vendor.clone(),
        ..StockKey::new(&r.component, &cplant, "", StockType::Unrestricted)
    };
    let have = st.stock_of(&r.component, &cplant);
    // Component value: issued at the current share; returned at the current price.
    let v = if r.quantity > Decimal::ZERO {
        need(st, &key, q)?;
        let (l, g) = valuation::take(&have, q, dl, dg)?;
        Amt { doc: l, local: l, group: g }
    } else {
        if have.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("valuation price of the component"));
        }
        let l = share(have.local, q, have.quantity, dl)?;
        let g = share(have.group, q, have.quantity, dg)?;
        Amt { doc: -l, local: -l, group: -g }
    };
    let comp = v;
    // comp > 0: more consumed (part dearer); < 0: less consumed (part cheaper).
    let phave = st.stock_of(&part, &pplant);
    let standard = standard_price(cfg, st, &part, &pplant)?.is_some();
    let s = valuation::by_coverage(comp, &phave, received, standard, dl, dl, dg)?;
    let mut lines = vec![
        stock_line(cfg, &r.component, &cplant, r.quantity, -comp)?,
        stock_line(cfg, &part, &pplant, Decimal::ZERO, s)?,
        pd_line(cfg, &part, &pplant, comp - s)?,
    ];
    for l in &mut lines {
        l.po = Some(cx.key.clone());
    }
    let mut stock = vec![delta(&r.component, &cplant, -r.quantity, -comp)];
    if !s.is_zero() {
        stock.push(delta(&part, &pplant, Decimal::ZERO, s));
    }
    let mut rec = LogisticsRecord::default();
    rec.bucket(key, -r.quantity);
    Ok(Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Subsequent adjustment {} {}", cx.key, r.component),
        lines: nonzero(lines),
        stock,
        material_movement: true,
        logistics: Some(Box::new(rec)),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- sales deliveries

/// What a sales item type does with special stock (customer consignment, returnable
/// packaging, sales-order stock).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesSpecial {
    /// Own stock to the customer's consignment stock: quantity only.
    ConsignmentFillUp,
    /// The customer uses consignment stock: cost of goods sold from it (then billing).
    ConsignmentIssue,
    /// Consignment stock back to our plant: quantity only.
    ConsignmentPickUp,
    /// Goods the customer was billed for come back into its consignment stock.
    ConsignmentReturn,
    /// Returnable packaging sent to the customer: quantity only.
    PackagingIssue,
    /// Returnable packaging back from the customer: quantity only.
    PackagingReturn,
    /// Packaging the customer kept: cost of goods sold (then billing).
    PackagingBilled,
    /// Issue from the sales-order stock of the order item.
    SalesOrderStock,
}

/// One delivery item with special stock: the movement for `customer` / `order_item`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sales_item(
    cfg: &Config,
    st: &State,
    sp: SalesSpecial,
    customer: &str,
    order_item: &str,
    mat: &str,
    plant: &str,
    q: Decimal,
    date: Date,
    movement_type: Option<String>,
    reference: Option<String>,
) -> R<Draft> {
    use SalesSpecial as S;
    use SpecialAction as A;
    use SpecialKind as K;
    let (action, special, owner) = match sp {
        S::ConsignmentFillUp => (A::ToSpecial, K::AtCustomer, customer),
        S::ConsignmentIssue => (A::Issue, K::AtCustomer, customer),
        S::ConsignmentPickUp => (A::FromSpecial, K::AtCustomer, customer),
        S::ConsignmentReturn => (A::Receipt, K::AtCustomer, customer),
        S::PackagingIssue => (A::ToSpecial, K::PackagingAtCustomer, customer),
        S::PackagingReturn => (A::FromSpecial, K::PackagingAtCustomer, customer),
        S::PackagingBilled => (A::Issue, K::PackagingAtCustomer, customer),
        S::SalesOrderStock => (A::Issue, K::SalesOrder, order_item),
    };
    let r = SpecialMovement {
        action,
        special,
        owner: owner.to_string(),
        date,
        material: mat.to_string(),
        plant: plant.to_string(),
        quantity: q,
        movement_type,
        storage_location: None,
        stock_type: StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference,
    };
    movement(cfg, st, &r)
}

/// The delivery that issued `mat` for invoice `invoice` (returns valued by reference).
pub(crate) fn reference_issue(st: &State, invoice: Option<&str>, mat: &str) -> Option<String> {
    let doc = st.documents.get(invoice?)?;
    match doc.sales.as_deref()? {
        crate::sales::SalesRecord::Billing(b) => b
            .items
            .iter()
            .find(|i| i.material == mat)
            .and_then(|i| i.delivery.clone())
            // A component issued for a billed structure header (SAL-126).
            .or_else(|| crate::sales::bom::reference_delivery(st, b, mat)),
        _ => None,
    }
}
