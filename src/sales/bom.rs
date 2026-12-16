//! Sales bill of material (SAL-123, SAL-125, SAL-126, SAL-127, SAL-128): an order item that explodes
//! into components. The header item's category decides where the structure is priced and where
//! its cost sits:
//!
//! - priced at the header: the header carries the price and is billed (revenue of the header's
//!   material); the components are not priced, are issued by the delivery and their cost of
//!   sales is cumulated into the header: the statistical cost type of the header is the
//!   valuation of its components, and the cost-of-sales lines of the components' issues carry
//!   the header's profitability segment, so revenue and cost meet on one product;
//! - priced at the components: each component is priced, issued and billed on its own (revenue
//!   and cost of sales of the component's material and segment); the header is for information
//!   only (not priced, not billed, no goods movement), and its value is the sum of its
//!   components' (`values`).
//!
//! Where the cost sits can be set apart from the price (`Structure::Header.cost`): a header
//! priced structure whose cost stays on the components keeps each component's own segment on
//! its cost of sales and gives the header no cumulated cost.
//!
//! Structures nest (SAL-127): a header can itself be the component of a higher header (a sub-kit).
//! The highest header that is priced at the header level carries the price of everything below
//! it, and the highest header whose cost sits at the header level carries the cost of every
//! item below it; below a header priced at its components, a sub-kit decides again for its own
//! part.
//!
//! The components can come from a master bill of material held as configuration
//! (`SalesConfig.boms`, SAL-128): an order header without components of its own is exploded when
//! the order is saved, sub-kits recursively; components listed on the order replace the
//! master's for that header.
//!
//! Items of a structure are delivered together, in proportion to their ordered quantities.
//! Returns of a structure value the components at their issue for the referenced invoice even
//! though the invoice only bills the header. A category without `structure` behaves as before.

use super::*;
use crate::engine::div;
use std::collections::BTreeSet;

/// Deepest nesting of structures the order and the explosion accept.
pub const MAX_LEVELS: usize = 16;

/// Where a sales structure is priced, or where its cost sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    /// On the header item.
    #[default]
    Header,
    /// On the component items.
    Components,
}

/// Role of an item type in a sales bill of material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Structure {
    /// Header (higher-level) item of a structure; it may itself be a component of a higher
    /// header (a sub-kit).
    Header {
        /// Where the structure is priced (and billed).
        #[serde(default)]
        pricing: Level,
        /// Where its cost sits; default where it is priced.
        #[serde(default)]
        cost: Option<Level>,
    },
    /// Component item: its order item names the header in `higher_level`.
    Component,
}

/// One component line of a master bill of material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomLine {
    pub material: String,
    /// Quantity per `SalesBom.base_quantity` of the header.
    pub quantity: Decimal,
    /// Item type of the component; default the one `BomConfig.component_categories` gives
    /// for the header's category. A sub-kit names a structure header category here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Plant of the component; default the header's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<String>,
}

/// Master bill of material of a header material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesBom {
    /// Header quantity the component quantities are given for (default 1).
    #[serde(default)]
    pub base_quantity: Option<Decimal>,
    pub components: Vec<BomLine>,
}

/// Master bills of material for the explosion of sales structures (SAL-128).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomConfig {
    /// Header material -> its bill of material.
    #[serde(default)]
    pub boms: BTreeMap<String, SalesBom>,
    /// Header item type -> item type of its exploded components.
    #[serde(default)]
    pub component_categories: BTreeMap<String, String>,
}

fn structure_of(cfg: &Config, category: &str) -> Option<Structure> {
    cfg.sales.item_categories.get(category).and_then(|c| c.structure)
}

fn refuse<T>(item: u32, reason: &'static str) -> R<T> {
    Err(sales_err(SalesRejection::Structure { item, reason }))
}

/// Pricing and cost level of a header item (None: not a header).
fn header_levels(cfg: &Config, oi: &OrderItem) -> Option<(Level, Level)> {
    match structure_of(cfg, &oi.category)? {
        Structure::Header { pricing, cost } => Some((pricing, cost.unwrap_or(pricing))),
        Structure::Component => None,
    }
}

fn is_header(cfg: &Config, oi: &OrderItem) -> bool {
    header_levels(cfg, oi).is_some()
}

/// The higher-level items of `oi`, nearest first (stops at a missing item or a loop).
fn ancestors<'a>(o: &'a SalesOrder, oi: &OrderItem) -> Vec<&'a OrderItem> {
    let mut out: Vec<&OrderItem> = Vec::new();
    let mut next = oi.higher_level;
    while let Some(h) = next {
        if out.len() > o.items.len() || h == oi.item || out.iter().any(|x| x.item == h) {
            break;
        }
        let Some(p) = o.items.iter().find(|x| x.item == h) else { break };
        out.push(p);
        next = p.higher_level;
    }
    out
}

/// The header item of a component with its pricing and cost level (None: not in a structure).
pub fn header_of<'a>(cfg: &Config, o: &'a SalesOrder, oi: &OrderItem) -> Option<(&'a OrderItem, Level, Level)> {
    let h = o.items.iter().find(|x| Some(x.item) == oi.higher_level)?;
    let (pricing, cost) = header_levels(cfg, h)?;
    Some((h, pricing, cost))
}

/// The direct components of a header item, in order.
pub fn components<'a>(cfg: &'a Config, o: &'a SalesOrder, header: u32) -> impl Iterator<Item = &'a OrderItem> + 'a {
    o.items.iter().filter(move |x| x.higher_level == Some(header) && structure_of(cfg, &x.category).is_some())
}

/// Every item below a header, at any level.
pub fn descendants(o: &SalesOrder, header: u32) -> Vec<&OrderItem> {
    o.items.iter().filter(|x| ancestors(o, x).iter().any(|a| a.item == header)).collect()
}

/// Check the structures of an order: every component names a header item of the same order,
/// a header may name a higher header (sub-kit), ordinary items name none, and the levels form
/// no loop and are at most `MAX_LEVELS` deep.
pub(crate) fn check_order(cfg: &Config, o: &SalesOrder) -> R<()> {
    for oi in &o.items {
        let role = structure_of(cfg, &oi.category);
        match (role, oi.higher_level) {
            (Some(Structure::Component), None) => return refuse(oi.item, "a component needs its header item"),
            (Some(_), Some(h)) => {
                let Some(hi) = o.items.iter().find(|x| x.item == h && x.item != oi.item) else {
                    return refuse(oi.item, "the header item is not in the order");
                };
                if !is_header(cfg, hi) {
                    return refuse(oi.item, "the higher-level item's category is not a structure header");
                }
            }
            (None, Some(_)) => return refuse(oi.item, "only an item of a structure has a higher-level item"),
            _ => {}
        }
        // Walk up: a loop or a structure deeper than allowed is refused.
        let mut seen = BTreeSet::from([oi.item]);
        let mut next = oi.higher_level;
        while let Some(h) = next {
            if !seen.insert(h) {
                return refuse(oi.item, "the higher-level items form a loop");
            }
            if seen.len() > MAX_LEVELS + 1 {
                return refuse(oi.item, "the structure is nested too deep");
            }
            next = o.items.iter().find(|x| x.item == h).and_then(|x| x.higher_level);
        }
    }
    Ok(())
}

/// The item is not priced because of its structure: it is a header priced at its components,
/// or a higher header carries the price (priced at the header).
pub(crate) fn unpriced(cfg: &Config, o: &SalesOrder, oi: &OrderItem) -> bool {
    if header_levels(cfg, oi).is_some_and(|(p, _)| p == Level::Components) {
        return true;
    }
    if structure_of(cfg, &oi.category).is_none() {
        return false;
    }
    ancestors(o, oi).iter().any(|a| header_levels(cfg, a).is_some_and(|(p, _)| p == Level::Header))
}

/// The highest higher-level item that carries the cost of `oi` (cost at the header level).
fn cost_owner<'a>(cfg: &Config, o: &'a SalesOrder, oi: &OrderItem) -> Option<&'a OrderItem> {
    structure_of(cfg, &oi.category)?;
    ancestors(o, oi).into_iter().rev().find(|a| header_levels(cfg, a).is_some_and(|(_, c)| c == Level::Header))
}

/// Unit cost (company currency) of an item whose cost depends on its structure: the header that
/// carries the cost gets the cumulated valuation of every item below it that is not itself a
/// header, per header unit; an item whose cost is carried by a higher header gets zero. None:
/// the item's own valuation applies.
pub(crate) fn cumulated_cost(cfg: &Config, st: &State, o: &SalesOrder, oi: &OrderItem) -> R<Option<Decimal>> {
    if cost_owner(cfg, o, oi).is_some() {
        return Ok(Some(Decimal::ZERO));
    }
    let Some((_, cost)) = header_levels(cfg, oi) else { return Ok(None) };
    if cost != Level::Header {
        return Ok(None);
    }
    let mut total = Decimal::ZERO;
    let mut found = false;
    for c in descendants(o, oi.item).into_iter().filter(|x| !is_header(cfg, x)) {
        if let Some(u) = super::pricing::unit_cost(cfg, st, &c.material, c.plant.as_deref())? {
            total = total.checked_add(mul(u, c.quantity)?).ok_or(Rejection::Overflow)?;
            found = true;
        }
    }
    if !found || oi.quantity <= Decimal::ZERO {
        return Ok(None);
    }
    Ok(Some(div(total, oi.quantity)?))
}

/// The order item whose profitability segment the cost of sales of `oi` carries: the highest
/// header that carries its cost, else the item itself.
pub(crate) fn cost_carrier<'a>(cfg: &Config, o: &'a SalesOrder, oi: &'a OrderItem) -> &'a OrderItem {
    cost_owner(cfg, o, oi).unwrap_or(oi)
}

/// Whether an item of a structure has to be in a delivery of its structure: it moves goods or
/// is billed by delivery.
fn delivery_relevant(cfg: &Config, oi: &OrderItem) -> bool {
    cfg.sales
        .item_categories
        .get(&oi.category)
        .is_some_and(|c| c.movement_type.is_some() || c.special.is_some() || c.billing == BillingRelevance::Delivery)
}

/// A delivery that touches a structure delivers all its delivery-relevant items at every
/// level, each in proportion to its ordered quantity.
pub(crate) fn check_delivery(cfg: &Config, st: &State, d: &Delivery) -> R<()> {
    let o = &order_record(st, &d.order)?.order;
    let listed = |item: u32| d.items.iter().find(|x| x.item == item).map(|x| x.quantity);
    for h in o.items.iter().filter(|x| is_header(cfg, x) && x.higher_level.is_none()) {
        let members: Vec<&OrderItem> = std::iter::once(h).chain(descendants(o, h.item)).collect();
        let Some((first, fq)) = members.iter().find_map(|m| listed(m.item).map(|q| (*m, q))) else { continue };
        for m in &members {
            let Some(q) = listed(m.item) else {
                if delivery_relevant(cfg, m) {
                    return refuse(m.item, "a structure is delivered with all its items");
                }
                continue;
            };
            if mul(q, first.quantity)? != mul(fq, m.quantity)? {
                return refuse(m.item, "the items of a structure are delivered in proportion to the order");
            }
        }
    }
    Ok(())
}

/// Delivery of a referenced invoice that issued a component `mat` of a billed header item at
/// any level (returns valued at the original issue, SAL-126).
pub(crate) fn reference_delivery(st: &State, b: &BillingRecord, mat: &str) -> Option<String> {
    for bi in &b.items {
        let Some(dn) = &bi.delivery else { continue };
        let Some(SalesRecord::Delivery(dr)) = st.documents.get(dn).and_then(|x| x.sales.as_deref()) else { continue };
        let Ok(orec) = order_record(st, &dr.order) else { continue };
        let o = &orec.order;
        let issued = dr
            .items
            .iter()
            .any(|di| o.items.iter().any(|oi| oi.item == di.item && oi.material == mat && ancestors(o, oi).iter().any(|a| a.item == bi.item)));
        if issued {
            return Some(dn.clone());
        }
    }
    None
}

/// Explode the order's structure headers from the master bills of material (SAL-128): a header
/// item with a master bill and no components of its own on the order gets one component item
/// per bill line (quantity = header quantity x line quantity / base quantity), numbered after
/// the highest item of the order in explosion order; a component that is itself a structure
/// header is exploded in turn. Components take the header's plant (unless the line names one),
/// tax code and project element. Without `SalesConfig.boms` the order is returned unchanged.
pub(crate) fn explode(cfg: &Config, o: &SalesOrder) -> R<SalesOrder> {
    let Some(bc) = cfg.sales.boms.as_ref() else { return Ok(o.clone()) };
    let mut out = o.clone();
    let mut next = o.items.iter().map(|i| i.item).max().unwrap_or(0);
    let roots: Vec<OrderItem> = o
        .items
        .iter()
        .filter(|h| is_header(cfg, h) && bc.boms.contains_key(&h.material) && !o.items.iter().any(|x| x.higher_level == Some(h.item)))
        .cloned()
        .collect();
    for h in &roots {
        explode_item(cfg, bc, h, 1, &mut next, &mut out.items)?;
    }
    Ok(out)
}

fn explode_item(cfg: &Config, bc: &BomConfig, h: &OrderItem, depth: usize, next: &mut u32, items: &mut Vec<OrderItem>) -> R<()> {
    let Some(bom) = bc.boms.get(&h.material) else { return Ok(()) };
    if depth > MAX_LEVELS {
        return refuse(h.item, "the bill of material is nested too deep");
    }
    let base = bom.base_quantity.unwrap_or(Decimal::ONE);
    if base <= Decimal::ZERO {
        return refuse(h.item, "the bill of material has no base quantity");
    }
    for line in &bom.components {
        if line.quantity <= Decimal::ZERO {
            return refuse(h.item, "a bill of material line has no quantity");
        }
        let category = match &line.category {
            Some(c) => c.clone(),
            None => bc.component_categories.get(&h.category).cloned().ok_or(sales_err(SalesRejection::NotConfigured("component item type")))?,
        };
        *next = next.checked_add(1).ok_or(Rejection::Overflow)?;
        let c = OrderItem {
            item: *next,
            material: line.material.clone(),
            quantity: div(mul(h.quantity, line.quantity)?, base)?,
            category,
            plant: line.plant.clone().or_else(|| h.plant.clone()),
            tax_code: h.tax_code.clone(),
            wbs: h.wbs.clone(),
            higher_level: Some(h.item),
            ..OrderItem::default()
        };
        items.push(c.clone());
        if is_header(cfg, &c) {
            explode_item(cfg, bc, &c, depth + 1, next, items)?;
        }
    }
    Ok(())
}

/// Value of one structure of an order, for information (document currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureValue {
    pub header: u32,
    pub pricing: Level,
    pub cost: Level,
    /// Net value of the structure: the header's and everything below it (the level that is not
    /// priced carries none).
    pub net: Decimal,
}

/// Values of the structures of an order (every header, sub-kits included): the header of a
/// component-priced structure shows the sum of its components' net values.
pub fn values(cfg: &Config, st: &State, order: &str) -> R<Vec<StructureValue>> {
    let rec = order_record(st, order)?;
    let net_of = |item: u32| rec.values.iter().find(|v| v.item == item).map_or(Decimal::ZERO, |v| v.net_doc);
    let mut out = Vec::new();
    for h in &rec.order.items {
        let Some((pricing, cost)) = header_levels(cfg, h) else { continue };
        let net =
            descendants(&rec.order, h.item).into_iter().try_fold(net_of(h.item), |a, c| a.checked_add(net_of(c.item)).ok_or(Rejection::Overflow))?;
        out.push(StructureValue { header: h.item, pricing, cost, net });
    }
    Ok(out)
}
