//! Operative project created for a sales item (PROJ-012, engineer-to-order assembly processing):
//! the standard structure (template project) is copied into a project of its own for one sales
//! item; its top element becomes the billing element the item is assigned to, so the item's
//! revenue, cost of sales and down payments meet the copied project's costs.
//!
//! Master data is configuration: the caller stores the copy (`structure::store_copy`) and puts
//! the returned top element on the sales item (`OrderItem.wbs`) when it posts the order.

use super::structure::StructureCopy;
use super::*;

/// Id of the operative project of a sales item: `<template>-<reference>-<item>`, where the
/// reference is the caller's key of the order (customer reference or order number).
pub fn project_id(template: &str, reference: &str, item: u32) -> String {
    format!("{template}-{reference}-{item}")
}

/// Copy the template for a sales item: the copy's top element is a billing element and is
/// described by the item.
pub fn for_sales_item(cfg: &Config, template: &str, reference: &str, item: u32, description: &str) -> R<StructureCopy> {
    if reference.trim().is_empty() {
        return Err(err(ProjectsRejection::Invalid("an operative project needs the order reference")));
    }
    let top = project_id(template, reference, item);
    let mut c = structure::copy_structure(cfg, template, &top, description)?;
    if let Some(m) = c.elements.get_mut(&top) {
        m.billing = true;
    }
    Ok(c)
}
