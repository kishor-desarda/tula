//! Joint venture on projects (PROJ-019), an optional company setting, off by default (build
//! decision 40): a project run as a joint operation, this company being the operator. The
//! operator pays every cost of the project; each partner bears its equity share of the costs
//! that the venture shares (recovery: every cost type except those marked not billable, the
//! operator's own cost).
//!
//! The cost-sharing run (`JvBilling`) bills each partner its equity share of the shared costs
//! of the project (cost-module values of every element of the project up to the period) minus
//! what was billed to it before: Dr the partner (receivable on its account), Cr the venture's
//! recovery account (a primary cost type) on the project's top element, so the project
//! keeps the operator's share as its cost. The run can be repeated; a fall of the shared cost
//! credits the partner. A project without a joint venture is unchanged.

use super::*;
use crate::engine::{fiscal, round_to};

/// A partner of a joint venture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenturePartner {
    /// Partner (customer) billed for its share.
    pub partner: String,
    /// Receivable (customer reconciliation) account of the partner.
    pub account: String,
    /// Equity share in percent.
    pub share: Decimal,
}

/// Joint venture of a project (keyed by its top element in `ProjectsConfig.ventures`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JointVenture {
    /// Venture id (reporting).
    #[serde(default)]
    pub venture: String,
    pub partners: Vec<VenturePartner>,
    /// Primary cost type credited on the project's top element with the partners' shares.
    pub recovery_account: String,
    /// Cost types the partners do not share (the operator's own cost).
    #[serde(default)]
    pub not_billable: BTreeSet<String>,
    /// Document type of the partner billing.
    pub doc_type: String,
}

impl JointVenture {
    /// Operator's equity share in percent.
    pub fn operator_share(&self) -> Decimal {
        Decimal::ONE_HUNDRED - self.partners.iter().map(|p| p.share).sum::<Decimal>()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JvBilling {
    /// Top element of the project.
    pub project: String,
    pub date: Date,
}

/// Change of what a partner was billed for a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JvDelta {
    pub project: String,
    pub partner: String,
    pub amount: Decimal,
}

/// Costs of the project the partners share, up to a period.
pub fn shared_cost(cfg: &Config, st: &State, project: &str, v: &JointVenture, upto: (i32, u32)) -> Decimal {
    let sub = controlling::subtree(cfg, project);
    st.controlling
        .values
        .iter()
        .filter(|((o, fy, p, el), _)| {
            matches!(o, Obj::Wbs(w) if sub.contains(w))
                && (*fy, *p) <= upto
                && budget::is_cost(cfg, el)
                && *el != v.recovery_account
                && !v.not_billable.contains(el)
        })
        .map(|(_, x)| x.local)
        .sum()
}

/// What a partner was billed for a project so far.
pub fn billed(st: &State, project: &str, partner: &str) -> Decimal {
    st.projects.jv_billed.get(&(project.to_string(), partner.to_string())).copied().unwrap_or_default()
}

pub(crate) fn run(cfg: &Config, st: &State, r: &JvBilling) -> R<Draft> {
    let v = cfg
        .projects
        .ventures
        .get(&r.project)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "joint venture of project", id: r.project.clone() }))?;
    element(cfg, &r.project)?;
    if v.partners.is_empty() || v.partners.iter().any(|p| p.share <= Decimal::ZERO) || v.operator_share() < Decimal::ZERO {
        return Err(err(ProjectsRejection::Invalid("joint-venture shares must be positive and at most 100 %")));
    }
    let upto = fiscal(cfg, r.date)?;
    let dl = controlling::dl(cfg)?;
    let base = shared_cost(cfg, st, &r.project, v, upto);
    let mut lines = Vec::new();
    let mut rec = ProjectsRecord::new(ProjectsKind::JointVenture);
    let mut total = Decimal::ZERO;
    for p in &v.partners {
        let target = round_to(base * p.share / Decimal::ONE_HUNDRED, dl);
        let delta = target - billed(st, &r.project, &p.partner);
        if delta.is_zero() {
            continue;
        }
        total += delta;
        lines.push(JournalLine { account: p.account.clone(), partner: Some(p.partner.clone()), amount: delta, ..JournalLine::default() });
        rec.jv.push(JvDelta { project: r.project.clone(), partner: p.partner.clone(), amount: delta });
    }
    if rec.jv.is_empty() {
        return Err(err(ProjectsRejection::Invalid("nothing to bill to the venture partners")));
    }
    lines.push(JournalLine {
        account: v.recovery_account.clone(),
        amount: -total,
        controlling: Some(controlling::ControllingAssign::wbs(&r.project)),
        ..JournalLine::default()
    });
    let j = Journal {
        doc_type: v.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Joint venture {} cost sharing {}/{}", v.venture, upto.0, upto.1),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    };
    let mut d = crate::engine::journal_draft(cfg, &j)?;
    d.projects = Some(rec);
    Ok(d)
}
