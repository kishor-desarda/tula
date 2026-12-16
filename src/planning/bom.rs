//! Bill of material and routing selection and explosion (PLN-011, PLN-020…PLN-036,
//! PLN-040…PLN-046). Pure functions of the configuration.
//!
//! Quantities of an item for an order of `yield` units with assembly scrap `s` %:
//! * total = yield + scrap, scrap = yield x s / 100 rounded up (the order's total quantity);
//! * item = quantity x total / base (net scrap: x yield / base; fixed quantity: quantity);
//! * net scrap items: x (1 + operation scrap / 100); then x (1 + component scrap / 100);
//! * alternative items: x usage probability / 100; variable-size items: quantity = pieces x
//!   the product of the sizes;
//! * rounded up to three decimals; negative items are outputs (co- and by-products);
//! * phantom items are replaced by their own components (quantities multiplied through).

use super::*;

/// What the explosion is for: decides which status flag and usage count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Planning,
    Production,
    Costing,
}

/// Kind of a component requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentKind {
    /// Reserved and issued from stock; planned.
    Stock,
    /// Bought for the order; not planned against stock.
    NonStock,
    /// Bulk material: not reserved, not planned per order.
    Bulk,
    /// Provided by customer or vendor: not issued from own stock, not costed, not planned.
    Provided,
}

/// One component requirement of an explosion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentReq {
    /// Item number in the list it comes from; phantoms passed through are listed in `via`.
    pub item: u32,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub kind: ComponentKind,
    #[serde(default)]
    pub operation: Option<u32>,
    #[serde(default)]
    pub lead_offset_days: i32,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub backflush: bool,
    /// Share relevant for costing in percent.
    pub cost_pct: Decimal,
    /// Item-level special procurement.
    #[serde(default)]
    pub special: Option<String>,
    /// Phantom assemblies passed through (outermost first).
    #[serde(default)]
    pub via: Vec<String>,
}

/// A co-product or by-product of an explosion (positive quantity).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputReq {
    pub item: u32,
    pub material: String,
    pub quantity: Decimal,
    pub co_product: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explosion {
    pub material: String,
    pub plant: String,
    /// Alternative of the list used (none: the material has no list, e.g. raw material).
    pub alternative: Option<u32>,
    /// Order-specific list of the segment used.
    pub order_bom: bool,
    pub yield_quantity: Decimal,
    pub scrap: Decimal,
    pub components: Vec<ComponentReq>,
    pub outputs: Vec<OutputReq>,
}

impl Explosion {
    pub fn total(&self) -> Decimal {
        self.yield_quantity + self.scrap
    }
}

fn status_ok(b: &Bom, purpose: Purpose) -> bool {
    match purpose {
        Purpose::Planning => b.status.planning,
        Purpose::Production => b.status.production,
        Purpose::Costing => b.status.costing,
    }
}

/// The production version valid on the date for the quantity (lowest version id).
pub fn version<'a>(cfg: &'a Config, material: &str, plant: &str, quantity: Decimal, date: Date) -> Option<&'a ProductionVersion> {
    cfg.planning
        .versions
        .iter()
        .filter(|v| v.material == material && v.plant == plant && within(date, v.valid_from, v.valid_to) && in_lot(quantity, v.lot_from, v.lot_to))
        .min_by(|a, b| a.version.cmp(&b.version))
}

/// Bill of material for a material, quantity and date (PLN-011, PLN-020…PLN-023, PLN-032).
pub fn select_bom<'a>(
    cfg: &'a Config,
    material: &str,
    plant: &str,
    quantity: Decimal,
    date: Date,
    segment: &Segment,
    purpose: Purpose,
) -> Option<&'a Bom> {
    let p = &cfg.planning;
    let candidates = |b: &&Bom| b.material == material && b.plant == plant && status_ok(b, purpose) && within(date, b.valid_from, b.valid_to);
    // An order-specific list of the segment comes first.
    if !segment.is_plant() {
        if let Some(b) = p.boms.iter().filter(candidates).filter(|b| b.segment.as_ref() == Some(segment)).min_by_key(|b| b.alternative) {
            return Some(b);
        }
    }
    let mut usages = p.usages();
    if purpose == Purpose::Costing {
        usages.insert(0, BomUsage::Costing);
    }
    let method = p.material(material, plant).map(|m| m.selection).unwrap_or_default();
    let wanted_alt = match method {
        Selection::ProductionVersion => Some(version(cfg, material, plant, quantity, date)?.bom_alternative),
        _ => None,
    };
    for u in usages {
        let best = p
            .boms
            .iter()
            .filter(candidates)
            .filter(|b| b.segment.is_none() && b.usage == u)
            .filter(|b| match (method, wanted_alt) {
                (_, Some(a)) => b.alternative == a,
                (Selection::OrderQuantity, None) => in_lot(quantity, b.lot_from, b.lot_to),
                _ => true,
            })
            .min_by_key(|b| b.alternative);
        if best.is_some() {
            return best;
        }
    }
    None
}

/// Routing for a material, quantity and date (PLN-042).
pub fn select_routing<'a>(cfg: &'a Config, material: &str, plant: &str, quantity: Decimal, date: Date) -> Option<&'a Routing> {
    let p = &cfg.planning;
    let method = p.material(material, plant).map(|m| m.selection).unwrap_or_default();
    let wanted_alt = match method {
        Selection::ProductionVersion => Some(version(cfg, material, plant, quantity, date)?.routing_alternative),
        _ => None,
    };
    p.routings
        .iter()
        .filter(|r| r.material == material && r.plant == plant && within(date, r.valid_from, r.valid_to))
        .filter(|r| match (method, wanted_alt) {
            (_, Some(a)) => r.alternative == a,
            (Selection::OrderQuantity, None) => in_lot(quantity, r.lot_from, r.lot_to),
            _ => true,
        })
        .min_by_key(|r| r.alternative)
}

/// The total (yield + assembly scrap) of an order for a yield.
pub fn assembly_scrap(cfg: &Config, material: &str, plant: &str, yield_quantity: Decimal) -> Decimal {
    let s = cfg.planning.material(material, plant).map(|m| m.assembly_scrap_pct).unwrap_or_default();
    if s.is_zero() {
        Decimal::ZERO
    } else {
        round_up(pct(yield_quantity, s))
    }
}

fn item_phantom(cfg: &Config, i: &BomItem, plant: &str) -> bool {
    if i.phantom {
        return true;
    }
    if let Some(k) = &i.special {
        return matches!(cfg.planning.special_procurement.get(k).map(|s| &s.kind), Some(SpecialKind::Phantom));
    }
    cfg.planning.is_phantom(&i.component, plant)
}

fn item_quantity(i: &BomItem) -> Decimal {
    match &i.category {
        ItemCategory::VariableSize { pieces, sizes } => sizes.iter().fold(*pieces, |a, s| a * *s),
        _ => i.quantity,
    }
}

/// Explode one level of the bill of material of `material` for a yield (phantoms passed
/// through, outputs separated).
pub fn explode(cfg: &Config, material: &str, plant: &str, yield_quantity: Decimal, date: Date, segment: &Segment, purpose: Purpose) -> R<Explosion> {
    if yield_quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let scrap = assembly_scrap(cfg, material, plant, yield_quantity);
    let total = yield_quantity + scrap;
    let mut e = Explosion {
        material: material.to_string(),
        plant: plant.to_string(),
        alternative: None,
        order_bom: false,
        yield_quantity,
        scrap,
        components: Vec::new(),
        outputs: Vec::new(),
    };
    let Some(b) = select_bom(cfg, material, plant, total, date, segment, purpose) else {
        return Ok(e);
    };
    e.alternative = Some(b.alternative);
    e.order_bom = b.segment.is_some();
    let mut path = vec![material.to_string()];
    items(cfg, b, plant, total, yield_quantity, date, segment, purpose, &mut path, &[], 0, None, &mut e)?;
    Ok(e)
}

#[allow(clippy::too_many_arguments)]
fn items(
    cfg: &Config,
    b: &Bom,
    plant: &str,
    total: Decimal,
    net: Decimal,
    date: Date,
    segment: &Segment,
    purpose: Purpose,
    path: &mut Vec<String>,
    via: &[String],
    offset: i32,
    operation: Option<u32>,
    e: &mut Explosion,
) -> R<()> {
    for i in b.items.iter().filter(|i| within(date, i.valid_from, i.valid_to)) {
        if matches!(i.category, ItemCategory::Text) {
            continue;
        }
        let per = item_quantity(i);
        let mut q = if i.fixed_quantity {
            per
        } else if i.net_scrap {
            per_base(per, net, b.base_quantity, &b.material)?
        } else {
            per_base(per, total, b.base_quantity, &b.material)?
        };
        if i.net_scrap && !i.operation_scrap_pct.is_zero() {
            q += pct(q, i.operation_scrap_pct);
        }
        if !i.scrap_pct.is_zero() {
            q += pct(q, i.scrap_pct);
        }
        if let Some(p) = i.probability_pct {
            q = pct(q, p);
        }
        if q.is_zero() {
            continue;
        }
        if q < Decimal::ZERO {
            e.outputs.push(OutputReq { item: i.item, material: i.component.clone(), quantity: round_up(-q), co_product: i.co_product });
            continue;
        }
        if item_phantom(cfg, i, plant) {
            if path.contains(&i.component) {
                return Err(rule(&i.component, "bill of material contains itself"));
            }
            let Some(pb) = select_bom(cfg, &i.component, plant, q, date, segment, purpose) else {
                return Err(rule(&i.component, "phantom assembly without a bill of material"));
            };
            path.push(i.component.clone());
            let mut v = via.to_vec();
            v.push(i.component.clone());
            let op = i.operation.or(operation);
            items(cfg, pb, plant, q, q, date, segment, purpose, path, &v, offset + i.lead_offset_days, op, e)?;
            path.pop();
            continue;
        }
        let kind = if i.provision != Provision::Own {
            ComponentKind::Provided
        } else if i.bulk {
            ComponentKind::Bulk
        } else if matches!(i.category, ItemCategory::NonStock) {
            ComponentKind::NonStock
        } else {
            ComponentKind::Stock
        };
        let cost_pct = if kind == ComponentKind::Provided { Decimal::ZERO } else { i.cost_pct };
        e.components.push(ComponentReq {
            item: i.item,
            material: i.component.clone(),
            plant: plant.to_string(),
            quantity: round_up(q),
            kind,
            operation: i.operation.or(operation),
            lead_offset_days: offset + i.lead_offset_days,
            storage_location: i.storage_location.clone(),
            backflush: i.backflush,
            cost_pct,
            special: i.special.clone(),
            via: via.to_vec(),
        });
    }
    Ok(())
}

/// One level of a multi-level explosion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelLine {
    pub level: u32,
    pub parent: String,
    pub component: ComponentReq,
}

/// Multi-level explosion (PLN-031): each in-house component that has a list is exploded for
/// its own quantity (with its own assembly scrap); external and phantom-free leaves stop.
pub fn explode_all(cfg: &Config, material: &str, plant: &str, yield_quantity: Decimal, date: Date, segment: &Segment) -> R<Vec<LevelLine>> {
    let mut out = Vec::new();
    let mut path = vec![material.to_string()];
    walk(cfg, material, plant, yield_quantity, date, segment, 1, &mut path, &mut out)?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    cfg: &Config,
    material: &str,
    plant: &str,
    q: Decimal,
    date: Date,
    segment: &Segment,
    level: u32,
    path: &mut Vec<String>,
    out: &mut Vec<LevelLine>,
) -> R<()> {
    let e = explode(cfg, material, plant, q, date, segment, Purpose::Planning)?;
    for c in e.components {
        let deeper = c.kind == ComponentKind::Stock && in_house(cfg, &c.material, plant);
        out.push(LevelLine { level, parent: material.to_string(), component: c.clone() });
        if deeper {
            if path.contains(&c.material) {
                return Err(rule(&c.material, "bill of material contains itself"));
            }
            path.push(c.material.clone());
            walk(cfg, &c.material, plant, c.quantity, date, segment, level + 1, path, out)?;
            path.pop();
        }
    }
    Ok(())
}

/// The material is produced in-house in the plant (procurement in-house or both, no
/// external special procurement).
pub fn in_house(cfg: &Config, material: &str, plant: &str) -> bool {
    let Some(m) = cfg.planning.material(material, plant) else { return false };
    let external_special = matches!(
        cfg.planning.special(material, plant),
        Some(SpecialKind::Subcontracting | SpecialKind::StockTransfer { .. } | SpecialKind::Consignment)
    );
    matches!(m.procurement, Procurement::InHouse | Procurement::Both) && !external_special
}

/// Low-level code of every material in a bill of material (0 = top): one more than the
/// deepest parent. A list that contains its own material, directly or below, is refused.
pub fn low_level_codes(cfg: &Config) -> R<BTreeMap<String, u32>> {
    let mut children: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for b in &cfg.planning.boms {
        let e = children.entry(b.material.as_str()).or_default();
        for i in &b.items {
            if i.quantity > Decimal::ZERO || matches!(i.category, ItemCategory::VariableSize { .. }) {
                e.insert(i.component.as_str());
            }
        }
    }
    let mut level: BTreeMap<String, u32> = BTreeMap::new();
    // Depth-first from every material; the code is the longest path from any root.
    fn visit<'a>(
        m: &'a str,
        depth: u32,
        children: &BTreeMap<&'a str, BTreeSet<&'a str>>,
        stack: &mut Vec<&'a str>,
        level: &mut BTreeMap<String, u32>,
    ) -> R<()> {
        if stack.contains(&m) {
            return Err(rule(m, "bill of material contains itself"));
        }
        let e = level.entry(m.to_string()).or_insert(0);
        if depth < *e && depth > 0 {
            return Ok(());
        }
        *e = (*e).max(depth);
        stack.push(m);
        if let Some(cs) = children.get(m) {
            for c in cs {
                visit(c, depth + 1, children, stack, level)?;
            }
        }
        stack.pop();
        Ok(())
    }
    let roots: Vec<&str> = children.keys().copied().collect();
    for r in roots {
        let mut stack = Vec::new();
        visit(r, 0, &children, &mut stack, &mut level)?;
    }
    Ok(level)
}

// ---------------------------------------------------------------- routing explosion

/// Activity quantity of an internal operation (PLN-044).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityReq {
    pub operation: u32,
    pub work_center: String,
    pub cost_center: String,
    pub activity: String,
    pub quantity: Decimal,
}

/// External processing of an operation (PLN-045).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalReq {
    pub operation: u32,
    pub vendor: String,
    pub quantity: Decimal,
    /// Price per `base_quantity`.
    pub price: Decimal,
    pub base_quantity: Decimal,
    pub currency: String,
    pub delivery_days: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingExplosion {
    pub alternative: Option<u32>,
    pub activities: Vec<ActivityReq>,
    pub external: Vec<ExternalReq>,
}

impl RoutingExplosion {
    /// Activity quantities summed by (cost centre, activity type).
    pub fn totals(&self) -> BTreeMap<(String, String), Decimal> {
        let mut t: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        for a in &self.activities {
            *t.entry((a.cost_center.clone(), a.activity.clone())).or_default() += a.quantity;
        }
        t
    }
}

/// Explode the routing for an order quantity (total incl. assembly scrap): per costing-
/// relevant operation, setup values once per lot, other values x quantity / base quantity
/// (the quantity less the operation scrap of the earlier operations);
/// alternative sequences are not costed. `costing_only` drops operations whose control key is
/// not costing-relevant.
pub fn activities(cfg: &Config, material: &str, plant: &str, quantity: Decimal, date: Date, costing_only: bool) -> R<RoutingExplosion> {
    let mut out = RoutingExplosion::default();
    let Some(r) = select_routing(cfg, material, plant, quantity, date) else {
        return Ok(out);
    };
    out.alternative = Some(r.alternative);
    let p = &cfg.planning;
    // Operation scrap (PLN-044): each operation works the quantity left after the scrap of the
    // operations before it.
    let mut left = quantity;
    for o in r.operations.iter().filter(|o| o.sequence != SequenceKind::Alternative) {
        let quantity = left;
        if !o.scrap_pct.is_zero() {
            if o.scrap_pct < Decimal::ZERO || o.scrap_pct >= Decimal::ONE_HUNDRED {
                return Err(rule(&r.material, format!("operation {}: scrap must lie from 0 to below 100 %", o.number)));
            }
            left -= pct(left, o.scrap_pct);
        }
        let key = p.control_keys.get(&o.control_key).ok_or_else(|| rule(&o.control_key, "unknown control key"))?;
        if costing_only && !key.costing {
            continue;
        }
        if key.external {
            let x = o.external.as_ref().ok_or_else(|| rule(&r.material, "external operation without processing data"))?;
            out.external.push(ExternalReq {
                operation: o.number,
                vendor: x.vendor.clone(),
                quantity,
                price: x.price,
                base_quantity: o.base_quantity,
                currency: x.currency.clone(),
                delivery_days: x.delivery_days,
            });
            continue;
        }
        let w = o.work_center.as_ref().ok_or_else(|| rule(&r.material, "operation without work centre"))?;
        let wc = p.work_centers.get(w).ok_or_else(|| rule(w, "unknown work centre"))?;
        let cc = wc.cost_center_on(date).to_string();
        for (v, def) in o.values.iter().zip(&wc.values) {
            if v.is_zero() {
                continue;
            }
            let q = if def.per_lot { *v } else { per_base(*v, quantity, o.base_quantity, &r.material)? };
            out.activities.push(ActivityReq {
                operation: o.number,
                work_center: w.clone(),
                cost_center: cc.clone(),
                activity: def.activity.clone(),
                quantity: round_up(q),
            });
        }
    }
    Ok(out)
}

/// Whether a component of an operation is backflushed: item flag, material "always", or
/// material "work centre decides" and the operation's work centre backflushes (PLN-009,
/// PLN-048).
pub fn backflushed(cfg: &Config, c: &ComponentReq, routing: Option<&Routing>) -> bool {
    if c.backflush {
        return true;
    }
    match cfg.planning.material(&c.material, &c.plant).map(|m| m.backflush).unwrap_or_default() {
        Backflush::Always => true,
        Backflush::No => false,
        Backflush::WorkCenter => {
            let wc = routing
                .and_then(|r| r.operations.iter().find(|o| Some(o.number) == c.operation))
                .and_then(|o| o.work_center.as_ref())
                .and_then(|w| cfg.planning.work_centers.get(w));
            wc.is_some_and(|w| w.backflush)
        }
    }
}
