//! GR/IR maintenance with a chosen offset (the materials spec MAT-150).
//!
//! Closing what is left open on an order line follows standard practice:
//! - with an offset account on the request (an expense or income account a person may post
//!   to), the whole open GR/IR value goes there: no stock, no price difference;
//! - without one, goods received but never invoiced follow the goods (stock by coverage, the
//!   rest to price differences, as the older maintenance request does), while goods invoiced
//!   ahead that will never come do not raise stock: their value goes to price differences.

use crate::engine::{account, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirClear {
    pub date: Date,
    /// Order line key (`<order>/<item>`), or the order of the older single-order requests.
    pub po: String,
    /// Account the open value is written off to (default: by the goods, see the module).
    #[serde(default)]
    pub offset_account: Option<String>,
}

pub(crate) fn clear(cfg: &Config, st: &State, r: &GrirClear) -> R<Draft> {
    let o = st.open_receipts.get(&r.po).ok_or_else(|| Rejection::NoOpenGoodsReceipt(r.po.clone()))?;
    let invoiced_ahead = o.quantity < Decimal::ZERO;
    let mut d = crate::materials::grir_maintenance(cfg, st, &GrirMaintenance { date: r.date, po: r.po.clone() })?;
    crate::logistics::grir_maintenance(st, &r.po, &mut d)?;
    let target = match r.offset_account.as_deref().filter(|a| !a.trim().is_empty()) {
        Some(a) => {
            let acc = account(cfg, a)?;
            if acc.automatic_only {
                return Err(Rejection::AutomaticOnly(a.to_string()));
            }
            if matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer) {
                return Err(Rejection::PartnerRequired(a.to_string()));
            }
            Some((a.to_string(), LineRole::Offsetting))
        }
        None if invoiced_ahead => {
            let pd = d.lines.iter().find(|l| l.role == LineRole::PriceDifference).map(|l| l.account.clone());
            pd.map(|a| (a, LineRole::PriceDifference))
        }
        None => None,
    };
    let Some((acc, role)) = target else { return Ok(d) };
    // Stock and price-difference lines become one offset line.
    let (mut doc, mut local, mut group) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut template = None;
    for l in d.lines.iter().filter(|l| matches!(l.role, LineRole::Stock | LineRole::PriceDifference)) {
        doc += l.doc;
        local += l.local;
        group += l.group;
        template.get_or_insert_with(|| l.clone());
    }
    d.lines.retain(|l| !matches!(l.role, LineRole::Stock | LineRole::PriceDifference));
    if let Some(mut l) = template {
        (l.role, l.account, l.doc, l.local, l.group) = (role, acc, doc, local, group);
        d.lines.push(l);
    }
    d.stock.clear();
    d.material_movement = false;
    Ok(d)
}
