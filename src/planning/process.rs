//! Process orders from master recipes (PLN-108, build decision 35).
//!
//! A master recipe describes a product of the process industry: its operations run on a
//! resource (a work centre: cost centre, standard values and activity types), each operation
//! is divided into phases that carry the standard values and are confirmed, and the material
//! list assigns each input (and each co- or by-product, with a negative quantity) to a phase.
//! A process order is created from a recipe and then posts exactly as a production order:
//! the recipe becomes the order's bill of material (items on the phases) and routing (one
//! operation per phase, on the resource of its operation), and every later step (release,
//! withdrawal, confirmation of a phase, backflush, receipt, settlement) is a production order
//! request on the process order. A quantity change explodes the recipe again.

use super::*;

/// A phase of a recipe operation: what is confirmed and costed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phase {
    pub number: u32,
    pub control_key: String,
    /// Quantity the standard values refer to.
    #[serde(default = "one")]
    pub base_quantity: Decimal,
    /// Standard values in the order of the resource's standard values.
    #[serde(default)]
    pub values: Vec<Decimal>,
}

/// A recipe operation: the resource it runs on and its phases.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeOperation {
    pub number: u32,
    /// Resource (work centre).
    pub resource: String,
    pub phases: Vec<Phase>,
}

/// Master recipe of a material in a plant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterRecipe {
    pub recipe: String,
    pub material: String,
    pub plant: String,
    #[serde(default = "one")]
    pub base_quantity: Decimal,
    pub operations: Vec<RecipeOperation>,
    /// Material list; `operation` of an item is the phase it is assigned to.
    pub materials: Vec<BomItem>,
}

/// Creation of a process order from a master recipe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOrder {
    pub order: String,
    pub recipe: String,
    #[serde(default)]
    pub segment: Segment,
    pub quantity: Decimal,
    pub date: Date,
    #[serde(default)]
    pub profit_center: Option<String>,
}

pub(crate) fn recipe<'a>(cfg: &'a Config, id: &str) -> R<&'a MasterRecipe> {
    cfg.planning.recipes.iter().find(|r| r.recipe == id).ok_or_else(|| rule(id, "unknown master recipe"))
}

/// The configuration with the recipe as the only bill of material and routing of its material.
fn with_recipe(cfg: &Config, r: &MasterRecipe) -> Config {
    let mut c = cfg.clone();
    let p = &mut c.planning;
    let other = |m: &str, pl: &str| m != r.material || pl != r.plant;
    p.boms.retain(|b| other(&b.material, &b.plant));
    p.routings.retain(|x| other(&x.material, &x.plant));
    p.versions.retain(|v| other(&v.material, &v.plant));
    p.boms.push(Bom {
        material: r.material.clone(),
        plant: r.plant.clone(),
        usage: BomUsage::Production,
        alternative: 1,
        base_quantity: r.base_quantity,
        lot_from: None,
        lot_to: None,
        valid_from: None,
        valid_to: None,
        status: BomStatus::default(),
        segment: None,
        items: r.materials.clone(),
        apportionment: BTreeMap::new(),
    });
    let mut operations = Vec::new();
    for o in &r.operations {
        for ph in &o.phases {
            operations.push(Operation {
                number: ph.number,
                work_center: Some(o.resource.clone()),
                control_key: ph.control_key.clone(),
                base_quantity: ph.base_quantity,
                values: ph.values.clone(),
                external: None,
                sequence: SequenceKind::Standard,
                rework: false,
                scrap_pct: Decimal::ZERO,
            });
        }
    }
    p.routings.push(Routing {
        material: r.material.clone(),
        plant: r.plant.clone(),
        alternative: 1,
        lot_from: None,
        lot_to: None,
        valid_from: None,
        valid_to: None,
        operations,
    });
    c
}

/// Create a process order.
pub(crate) fn create(cfg: &Config, st: &State, x: &ProcessOrder) -> R<Draft> {
    let r = recipe(cfg, &x.recipe)?;
    let c = with_recipe(cfg, r);
    let create = order::CreateOrder {
        order: x.order.clone(),
        material: r.material.clone(),
        plant: r.plant.clone(),
        segment: x.segment.clone(),
        quantity: x.quantity,
        date: x.date,
        profit_center: x.profit_center.clone(),
    };
    let mut d = order::build(&c, st, &order::ProductionRequest::Create(create))?;
    if let Some(p) = d.planning.as_deref_mut() {
        p.process.push((x.order.clone(), x.recipe.clone()));
    }
    d.text = format!("Process order {} {} x {} (recipe {})", x.order, r.material, x.quantity.normalize(), r.recipe);
    Ok(d)
}

/// A production request on a process order that reads the master data again (quantity
/// change): built with the order's recipe.
pub(crate) fn rebuild(cfg: &Config, st: &State, order: &str, req: &order::ProductionRequest) -> R<Draft> {
    let id = st.planning.process.get(order).ok_or_else(|| rule(order, "not a process order"))?;
    let r = recipe(cfg, id)?;
    order::build(&with_recipe(cfg, r), st, req)
}

pub(crate) fn check_config(cfg: &Config) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for r in &cfg.planning.recipes {
        if !seen.insert(r.recipe.as_str()) {
            return Err(format!("master recipe {} given twice", r.recipe));
        }
        if !cfg.materials.contains_key(&r.material) {
            return Err(format!("master recipe {}: unknown material {}", r.recipe, r.material));
        }
        if r.base_quantity <= Decimal::ZERO {
            return Err(format!("master recipe {}: base quantity must be positive", r.recipe));
        }
        let mut phases = BTreeSet::new();
        for o in &r.operations {
            if !cfg.planning.work_centers.contains_key(&o.resource) {
                return Err(format!("master recipe {} operation {}: unknown resource {}", r.recipe, o.number, o.resource));
            }
            if o.phases.is_empty() {
                return Err(format!("master recipe {} operation {}: no phase", r.recipe, o.number));
            }
            for ph in &o.phases {
                if !phases.insert(ph.number) {
                    return Err(format!("master recipe {}: phase {} given twice", r.recipe, ph.number));
                }
                if !cfg.planning.control_keys.contains_key(&ph.control_key) {
                    return Err(format!("master recipe {} phase {}: unknown control key {}", r.recipe, ph.number, ph.control_key));
                }
                if ph.base_quantity <= Decimal::ZERO {
                    return Err(format!("master recipe {} phase {}: base quantity must be positive", r.recipe, ph.number));
                }
            }
        }
        for i in &r.materials {
            if !cfg.materials.contains_key(&i.component) {
                return Err(format!("master recipe {}: unknown material {} in the material list", r.recipe, i.component));
            }
            if let Some(ph) = i.operation {
                if !phases.contains(&ph) {
                    return Err(format!("master recipe {} item {}: unknown phase {ph}", r.recipe, i.item));
                }
            }
        }
    }
    Ok(())
}
