//! Project stock (PROJ-032…PROJ-036): material held for a project element, valuated or not by the
//! project's choice.
//!
//! * Valuated project stock has a valuation record of its own per element (the materials
//!   special stock with the element as owner): receipts and transfers into it are stock value;
//!   the cost reaches the element only when the material is issued to it (consumption line with
//!   the element), delivered to the customer (cost of sales on the billing element) or
//!   transferred to another element (value moves between the two valuation records).
//! * Non-valuated project stock is a quantity: the cost is on the element from the moment the
//!   material is procured for it (account-assigned order line) or moved into it from own stock
//!   (own stock is credited, the element debited); issue and delivery move quantity only; a
//!   transfer to another element moves the cost (credit sender, debit receiver) at the plant's
//!   price.
//!
//! Inventory differences: a valuated record posts the difference to the movement type's
//! difference account; on non-valuated stock the value is already on the element, so only the
//! quantity changes.

use super::*;
use crate::special_stock::{SpecialAction, SpecialKind, SpecialMovement};
use crate::valuation::{object_key, PROJECT};

/// Project stock settings per project top element (PROJ-032).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectStockSettings {
    /// Valuated project stock; false: non-valuated (quantity only, cost on the element).
    #[serde(default)]
    pub valuated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectStockAction {
    /// Into the element's stock from outside (initial entry, receipt from production).
    Receipt,
    /// Own plant stock to the element's stock.
    ToProject,
    /// Back from the element's stock to own plant stock (valuated stock only).
    ToOwn,
    /// Consumption on the element.
    Issue,
    /// To the stock of another element (`to`), e.g. from a grouping element (PROJ-033).
    Transfer,
    /// Delivery to the customer: cost of sales on the billing element (PROJ-034).
    Deliver,
    /// Physical inventory difference (loss; PROJ-036).
    Difference,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectStockMovement {
    pub action: ProjectStockAction,
    /// Element whose stock moves (the owner of the project stock).
    pub element: String,
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    /// Movement type of valued receipts and issues (offsetting account).
    #[serde(default)]
    pub movement_type: Option<String>,
    /// Value of a valuated receipt (default the current price).
    #[serde(default)]
    pub value: Option<Decimal>,
    /// Receiving element of a transfer.
    #[serde(default)]
    pub to: Option<String>,
}

/// Whether the project of an element keeps valuated project stock: the project's setting, else
/// the materials default.
pub fn valuated(cfg: &Config, element: &str) -> bool {
    match project_of(cfg, element).and_then(|(top, _)| cfg.projects.project_stock.get(top)) {
        Some(s) => s.valuated,
        None => !cfg.inventory.non_valuated_object_stock,
    }
}

/// Valuation key of an element's valuated project stock.
pub fn stock_key(plant: &str, element: &str) -> String {
    object_key(plant, PROJECT, element)
}

/// Quantity of an element's project stock (valuated record or non-valuated special stock).
pub fn quantity(cfg: &Config, st: &State, element: &str, material: &str, plant: &str) -> Decimal {
    if valuated(cfg, element) {
        st.stock_of(material, &stock_key(plant, element)).quantity
    } else {
        let key = crate::logistics::StockKey {
            special: SpecialKind::Project.code().to_string(),
            owner: element.to_string(),
            ..crate::logistics::StockKey::new(material, plant, "", crate::logistics::StockType::Unrestricted)
        };
        st.logistics.bucket(st, &key)
    }
}

fn special(r: &ProjectStockMovement, action: SpecialAction, owner: &str) -> SpecialMovement {
    SpecialMovement {
        action,
        special: SpecialKind::Project,
        owner: owner.to_string(),
        date: r.date,
        material: r.material.clone(),
        plant: r.plant.clone(),
        quantity: r.quantity,
        movement_type: r.movement_type.clone(),
        storage_location: None,
        stock_type: crate::logistics::StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: r.value,
        reference: None,
    }
}

/// Put the element on the cost lines (offsetting lines on cost types) of a movement.
fn on_element(cfg: &Config, d: &mut Draft, element: &str) {
    for l in &mut d.lines {
        if l.role == LineRole::Offsetting && cfg.controlling.cost_elements.contains_key(&l.account) {
            l.controlling = Some(controlling::ControllingAssign::wbs(element));
            l.cost_center = None;
        }
    }
}

/// Nearest billing element at or above an element (cost of sales of a delivery, PROJ-034).
fn billing_element(cfg: &Config, element: &str) -> String {
    if cfg.controlling.projects.get(element).is_some_and(|m| m.billing) {
        return element.to_string();
    }
    controlling::ancestors(cfg, element)
        .into_iter()
        .find(|a| cfg.controlling.projects.get(a).is_some_and(|m| m.billing))
        .unwrap_or_else(|| element.to_string())
}

/// Plant price of a material (value per unit of plant stock, else its standard price).
fn plant_price(cfg: &Config, st: &State, material: &str, plant: &str) -> R<Decimal> {
    let s = st.stock_of(material, plant);
    if s.quantity > Decimal::ZERO {
        return crate::engine::div(s.local, s.quantity);
    }
    cfg.materials.get(material).and_then(|m| m.standard_price).ok_or_else(|| Rejection::NoStandardPrice(material.to_string()))
}

fn add_bucket(d: &mut Draft, r: &ProjectStockMovement, owner: &str, q: Decimal) {
    let key = crate::logistics::StockKey {
        special: SpecialKind::Project.code().to_string(),
        owner: owner.to_string(),
        ..crate::logistics::StockKey::new(&r.material, &r.plant, "", crate::logistics::StockType::Unrestricted)
    };
    let rec = d.logistics.get_or_insert_with(Box::default);
    rec.bucket(key, q);
}

pub(crate) fn movement(cfg: &Config, st: &State, r: &ProjectStockMovement) -> R<Draft> {
    use ProjectStockAction as A;
    element(cfg, &r.element)?;
    if project_of(cfg, &r.element).is_none() {
        return Err(err(ProjectsRejection::Unknown { what: "project of", id: r.element.clone() }));
    }
    let val = valuated(cfg, &r.element);
    let mv = |a: SpecialAction, owner: &str| crate::special_stock::movement_with(cfg, st, &special(r, a, owner), val);
    let mut d = match (r.action, val) {
        (A::Receipt, _) => mv(SpecialAction::Receipt, &r.element)?,
        (A::ToProject, true) => mv(SpecialAction::ToSpecial, &r.element)?,
        (A::ToProject, false) => {
            // Own stock leaves at its value; the element carries the cost from now on.
            let gm = GoodsMovement {
                movement_type: r.movement_type.clone().filter(|x| !x.is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "movement type" })?,
                date: r.date,
                material: r.material.clone(),
                plant: r.plant.clone(),
                quantity: r.quantity,
                value: None,
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            };
            let mut d = crate::materials::movement(cfg, st, &gm)?;
            on_element(cfg, &mut d, &r.element);
            add_bucket(&mut d, r, &r.element, r.quantity);
            d
        }
        (A::ToOwn, true) => mv(SpecialAction::FromSpecial, &r.element)?,
        (A::ToOwn, false) => {
            return Err(err(ProjectsRejection::Invalid("non-valuated project stock goes back to own stock by a receipt with value")))
        }
        (A::Issue, true) => {
            let mut d = mv(SpecialAction::Issue, &r.element)?;
            on_element(cfg, &mut d, &r.element);
            d
        }
        (A::Deliver, true) => {
            let mut d = mv(SpecialAction::Issue, &r.element)?;
            on_element(cfg, &mut d, &billing_element(cfg, &r.element));
            d
        }
        (A::Difference, true) => {
            // An inventory difference is not cost of the element (PROJ-036), although a plain
            // issue from project stock charges its element (MAT-037): take the element off.
            let mut d = mv(SpecialAction::Issue, &r.element)?;
            for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
                if l.controlling.as_ref().is_some_and(|c| c.wbs.as_deref() == Some(r.element.as_str())) {
                    l.controlling = None;
                }
            }
            d
        }
        (A::Issue | A::Deliver | A::Difference, false) => {
            let mut x = special(r, SpecialAction::Issue, &r.element);
            x.movement_type = None;
            crate::special_stock::movement_with(cfg, st, &x, false)?
        }
        (A::Transfer, _) => {
            let to = r.to.clone().ok_or(Rejection::HeaderFieldRequired { field: "receiving element" })?;
            element(cfg, &to)?;
            if to == r.element {
                return Err(err(ProjectsRejection::Invalid("transfer to the same element")));
            }
            if valuated(cfg, &to) != val {
                return Err(err(ProjectsRejection::Invalid("both elements need the same project stock valuation")));
            }
            if val {
                crate::valuation::transfer_value(
                    cfg,
                    st,
                    (&r.material, &stock_key(&r.plant, &r.element)),
                    (&r.material, &stock_key(&r.plant, &to)),
                    r.quantity,
                    r.date,
                    format!("Project stock {} to {} {}", r.element, to, r.material),
                )?
            } else {
                let have = quantity(cfg, st, &r.element, &r.material, &r.plant);
                if r.quantity > have {
                    return Err(Rejection::InsufficientStock {
                        material: r.material.clone(),
                        plant: r.plant.clone(),
                        available: have,
                        requested: r.quantity,
                    });
                }
                // The cost follows the material: credit the sender, debit the receiver, on the
                // consumption account at the plant's price.
                let dl = controlling::dl(cfg)?;
                let value = crate::engine::round_to(crate::engine::mul(plant_price(cfg, st, &r.material, &r.plant)?, r.quantity)?, dl);
                let account = crate::engine::determine_mod(cfg, AutoKey::Consumption, None, None)?;
                let mut d = draft(
                    cfg,
                    r.date,
                    format!("Project stock {} to {} {}", r.element, to, r.material),
                    ProjectsRecord::new(ProjectsKind::ProjectStock),
                )?;
                let rt = crate::engine::rt_for(cfg, &d.doc_type).to_string();
                let group = crate::engine::to_group(cfg, &rt, value, value, &cfg.local_currency, r.date)?;
                let mut cr = crate::engine::new_line(LineRole::Entered, account.clone());
                (cr.doc, cr.local, cr.group) = (-value, -value, -group);
                cr.controlling = Some(controlling::ControllingAssign::wbs(&r.element));
                let mut dr = crate::engine::new_line(LineRole::Entered, account);
                (dr.doc, dr.local, dr.group) = (value, value, group);
                dr.controlling = Some(controlling::ControllingAssign::wbs(&to));
                d.lines = vec![dr, cr];
                d.material_movement = true;
                add_bucket(&mut d, r, &r.element, -r.quantity);
                add_bucket(&mut d, r, &to, r.quantity);
                d
            }
        }
    };
    d.text = format!("Project stock {:?} {} {}", r.action, r.element, d.text);
    Ok(d)
}
