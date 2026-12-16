//! Standard cost estimate from planning master data (PLN-001, PLN-003, PLN-012, PLN-029): the
//! quantity structure of a material's cost estimate is its planning data, not a separate
//! costing structure.
//!
//! * The costing special procurement key (else the planning key) decides the route: stock
//!   transfer is costed at the supplying plant's price, subcontracting as the provided
//!   components plus the subcontractor's price, a phantom is not costed on its own.
//! * In-house production (procurement in-house or both): the bill of material is exploded for
//!   the costing lot size (costing usage first, costing status), the routing gives the
//!   activities; the same cost plan as a production order (cost-relevant share of stock and
//!   non-stock items, bulk and provided items left out, setup spread over the lot, co- and
//!   by-products as negative inputs, external operations as remaining input).
//! * External procurement: the price of the fixed or only valid source.
//! * A material blocked for costing gets no estimate.
//! * By default (the reference behaviour); with `planning.costing_from_planning = Some(false)`
//!   the estimate keeps controlling's product structure. The overhead sheet is `planning.costing_sheet`, else
//!   the sheet of that product structure; it applies to estimates with a quantity structure
//!   (in-house, subcontracting), not to bought or transferred materials, whose overhead the
//!   parent's sheet carries.
//! * The costing lot size is required where the estimate explodes a structure.

use super::bom::{self, Purpose};
use super::order::{self, OrderOutput, OrderPlan};
use super::*;
use crate::controlling::production::{component_element, component_price};
use crate::controlling::{CostItem, Resource};

/// Cost items per unit, external processing per unit and the overhead sheet of an estimate.
pub(crate) type CostBasis = (Vec<CostItem>, Decimal, Option<String>);

/// The cost basis of the estimate of `material` in `plant`; `None` when the material has no
/// planning data in the plant.
pub(crate) fn estimate(cfg: &Config, st: &State, material: &str, plant: &str, date: Date) -> R<Option<CostBasis>> {
    if !cfg.planning.costing_from_planning.unwrap_or(true) {
        return Ok(None);
    }
    let Some(mp) = cfg.planning.material(material, plant) else { return Ok(None) };
    if mp.blocked.contains(&Blocked::Costing) {
        return Err(rule(material, "material blocked for costing"));
    }
    let (fy, period) = crate::engine::fiscal(cfg, date)?;
    let sheet = cfg
        .planning
        .costing_sheet
        .clone()
        .or_else(|| cfg.controlling.structures.iter().find(|s| s.material == material && s.plant == plant).and_then(|s| s.costing_sheet.clone()));
    let key = mp.costing_special.as_ref().or(mp.special.as_ref());
    let kind = key.and_then(|k| cfg.planning.special_procurement.get(k)).map(|s| &s.kind);
    let single = |price: Decimal| -> R<Vec<CostItem>> {
        Ok(vec![CostItem {
            resource: Resource::Material(material.to_string()),
            element: component_element(cfg, material, plant)?,
            quantity: Decimal::ONE,
            price,
        }])
    };
    match kind {
        Some(SpecialKind::Phantom) => return Err(rule(material, "a phantom assembly is costed with its parent")),
        Some(SpecialKind::StockTransfer { from_plant }) => {
            let price = component_price(cfg, st, material, from_plant, fy, period)?;
            return Ok(Some((single(price)?, Decimal::ZERO, None)));
        }
        Some(SpecialKind::Subcontracting) => {
            let lot = lot(mp)?;
            let e = bom::explode(cfg, material, plant, lot, date, &Segment::Plant, Purpose::Costing)?;
            let plan = plan_of(material, plant, lot, &e, Vec::new());
            let (items, _) = order::cost_plan(cfg, st, &plan, &e, date)?;
            let fee = source_price(cfg, material, plant, date)?;
            return Ok(Some((items, fee, sheet)));
        }
        // Produced in another plant: costed at that plant's price, like a transfer (PLN-002).
        Some(SpecialKind::ProductionInPlant { plant: producer }) => {
            let price = component_price(cfg, st, material, producer, fy, period)?;
            return Ok(Some((single(price)?, Decimal::ZERO, None)));
        }
        Some(SpecialKind::Consignment | SpecialKind::DirectProcurement) | None => {}
        // Keys that only steer how a requirement is planned: costed by procurement type.
        Some(SpecialKind::DirectProduction | SpecialKind::Withdrawal { .. }) => {}
    }
    let planning_only = matches!(kind, Some(SpecialKind::DirectProduction | SpecialKind::Withdrawal { .. }));
    if matches!(mp.procurement, Procurement::External | Procurement::None) || (kind.is_some() && !planning_only) {
        return Ok(Some((single(source_price(cfg, material, plant, date)?)?, Decimal::ZERO, None)));
    }
    let lot = lot(mp)?;
    let e = bom::explode(cfg, material, plant, lot, date, &Segment::Plant, Purpose::Costing)?;
    let routing = bom::select_routing(cfg, material, plant, e.total(), date);
    let ops = order::operations(cfg, routing, date)?;
    let plan = plan_of(material, plant, lot, &e, ops);
    let (items, external) = order::cost_plan(cfg, st, &plan, &e, date)?;
    Ok(Some((items, external, sheet)))
}

fn lot(mp: &MaterialPlanning) -> R<Decimal> {
    if mp.costing_lot > Decimal::ZERO {
        Ok(mp.costing_lot)
    } else {
        Err(rule(&mp.material, "costing lot size missing"))
    }
}

/// Price per unit of the fixed (or only valid) source on the date, in company currency.
fn source_price(cfg: &Config, material: &str, plant: &str, date: Date) -> R<Decimal> {
    let s = mrp::fixed_source(cfg, material, plant, date).ok_or_else(|| rule(material, "no source with a price for the cost estimate"))?;
    if s.currency != cfg.local_currency {
        return Err(rule(material, "source priced in a foreign currency"));
    }
    Ok(s.price)
}

/// A costing "order" of the lot: the explosion's quantities and outputs, the routing's
/// operations.
fn plan_of(material: &str, plant: &str, lot: Decimal, e: &bom::Explosion, operations: Vec<order::OrderOperation>) -> OrderPlan {
    OrderPlan {
        order: format!("cost estimate {material}"),
        material: material.to_string(),
        plant: plant.to_string(),
        segment: Segment::Plant,
        quantity: if e.yield_quantity > Decimal::ZERO { e.yield_quantity } else { lot },
        scrap: e.scrap,
        start: Date::default(),
        planned_order: None,
        equivalence: Decimal::ONE,
        operations,
        reservations: Vec::new(),
        outputs: e
            .outputs
            .iter()
            .map(|o| OrderOutput { material: o.material.clone(), quantity: o.quantity, co_product: o.co_product, equivalence: Decimal::ONE })
            .collect(),
        progress: BTreeMap::new(),
        received: BTreeMap::new(),
        external_orders: BTreeMap::new(),
        non_stock: BTreeMap::new(),
        non_stock_orders: BTreeMap::new(),
        completed: false,
        failed: BTreeMap::new(),
        apportioned: BTreeMap::new(),
    }
}
