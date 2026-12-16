//! Project-result-valuation values to profitability (PROJ-116): the revenue and cost of sales that results
//! analysis recognises on a contract are passed on to a profitability segment, so margin by
//! customer and product includes the projects. The ledger already carries them (the results
//! analysis run posts revenue adjustment, work in process and reserves; the costs and billings
//! are on their own accounts); the transfer is a statistical value of the segment, with the
//! transfer rule's revenue and cost-of-sales elements:
//! - revenue: the revenue project result valuation calculates (percentage of completion, or billed
//!   revenue for the methods recognising at billing);
//! - cost of sales: the cost incurred less what project result valuation keeps in work in process, plus
//!   the reserves for unrealised costs and for the expected loss.
//!
//! Each transfer passes the difference to what was transferred before (cumulative to the
//! period), so it can be repeated; a reversal takes it back.

use super::*;
use crate::controlling::{ControllingEntry, ControllingRecord, RaCategory};
use crate::engine::fiscal;

/// Transfer rule of a project-result-valuation element (`ProjectsConfig.ra_transfer`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaTransferRule {
    pub segment: BTreeMap<String, String>,
    pub revenue_element: String,
    pub cost_element: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaTransfer {
    pub wbs: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaTransferDelta {
    pub wbs: String,
    pub revenue: Decimal,
    pub cost_of_sales: Decimal,
}

/// Revenue and cost of sales transferred so far.
pub fn transferred(st: &State, wbs: &str) -> (Decimal, Decimal) {
    st.projects.ra_transferred.get(wbs).copied().unwrap_or_default()
}

pub(crate) fn run(cfg: &Config, st: &State, r: &RaTransfer) -> R<Draft> {
    let rule = cfg
        .projects
        .ra_transfer
        .get(&r.wbs)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "project-result-valuation transfer rule of", id: r.wbs.clone() }))?;
    let upto = fiscal(cfg, r.date)?;
    let v = controlling::ra::calculate(cfg, st, &r.wbs, upto)?;
    let t = |c: RaCategory| v.targets.get(&c).copied().unwrap_or_default();
    let cos = v.cost - t(RaCategory::Wip) + t(RaCategory::UnrealisedCostReserve) + t(RaCategory::LossReserve);
    let (rb, cb) = transferred(st, &r.wbs);
    let (dr, dc) = (v.revenue - rb, cos - cb);
    if dr.is_zero() && dc.is_zero() {
        return Err(err(ProjectsRejection::Invalid("nothing to transfer to profitability")));
    }
    let dt = controlling::doc_type(cfg)?;
    let seg = Obj::Market(rule.segment.clone());
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    for (el, l) in [(&rule.revenue_element, -dr), (&rule.cost_element, dc)] {
        if l.is_zero() {
            continue;
        }
        let mut e = ControllingEntry::new(seg.clone(), el, l, controlling::group_of(cfg, &dt, l, r.date)?);
        e.statistical = true;
        e.partner = Some(Obj::Wbs(r.wbs.clone()));
        rec.entries.push(e);
    }
    let mut d = controlling::draft(cfg, r.date, format!("Project result valuation {} to profitability {}/{}", r.wbs, upto.0, upto.1), rec)?;
    let mut ps = ProjectsRecord::new(ProjectsKind::RaTransfer);
    ps.ra_transfers.push(RaTransferDelta { wbs: r.wbs.clone(), revenue: dr, cost_of_sales: dc });
    d.projects = Some(ps);
    Ok(d)
}
