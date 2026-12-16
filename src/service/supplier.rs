//! Warranty received from the supplier of a bought-in component (drives, gearboxes,
//! instruments): its period per machine, component and supplier, and the check a recovery
//! claim to that supplier must pass (the service spec SRV-004).
//!
//! A supplier warranty is a record without value. Recording the same machine, supplier and
//! component again replaces the period (a correction). A recovery claim naming a machine is
//! checked against the supplier's warranties for that machine: when any is recorded, the claim
//! date must fall inside one of them; when none is recorded the claim passes, unless the
//! company requires a supplier warranty (`ServiceConfig.supplier_warranty_required`).

use super::*;

/// Warranty of a component's supplier for one machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierWarranty {
    /// Machine (serial number or warranty pool id) the component is built into.
    pub machine: String,
    pub vendor: String,
    /// Component (material or free text, e.g. "main drive").
    pub component: String,
    /// Start of the supplier's warranty (usually the supplier's delivery or our commissioning).
    pub start: Date,
    pub months: u32,
}

/// The stored period: pool id of the machine, supplier, component, start and end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierRecord {
    pub machine: String,
    pub vendor: String,
    pub component: String,
    pub start: Date,
    /// Last day covered when `last_day` is set; on records made before, start + months.
    pub end: Date,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_day: bool,
}

pub(crate) fn post(cfg: &Config, st: &State, w: &SupplierWarranty) -> R<Draft> {
    let (id, _) = pool_of(st, &w.machine).ok_or_else(|| unknown("machine", &w.machine))?;
    if !cfg.partners.get(&w.vendor).is_some_and(|p| p.kind == AccountKind::Vendor) {
        return Err(Rejection::PartnerRequired(w.vendor.clone()));
    }
    if w.months == 0 {
        return Err(Rejection::NotPositive("months"));
    }
    if w.component.trim().is_empty() {
        return Err(err(ServiceRejection::Unknown { what: "component", id: w.component.clone() }));
    }
    let rec = SupplierRecord {
        machine: id.to_string(),
        vendor: w.vendor.clone(),
        component: w.component.clone(),
        start: w.start,
        end: last_day(w.start, w.months),
        last_day: true,
    };
    draft(
        cfg,
        w.start,
        format!("Supplier warranty {id} {} {}", w.vendor, w.component),
        id,
        Out { lines: vec![] },
        ServiceRecord::SupplierWarranty(Box::new(rec)),
    )
}

/// Supplier warranty check of a machine for a supplier at a date: valid when any of the
/// supplier's components for the machine is covered; before start or expired otherwise; no
/// warranty when none is recorded.
pub fn check(st: &State, machine: &str, vendor: &str, date: Date) -> WarrantyCheck {
    let Some((id, _)) = pool_of(st, machine) else { return WarrantyCheck::NoWarranty };
    let mut result = WarrantyCheck::NoWarranty;
    for ((m, v, _), (start, end)) in &st.service.supplier {
        if m != id || v != vendor {
            continue;
        }
        if date < *start {
            if result == WarrantyCheck::NoWarranty {
                result = WarrantyCheck::BeforeStart;
            }
        } else if date > *end {
            if result != WarrantyCheck::Valid {
                result = WarrantyCheck::Expired;
            }
        } else {
            return WarrantyCheck::Valid;
        }
    }
    result
}

/// Refuse a recovery claim that the supplier's warranty does not cover.
pub(crate) fn claim_allowed(cfg: &Config, st: &State, machine: &str, vendor: &str, date: Date) -> R<()> {
    match check(st, machine, vendor, date) {
        WarrantyCheck::Valid => Ok(()),
        WarrantyCheck::NoWarranty if !cfg.service.supplier_warranty_required => Ok(()),
        c => Err(err(ServiceRejection::SupplierWarranty(c))),
    }
}
