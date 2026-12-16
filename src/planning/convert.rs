//! Conversion of proposals (PLN-082): planned orders of external procurement into purchase
//! requisitions, and purchase requisitions into a purchase order (schedule lines of a
//! scheduling agreement into a release order at the agreement's price, PLN-065). The order
//! document carries the purchase order (logistics record, built by the purchasing code, so
//! every purchase-order check applies) and the quantities taken from the requisitions.
//!
//! Price of an order line (standard practice): a source that names a contract makes the
//! line a release order at the contract's price; else a valid price record of the vendor
//! prices it (scales, discounts, surcharges, delivery costs); else the source's price; a
//! requisition with no source but a fixed vendor and a valuation price is ordered at that
//! price. `planning.source_price_only` keeps the source's price (the earlier behaviour).
//! Account-assigned requisitions (cost centre, order, project element; PLN-083) give their
//! assignment to the order line; those of a production order record the order's external
//! operation or non-stock item as ordered.
//!
//! Special requisitions become the order lines purchasing has for them: subcontracting a
//! subcontract line with the components per unit; stock transfer a stock transport line from
//! the supplying plant, without price; consignment a consignment line, without price (the
//! receipt goes into the vendor's consignment stock). A requisition for sales-order or project
//! stock orders into that stock: valuated, the line's plant is the object's valuation record
//! (also for subcontracting, stock transfer and consignment); non-valuated, the line is
//! account-assigned to the project element or the sales-order item (or the requisition's own
//! assignment), on the material's consumption account, for every kind: the object takes the
//! cost when the material is consumed by it (`object_procurement`).

use super::*;
use crate::logistics::{OrderLine, PurchaseOrder};
use crate::purchasing::{AgreementKind, PricedOrder, PurchasingRequest, Release};

/// Planned order of external procurement into a purchase requisition (PLN-082).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedToRequisition {
    pub planned: String,
    pub date: Date,
    /// Quantity to convert; default the open quantity.
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// A purchase requisition entered by hand (number given) or changed: valuation price and
/// account assignment (cost centre, internal order, project element), material optional (a
/// service or a non-stock item described by its text).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualRequisition {
    pub number: String,
    pub date: Date,
    /// Material; empty for a purchase without material.
    #[serde(default)]
    pub material: Option<String>,
    pub plant: String,
    pub quantity: Decimal,
    pub delivery: Date,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub purchase: RequisitionPurchase,
    /// Kind of procurement: standard, subcontracting, stock transfer or consignment.
    #[serde(default)]
    pub kind: RequisitionKind,
    /// Stock the material is for: plant stock, sales-order or project stock.
    #[serde(default)]
    pub segment: Segment,
    /// Components to provide to the subcontractor (subcontracting; total quantities).
    #[serde(default)]
    pub components: Vec<DependentReq>,
}

pub(crate) fn planned_to_requisition(cfg: &Config, st: &State, x: &PlannedToRequisition) -> R<Draft> {
    let p = st.planning.planned.get(&x.planned).ok_or_else(|| rule(&x.planned, "unknown planned order"))?;
    if p.kind != PlannedKind::External {
        return Err(rule(&p.number, "an in-house planned order becomes a production order, not a requisition"));
    }
    if !p.components.is_empty() {
        return Err(rule(&p.number, "a planned order with components to provide is converted by the subcontracting process"));
    }
    if p.parent.is_some() {
        return Err(rule(&p.number, "a planned order for a parent proposal is converted with its parent"));
    }
    let q = x.quantity.unwrap_or_else(|| p.open());
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if q > p.open() {
        return Err(rule(&p.number, format!("quantity {q} above the open quantity {}", p.open())));
    }
    if cfg.planning.material(&p.material, &p.plant).is_some_and(|m| m.blocked.contains(&Blocked::Purchasing)) {
        return Err(rule(&p.material, "material blocked for purchasing"));
    }
    let next = st.planning.next.checked_add(1).ok_or(Rejection::Overflow)?;
    let number = format!("RQ{next:07}");
    let vendor = super::mrp::fixed_source(cfg, &p.material, &p.plant, x.date).map(|s| s.vendor.clone());
    let req = Requisition {
        number: number.clone(),
        material: p.material.clone(),
        plant: p.plant.clone(),
        segment: p.segment.clone(),
        kind: RequisitionKind::Standard,
        quantity: q,
        release: p.start,
        delivery: p.finish,
        available: p.available,
        vendor,
        firm: true,
        ordered: Decimal::ZERO,
        components: Vec::new(),
        parent: None,
        purchase: None,
    };
    let mut rec = PlanningRecord { requisitions: vec![req], next, ..Default::default() };
    // Fully converted: the planned order goes; partly: it keeps the rest.
    if q == p.open() {
        rec.delete_planned.push(p.number.clone());
    } else {
        let mut left = p.clone();
        left.converted = left.converted.checked_add(q).ok_or(Rejection::Overflow)?;
        rec.planned.push(left);
    }
    Ok(draft(cfg, x.date, format!("Planned order {} into requisition {number}", p.number), rec))
}

pub(crate) fn manual_requisition(cfg: &Config, st: &State, x: &ManualRequisition) -> R<Draft> {
    if x.number.trim().is_empty() || x.number.contains('/') {
        return Err(rule(&x.number, "requisition number missing"));
    }
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if x.quantity > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let material = x.material.clone().unwrap_or_default();
    if !material.is_empty() {
        crate::engine::material(cfg, &material)?;
    }
    if material.is_empty() && x.purchase.assignment.is_none() {
        return Err(rule(&x.number, "a requisition without material is account-assigned"));
    }
    if let Some(p) = x.purchase.price {
        if p < Decimal::ZERO {
            return Err(Rejection::NotPositive("valuation price"));
        }
        if p > crate::engine::MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
    }
    if let Some(c) = &x.purchase.currency {
        crate::engine::decimals(cfg, c)?;
    }
    if let Some(aa) = &x.purchase.assignment {
        if let Some(a) = &aa.account {
            let acc = crate::engine::account(cfg, a)?;
            if acc.automatic_only || acc.kind != AccountKind::Gl {
                return Err(Rejection::AutomaticOnly(a.clone()));
            }
        }
        if let Some(o) = aa.object.as_deref() {
            let known = cfg.controlling.orders.contains_key(o)
                || cfg.controlling.projects.contains_key(o)
                || st.maint.orders.contains_key(o)
                || st.controlling.production.contains_key(o)
                || st.planning.orders.contains_key(o);
            if !known {
                return Err(rule(o, "unknown account-assignment object"));
            }
        }
    }
    let special = !matches!(x.kind, RequisitionKind::Standard);
    if (special || !x.segment.is_plant()) && material.is_empty() {
        return Err(rule(&x.number, "special procurement and sales-order or project stock need a material"));
    }
    if special && x.purchase.assignment.is_some() {
        return Err(rule(&x.number, "a requisition for special procurement is not account-assigned"));
    }
    let mut components = x.components.clone();
    match &x.kind {
        RequisitionKind::Standard | RequisitionKind::Consignment => {}
        RequisitionKind::ScheduleLine { .. } => return Err(rule(&x.number, "schedule lines come from the scheduling agreement")),
        RequisitionKind::Subcontracting if components.is_empty() => return Err(rule(&x.number, "a subcontracting requisition lists its components")),
        RequisitionKind::Subcontracting => {
            for c in &components {
                crate::engine::material(cfg, &c.material)?;
                if c.quantity <= Decimal::ZERO {
                    return Err(Rejection::NotPositive("component quantity"));
                }
            }
        }
        RequisitionKind::StockTransfer { from_plant } => {
            if from_plant.trim().is_empty() || *from_plant == x.plant {
                return Err(rule(&x.number, "a stock transfer comes from another plant"));
            }
            // The supplying plant's requirement, as planning creates it.
            components = vec![DependentReq {
                material: material.clone(),
                plant: from_plant.clone(),
                segment: Segment::Plant,
                quantity: x.quantity,
                date: x.date,
            }];
        }
    }
    if !matches!(x.kind, RequisitionKind::Subcontracting) && !x.components.is_empty() {
        return Err(rule(&x.number, "components belong to subcontracting requisitions"));
    }
    if matches!(x.segment, Segment::Vendor { .. }) {
        return Err(rule(&x.number, "a requisition is for plant, sales-order or project stock"));
    }
    let old = st.planning.requisitions.get(&x.number);
    if let Some(o) = old {
        if x.quantity < o.ordered {
            return Err(rule(&x.number, "quantity below the quantity already ordered"));
        }
    }
    let req = Requisition {
        number: x.number.clone(),
        material,
        plant: x.plant.clone(),
        segment: x.segment.clone(),
        kind: x.kind.clone(),
        quantity: x.quantity,
        release: old.map_or(x.date, |o| o.release),
        delivery: x.delivery,
        available: x.delivery,
        vendor: x.vendor.clone(),
        firm: true,
        ordered: old.map_or(Decimal::ZERO, |o| o.ordered),
        components,
        parent: None,
        purchase: Some(Box::new(x.purchase.clone())),
    };
    let rec = PlanningRecord { requisitions: vec![req], next: st.planning.next, ..Default::default() };
    Ok(draft(cfg, x.date, format!("Requisition {}", x.number), rec))
}

/// Vendor, vendor account, currency and price per base unit of one requisition, and the
/// contract (agreement, item) the line is released against.
struct Choice {
    vendor: String,
    vendor_account: String,
    currency: String,
    price: Decimal,
    contract: Option<(String, u32)>,
}

fn supply(cfg: &Config, st: &State, x: &OrderRequisitions, r: &Requisition) -> R<Choice> {
    // Source: the vendor asked for, else the requisition's fixed vendor, else the fixed or
    // only valid source.
    let want = x.vendor.clone().or_else(|| r.vendor.clone());
    let valid: Vec<&Source> = cfg
        .planning
        .sources
        .iter()
        .filter(|s| !r.material.is_empty() && s.material == r.material && s.plant == r.plant && within(x.date, s.valid_from, s.valid_to))
        .filter(|s| want.as_ref().is_none_or(|v| *v == s.vendor))
        // A schedule line is released against its own scheduling agreement (PLN-065).
        .filter(|s| match &r.kind {
            RequisitionKind::ScheduleLine { agreement } => s.agreement.as_ref() == Some(agreement),
            _ => true,
        })
        .collect();
    let src = match valid.as_slice() {
        [one] => Some(*one),
        many => many.iter().find(|s| s.fixed).copied(),
    };
    if let Some(src) = src {
        // A source naming a contract: a release order line at the contract's price.
        let contract =
            src.agreement.as_ref().and_then(|n| crate::purchasing::agreement(st, n)).filter(|a| a.kind != AgreementKind::Scheduling).and_then(|a| {
                a.items
                    .iter()
                    .find(|i| i.material == r.material && i.plant.as_ref().is_none_or(|p| *p == r.plant))
                    .map(|i| (a.number.clone(), i.item))
            });
        return Ok(Choice {
            vendor: src.vendor.clone(),
            vendor_account: src.vendor_account.clone(),
            currency: src.currency.clone(),
            price: src.price,
            contract: if r.assigned() { None } else { contract },
        });
    }
    // No source: a fixed vendor with the requisition's valuation price.
    let p = r.purchase.as_deref();
    if let (Some(vendor), Some(price)) = (want, p.and_then(|p| p.price)) {
        let partner = cfg.partners.get(&vendor).ok_or_else(|| rule(&vendor, "unknown vendor"))?;
        let vendor_account = partner.account.clone().ok_or_else(|| rule(&vendor, "vendor without a vendor account"))?;
        let currency = p.and_then(|p| p.currency.clone()).unwrap_or_else(|| cfg.local_currency.clone());
        return Ok(Choice { vendor, vendor_account, currency, price, contract: None });
    }
    Err(rule(&r.number, if valid.is_empty() { "no valid source of supply" } else { "several sources of supply and none fixed" }))
}

/// Vendor of a requisition ordered without price (stock transfer, consignment): the vendor
/// asked for or the requisition's, else the fixed or only valid source.
fn vendor_only(cfg: &Config, st: &State, x: &OrderRequisitions, r: &Requisition) -> R<Choice> {
    if let Some(vendor) = x.vendor.clone().or_else(|| r.vendor.clone()) {
        let partner = cfg.partners.get(&vendor).ok_or_else(|| rule(&vendor, "unknown vendor"))?;
        let vendor_account = partner.account.clone().ok_or_else(|| rule(&vendor, "vendor without a vendor account"))?;
        let currency = cfg
            .planning
            .sources
            .iter()
            .find(|s| s.vendor == vendor && s.material == r.material && s.plant == r.plant)
            .map_or_else(|| cfg.local_currency.clone(), |s| s.currency.clone());
        return Ok(Choice { vendor, vendor_account, currency, price: Decimal::ZERO, contract: None });
    }
    let c = supply(cfg, st, x, r)?;
    Ok(Choice { price: Decimal::ZERO, contract: None, ..c })
}

/// Order line of a requisition's kind and stock (see the module comment): category,
/// components per unit, supplying plant, plant (valuation record of valuated object stock)
/// and account assignment of non-valuated object stock.
fn special_line(cfg: &Config, r: &Requisition, line: OrderLine) -> R<OrderLine> {
    let mut line = line;
    match &r.kind {
        RequisitionKind::Standard | RequisitionKind::ScheduleLine { .. } => {}
        RequisitionKind::Subcontracting => {
            if r.quantity <= Decimal::ZERO {
                return Err(Rejection::NotPositive("quantity"));
            }
            line.category = crate::logistics::ItemCategory::Subcontracting;
            line.components = r
                .components
                .iter()
                .map(|c| -> R<crate::special_stock::Component> {
                    let per = c.quantity.checked_div(r.quantity).ok_or(Rejection::Overflow)?.round_dp(6).normalize();
                    Ok(crate::special_stock::Component { material: c.material.clone(), quantity: per, plant: Some(c.plant.clone()) })
                })
                .collect::<R<Vec<_>>>()?;
        }
        RequisitionKind::StockTransfer { from_plant } => {
            line.category = crate::logistics::ItemCategory::StockTransport;
            line.supplying_plant = Some(from_plant.clone());
        }
        RequisitionKind::Consignment => line.category = crate::logistics::ItemCategory::Consignment,
    }
    match &r.segment {
        Segment::Plant => {}
        Segment::Vendor { .. } => return Err(rule(&r.number, "a requisition is for plant, sales-order or project stock")),
        seg @ (Segment::SalesOrder { .. } | Segment::Project { .. }) => {
            if super::object_stock::object_valuated(cfg, seg) {
                let object = if matches!(seg, Segment::SalesOrder { .. }) { crate::valuation::SALES_ORDER } else { crate::valuation::PROJECT };
                line.plant = crate::valuation::object_key(&r.plant, object, &seg.owner());
            } else if line.account_assignment.is_none() {
                // Non-valuated object stock: consumed by the object at receipt, on the material's
                // consumption element: the project element, or the sales-order item ("<order>/<item>").
                let object = match seg {
                    Segment::Project { wbs } => wbs.clone(),
                    _ => seg.owner(),
                };
                let account = crate::controlling::production::component_element(cfg, &r.material, &r.plant)?;
                line.account_assignment =
                    Some(crate::logistics::AccountAssignment { account: Some(account), cost_center: None, object: Some(object) });
            }
        }
    }
    Ok(line)
}

/// An account-assignment object naming a sales-order item ("order/item") rather than an order
/// or a project element: the receipt of a requisition for non-valuated sales-order stock charges the
/// item's profitability segment (PLN-082).
pub(crate) fn is_sales_order_item(cfg: &Config, st: &State, object: &str) -> bool {
    let Some((order, item)) = object.rsplit_once('/') else { return false };
    !order.is_empty()
        && item.parse::<u32>().is_ok()
        && !cfg.controlling.orders.contains_key(object)
        && !st.controlling.production.contains_key(object)
        && !cfg.controlling.projects.contains_key(object)
}

pub(crate) fn order_requisitions(cfg: &Config, st: &State, x: &OrderRequisitions) -> R<Draft> {
    if x.items.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    if st.logistics.orders.contains_key(&x.po) {
        return Err(rule(&x.po, "a requisition is converted into a new purchase order"));
    }
    let mut lines = Vec::new();
    let mut ordered = Vec::new();
    let mut events = Vec::new();
    let mut priced = Vec::new();
    let mut releases = Vec::new();
    let mut vendor: Option<(String, String, String)> = None;
    let mut seen = BTreeSet::new();
    for (n, it) in x.items.iter().enumerate() {
        if !seen.insert(it.requisition.as_str()) {
            return Err(rule(&it.requisition, "requisition listed twice"));
        }
        let r = st.planning.requisitions.get(&it.requisition).ok_or_else(|| rule(&it.requisition, "unknown requisition"))?;
        let q = it.quantity.unwrap_or_else(|| r.open());
        if q <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        if q > r.open() {
            return Err(rule(&r.number, format!("quantity {q} above the open quantity {}", r.open())));
        }
        if cfg.planning.material(&r.material, &r.plant).is_some_and(|m| m.blocked.contains(&Blocked::Purchasing)) {
            return Err(rule(&r.material, "material blocked for purchasing"));
        }
        // Stock transfer and consignment are ordered without price.
        let priceless = matches!(r.kind, RequisitionKind::StockTransfer { .. } | RequisitionKind::Consignment);
        let sup = if priceless { vendor_only(cfg, st, x, r)? } else { supply(cfg, st, x, r)? };
        let this = (sup.vendor.clone(), sup.vendor_account.clone(), sup.currency.clone());
        match &vendor {
            None => vendor = Some(this),
            Some(v) if *v != this => return Err(rule(&r.number, "one purchase order has one vendor and currency")),
            _ => {}
        }
        let item = u32::try_from((n + 1) * 10).map_err(|_| Rejection::Overflow)?;
        // Built from data so that order-line fields added by other areas keep their defaults.
        let line: OrderLine = serde_json::from_value(serde_json::json!({
            "item": item,
            "material": r.material,
            "plant": r.plant,
            "quantity": q,
            "price": sup.price,
            "delivery_date": r.delivery,
        }))
        .map_err(|e| Rejection::Internal(e.to_string()))?;
        let assignment = r.purchase.as_deref().and_then(|p| p.assignment.clone());
        let line = OrderLine { material: (!r.material.is_empty()).then(|| r.material.clone()), account_assignment: assignment.clone(), ..line };
        let line = special_line(cfg, r, line)?;
        // A contract release is a standard stock line of plant stock.
        let contract = sup.contract.filter(|_| matches!(r.kind, RequisitionKind::Standard) && r.segment.is_plant());
        if let Some((a, ai)) = contract {
            releases.push(Release { item, agreement: a, agreement_item: ai });
        } else if !cfg.planning.source_price_only
            && !priceless
            && !r.material.is_empty()
            && crate::purchasing::price_record(cfg, &sup.vendor, &r.material, &line.plant, &sup.currency, x.date).is_some()
        {
            priced.push(item);
        }
        // A requisition of a production order: its operation or non-stock item is ordered.
        if let Some(o) = assignment.as_ref().and_then(|a| a.object.as_ref()).filter(|o| st.planning.orders.contains_key(*o)) {
            match r.purchase.as_deref().and_then(|p| p.operation) {
                Some(op) => events.push(order::ProductionEvent::ExternalOrdered { order: o.clone(), operation: op, po: x.po.clone() }),
                None if st.planning.orders.get(o).is_some_and(|p| p.non_stock.contains_key(&r.material)) => {
                    events.push(order::ProductionEvent::NonStockOrdered { order: o.clone(), material: r.material.clone(), po: x.po.clone() })
                }
                None => {}
            }
        }
        lines.push(line);
        ordered.push((r.number.clone(), q));
    }
    let Some((vendor, vendor_account, currency)) = vendor else { return Err(Rejection::TooFewLines) };
    let po = PurchaseOrder { po: x.po.clone(), date: x.date, vendor, vendor_account, currency, fixed_rate: None, terms: None, validity: None, lines };
    let mut d = if priced.is_empty() && releases.is_empty() {
        crate::po_receipt::purchase_order(cfg, st, &po)?
    } else {
        crate::purchasing::build(cfg, st, &PurchasingRequest::Order(Box::new(PricedOrder { order: po, priced, releases })))?
    };
    d.text = format!("Purchase order {} from requisitions", x.po);
    d.planning = Some(Box::new(PlanningRecord { ordered, production: events, next: st.planning.next, ..Default::default() }));
    Ok(d)
}
