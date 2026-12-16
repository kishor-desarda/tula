//! Down payment to a vendor for a project (PROJ-104): the payment is the payables down payment
//! (special-ledger item against the vendor, optionally paying a request) whose vendor line
//! carries the project element, so the advance is a statistical value of the element (project
//! cash, line items). The purchase-order commitment is not reduced: the order is still owed
//! until it is invoiced.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorDownPayment {
    pub element: String,
    pub down_payment: crate::special::DownPayment,
}

pub(crate) fn post(cfg: &Config, st: &State, r: &VendorDownPayment) -> R<Draft> {
    element(cfg, &r.element)?;
    if !cfg.accounts.get(&r.down_payment.account).is_some_and(|a| a.kind == AccountKind::Vendor) {
        return Err(err(ProjectsRejection::Invalid("a project down payment to a vendor needs a vendor account")));
    }
    if master::is_statistical(cfg, &r.element) {
        return Err(err(ProjectsRejection::StatisticalElement(r.element.clone())));
    }
    allowed(cfg, st, &r.element, Business::Actual)?;
    let mut d = crate::special::down_payment(cfg, st, &r.down_payment)?;
    let mut assigned = false;
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Vendor && l.special.is_some()) {
        l.controlling = Some(controlling::ControllingAssign::wbs(&r.element));
        assigned = true;
    }
    if !assigned {
        return Err(err(ProjectsRejection::Invalid("the down payment has no special-ledger vendor line")));
    }
    d.text = format!("{} ({})", d.text, r.element);
    Ok(d)
}
