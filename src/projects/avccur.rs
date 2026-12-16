//! Currency of budgets and availability control (PROJ-052).
//!
//! An availability-control profile controls either in company currency (default, as before) or
//! in the object currency of the project (PROJ-011): an export project budgeted in EUR. With the
//! object currency the budget values of the project are object-currency amounts; the assigned
//! value (actual cost and commitments, kept in company currency) is translated into the object
//! currency at the rate of the posting date before it is compared with the budget, and so are
//! the assigned values a budget reduction or carry-forward must still cover (at the budget
//! document's date).
//!
//! A budget may be entered in any transaction currency (`BudgetInCurrency`): each line is
//! translated into the budget currency of its element at the document date (rate type of the
//! company) and rounded to that currency's decimals.

use super::*;
use crate::engine::{round_to, translate};

/// Currency an availability-control profile controls in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetCurrency {
    /// Company (controlling-area) currency.
    #[default]
    Company,
    /// Object currency of the project (company currency when it has none).
    Object,
}

/// Budget currency of an element: the object currency when its profile says so.
pub fn budget_currency(cfg: &Config, w: &str) -> String {
    let profile = project_of(cfg, w).and_then(|(_, p)| p.availability.clone());
    match profile.and_then(|p| cfg.projects.availability_currency.get(&p).copied()).unwrap_or_default() {
        BudgetCurrency::Company => cfg.local_currency.clone(),
        BudgetCurrency::Object => xco::object_currency(cfg, w),
    }
}

/// A company-currency (assigned) value of an element in its budget currency at a date.
pub(crate) fn to_budget(cfg: &Config, w: &str, local: Decimal, date: Date) -> R<Decimal> {
    let cur = budget_currency(cfg, w);
    if cur == cfg.local_currency || local.is_zero() {
        return Ok(local);
    }
    let dp = crate::engine::decimals(cfg, &cur)?;
    Ok(round_to(translate(cfg, local, &cfg.local_currency, &cur, date)?, dp))
}

/// A budget document entered in a transaction currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetInCurrency {
    pub doc: BudgetDoc,
    pub currency: String,
}

pub(crate) fn post(cfg: &Config, st: &State, b: &BudgetInCurrency) -> R<Draft> {
    let mut doc = b.doc.clone();
    for l in &mut doc.lines {
        element(cfg, &l.element)?;
        let cur = budget_currency(cfg, &l.element);
        if cur != b.currency {
            let dp = crate::engine::decimals(cfg, &cur)?;
            l.amount = round_to(translate(cfg, l.amount, &b.currency, &cur, doc.date)?, dp);
        }
    }
    let mut d = budget::post(cfg, st, &doc)?;
    d.text = format!("{} (entered in {})", d.text, b.currency);
    Ok(d)
}
