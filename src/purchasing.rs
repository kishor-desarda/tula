//! Purchasing documents and pricing (the materials spec section L, MAT-154..MAT-158):
//! price determination from price records (gross price with quantity scales, discounts
//! and surcharges as percentage, per unit or fixed amount, validity, plant-specific record
//! before the general one), outline agreements (quantity and value contracts with release
//! orders, scheduling agreements with delivery schedules) and vendor rebate arrangements
//! (accrual and final settlement of the rebate on the business volume invoiced).
//!
//! The purchase order stays the one document that receipts and invoices refer to: a priced
//! order, a release order and a scheduling agreement all post the order through the purchase
//! order request; this module only fills in prices and keeps the agreement data
//! (`InventoryRecord::purchasing`, state `InventoryState::purchasing`).

use crate::engine::{account, decimals, engine_message, material, mul, new_line, round_to, Draft};
use crate::inventory_state::{Change, InventoryRecord};
use crate::logistics::*;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn pct(base: Decimal, rate: Decimal, dp: u32) -> R<Decimal> {
    Ok(round_to(crate::engine::div(mul(base, rate)?, Decimal::ONE_HUNDRED)?, dp))
}

fn within(date: Date, from: Date, to: Option<Date>) -> bool {
    from <= date && to.is_none_or(|t| date <= t)
}

// ---------------------------------------------------------------- configuration

/// A quantity (or, for rebates, volume) scale: the rate applies from `from` upwards.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scale {
    pub from: Decimal,
    pub rate: Decimal,
}

/// Rate of the highest scale reached (none reached: `base`).
fn scaled(base: Decimal, scales: &[Scale], q: Decimal) -> Decimal {
    scales.iter().filter(|s| s.from <= q).max_by(|a, b| a.from.cmp(&b.from)).map_or(base, |s| s.rate)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionBasis {
    /// Percent of the gross value.
    #[default]
    Percent,
    /// Amount per base unit.
    PerUnit,
    /// Fixed amount for the line.
    Fixed,
    /// Per mille of the gross value.
    PerMille,
    /// Amount per gross weight unit of the quantity (`LogisticsConfig.measures`).
    GrossWeight,
    NetWeight,
    /// Amount per volume unit of the quantity.
    Volume,
    /// Amount per shipping unit (the quantity packed by the material's units per shipping
    /// unit, rounded up).
    ShippingUnits,
}

/// Discount (negative rate) or surcharge (positive rate) on the gross price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceCondition {
    pub kind: String,
    #[serde(default)]
    pub basis: ConditionBasis,
    pub rate: Decimal,
    /// Quantity scales of the rate (base units).
    #[serde(default)]
    pub scales: Vec<Scale>,
}

/// Purchasing price record: gross price of a material from a vendor (per base unit,
/// in `currency`), optionally for one plant, valid in a period, with quantity scales,
/// discounts and surcharges and the planned delivery costs the order line takes over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceRecord {
    pub vendor: String,
    pub material: String,
    #[serde(default)]
    pub plant: Option<String>,
    pub currency: String,
    pub valid_from: Date,
    #[serde(default)]
    pub valid_to: Option<Date>,
    pub price: Decimal,
    #[serde(default)]
    pub scales: Vec<Scale>,
    #[serde(default)]
    pub conditions: Vec<PriceCondition>,
    #[serde(default)]
    pub delivery_costs: Vec<DeliveryCost>,
}

/// How a rebate is measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RebateBasis {
    /// Percent of the business volume; scales by volume value.
    #[default]
    Percent,
    /// Amount (arrangement currency) per base unit invoiced; scales by quantity.
    PerUnit,
    /// Fixed amount (arrangement currency) for the arrangement; scales by volume value.
    Fixed,
}

/// When the rebate is accrued.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RebateAccrualMode {
    /// With each invoice, credit memo and subsequent debit / credit of the vendor (the
    /// standard practice): the document carries the accrual lines.
    #[default]
    WithInvoice,
    /// By a periodic accrual run (`PurchasingRequest::RebateAccrual`) instead.
    Periodic,
}

/// Vendor rebate arrangement: a rebate on the business volume (net invoiced value of the
/// vendor's order lines in the validity period, converted into the arrangement currency
/// through company currency at each document's date) by scale; accrued during the period,
/// settled at the end with a debit to the vendor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateArrangement {
    pub vendor: String,
    pub vendor_account: String,
    /// Currency of the arrangement: business volume, scales and the settlement.
    pub currency: String,
    #[serde(default)]
    pub basis: RebateBasis,
    #[serde(default)]
    pub accrual: RebateAccrualMode,
    #[serde(default)]
    pub material: Option<String>,
    pub valid_from: Date,
    pub valid_to: Date,
    /// Rebate by scale: percent (by volume value), amount per base unit (by quantity) or
    /// fixed amount (by volume value), as `basis` says.
    pub scales: Vec<Scale>,
    /// Rate accrued during the period (percent or amount per base unit; default: the first
    /// scale's rate). A fixed-amount rebate is not accrued; it is posted at settlement.
    #[serde(default)]
    pub accrual_rate: Option<Decimal>,
    /// Receivable built by accruals (lines carry the arrangement as assignment).
    pub accrual_account: String,
    /// Rebate income.
    pub income_account: String,
    /// Tax code of the settlements: the rebate is a reduction of the purchase price, so the
    /// vendor is debited the rebate plus its tax and the input tax is reduced (the reference
    /// design). None: settled net.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasingConfig {
    #[serde(default)]
    pub prices: Vec<PriceRecord>,
    #[serde(default)]
    pub rebates: BTreeMap<String, RebateArrangement>,
    /// Document type of rebate accruals (default "JE").
    #[serde(default)]
    pub accrual_doc_type: Option<String>,
    /// A release beyond a contract's target quantity or value is refused instead of posted
    /// with a warning.
    #[serde(default)]
    pub contract_target_error: bool,
}

// ---------------------------------------------------------------- documents

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgreementKind {
    /// Target quantity per item; release orders take the item's price.
    #[default]
    QuantityContract,
    /// Target value for the whole contract.
    ValueContract,
    /// Scheduling agreement: received and invoiced like an order, delivered by schedule.
    Scheduling,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleLine {
    pub date: Date,
    /// Base units.
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgreementItem {
    pub item: u32,
    pub material: String,
    /// Required for scheduling agreements; a contract item without plant serves every plant.
    #[serde(default)]
    pub plant: Option<String>,
    /// Target quantity (base units).
    pub quantity: Decimal,
    /// Gross price per base unit.
    pub price: Decimal,
    #[serde(default)]
    pub conditions: Vec<PriceCondition>,
    #[serde(default)]
    pub delivery_costs: Vec<DeliveryCost>,
    #[serde(default)]
    pub tax_code: Option<String>,
    /// Delivery schedule (scheduling agreements).
    #[serde(default)]
    pub schedule: Vec<ScheduleLine>,
}

/// Outline agreement with a vendor: contract or scheduling agreement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreement {
    pub number: String,
    pub kind: AgreementKind,
    pub date: Date,
    pub vendor: String,
    pub vendor_account: String,
    pub currency: String,
    pub valid_from: Date,
    pub valid_to: Date,
    /// Target value of a value contract (net, agreement currency).
    #[serde(default)]
    pub target_value: Option<Decimal>,
    #[serde(default)]
    pub terms: Option<String>,
    pub items: Vec<AgreementItem>,
}

/// An order line released against a contract item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseLink {
    pub agreement: String,
    pub item: u32,
}

/// Rebate status of an arrangement.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateStatus {
    /// Accrued and not yet settled (company currency) as of the last accrual run or
    /// settlement; the current figure, accruals with invoices included, is
    /// [`rebate_accrued`].
    pub accrued: Decimal,
    /// Paid by the vendor at settlement.
    pub settled: Decimal,
    pub closed: bool,
}

/// What the purchasing part of a document keeps (keys: `A:<agreement>`, `R:<order line>`,
/// `B:<arrangement>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Entry {
    Agreement(Agreement),
    Release(ReleaseLink),
    Rebate(RebateStatus),
}

fn agreement_key(n: &str) -> String {
    format!("A:{n}")
}
fn release_key(line: &str) -> String {
    format!("R:{line}")
}
fn rebate_key(id: &str) -> String {
    format!("B:{id}")
}

/// The agreement stored under its number.
pub fn agreement<'a>(st: &'a State, number: &str) -> Option<&'a Agreement> {
    match st.logistics.inventory.purchasing.get(&agreement_key(number)) {
        Some(Entry::Agreement(a)) => Some(a),
        _ => None,
    }
}

/// The contract item an order line was released against.
pub fn release_of<'a>(st: &'a State, line: &str) -> Option<&'a ReleaseLink> {
    match st.logistics.inventory.purchasing.get(&release_key(line)) {
        Some(Entry::Release(r)) => Some(r),
        _ => None,
    }
}

pub fn rebate_status(st: &State, id: &str) -> RebateStatus {
    match st.logistics.inventory.purchasing.get(&rebate_key(id)) {
        Some(Entry::Rebate(r)) => r.clone(),
        _ => RebateStatus::default(),
    }
}

// ---------------------------------------------------------------- requests

/// A purchase order whose prices come from price records or contracts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricedOrder {
    pub order: PurchaseOrder,
    /// Items priced from the price records at the order date.
    #[serde(default)]
    pub priced: Vec<u32>,
    /// Items released against contract items (price from the contract).
    #[serde(default)]
    pub releases: Vec<Release>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub item: u32,
    pub agreement: String,
    pub agreement_item: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateAccrual {
    pub arrangement: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateSettlement {
    pub arrangement: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PurchasingRequest {
    /// Create or change a contract or scheduling agreement.
    Agreement(Box<Agreement>),
    /// Purchase order priced from price records and contracts.
    Order(Box<PricedOrder>),
    RebateAccrual(RebateAccrual),
    RebateSettlement(RebateSettlement),
    /// Partial (interim) settlement: the rebate due on the volume so far, less what earlier
    /// partial settlements took; the arrangement stays open (MAT-157).
    RebatePartialSettlement(RebateSettlement),
}

pub(crate) fn build(cfg: &Config, st: &State, r: &PurchasingRequest) -> R<Draft> {
    match r {
        PurchasingRequest::Agreement(a) => agreement_doc(cfg, st, a),
        PurchasingRequest::Order(o) => priced_order(cfg, st, o),
        PurchasingRequest::RebateAccrual(x) => rebate_accrual(cfg, st, x),
        PurchasingRequest::RebateSettlement(x) => rebate_settlement(cfg, st, x, false),
        PurchasingRequest::RebatePartialSettlement(x) => rebate_settlement(cfg, st, x, true),
    }
}

// ---------------------------------------------------------------- pricing (MAT-154)

/// Result of a price determination for one line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pricing {
    /// Gross price per base unit after scales.
    pub gross_price: Decimal,
    pub gross_value: Decimal,
    /// Value of each discount / surcharge, in order.
    pub conditions: Vec<(String, Decimal)>,
    pub net_value: Decimal,
}

/// Net value of `q` base units at a gross price with scales and conditions.
pub fn price_value(price: Decimal, scales: &[Scale], conditions: &[PriceCondition], q: Decimal, dp: u32) -> R<Pricing> {
    let b = crate::pricing_bases::Bases { quantity: q, ..Default::default() };
    price_value_with(price, scales, conditions, &b, dp)
}

/// Net value of a material's quantity: as `price_value`, with the material's weights, volume
/// and packing for conditions calculated by them (MAT-154a).
pub fn material_price_value(
    cfg: &Config,
    material: &str,
    price: Decimal,
    scales: &[Scale],
    conditions: &[PriceCondition],
    q: Decimal,
    dp: u32,
) -> R<Pricing> {
    let b = crate::pricing_bases::Bases::of(cfg, material, q, None, None, None)?;
    price_value_with(price, scales, conditions, &b, dp)
}

fn price_value_with(price: Decimal, scales: &[Scale], conditions: &[PriceCondition], b: &crate::pricing_bases::Bases, dp: u32) -> R<Pricing> {
    let q = b.quantity;
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let gross_price = scaled(price, scales, q);
    if gross_price <= Decimal::ZERO {
        return Err(Rejection::NotPositive("price"));
    }
    let gross_value = round_to(mul(gross_price, q)?, dp);
    let mut net = gross_value;
    let mut out = Vec::with_capacity(conditions.len());
    for c in conditions {
        let rate = scaled(c.rate, &c.scales, q);
        let v = match c.basis {
            ConditionBasis::Percent => pct(gross_value, rate, dp)?,
            ConditionBasis::PerUnit => round_to(mul(rate, q)?, dp),
            ConditionBasis::Fixed => round_to(rate, dp),
            ConditionBasis::PerMille => round_to(crate::engine::div(mul(gross_value, rate)?, Decimal::ONE_THOUSAND)?, dp),
            ConditionBasis::GrossWeight => round_to(mul(rate, b.gross_weight)?, dp),
            ConditionBasis::NetWeight => round_to(mul(rate, b.net_weight)?, dp),
            ConditionBasis::Volume => round_to(mul(rate, b.volume)?, dp),
            ConditionBasis::ShippingUnits => round_to(mul(rate, b.shipping_units)?, dp),
        };
        net = add(net, v)?;
        out.push((c.kind.clone(), v));
    }
    if net <= Decimal::ZERO {
        return Err(Rejection::NotPositive("net price"));
    }
    Ok(Pricing { gross_price, gross_value, conditions: out, net_value: net })
}

/// The valid price record: plant-specific before the general one, the latest valid-from.
pub fn price_record<'a>(cfg: &'a Config, vendor: &str, material: &str, plant: &str, currency: &str, date: Date) -> Option<&'a PriceRecord> {
    let fits = |r: &&PriceRecord| r.vendor == vendor && r.material == material && r.currency == currency && within(date, r.valid_from, r.valid_to);
    let recs = &cfg.inventory.purchasing.prices;
    recs.iter()
        .filter(fits)
        .filter(|r| r.plant.as_deref() == Some(plant))
        .max_by(|a, b| a.valid_from.cmp(&b.valid_from))
        .or_else(|| recs.iter().filter(fits).filter(|r| r.plant.is_none()).max_by(|a, b| a.valid_from.cmp(&b.valid_from)))
}

/// Set the line's price to the net value of its ordered quantity.
fn set_price(line: &mut OrderLine, net: Decimal, q_order: Decimal) -> R<()> {
    let per = crate::engine::div(net, q_order)?.normalize();
    line.price_uom = None;
    if per.scale() <= 6 && mul(per, q_order)? == net {
        line.price = per;
        line.price_unit = None;
    } else {
        // Not an exact unit price: the price is for the whole ordered quantity.
        line.price = net;
        line.price_unit = Some(q_order);
    }
    Ok(())
}

/// Price determination for an order line from the price records (MAT-154).
pub fn determine(cfg: &Config, o: &PurchaseOrder, line: &OrderLine) -> R<Pricing> {
    let key = line_key(&o.po, line.item);
    let m = line.material.as_deref().ok_or_else(|| rule(&key, "price determination needs a material"))?;
    let r = price_record(cfg, &o.vendor, m, &line.plant, &o.currency, o.date).ok_or_else(|| rule(&key, "no valid price record"))?;
    let q = ordered_base(cfg, line)?;
    material_price_value(cfg, m, r.price, &r.scales, &r.conditions, q, decimals(cfg, &o.currency)?)
}

// ---------------------------------------------------------------- agreements (MAT-155, MAT-156)

fn check_agreement(cfg: &Config, st: &State, a: &Agreement) -> R<()> {
    if a.number.trim().is_empty() || a.number.contains('/') {
        return Err(Rejection::HeaderFieldRequired { field: "agreement number" });
    }
    decimals(cfg, &a.currency)?;
    if account(cfg, &a.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: a.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if a.vendor.trim().is_empty() {
        return Err(Rejection::PartnerRequired(a.vendor_account.clone()));
    }
    if a.valid_to < a.valid_from {
        return Err(rule(&a.number, "validity ends before it starts"));
    }
    if a.items.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let value = a.kind == AgreementKind::ValueContract;
    if value != a.target_value.is_some() || a.target_value.is_some_and(|v| v <= Decimal::ZERO) {
        return Err(rule(&a.number, "a value contract (and only it) has a positive target value"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for i in &a.items {
        let key = line_key(&a.number, i.item);
        if i.item == 0 || !seen.insert(i.item) {
            return Err(rule(&key, "item number missing or used twice"));
        }
        material(cfg, &i.material)?;
        if i.price <= Decimal::ZERO || (!value && i.quantity <= Decimal::ZERO) || i.quantity < Decimal::ZERO {
            return Err(Rejection::NotPositive("price or target quantity"));
        }
        let scheduled = i.schedule.iter().try_fold(Decimal::ZERO, |s, l| add(s, l.quantity))?;
        if a.kind == AgreementKind::Scheduling {
            if i.plant.as_deref().is_none_or(str::is_empty) {
                return Err(Rejection::HeaderFieldRequired { field: "plant" });
            }
            if i.schedule.iter().any(|l| l.quantity <= Decimal::ZERO || l.date < a.valid_from || l.date > a.valid_to) || scheduled > i.quantity {
                return Err(rule(&key, "schedule lines are positive, inside the validity and within the target quantity"));
            }
        } else if !i.schedule.is_empty() {
            return Err(rule(&key, "delivery schedules belong to scheduling agreements"));
        }
    }
    if let Some(old) = agreement(st, &a.number) {
        if old.kind != a.kind || old.vendor != a.vendor || old.currency != a.currency {
            return Err(rule(&a.number, "kind, vendor and currency of an agreement cannot change"));
        }
    }
    Ok(())
}

fn order_line(item: u32, material: &str, plant: &str, quantity: Decimal, delivery: Option<Date>, tax: Option<&String>) -> R<OrderLine> {
    // Built from data so that order-line fields added by other areas keep their defaults.
    serde_json::from_value(serde_json::json!({
        "item": item,
        "material": material,
        "plant": plant,
        "quantity": quantity,
        "price": Decimal::ONE,
        "delivery_date": delivery,
        "tax_code": tax,
    }))
    .map_err(|e| Rejection::Internal(e.to_string()))
}

fn with_purchasing(d: &mut Draft, changes: Vec<Change<Entry>>) {
    let rec = d.logistics.get_or_insert_with(Default::default);
    let mm = rec.inventory.get_or_insert_with(|| Box::new(InventoryRecord::default()));
    mm.purchasing.extend(changes);
}

fn agreement_doc(cfg: &Config, st: &State, a: &Agreement) -> R<Draft> {
    check_agreement(cfg, st, a)?;
    let key = agreement_key(&a.number);
    let change =
        Change { key, before: st.logistics.inventory.purchasing.get(&agreement_key(&a.number)).cloned(), after: Some(Entry::Agreement(a.clone())) };
    if a.kind != AgreementKind::Scheduling {
        let mut d = Draft {
            doc_type: cfg.logistics.order_doc_type(),
            date: a.date,
            currency: a.currency.clone(),
            text: format!("Contract {} {}", a.number, a.vendor),
            ..Draft::default()
        };
        with_purchasing(&mut d, vec![change]);
        return Ok(d);
    }
    // A scheduling agreement is received and invoiced as an order of the same number: its
    // lines carry the target quantity at the net price of that quantity.
    let dp = decimals(cfg, &a.currency)?;
    let mut lines = Vec::with_capacity(a.items.len());
    for i in &a.items {
        let plant = i.plant.clone().unwrap_or_default();
        let first = i.schedule.iter().map(|l| l.date).min();
        let mut l = order_line(i.item, &i.material, &plant, i.quantity, first, i.tax_code.as_ref())?;
        let p = material_price_value(cfg, &i.material, i.price, &[], &i.conditions, i.quantity, dp)?;
        set_price(&mut l, p.net_value, i.quantity)?;
        l.conditions = i.delivery_costs.clone();
        lines.push(l);
    }
    let po = PurchaseOrder {
        po: a.number.clone(),
        date: a.date,
        vendor: a.vendor.clone(),
        vendor_account: a.vendor_account.clone(),
        currency: a.currency.clone(),
        fixed_rate: None,
        terms: a.terms.clone(),
        validity: Some((a.valid_from, a.valid_to)),
        lines,
    };
    let mut d = post_order(cfg, st, po)?;
    d.text = format!("Scheduling agreement {} {}", a.number, a.vendor);
    with_purchasing(&mut d, vec![change]);
    Ok(d)
}

fn post_order(cfg: &Config, st: &State, po: PurchaseOrder) -> R<Draft> {
    let req = LogisticsRequest::PurchaseOrder(Box::new(po));
    crate::quality::route(cfg, st, &Request::Logistics(req.clone()))?;
    crate::logistics::build(cfg, st, &req)
}

/// Quantity (base units) and net value released against a contract item, without the lines
/// of order `except`.
pub fn released(cfg: &Config, st: &State, agreement_no: &str, item: Option<u32>, except: Option<&str>) -> R<(Decimal, Decimal)> {
    let (mut q, mut v) = (Decimal::ZERO, Decimal::ZERO);
    for (k, e) in &st.logistics.inventory.purchasing {
        let Entry::Release(r) = e else { continue };
        if r.agreement != agreement_no || item.is_some_and(|i| i != r.item) {
            continue;
        }
        let Some(line) = k.strip_prefix("R:") else { continue };
        let Some((o, l)) = st.logistics.order_line(line) else { continue };
        if except.is_some_and(|x| x == o.po) {
            continue;
        }
        let qb = ordered_base(cfg, l)?;
        q = add(q, qb)?;
        v = add(v, line_value(cfg, l, qb, decimals(cfg, &o.currency)?)?)?;
    }
    Ok((q, v))
}

fn priced_order(cfg: &Config, st: &State, x: &PricedOrder) -> R<Draft> {
    let mut o = x.order.clone();
    let dp = decimals(cfg, &o.currency)?;
    let mut messages = Vec::new();
    let mut changes = Vec::new();
    for item in &x.priced {
        let key = line_key(&o.po, *item);
        if x.releases.iter().any(|r| r.item == *item) {
            return Err(rule(&key, "a line is priced either by price records or by a contract"));
        }
        let snapshot = o.clone();
        let line = o.lines.iter_mut().find(|l| l.item == *item).ok_or_else(|| rule(&key, "no such order line"))?;
        let p = determine(cfg, &snapshot, line)?;
        let q = line.quantity;
        set_price(line, p.net_value, q)?;
        if line.conditions.is_empty() {
            if let Some(m) = line.material.as_deref() {
                if let Some(r) = price_record(cfg, &o.vendor, m, &line.plant, &o.currency, o.date) {
                    line.conditions = r.delivery_costs.clone();
                }
            }
        }
    }
    let mut extra: BTreeMap<(String, u32), (Decimal, Decimal)> = BTreeMap::new();
    for rel in &x.releases {
        let key = line_key(&o.po, rel.item);
        let a = agreement(st, &rel.agreement).ok_or_else(|| rule(&rel.agreement, "unknown agreement"))?;
        if a.kind == AgreementKind::Scheduling {
            return Err(rule(&rel.agreement, "a scheduling agreement is delivered directly, not released"));
        }
        if a.vendor != o.vendor || a.currency != o.currency {
            return Err(rule(&key, "a release order has the contract's vendor and currency"));
        }
        if o.date < a.valid_from || o.date > a.valid_to {
            return Err(rule(&key, "order date outside the contract's validity"));
        }
        let ai = a.items.iter().find(|i| i.item == rel.agreement_item).ok_or_else(|| rule(&rel.agreement, "unknown contract item"))?;
        let line = o.lines.iter_mut().find(|l| l.item == rel.item).ok_or_else(|| rule(&key, "no such order line"))?;
        if line.material.as_deref() != Some(ai.material.as_str()) || ai.plant.as_deref().is_some_and(|p| p != line.plant) {
            return Err(rule(&key, "material and plant of a release order line follow the contract item"));
        }
        if line.account_assignment.is_some() || line.free_of_charge || line.returns_item || line.category != ItemCategory::Standard {
            return Err(rule(&key, "a release order line is a standard stock line"));
        }
        let qb = ordered_base(cfg, line)?;
        let p = material_price_value(cfg, &ai.material, ai.price, &[], &ai.conditions, qb, dp)?;
        let q = line.quantity;
        set_price(line, p.net_value, q)?;
        if line.conditions.is_empty() {
            line.conditions = ai.delivery_costs.clone();
        }
        if line.tax_code.is_none() {
            line.tax_code = ai.tax_code.clone();
        }
        let e = extra.entry((a.number.clone(), ai.item)).or_default();
        e.0 = add(e.0, qb)?;
        e.1 = add(e.1, p.net_value)?;
        let lk = line_key(&o.po, rel.item);
        changes.push(Change {
            key: release_key(&lk),
            before: st.logistics.inventory.purchasing.get(&release_key(&lk)).cloned(),
            after: Some(Entry::Release(ReleaseLink { agreement: a.number.clone(), item: ai.item })),
        });
    }
    // Targets: a release beyond the target is allowed with a warning.
    let mut value_by: BTreeMap<String, Decimal> = BTreeMap::new();
    for ((an, item), (q, v)) in &extra {
        let Some(a) = agreement(st, an) else { continue };
        let Some(ai) = a.items.iter().find(|i| i.item == *item) else { continue };
        let (rq, _) = released(cfg, st, an, Some(*item), Some(&o.po))?;
        if a.kind == AgreementKind::QuantityContract && add(rq, *q)? > ai.quantity {
            if cfg.inventory.purchasing.contract_target_error {
                return Err(rule(an, "released quantity above the contract's target quantity"));
            }
            messages.push(engine_message("MAT-155", format!("contract {an} item {item}: released quantity above the target {}", ai.quantity)));
        }
        let e = value_by.entry(an.clone()).or_default();
        *e = add(*e, *v)?;
    }
    for (an, v) in value_by {
        let Some(a) = agreement(st, &an) else { continue };
        let Some(target) = a.target_value else { continue };
        let (_, rv) = released(cfg, st, &an, None, Some(&o.po))?;
        let total = add(rv, v)?;
        if total > target && cfg.inventory.purchasing.contract_target_error {
            return Err(rule(&an, "released value above the contract's target value"));
        }
        // Reaching the target value exactly is reported too: the contract is used up.
        if total > target {
            messages.push(engine_message("MAT-155", format!("contract {an}: released value above the target value {target}")));
        } else if total == target {
            messages.push(engine_message("MAT-155", format!("contract {an}: released value reaches the target value {target}")));
        }
    }
    let mut d = post_order(cfg, st, o)?;
    d.messages.extend(messages);
    if !changes.is_empty() {
        with_purchasing(&mut d, changes);
    }
    Ok(d)
}

/// Delivery schedule of a scheduling agreement item up to a date: quantity due (base
/// units), quantity received, and the backlog (due and not received, never negative).
pub fn schedule_status(st: &State, number: &str, item: u32, date: Date) -> Option<(Decimal, Decimal, Decimal)> {
    let a = agreement(st, number)?;
    let i = a.items.iter().find(|i| i.item == item)?;
    let due = i.schedule.iter().filter(|l| l.date <= date).try_fold(Decimal::ZERO, |s, l| s.checked_add(l.quantity))?;
    let received = st.logistics.line(&line_key(number, item)).received;
    let backlog = if due > received { due - received } else { Decimal::ZERO };
    Some((due, received, backlog))
}

// ---------------------------------------------------------------- vendor rebates (MAT-157)

/// Business volume of an arrangement: net invoiced value in the arrangement currency, the
/// same in company currency, and the base quantity invoiced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    pub value: Decimal,
    pub local: Decimal,
    pub quantity: Decimal,
}

impl Volume {
    fn add(&mut self, o: Volume) -> R<()> {
        self.value = add(self.value, o.value)?;
        self.local = add(self.local, o.local)?;
        self.quantity = add(self.quantity, o.quantity)?;
        Ok(())
    }
}

/// An amount of currency `cur` in company currency at `date`.
fn to_local(cfg: &Config, amount: Decimal, cur: &str, date: Date) -> R<Decimal> {
    if cur == cfg.local_currency {
        Ok(amount)
    } else {
        crate::engine::translate(cfg, amount, cur, &cfg.local_currency, date)
    }
}

/// Volume of the invoice lines of one document (invoice, credit memo, subsequent debit or
/// credit) that count for the arrangement: each line's invoiced value goes from the order
/// currency into company currency and from there into the arrangement currency, at the
/// document's date.
fn document_volume(cfg: &Config, st: &State, a: &RebateArrangement, vendor: &str, date: Date, lines: &[LineDelta]) -> R<Volume> {
    let mut v = Volume::default();
    if vendor != a.vendor || date < a.valid_from || date > a.valid_to {
        return Ok(v);
    }
    for l in lines {
        if l.invoiced_amount.is_zero() && l.invoiced.is_zero() {
            continue;
        }
        let Some((o, ol)) = st.logistics.order_line(&l.key) else { continue };
        if a.material.as_ref().is_some_and(|m| ol.material.as_ref() != Some(m)) {
            continue;
        }
        let local = to_local(cfg, l.invoiced_amount, &o.currency, date)?;
        let value = if a.currency == cfg.local_currency {
            local
        } else if a.currency == o.currency {
            l.invoiced_amount
        } else {
            crate::engine::translate(cfg, local, &cfg.local_currency, &a.currency, date)?
        };
        v.add(Volume { value, local, quantity: l.invoiced })?;
    }
    Ok(v)
}

/// Business volume of an arrangement up to a date (MAT-157): invoices, credit memos and
/// subsequent debits / credits of the vendor dated in the validity period, in every order
/// currency; reversed documents and reversals are left out.
pub fn rebate_volume(cfg: &Config, st: &State, id: &str, up_to: Date) -> R<Volume> {
    let a = cfg.inventory.purchasing.rebates.get(id).ok_or_else(|| rule(id, "unknown rebate arrangement"))?;
    let mut sum = Volume::default();
    for n in &st.order {
        if st.reversed.contains(n) {
            continue;
        }
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() || d.date > up_to {
            continue;
        }
        let Some(rec) = &d.logistics else { continue };
        let Some(ix) = &rec.invoice else { continue };
        sum.add(document_volume(cfg, st, a, &ix.vendor, d.date, &rec.lines)?)?;
    }
    Ok(sum)
}

/// Business volume in the arrangement currency (see [`rebate_volume`]).
pub fn business_volume(cfg: &Config, st: &State, id: &str, up_to: Date) -> R<Decimal> {
    Ok(rebate_volume(cfg, st, id, up_to)?.value)
}

/// Accrued and not yet settled (company currency): the balance of the arrangement on its
/// accrual account, from accruals with invoices, periodic accruals and settlements.
pub fn rebate_accrued(cfg: &Config, st: &State, id: &str) -> R<Decimal> {
    let a = cfg.inventory.purchasing.rebates.get(id).ok_or_else(|| rule(id, "unknown rebate arrangement"))?;
    let mut sum = Decimal::ZERO;
    for d in st.order.iter().filter_map(|n| st.documents.get(n)) {
        for l in d.lines.iter().filter(|l| l.account == a.accrual_account && l.assignment.as_deref() == Some(id)) {
            sum = add(sum, l.local)?;
        }
    }
    Ok(sum)
}

/// Accrual (company currency) of a volume at the accrual rate: percent of the company-currency
/// value, or the amount per base unit translated at `date`; a fixed rebate accrues nothing.
fn accrual_of(cfg: &Config, a: &RebateArrangement, v: Volume, date: Date) -> R<Decimal> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let rate = a.accrual_rate.or_else(|| a.scales.first().map(|s| s.rate)).unwrap_or_default();
    match a.basis {
        RebateBasis::Percent => pct(v.local, rate, dl),
        RebateBasis::PerUnit => {
            let amount = round_to(mul(rate, v.quantity)?, decimals(cfg, &a.currency)?);
            Ok(round_to(to_local(cfg, amount, &a.currency, date)?, dl))
        }
        RebateBasis::Fixed => Ok(Decimal::ZERO),
    }
}

/// Rebate due at settlement (arrangement currency): the scale reached by the whole volume
/// applies to the whole volume.
fn rebate_due(cfg: &Config, a: &RebateArrangement, v: Volume) -> R<Decimal> {
    let dp = decimals(cfg, &a.currency)?;
    match a.basis {
        RebateBasis::Percent => pct(v.value, scaled(Decimal::ZERO, &a.scales, v.value), dp),
        RebateBasis::PerUnit => Ok(round_to(mul(scaled(Decimal::ZERO, &a.scales, v.quantity), v.quantity)?, dp)),
        RebateBasis::Fixed => Ok(round_to(scaled(Decimal::ZERO, &a.scales, v.value), dp)),
    }
}

/// Accrual with the invoice (MAT-157, standard practice): every invoice, credit memo and
/// subsequent debit / credit of a vendor with an open arrangement accruing with invoices
/// carries the accrual of its own volume (receivable on the accrual account, rebate income),
/// the arrangement as assignment. A reversal of the document reverses its accrual.
pub(crate) fn accrue_with_invoice(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    if cfg.inventory.purchasing.rebates.is_empty() || d.lines.is_empty() {
        return Ok(());
    }
    let Some(rec) = d.logistics.as_deref() else { return Ok(()) };
    // Parked invoices carry no invoice index: they accrue when they are posted.
    let Some(ix) = &rec.invoice else { return Ok(()) };
    let mut add_lines = Vec::new();
    for (id, a) in &cfg.inventory.purchasing.rebates {
        if a.accrual != RebateAccrualMode::WithInvoice || rebate_status(st, id).closed {
            continue;
        }
        let v = document_volume(cfg, st, a, &ix.vendor, d.date, &rec.lines)?;
        let amount = accrual_of(cfg, a, v, d.date)?;
        if amount.is_zero() {
            continue;
        }
        account(cfg, &a.accrual_account)?;
        account(cfg, &a.income_account)?;
        let m = Money::new(cfg, &d.doc_type, &d.currency, d.date, None)?.local(amount)?;
        for (acc, credit) in [(&a.accrual_account, false), (&a.income_account, true)] {
            let mut l = new_line(LineRole::Entered, acc.clone());
            l.assignment = Some(id.clone());
            (l.doc, l.local, l.group) = if credit { (-m.doc, -m.local, -m.group) } else { (m.doc, m.local, m.group) };
            add_lines.push(l);
        }
    }
    d.lines.extend(add_lines);
    Ok(())
}

fn arrangement<'a>(cfg: &'a Config, st: &State, id: &str) -> R<&'a RebateArrangement> {
    let a = cfg.inventory.purchasing.rebates.get(id).ok_or_else(|| rule(id, "unknown rebate arrangement"))?;
    decimals(cfg, &a.currency)?;
    account(cfg, &a.accrual_account)?;
    account(cfg, &a.income_account)?;
    if rebate_status(st, id).closed {
        return Err(rule(id, "rebate arrangement already settled"));
    }
    Ok(a)
}

/// A line of an arrangement posting in all three currencies.
fn gl(role: LineRole, acc: &str, amount: Amt, assignment: &str) -> Line {
    let mut l = new_line(role, acc.to_string());
    l.assignment = Some(assignment.to_string());
    (l.doc, l.local, l.group) = (amount.doc, amount.local, amount.group);
    l
}

fn rebate_draft(doc_type: String, date: Date, currency: String, text: String, lines: Vec<Line>, change: Change<Entry>) -> Draft {
    let lines = lines.into_iter().filter(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero())).collect();
    let mut d = Draft { doc_type, date, currency, text, lines, ..Draft::default() };
    with_purchasing(&mut d, vec![change]);
    d
}

fn rebate_accrual(cfg: &Config, st: &State, x: &RebateAccrual) -> R<Draft> {
    let a = arrangement(cfg, st, &x.arrangement)?;
    if a.accrual != RebateAccrualMode::Periodic {
        return Err(rule(&x.arrangement, "the arrangement accrues with each invoice, not by a periodic run"));
    }
    let volume = rebate_volume(cfg, st, &x.arrangement, x.date)?;
    let target = accrual_of(cfg, a, volume, x.date)?;
    let accrued = rebate_accrued(cfg, st, &x.arrangement)?;
    let delta = target.checked_sub(accrued).ok_or(Rejection::Overflow)?;
    if delta.is_zero() {
        return Err(Rejection::NothingToChange);
    }
    let dt = cfg.inventory.purchasing.accrual_doc_type.clone().unwrap_or_else(|| "JE".to_string());
    let m = Money::new(cfg, &dt, &cfg.local_currency, x.date, None)?.local(delta)?;
    let neg = Amt { doc: -m.doc, local: -m.local, group: -m.group };
    let lines = vec![gl(LineRole::Entered, &a.accrual_account, m, &x.arrangement), gl(LineRole::Entered, &a.income_account, neg, &x.arrangement)];
    let before = rebate_status(st, &x.arrangement);
    let after = RebateStatus { accrued: target, ..before };
    let key = rebate_key(&x.arrangement);
    let change = Change { key: key.clone(), before: st.logistics.inventory.purchasing.get(&key).cloned(), after: Some(Entry::Rebate(after)) };
    Ok(rebate_draft(dt, x.date, cfg.local_currency.clone(), format!("Rebate accrual {} {}", x.arrangement, a.vendor), lines, change))
}

/// Settlement: the vendor is debited the rebate due (arrangement currency) plus the tax of the
/// arrangement's tax code, the accumulated accrual is released, the input tax is reduced and
/// the difference goes to rebate income. The rebate due is the scale reached by the volume
/// applied to the whole volume, less what earlier partial settlements took. A final
/// settlement comes after the end of the validity and closes the arrangement; a partial one
/// keeps it open (MAT-157).
fn rebate_settlement(cfg: &Config, st: &State, x: &RebateSettlement, partial: bool) -> R<Draft> {
    let a = arrangement(cfg, st, &x.arrangement)?;
    if partial {
        if x.date < a.valid_from {
            return Err(rule(&x.arrangement, "a partial settlement comes after the start of the validity"));
        }
    } else if x.date < a.valid_to {
        return Err(rule(&x.arrangement, "the final settlement comes after the end of the validity"));
    }
    if account(cfg, &a.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: a.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    let volume = rebate_volume(cfg, st, &x.arrangement, x.date)?;
    let before = rebate_status(st, &x.arrangement);
    let total = rebate_due(cfg, a, volume)?;
    let rebate = total.checked_sub(before.settled).ok_or(Rejection::Overflow)?;
    let accrued = rebate_accrued(cfg, st, &x.arrangement)?;
    if partial && rebate.is_zero() && accrued.is_zero() {
        return Err(Rejection::NothingToChange);
    }
    let m = Money::new(cfg, DOC_VENDOR_INVOICE, &a.currency, x.date, None)?;
    let net = m.doc(rebate)?;
    let acc = m.local(accrued)?;
    let acc_neg = Amt { doc: -acc.doc, local: -acc.local, group: -acc.group };
    let sub = |p: Decimal, q: Decimal| p.checked_sub(q).ok_or(Rejection::Overflow);
    // The rebate as a credit (base of the tax); tax lines carry the same sign.
    let mut base = gl(LineRole::Entered, &a.income_account, Amt { doc: -net.doc, local: -net.local, group: -net.group }, &x.arrangement);
    let mut tax_lines = Vec::new();
    let mut tax_items = Vec::new();
    if let Some(code) = &a.tax_code {
        if !rebate.is_zero() {
            base.tax_code = Some(code.clone());
            let ctx = crate::tax::TaxContext {
                currency: &a.currency,
                rt: m.rt,
                translation_date: x.date,
                tax_date: x.date,
                rate_date: x.date,
                tax_factor: m.rate,
                business_place: cfg.tax.default_business_place.clone(),
                doc_kind: None,
                down_payment: false,
                discount_pct: None,
            };
            let mut one = vec![base.clone()];
            let res = crate::tax::apply_to_lines(cfg, &ctx, &mut one, &[], &[], &[])?;
            if let Some(b) = one.into_iter().next() {
                base = b;
            }
            for mut t in res.lines {
                t.assignment = Some(x.arrangement.clone());
                tax_lines.push(t);
            }
            tax_items = res.items;
        }
    }
    // Vendor: the rebate and all its tax (debit).
    let mut credit = Amt { doc: base.doc, local: base.local, group: base.group };
    for t in &tax_lines {
        credit = Amt { doc: add(credit.doc, t.doc)?, local: add(credit.local, t.local)?, group: add(credit.group, t.group)? };
    }
    let vendor_amt = Amt { doc: -credit.doc, local: -credit.local, group: -credit.group };
    // Income takes the rest in every currency, so the document balances exactly: the credit
    // base (non-deductible tax included) plus the accrual released.
    let income = Amt { doc: sub(base.doc, acc_neg.doc)?, local: sub(base.local, acc_neg.local)?, group: sub(base.group, acc_neg.group)? };
    let mut v = gl(LineRole::Vendor, &a.vendor_account, vendor_amt, &x.arrangement);
    v.partner = Some(a.vendor.clone());
    let mut lines = vec![v, gl(LineRole::Entered, &a.accrual_account, acc_neg, &x.arrangement)];
    if base.tax_code.is_some() {
        // Taxed: the rebate (the tax base) on its own income line, the accrual released
        // against income on another.
        lines.push(base);
        lines.push(gl(LineRole::Entered, &a.income_account, acc, &x.arrangement));
    } else {
        lines.push(gl(LineRole::Entered, &a.income_account, income, &x.arrangement));
    }
    lines.extend(tax_lines);
    if lines.iter().all(|l| l.local.is_zero() && l.doc.is_zero()) {
        return Err(Rejection::NothingToChange);
    }
    let settled = add(before.settled, rebate)?;
    let after = RebateStatus { accrued: Decimal::ZERO, settled, closed: !partial };
    let key = rebate_key(&x.arrangement);
    let change = Change { key: key.clone(), before: st.logistics.inventory.purchasing.get(&key).cloned(), after: Some(Entry::Rebate(after)) };
    let what = if partial { "Partial rebate settlement" } else { "Rebate settlement" };
    let mut d =
        rebate_draft(DOC_VENDOR_INVOICE.to_string(), x.date, a.currency.clone(), format!("{what} {} {}", x.arrangement, a.vendor), lines, change);
    if !tax_items.is_empty() {
        d.tax_data = Some(crate::tax::TaxData {
            tax_date: x.date,
            rate_date: None,
            business_place: cfg.tax.default_business_place.clone(),
            registration: crate::tax::registration(cfg, cfg.tax.default_business_place.as_deref()).map(|r| r.gstin.clone()),
            partner: Some(a.vendor.clone()),
            partner_gstin: cfg.tax.partners.get(&a.vendor).and_then(|p| p.gstin.clone()),
            place_of_supply: None,
            doc_kind: None,
            lut: None,
            original: None,
        });
        d.tax_items = tax_items;
    }
    Ok(d)
}
