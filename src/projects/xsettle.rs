//! Cross-company settlement of a project element (PROJ-122): an element of a project in one company
//! settles to a cost centre, order or project element of another company of the group. The
//! settlement is a cross-company posting of the group: in the sender's company each primary
//! cost type of the element's balance (up to the period) is credited on the element, in the
//! receiver's company the same cost types are debited on the receiver, and the group adds
//! the inter-company clearing lines (receivable in the sender, payable in the receiver).
//! Secondary values (activity allocations, overhead) are not ledger accounts and stay on the
//! element; they are settled inside the company.

use super::*;
use crate::group::{CompanyLines, CrossCompany, Group, GroupRejection};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossCompanySettlement {
    pub company: String,
    pub element: String,
    pub date: Date,
    pub receiver_company: String,
    /// Cost centre, order or project element of the receiver's company.
    pub receiver: controlling::Receiver,
}

pub fn settle(g: &mut Group, r: &CrossCompanySettlement) -> Result<Vec<(String, Document)>, GroupRejection> {
    let k = g.companies.get(&r.company).ok_or_else(|| GroupRejection::UnknownCompany(r.company.clone()))?;
    if !k.config.controlling.projects.contains_key(&r.element) {
        return Err(GroupRejection::Invalid("unknown project element of the sender"));
    }
    let upto = crate::engine::fiscal(&k.config, r.date).map_err(|e| GroupRejection::Part { company: r.company.clone(), rejection: e })?;
    let mut sender = Vec::new();
    let mut receiver = Vec::new();
    for (el, v) in k.state.controlling.by_element(&Obj::Wbs(r.element.clone()), Some(upto)) {
        let primary = k.config.controlling.cost_elements.get(&el).is_some_and(|c| c.category == controlling::ElementCategory::Primary);
        if !primary || v.local.is_zero() {
            continue;
        }
        sender.push(JournalLine {
            account: el.clone(),
            amount: -v.local,
            controlling: Some(controlling::ControllingAssign::wbs(&r.element)),
            ..JournalLine::default()
        });
        let mut l = JournalLine { account: el, amount: v.local, ..JournalLine::default() };
        match &r.receiver {
            controlling::Receiver::CostCenter(c) => l.cost_center = Some(c.clone()),
            controlling::Receiver::Wbs(w) => l.controlling = Some(controlling::ControllingAssign::wbs(w)),
            controlling::Receiver::Order(o) => l.controlling = Some(controlling::ControllingAssign::order(o)),
            _ => return Err(GroupRejection::Invalid("a cross-company settlement goes to a cost centre, order or project element")),
        }
        receiver.push(l);
    }
    if sender.is_empty() {
        return Err(GroupRejection::Invalid("nothing to settle"));
    }
    let currency = k.config.local_currency.clone();
    g.cross_company(&CrossCompany {
        date: r.date,
        currency,
        text: format!("Settlement {} to {}", r.element, r.receiver_company),
        reference: None,
        doc_type: None,
        parts: vec![
            CompanyLines { company: r.company.clone(), lines: sender },
            CompanyLines { company: r.receiver_company.clone(), lines: receiver },
        ],
    })
}
