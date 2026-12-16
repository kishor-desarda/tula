//! Production orders and product costing (B31-B41, B45, B46): standard cost estimate (mark,
//! release as a standard price change), production order with planned cost per unit,
//! component issue and return, activity confirmation with activity prices (scrap, yield,
//! backflush), overhead by overhead sheet, goods receipt of the product at standard (or
//! planned cost for moving-price products), work in process at period end and its
//! cancellation, variance calculation by category and settlement to price differences.

use super::*;
use crate::engine::{determine, determine_mod, material, mul, round_to, standard_price};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionSettings {
    /// Movement type issuing components to an order (offsetting key = consumption).
    pub issue_movement: String,
    /// Movement type returning components from an order (receipt at the current price).
    pub return_movement: String,
    /// Movement type receiving the product from an order (offsetting key = factory output).
    pub receipt_movement: String,
    /// Work in process (balance sheet) and change in work in process (P&L).
    pub wip_account: String,
    pub wip_change_account: String,
    /// Over-delivery tolerance in percent of the order quantity.
    #[serde(default)]
    pub overdelivery_pct: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomItem {
    pub material: String,
    /// Quantity per unit of the product.
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub cost_center: String,
    pub activity: String,
    /// Activity quantity per unit of the product.
    pub quantity: Decimal,
}

/// Bill of material and routing of a product in a plant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductStructure {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub components: Vec<BomItem>,
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub costing_sheet: Option<String>,
}

/// One planned input per unit of the product.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostItem {
    pub resource: Resource,
    /// Cost type the input is posted with.
    pub element: String,
    pub quantity: Decimal,
    pub price: Decimal,
}

impl CostItem {
    pub fn value(&self) -> Decimal {
        self.quantity * self.price
    }
}

/// A cost estimate per unit of a product (B45).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    pub material: String,
    pub plant: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub items: Vec<CostItem>,
    /// Overhead per unit (overhead sheet).
    #[serde(default)]
    pub overhead: Decimal,
    /// Cost per unit, rounded to company currency: the standard price on release.
    pub price: Decimal,
    /// Cost components: material, activity:<type>, overhead.
    pub components: BTreeMap<String, Decimal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EstimateAction {
    /// Calculate and mark the estimate for the period (future standard price).
    Mark,
    /// Release the marked estimate: standard price change with stock revaluation (B46).
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostEstimate {
    pub material: String,
    pub plant: String,
    pub date: Date,
    pub action: EstimateAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionOrderCreate {
    pub order: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub date: Date,
    #[serde(default)]
    pub costing_sheet: Option<String>,
    #[serde(default)]
    pub profit_center: Option<String>,
    /// Planned inputs per unit; empty = the released cost estimate of the product.
    #[serde(default)]
    pub plan: Vec<CostItem>,
    #[serde(default)]
    pub plan_overhead: Decimal,
}

/// A production order (B31) as recorded at creation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionOrder {
    pub order: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    #[serde(default)]
    pub costing_sheet: Option<String>,
    #[serde(default)]
    pub profit_center: Option<String>,
    pub plan: Vec<CostItem>,
    #[serde(default)]
    pub overhead: Decimal,
    /// Planned (standard) cost per unit.
    pub standard: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentMovement {
    pub order: String,
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedActivity {
    pub cost_center: String,
    pub activity: String,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backflush {
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirmation {
    pub order: String,
    pub date: Date,
    #[serde(default)]
    pub activities: Vec<ConfirmedActivity>,
    #[serde(default)]
    pub yield_quantity: Decimal,
    #[serde(default)]
    pub scrap: Decimal,
    #[serde(default)]
    pub final_confirmation: bool,
    /// Components issued with the confirmation.
    #[serde(default)]
    pub backflush: Vec<Backflush>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverheadRun {
    pub object: Obj,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderReceipt {
    pub order: String,
    pub date: Date,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WipRun {
    pub order: String,
    pub date: Date,
}

/// Variance categories of a production order (B40).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum VarianceCategory {
    /// Actual quantity at actual minus planned price.
    InputPrice,
    /// Actual minus target quantity at planned price.
    InputQuantity,
    /// Input used that was not planned, or planned input not used.
    ResourceUsage,
    /// Inputs without a resource (overhead, other primary costs) against their plan.
    RemainingInput,
    /// Planned cost of the scrap reported.
    Scrap,
    /// Target credit of the delivered quantity minus the actual credit of the receipts.
    OutputPrice,
    /// Rounding and anything not explained above.
    Remaining,
    /// Planned lot-size independent (setup) cost not spread over the quantity actually made
    /// (by default; off with `co.variance_split = Some(false)`).
    LotSize,
    /// Planned cost per unit of the order against the product's standard price (by default; off
    /// with `co.variance_split = Some(false)`).
    MixedPrice,
}

pub(crate) fn settings(cfg: &Config) -> R<&ProductionSettings> {
    cfg.controlling.production.as_ref().ok_or_else(|| err(ControllingRejection::NotConfigured("production settings")))
}

pub(crate) fn prod<'a>(st: &'a State, o: &str) -> R<&'a state::ProdState> {
    st.controlling.production.get(o).ok_or_else(|| err(ControllingRejection::Unknown { what: "production order", id: o.to_string() }))
}

fn movement_type<'a>(cfg: &'a Config, id: &str) -> R<&'a MovementType> {
    cfg.movement_types.get(id).ok_or_else(|| Rejection::UnknownMovementType(id.to_string()))
}

/// Cost type of a component: the offsetting account of the issue movement.
pub(crate) fn component_element(cfg: &Config, mat: &str, plant: &str) -> R<String> {
    let s = settings(cfg)?;
    let mt = movement_type(cfg, &s.issue_movement)?;
    let class = crate::valuation::class_for(cfg, mat, Some(plant))?;
    determine_mod(cfg, AutoKey::Offsetting, Some(&class), mt.modifier.as_deref())
}

/// Account crediting the order for receipts and variance settlement (factory output).
pub(crate) fn output_account(cfg: &Config, mat: &str, plant: &str) -> R<String> {
    let s = settings(cfg)?;
    let mt = movement_type(cfg, &s.receipt_movement)?;
    let class = crate::valuation::class_for(cfg, mat, Some(plant))?;
    determine_mod(cfg, AutoKey::Offsetting, Some(&class), mt.modifier.as_deref())
}

/// Price of a component for the estimate: its own estimate of the period (roll-up), else its
/// standard price, else its moving average price.
pub(crate) fn component_price(cfg: &Config, st: &State, mat: &str, plant: &str, fy: i32, period: u32) -> R<Decimal> {
    if let Some(e) = st.controlling.estimates.get(&(mat.to_string(), plant.to_string())).and_then(|e| e.marked.as_ref()) {
        if (e.fiscal_year, e.period) == (fy, period) {
            return Ok(e.price);
        }
    }
    if let Some(p) = standard_price(cfg, st, mat, plant)? {
        return Ok(p);
    }
    let have = st.stock_of(mat, plant);
    if have.quantity > Decimal::ZERO {
        return Ok((have.local / have.quantity).round_dp(4));
    }
    // Split valuation (batches, valuation types): the stock is kept per valuation type, the
    // plant's own record is empty; the price is the plant-level summary over its valuation
    // types, as the reference's valuation header (MAT-096, PLN-106).
    if !plant.contains(['#', '|']) {
        let sum = crate::valuation::summary(st, mat, plant);
        if sum.quantity > Decimal::ZERO {
            return Ok((sum.local / sum.quantity).round_dp(4));
        }
    }
    Err(err(ControllingRejection::NoPrice(mat.to_string())))
}

fn overhead_of(cfg: &Config, sheet: Option<&String>, items: &[CostItem]) -> R<Decimal> {
    let Some(id) = sheet else { return Ok(Decimal::ZERO) };
    let cs = costing_sheet(cfg, id)?;
    let mut oh = Decimal::ZERO;
    for row in &cs.rows {
        let base: Decimal = items.iter().filter(|i| row.base.contains(&i.element)).map(CostItem::value).sum();
        oh += base * row.percent / Decimal::ONE_HUNDRED;
    }
    Ok(oh)
}

pub(crate) fn cost_estimate(cfg: &Config, st: &State, e: &CostEstimate) -> R<Draft> {
    let m = material(cfg, &e.material)?;
    let (fy, period) = fiscal(cfg, e.date)?;
    let key = (e.material.clone(), e.plant.clone());
    let es = st.controlling.estimates.get(&key);
    if es.is_some_and(|x| x.released_in.contains(&(fy, period))) {
        return Err(err(ControllingRejection::AlreadyReleased(e.material.clone())));
    }
    match e.action {
        EstimateAction::Mark => {
            // The quantity structure: the planning master data of the material when it has
            // any (bill of material, routing, procurement), else the typed product structure.
            let (items, external, sheet) = match crate::planning::costing::estimate(cfg, st, &e.material, &e.plant, e.date)? {
                Some(x) => x,
                None => {
                    let s = cfg
                        .controlling
                        .structures
                        .iter()
                        .find(|s| s.material == e.material && s.plant == e.plant)
                        .ok_or_else(|| err(ControllingRejection::Unknown { what: "bill of material and routing", id: e.material.clone() }))?;
                    let mut items = Vec::new();
                    for c in &s.components {
                        let price = component_price(cfg, st, &c.material, &e.plant, fy, period)?;
                        items.push(CostItem {
                            resource: Resource::Material(c.material.clone()),
                            element: component_element(cfg, &c.material, &e.plant)?,
                            quantity: c.quantity,
                            price,
                        });
                    }
                    for op in &s.operations {
                        check_cost_center(cfg, &op.cost_center)?;
                        let at = activity_type(cfg, &op.activity)?;
                        let price = activity_price(cfg, &op.cost_center, &op.activity, fy)?;
                        items.push(CostItem {
                            resource: Resource::Activity { cost_center: op.cost_center.clone(), activity: op.activity.clone() },
                            element: at.element.clone(),
                            quantity: op.quantity,
                            price,
                        });
                    }
                    (items, Decimal::ZERO, s.costing_sheet.clone())
                }
            };
            let mut components: BTreeMap<String, Decimal> = BTreeMap::new();
            for it in &items {
                let key = match &it.resource {
                    Resource::Material(_) => "material".to_string(),
                    Resource::Activity { activity, .. } => format!("activity:{activity}"),
                };
                *components.entry(key).or_default() += it.value();
            }
            let mut overhead = overhead_of(cfg, sheet.as_ref(), &items)?;
            if !overhead.is_zero() {
                components.insert("overhead".to_string(), overhead);
            }
            // External processing (no resource of its own) is planned as remaining input.
            if !external.is_zero() {
                components.insert("external".to_string(), external);
                overhead += external;
            }
            let raw: Decimal = items.iter().map(CostItem::value).sum::<Decimal>() + overhead;
            let price = round_to(raw, dl(cfg)?);
            if price <= Decimal::ZERO {
                return Err(err(ControllingRejection::NoPrice(e.material.clone())));
            }
            let est = Estimate { material: e.material.clone(), plant: e.plant.clone(), fiscal_year: fy, period, items, overhead, price, components };
            let mut rec = ControllingRecord::new(ControllingKind::CostEstimate);
            rec.events.push(ControllingEvent::Estimate(Box::new(est)));
            draft(cfg, e.date, format!("Cost estimate {} {} marked: {price}", e.material, e.plant), rec)
        }
        EstimateAction::Release => {
            if m.price_control != PriceControl::Standard {
                return Err(err(ControllingRejection::NotStandardPrice(e.material.clone())));
            }
            let est = es
                .and_then(|x| x.marked.as_ref())
                .filter(|x| (x.fiscal_year, x.period) == (fy, period))
                .ok_or_else(|| err(ControllingRejection::EstimateNotMarked(e.material.clone())))?;
            let pc = PriceChange { date: e.date, material: e.material.clone(), plant: e.plant.clone(), price: est.price };
            let mut d = crate::materials::price_change(cfg, st, &pc)?;
            let mut rec = ControllingRecord::new(ControllingKind::CostEstimate);
            rec.events.push(ControllingEvent::EstimateReleased {
                material: e.material.clone(),
                plant: e.plant.clone(),
                fiscal_year: fy,
                period,
                price: est.price,
            });
            d.controlling = Some(rec);
            Ok(d)
        }
    }
}

pub(crate) fn create(cfg: &Config, st: &State, p: &ProductionOrderCreate) -> R<Draft> {
    settings(cfg)?;
    let m = material(cfg, &p.material)?;
    if p.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if p.order.trim().is_empty() || st.controlling.production.contains_key(&p.order) || cfg.controlling.orders.contains_key(&p.order) {
        return Err(err(ControllingRejection::Invalid("order number missing or already used")));
    }
    let structure = cfg.controlling.structures.iter().find(|s| s.material == p.material && s.plant == p.plant);
    let sheet = p.costing_sheet.clone().or_else(|| structure.and_then(|s| s.costing_sheet.clone()));
    if let Some(s) = &sheet {
        costing_sheet(cfg, s)?;
    }
    let (plan, overhead) = if p.plan.is_empty() {
        let est = st
            .controlling
            .estimates
            .get(&(p.material.clone(), p.plant.clone()))
            .and_then(|e| e.released.as_ref())
            .ok_or_else(|| err(ControllingRejection::NoCostEstimate(p.material.clone())))?;
        (est.items.clone(), est.overhead)
    } else {
        (p.plan.clone(), p.plan_overhead)
    };
    let raw: Decimal = plan.iter().map(CostItem::value).sum::<Decimal>() + overhead;
    // A standard-price product is planned at its standard price.
    let standard = match standard_price(cfg, st, &p.material, &p.plant)? {
        Some(s) if m.price_control == PriceControl::Standard => s,
        _ => round_to(raw, dl(cfg)?),
    };
    let po = ProductionOrder {
        order: p.order.clone(),
        material: p.material.clone(),
        plant: p.plant.clone(),
        quantity: p.quantity,
        costing_sheet: sheet,
        profit_center: p.profit_center.clone(),
        plan,
        overhead,
        standard,
    };
    let mut rec = ControllingRecord::new(ControllingKind::ProductionOrder);
    rec.events.push(ControllingEvent::ProductionOrder(Box::new(po)));
    draft(cfg, p.date, format!("Production order {} {} x {}", p.order, p.material, p.quantity), rec)
}

pub(crate) fn goods_movement(mt: &str, date: Date, mat: &str, plant: &str, q: Decimal, value: Option<Decimal>) -> GoodsMovement {
    GoodsMovement {
        movement_type: mt.to_string(),
        date,
        material: mat.to_string(),
        plant: plant.to_string(),
        quantity: q,
        value,
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }
}

/// Goods movement for the order: the offsetting line carries the order.
pub(crate) fn order_movement(cfg: &Config, st: &State, order: &str, gm: &GoodsMovement) -> R<Draft> {
    let mut d = crate::materials::movement(cfg, st, gm)?;
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
        l.controlling = Some(ControllingAssign::order(order));
    }
    Ok(d)
}

/// Component issue to (or return from) a production order (B32, B33).
pub(crate) fn issue(cfg: &Config, st: &State, m: &ComponentMovement, ret: bool) -> R<Draft> {
    prod(st, &m.order)?;
    let s = settings(cfg)?;
    let mt = if ret { &s.return_movement } else { &s.issue_movement };
    let mut d = order_movement(cfg, st, &m.order, &goods_movement(mt, m.date, &m.material, &m.plant, m.quantity, None))?;
    d.text = format!("{} {} {} x {} order {}", if ret { "Return" } else { "Issue" }, m.material, m.plant, m.quantity, m.order);
    d.controlling = Some(ControllingRecord::new(ControllingKind::Movement));
    Ok(d)
}

/// Activity confirmation (B34, B39): hours x plan activity price debit the order and credit
/// the producing cost centre; scrap and yield are recorded; components may be backflushed.
pub(crate) fn confirm(cfg: &Config, st: &State, c: &Confirmation) -> R<Draft> {
    let p = prod(st, &c.order)?;
    let s = settings(cfg)?;
    if c.yield_quantity < Decimal::ZERO || c.scrap < Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let (fy, _) = fiscal(cfg, c.date)?;
    let dt = doc_type(cfg)?;
    let mut rec = ControllingRecord::new(ControllingKind::Confirmation);
    let mut lines = Vec::new();
    let order = Obj::order(&c.order);
    for a in &c.activities {
        if a.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("activity quantity"));
        }
        check_cost_center(cfg, &a.cost_center)?;
        let at = activity_type(cfg, &a.activity)?;
        let price = activity_price(cfg, &a.cost_center, &a.activity, fy)?;
        let l = round_to(mul(a.quantity, price)?, dl(cfg)?);
        let g = group_of(cfg, &dt, l, c.date)?;
        let res = Resource::Activity { cost_center: a.cost_center.clone(), activity: a.activity.clone() };
        let sender = Obj::cc(&a.cost_center);
        let mut dr = ControllingEntry::new(order.clone(), &at.element, l, g);
        dr.quantity = a.quantity;
        dr.resource = Some(res.clone());
        dr.partner = Some(sender.clone());
        let mut cr = ControllingEntry::new(sender.clone(), &at.element, -l, -g);
        cr.quantity = -a.quantity;
        cr.resource = Some(res);
        cr.partner = Some(order.clone());
        rec.entries.push(dr);
        rec.entries.push(cr);
        lines.extend(alloc::crossing(cfg, st, c.date, ControllingKind::Confirmation, &sender, &order, &at.element, (l, g))?);
    }
    let mut stock = Vec::new();
    for b in &c.backflush {
        let d = order_movement(cfg, st, &c.order, &goods_movement(&s.issue_movement, c.date, &b.material, &b.plant, b.quantity, None))?;
        lines.extend(d.lines);
        stock.extend(d.stock);
    }
    if rec.entries.is_empty() && lines.is_empty() && c.yield_quantity.is_zero() && c.scrap.is_zero() && !c.final_confirmation {
        return Err(err(ControllingRejection::NothingToPost));
    }
    rec.events.push(ControllingEvent::Confirmed {
        order: c.order.clone(),
        yield_quantity: c.yield_quantity,
        scrap: c.scrap,
        final_confirmation: c.final_confirmation,
    });
    let mut d = draft(cfg, c.date, format!("Confirmation order {} {}", c.order, p.order.material), rec)?;
    d.material_movement = !stock.is_empty();
    d.lines = lines;
    d.stock = stock;
    Ok(d)
}

/// Overhead by overhead sheet (B23, B37) on an order, production order or project element: the
/// surcharge on the cumulative base minus what was charged before; credit the cost centre.
pub(crate) fn overhead(cfg: &Config, st: &State, o: &OverheadRun) -> R<Draft> {
    let sheet = match &o.object {
        Obj::Order(id) => match st.controlling.production.get(id) {
            Some(p) => p.order.costing_sheet.clone(),
            None => order_master_any(cfg, st, id)?.costing_sheet.clone(),
        },
        Obj::Wbs(w) => wbs_master(cfg, w)?.costing_sheet.clone(),
        _ => None,
    }
    .ok_or_else(|| err(ControllingRejection::NotConfigured("overhead sheet of the object")))?;
    let cs = costing_sheet(cfg, &sheet)?;
    let (fy, period) = fiscal(cfg, o.date)?;
    let dt = doc_type(cfg)?;
    let dl = dl(cfg)?;
    let by_el = st.controlling.by_element(&o.object, Some((fy, period)));
    let mut targets: BTreeMap<&str, (Decimal, &str)> = BTreeMap::new();
    for row in &cs.rows {
        check_cost_center(cfg, &row.credit)?;
        let base: Decimal = row.base.iter().filter_map(|e| by_el.get(e)).map(|v| v.local).sum();
        let t = targets.entry(row.element.as_str()).or_insert((Decimal::ZERO, row.credit.as_str()));
        t.0 += base * row.percent / Decimal::ONE_HUNDRED;
    }
    let mut rec = ControllingRecord::new(ControllingKind::Overhead);
    let mut lines = Vec::new();
    for (el, (target, credit)) in targets {
        let posted = by_el.get(el).map(|v| v.local).unwrap_or_default();
        let delta = round_to(target, dl) - posted;
        if delta.is_zero() {
            continue;
        }
        let g = group_of(cfg, &dt, delta, o.date)?;
        let sender = Obj::cc(credit);
        let mut dr = ControllingEntry::new(o.object.clone(), el, delta, g);
        dr.partner = Some(sender.clone());
        let mut cr = ControllingEntry::new(sender.clone(), el, -delta, -g);
        cr.partner = Some(o.object.clone());
        rec.entries.push(dr);
        rec.entries.push(cr);
        lines.extend(alloc::crossing(cfg, st, o.date, ControllingKind::Overhead, &sender, &o.object, el, (delta, g))?);
    }
    if rec.entries.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let mut d = draft(cfg, o.date, format!("Overhead {:?} {fy}/{period}", o.object), rec)?;
    d.lines = lines;
    Ok(d)
}

/// Goods receipt of the product from the order (B35, B36): standard price, else the planned
/// cost per unit; the factory output line credits the order.
pub(crate) fn receipt(cfg: &Config, st: &State, r: &OrderReceipt) -> R<Draft> {
    let p = prod(st, &r.order)?;
    let s = settings(cfg)?;
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let open = p.order.quantity + p.order.quantity * s.overdelivery_pct / Decimal::ONE_HUNDRED - p.delivered;
    if r.quantity > open {
        return Err(err(ControllingRejection::OverDelivery { order: r.order.clone(), open }));
    }
    let po = &p.order;
    let value = match standard_price(cfg, st, &po.material, &po.plant)? {
        Some(_) => None,
        None => Some(round_to(mul(po.standard, r.quantity)?, dl(cfg)?)),
    };
    let mut d = order_movement(cfg, st, &r.order, &goods_movement(&s.receipt_movement, r.date, &po.material, &po.plant, r.quantity, value))?;
    let off = d.lines.iter().find(|l| l.role == LineRole::Offsetting).ok_or_else(|| Rejection::Internal("receipt without offsetting line".into()))?;
    let mut rec = ControllingRecord::new(ControllingKind::Movement);
    rec.events.push(ControllingEvent::Delivered { order: r.order.clone(), quantity: r.quantity, local: -off.local, group: -off.group });
    d.text = format!("Receipt from order {} {} x {}", r.order, po.material, r.quantity);
    d.controlling = Some(rec);
    Ok(d)
}

pub(crate) fn delivered(p: &state::ProdState, st: &State) -> bool {
    p.delivered >= p.order.quantity
        || matches!(st.controlling.status_of(&Obj::order(&p.order.order)).status, Status::TechnicallyComplete | Status::Closed)
}

/// Work in process at period end (B38): for an order not yet delivered, the debit balance at
/// actual cost; once delivered or technically complete, the WIP is cancelled. Posts the
/// difference to what was posted before.
pub(crate) fn wip(cfg: &Config, st: &State, w: &WipRun) -> R<Draft> {
    let p = prod(st, &w.order)?;
    let s = settings(cfg)?;
    let (fy, period) = fiscal(cfg, w.date)?;
    let obj = Obj::order(&w.order);
    let target = if delivered(p, st) {
        Val::default()
    } else {
        let b = st.controlling.balance(&obj, Some((fy, period)));
        if b.local > Decimal::ZERO {
            b
        } else {
            Val::default()
        }
    };
    let cur = st.controlling.wip.get(&obj).copied().unwrap_or_default();
    let (l, g) = (target.local - cur.local, target.group - cur.group);
    if l.is_zero() && g.is_zero() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let mut rec = ControllingRecord::new(ControllingKind::Wip);
    rec.events.push(ControllingEvent::Wip { object: obj, account: s.wip_account.clone(), local: l, group: g });
    let mut d = draft(cfg, w.date, format!("Work in process order {} {fy}/{period}", w.order), rec)?;
    d.lines = vec![ledger_line(&s.wip_account, l, g, None), ledger_line(&s.wip_change_account, -l, -g, None)];
    Ok(d)
}

/// Variances of a production order by category (B40), cumulative: they explain the order's
/// total variance (actual input minus the credit of the receipts).
pub fn variances(cfg: &Config, st: &State, order: &str) -> R<BTreeMap<VarianceCategory, Decimal>> {
    let p = prod(st, order)?;
    let dl = dl(cfg)?;
    let obj = Obj::order(order);
    let bal = st.controlling.balance(&obj, None);
    let total = bal.local + p.settled.local;
    let input = total + p.received.local;
    let (qd, scrap) = (p.delivered, p.scrap);
    let qt = qd + scrap;
    let mut v: BTreeMap<VarianceCategory, Decimal> = BTreeMap::new();
    let mut add = |c: VarianceCategory, x: Decimal| *v.entry(c).or_default() += x;
    let actual: BTreeMap<&Resource, Val> = st.controlling.resources.iter().filter(|((o, _), _)| o == order).map(|((_, r), x)| (r, *x)).collect();
    let planned: BTreeSet<&Resource> = p.order.plan.iter().map(|i| &i.resource).collect();
    for it in &p.order.plan {
        let target_q = it.quantity * qt;
        match actual.get(&it.resource) {
            Some(a) if !(a.quantity.is_zero() && a.local.is_zero()) => {
                add(VarianceCategory::InputPrice, a.local - round_to(a.quantity * it.price, dl));
                add(VarianceCategory::InputQuantity, round_to((a.quantity - target_q) * it.price, dl));
            }
            _ => add(VarianceCategory::ResourceUsage, -round_to(target_q * it.price, dl)),
        }
    }
    for (r, a) in &actual {
        if !planned.contains(r) {
            add(VarianceCategory::ResourceUsage, a.local);
        }
    }
    let with_resource: Decimal = actual.values().map(|a| a.local).sum();
    add(VarianceCategory::RemainingInput, input - with_resource - round_to(p.order.overhead * qt, dl));
    add(VarianceCategory::Scrap, round_to(scrap * p.order.standard, dl));
    add(VarianceCategory::OutputPrice, round_to(qd * p.order.standard, dl) - p.received.local);
    if cfg.controlling.variance_split.unwrap_or(true) {
        super::variance_split::split(st, order, p, qt, &actual, dl, &mut v);
    }
    let explained: Decimal = v.values().sum();
    *v.entry(VarianceCategory::Remaining).or_default() += total - explained;
    v.retain(|_, x| !x.is_zero());
    Ok(v)
}

/// Settlement of a production order (B41): work in process cancelled, the remaining balance
/// (the variance) to price differences (Dr price difference / Cr factory output with the
/// order), variance categories recorded. A moving-price product's stock takes its share by
/// coverage first (`valuation::variance_to_stock`).
/// `extra`: amounts of preliminary settlements this settlement reverses (AST-B66).
pub(crate) fn settle(cfg: &Config, st: &State, order: &str, r: &settle::Settle, extra: Val) -> R<Draft> {
    let p = prod(st, order)?;
    let s = settings(cfg)?;
    if !delivered(p, st) {
        return Err(err(ControllingRejection::NotDelivered(order.to_string())));
    }
    let obj = Obj::order(order);
    let (fy, period) = fiscal(cfg, r.date)?;
    if let Some(last) = st.controlling.last_settlement(&obj) {
        if (fy, period) < last {
            return Err(err(ControllingRejection::SettlementSequence { object: obj, last }));
        }
    }
    let mut bal = st.controlling.balance(&obj, Some((fy, period)));
    bal.local += extra.local;
    bal.group += extra.group;
    let wip = st.controlling.wip.get(&obj).copied().unwrap_or_default();
    if bal.local.is_zero() && bal.group.is_zero() && wip.local.is_zero() && wip.group.is_zero() {
        return Err(err(ControllingRejection::NothingToSettle(obj)));
    }
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    let mut lines = Vec::new();
    if !wip.local.is_zero() || !wip.group.is_zero() {
        lines.push(ledger_line(&s.wip_account, -wip.local, -wip.group, None));
        lines.push(ledger_line(&s.wip_change_account, wip.local, wip.group, None));
        rec.events.push(ControllingEvent::Wip { object: obj.clone(), account: s.wip_account.clone(), local: -wip.local, group: -wip.group });
    }
    let mut stock = Vec::new();
    if !bal.local.is_zero() || !bal.group.is_zero() {
        let (mat, plant) = (p.order.material.as_str(), p.order.plant.as_str());
        let class = crate::valuation::class_for(cfg, mat, Some(plant))?;
        // Moving-price product (MAT-109, #321): the stock takes the variance by coverage of the
        // delivered quantity, the rest goes to price differences; standard price: all to price
        // differences. Co-product orders are apportioned by planning and keep the latter.
        let b = crate::logistics::Amt { doc: bal.local, local: bal.local, group: bal.group };
        let to_stock = if co_product_order(st, order) {
            crate::logistics::Amt::default()
        } else {
            crate::valuation::variance_to_stock(cfg, st, mat, plant, b, p.delivered, &cfg.local_currency)?
        };
        if !to_stock.is_zero() {
            let mut sl = crate::valuation::stock_line(cfg, mat, plant, Decimal::ZERO, to_stock)?;
            sl.quantity = None;
            lines.push(sl);
            stock.push(crate::valuation::delta(mat, plant, Decimal::ZERO, to_stock));
        }
        let rest = b - to_stock;
        let mut pd = ledger_line(&determine(cfg, AutoKey::PriceDifference, Some(&class))?, rest.local, rest.group, None);
        pd.role = LineRole::PriceDifference;
        pd.material = Some(p.order.material.clone());
        pd.plant = Some(p.order.plant.clone());
        if cfg.controlling.market_derivation {
            pd.controlling = Some(ControllingAssign::market(&[("product", &p.order.material)]));
        }
        if !rest.is_zero() || to_stock.is_zero() {
            lines.push(pd);
        }
        lines.push(ledger_line(
            &output_account(cfg, &p.order.material, &p.order.plant)?,
            -bal.local,
            -bal.group,
            Some(ControllingAssign::order(order)),
        ));
        rec.events.push(ControllingEvent::Settled { object: obj.clone(), full: true, local: bal.local, group: bal.group });
    } else {
        rec.events.push(ControllingEvent::Settled { object: obj.clone(), full: true, local: Decimal::ZERO, group: Decimal::ZERO });
    }
    let now = variances(cfg, st, order)?;
    for (c, x) in &now {
        let before = st.controlling.variances.get(&(order.to_string(), *c)).copied().unwrap_or_default();
        if *x != before {
            rec.events.push(ControllingEvent::Variance { order: order.to_string(), category: *c, local: *x - before });
        }
    }
    // Categories no longer present are taken back to zero.
    for ((o, c), before) in &st.controlling.variances {
        if o == order && !now.contains_key(c) {
            rec.events.push(ControllingEvent::Variance { order: order.to_string(), category: *c, local: -*before });
        }
    }
    let mut d = draft(cfg, r.date, format!("Settlement of production order {order} {fy}/{period}"), rec)?;
    d.lines = lines;
    d.material_movement = !stock.is_empty();
    d.stock = stock;
    Ok(d)
}

/// An order of the planning module with co-products: its variance is apportioned over the
/// outputs there.
fn co_product_order(st: &State, order: &str) -> bool {
    st.planning.orders.get(order).is_some_and(|p| p.outputs.iter().any(|o| o.co_product))
}
