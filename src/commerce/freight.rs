//! Shipment costs: freight of a shipment accrued at the goods movement and settled with the
//! carrier.
//!
//! Accrual (`ShipmentCost`, posted when the goods are received or the shipment is completed):
//! per item, Dr target / Cr freight accrual. A material target (inbound freight on goods
//! received into stock) goes to stock in the proportion of the item's quantity still in stock
//! (stock coverage) and the rest to price differences; a standard-price material takes it all
//! as price difference. An account target takes it on a consumption account (inbound) or a
//! cost-of-sales account (outbound), with cost centre or controlling object.
//!
//! Settlement (`CarrierSettlement`): the carrier's invoice amount (or, by evaluated receipt,
//! the accrued amount) is distributed over the items (given per item, else in proportion to
//! the accrual); per item Dr freight accrual at the accrued amounts (it is cleared exactly),
//! the difference to the invoice in company and group currency (price and exchange
//! difference) to the item's target as at accrual (stock by the coverage now); Cr carrier.

use super::*;
use crate::controlling::ControllingAssign;
use crate::engine::determine;
use std::collections::BTreeMap;

/// Accounts of the shipment costs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FreightConfig {
    /// Freight accrual of inbound shipments (cleared by the carrier's invoice).
    pub inbound_accrual: String,
    /// Freight accrual of outbound shipments.
    pub outbound_accrual: String,
    /// Default target of an inbound item without material or account (consumption).
    pub inbound_cost: Option<String>,
    /// Default target of an outbound item without account (cost of sales).
    pub outbound_cost: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Direction {
    /// Freight of goods the company receives (part of their acquisition cost).
    #[default]
    Inbound,
    /// Freight of goods the company ships (cost of the sale).
    Outbound,
}

/// Where the freight of an item goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FreightTarget {
    /// Received material: stock in the proportion still in stock, the rest price differences.
    Material { material: String, plant: String, quantity: Decimal },
    /// An account (consumption, cost of sales); none = the direction's default.
    Account {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_center: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        controlling: Option<ControllingAssign>,
    },
}

/// One item of a shipment: the delivery or receipt it carries and its freight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentItem {
    /// Delivery, receipt or order the freight belongs to.
    pub reference: String,
    /// Freight in the shipment's currency.
    pub amount: Decimal,
    pub target: FreightTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentCost {
    /// Shipment cost number (one accrual per shipment).
    pub shipment: String,
    pub doc_type: String,
    pub date: Date,
    pub currency: String,
    /// Carrier (vendor) who will bill the freight.
    pub carrier: String,
    pub direction: Direction,
    pub items: Vec<ShipmentItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierSettlement {
    pub shipment: String,
    pub doc_type: String,
    pub date: Date,
    /// Invoice total in the shipment's currency; none = evaluated receipt (self-billing): the
    /// carrier is credited the accrued amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    /// Invoice amount per item (in the shipment's item order); empty = the total in
    /// proportion to the accrual.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Decimal>,
    /// Vendor reconciliation account; none = the carrier's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_account: Option<String>,
    /// The carrier's invoice number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// An item as accrued: target resolved, amounts in the three currencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccruedItem {
    pub reference: String,
    pub target: FreightTarget,
    /// Account of an account target (resolved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentRecord {
    pub shipment: String,
    pub carrier: String,
    pub direction: Direction,
    pub currency: String,
    pub accrual_account: String,
    pub items: Vec<AccruedItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettlementRecord {
    pub shipment: String,
    pub carrier: String,
    pub self_billing: bool,
    /// Invoice amount per item: document, company and group currency.
    pub items: Vec<(Decimal, Decimal, Decimal)>,
}

/// Shipments and their settlements among the documents that count.
#[derive(Default)]
pub struct Register<'a> {
    pub shipments: BTreeMap<String, (&'a Document, &'a ShipmentRecord)>,
    pub settlements: BTreeMap<String, (&'a Document, &'a SettlementRecord)>,
}

pub fn register(st: &State) -> Register<'_> {
    let mut r = Register::default();
    for d in live(st) {
        match d.commerce.as_deref() {
            Some(CommerceRecord::Shipment(s)) => {
                r.shipments.insert(s.shipment.clone(), (d, s));
            }
            Some(CommerceRecord::CarrierSettlement(s)) => {
                r.settlements.insert(s.shipment.clone(), (d, s));
            }
            _ => {}
        }
    }
    r
}

/// Accrued freight not yet settled: shipment -> (carrier, currency, document, company amount).
pub fn open_accruals(st: &State) -> BTreeMap<String, (String, String, Decimal, Decimal)> {
    let r = register(st);
    r.shipments
        .iter()
        .filter(|(id, _)| !r.settlements.contains_key(*id))
        .map(|(id, (_, s))| {
            let doc = s.items.iter().map(|i| i.doc).fold(Decimal::ZERO, Decimal::saturating_add);
            let local = s.items.iter().map(|i| i.local).fold(Decimal::ZERO, Decimal::saturating_add);
            (id.clone(), (s.carrier.clone(), s.currency.clone(), doc, local))
        })
        .collect()
}

fn settings(c: &CommerceConfig) -> R<&FreightConfig> {
    c.freight.as_ref().ok_or_else(|| Rejection::CommerceInvalid("shipment costs are not configured (setting commerce.freight)".into()))
}

/// Lines putting an amount (three currencies) on an item's target; stock by the coverage now.
#[allow(clippy::too_many_arguments)]
fn target_lines(
    cfg: &Config,
    st: &State,
    item: &AccruedItem,
    doc: Decimal,
    local: Decimal,
    group: Decimal,
    dd: u32,
    text: &str,
) -> R<(Vec<Line>, Vec<StockDelta>)> {
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    match &item.target {
        FreightTarget::Account { cost_center, controlling: co, .. } => {
            let account = item.account.clone().ok_or_else(|| Rejection::CommerceInvalid("item without account".into()))?;
            let mut l = line_with(LineRole::Entered, &account, doc, local, group);
            l.cost_center = cost_center.clone().filter(|x| !x.is_empty());
            l.controlling = co.clone().filter(|a| !a.is_empty());
            l.text = Some(format!("{text} {}", item.reference));
            lines.push(l);
        }
        FreightTarget::Material { material, plant, quantity } => {
            let m = crate::engine::material(cfg, material)?;
            let class = crate::valuation::class_for(cfg, material, Some(plant))?;
            let have = st.stock_of(material, plant).quantity.max(Decimal::ZERO);
            let covered = if m.price_control == PriceControl::Standard { Decimal::ZERO } else { have.min(*quantity) };
            let dl = decimals(cfg, &cfg.local_currency)?;
            let dg = decimals(cfg, &cfg.group_currency)?;
            let part = |x: Decimal, dp: u32| -> R<Decimal> {
                if covered.is_zero() {
                    Ok(Decimal::ZERO)
                } else {
                    share(x, covered, *quantity, dp)
                }
            };
            let (sd, sl, sg) = (part(doc, dd)?, part(local, dl)?, part(group, dg)?);
            let mut push = |role: LineRole, account: String, d: Decimal, l: Decimal, g: Decimal| {
                if d.is_zero() && l.is_zero() && g.is_zero() {
                    return;
                }
                let mut x = line_with(role, &account, d, l, g);
                x.material = Some(material.clone());
                x.plant = Some(plant.clone());
                x.text = Some(format!("{text} {}", item.reference));
                if role == LineRole::Stock {
                    stock.push(StockDelta { material: material.clone(), plant: plant.clone(), quantity: Decimal::ZERO, local: l, group: g });
                }
                lines.push(x);
            };
            push(LineRole::Stock, determine(cfg, AutoKey::Stock, Some(&class))?, sd, sl, sg);
            push(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, Some(&class))?, sub(doc, sd)?, sub(local, sl)?, sub(group, sg)?);
        }
    }
    Ok((lines, stock))
}

pub(crate) fn shipment(cfg: &Config, c: &CommerceConfig, st: &State, r: &ShipmentCost) -> R<Draft> {
    let fc = settings(c)?;
    bounded(&r.items.iter().map(|i| i.amount).collect::<Vec<_>>())?;
    if r.shipment.trim().is_empty() {
        return invalid("shipment number missing");
    }
    if r.items.is_empty() {
        return invalid(format!("shipment {}: no items", r.shipment));
    }
    if register(st).shipments.contains_key(&r.shipment) {
        return invalid(format!("shipment {} is already accrued", r.shipment));
    }
    let dd = scale(cfg, &r.currency, &r.items.iter().map(|i| i.amount).collect::<Vec<_>>())?;
    super::partner_account(cfg, &r.carrier, None, AccountKind::Vendor)?;
    let accrual = match r.direction {
        Direction::Inbound => &fc.inbound_accrual,
        Direction::Outbound => &fc.outbound_accrual,
    };
    crate::engine::account(cfg, accrual)?;
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    let mut items = Vec::new();
    for it in &r.items {
        if it.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("freight amount"));
        }
        let account = match &it.target {
            FreightTarget::Material { quantity, .. } => {
                if r.direction == Direction::Outbound {
                    return invalid(format!("shipment {}: outbound freight is a cost of the sale, not of stock", r.shipment));
                }
                if *quantity <= Decimal::ZERO {
                    return Err(Rejection::NotPositive("quantity"));
                }
                None
            }
            FreightTarget::Account { account, .. } => {
                let default = match r.direction {
                    Direction::Inbound => fc.inbound_cost.as_ref(),
                    Direction::Outbound => fc.outbound_cost.as_ref(),
                };
                let a =
                    account.as_ref().or(default).cloned().ok_or_else(|| {
                        Rejection::CommerceInvalid(format!("shipment {} item {}: no freight cost account", r.shipment, it.reference))
                    })?;
                crate::engine::account(cfg, &a)?;
                Some(a)
            }
        };
        let (local, group) = amounts(cfg, &r.doc_type, &r.currency, r.date, it.amount)?;
        let item = AccruedItem { reference: it.reference.clone(), target: it.target.clone(), account, doc: it.amount, local, group };
        let (l, s) = target_lines(cfg, st, &item, it.amount, local, group, dd, "Freight")?;
        lines.extend(l);
        stock.extend(s);
        let mut a = line_with(LineRole::Entered, accrual, -it.amount, -local, -group);
        a.assignment = Some(r.shipment.clone());
        a.text = Some(format!("Freight accrual {}", it.reference));
        lines.push(a);
        items.push(item);
    }
    let rec = ShipmentRecord {
        shipment: r.shipment.clone(),
        carrier: r.carrier.clone(),
        direction: r.direction,
        currency: r.currency.clone(),
        accrual_account: accrual.clone(),
        items,
    };
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: format!("Shipment costs {}", r.shipment),
        reference: Some(r.shipment.clone()),
        material_movement: !stock.is_empty(),
        lines,
        stock,
        commerce: Some(CommerceRecord::Shipment(rec)),
        ..Draft::default()
    })
}

pub(crate) fn carrier_settlement(cfg: &Config, c: &CommerceConfig, st: &State, r: &CarrierSettlement) -> R<Draft> {
    settings(c)?;
    bounded(&r.items.iter().copied().chain(r.amount).collect::<Vec<_>>())?;
    let reg = register(st);
    let Some((_, s)) = reg.shipments.get(&r.shipment) else {
        return invalid(format!("shipment {} has no accrual", r.shipment));
    };
    if reg.settlements.contains_key(&r.shipment) {
        return invalid(format!("shipment {} is already settled", r.shipment));
    }
    let dd = scale(cfg, &s.currency, &r.items.iter().copied().chain(r.amount).collect::<Vec<_>>())?;
    let vendor = super::partner_account(cfg, &s.carrier, r.vendor_account.as_deref(), AccountKind::Vendor)?;
    let accrued: Vec<Decimal> = s.items.iter().map(|i| i.doc).collect();
    let per_item: Vec<Decimal> = if !r.items.is_empty() {
        if r.items.len() != s.items.len() {
            return invalid(format!("shipment {}: {} item amounts for {} items", r.shipment, r.items.len(), s.items.len()));
        }
        let t = sum(r.items.iter().copied())?;
        if r.amount.is_some_and(|a| a != t) {
            return invalid(format!("shipment {}: item amounts {t} differ from the invoice total", r.shipment));
        }
        r.items.clone()
    } else {
        match r.amount {
            Some(a) => distribute(a, &accrued, dd)?,
            None => accrued.clone(),
        }
    };
    if per_item.iter().any(|x| *x < Decimal::ZERO) {
        return Err(Rejection::NotPositive("invoice amount"));
    }
    let total = sum(per_item.iter().copied())?;
    if total <= Decimal::ZERO {
        return Err(Rejection::NotPositive("invoice amount"));
    }
    // Carrier at the invoice date; its company and group amounts split over the items.
    let (vl, vg) = amounts(cfg, &r.doc_type, &s.currency, r.date, total)?;
    let ls = distribute(vl, &per_item, decimals(cfg, &cfg.local_currency)?)?;
    let gs = distribute(vg, &per_item, decimals(cfg, &cfg.group_currency)?)?;
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    let mut items = Vec::new();
    for (i, it) in s.items.iter().enumerate() {
        let x = per_item.get(i).copied().unwrap_or_default();
        let xl = ls.get(i).copied().unwrap_or_default();
        let xg = gs.get(i).copied().unwrap_or_default();
        let mut a = line_with(LineRole::Entered, &s.accrual_account, it.doc, it.local, it.group);
        a.assignment = Some(r.shipment.clone());
        a.text = Some(format!("Freight accrual cleared {}", it.reference));
        lines.push(a);
        let (d, l, g) = (sub(x, it.doc)?, sub(xl, it.local)?, sub(xg, it.group)?);
        if !(d.is_zero() && l.is_zero() && g.is_zero()) {
            let (tl, ts) = target_lines(cfg, st, it, d, l, g, dd, "Freight difference")?;
            lines.extend(tl);
            stock.extend(ts);
        }
        items.push((x, xl, xg));
    }
    let mut v = line_with(LineRole::Vendor, &vendor, -total, -vl, -vg);
    v.partner = Some(s.carrier.clone());
    v.text = Some(format!("Freight shipment {}", r.shipment));
    lines.push(v);
    let rec =
        SettlementRecord { shipment: r.shipment.clone(), carrier: s.carrier.clone(), self_billing: r.amount.is_none() && r.items.is_empty(), items };
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: s.currency.clone(),
        text: format!("Freight settlement shipment {}", r.shipment),
        reference: r.reference.clone().or_else(|| Some(r.shipment.clone())),
        material_movement: !stock.is_empty(),
        lines,
        stock,
        commerce: Some(CommerceRecord::CarrierSettlement(rec)),
        ..Draft::default()
    })
}

/// Each shipment is accrued and settled at most once; the accrual lines of a document equal
/// its record; a settlement belongs to a shipment that counts and covers its items.
pub(crate) fn audit(st: &State) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut settled = std::collections::BTreeSet::new();
    for d in live(st) {
        match d.commerce.as_deref() {
            Some(CommerceRecord::Shipment(s)) => {
                if !seen.insert(s.shipment.clone()) {
                    return Err(format!("shipment {} accrued twice", s.shipment));
                }
                let lines: Decimal = d
                    .lines
                    .iter()
                    .filter(|l| l.account == s.accrual_account && l.assignment.as_deref() == Some(s.shipment.as_str()))
                    .map(|l| l.doc)
                    .sum();
                let rec: Decimal = s.items.iter().map(|i| i.doc).sum();
                if lines != -rec {
                    return Err(format!("{}: accrual lines {lines} differ from the shipment {rec}", d.number));
                }
            }
            Some(CommerceRecord::CarrierSettlement(s)) => {
                if !settled.insert(s.shipment.clone()) {
                    return Err(format!("shipment {} settled twice", s.shipment));
                }
                if !seen.contains(&s.shipment) {
                    return Err(format!("{}: shipment {} has no accrual", d.number, s.shipment));
                }
                let vendor: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Vendor).map(|l| l.doc).sum();
                let rec: Decimal = s.items.iter().map(|i| i.0).sum();
                if vendor != -rec {
                    return Err(format!("{}: carrier line {vendor} differs from the settlement {rec}", d.number));
                }
            }
            _ => {}
        }
    }
    Ok(())
}
