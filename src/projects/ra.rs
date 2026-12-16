//! Project options of project result valuation (PROJ-068, PROJ-086…PROJ-099): the project-result-valuation key lives
//! on the project element (controlling, `controlling::ra`); a project adds
//! - the summarisation range: a project-result-valuation element collects its subtree down to the next
//!   element with a key of its own (PROJ-086);
//! - the method: cost-based percentage of completion, work in process at actual cost
//!   (revenue-based cost of sales), completed contract, or progress-based (entered progress,
//!   PROJ-068) (PROJ-087);
//! - the valuation basis: plan cost, or the estimate at completion (the greater of plan and
//!   actual cost plus the entered cost to complete) (PROJ-088);
//! - uninstalled materials: cost types excluded from the measure of progress and recognised
//!   as revenue at cost, zero margin (Ind AS 115 B19, PROJ-092);
//! - variable consideration: changes of the transaction price by documents with a reason
//!   (liquidated damages, escalation), cumulative catch-up in the period (PROJ-093, PROJ-094);
//! - a cut-off period: periods up to it are frozen for project result valuation (PROJ-099).

use super::*;
use crate::engine::fiscal;

/// Project-result-valuation method of a project element (overrides the key's method, PROJ-087).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectRaMethod {
    /// Cost-based percentage of completion (the key's `Poc`).
    CostPoc,
    /// Work in process at actual cost; cost of sales from revenue x plan cost / plan revenue.
    RevenueBased,
    /// Completed contract: nothing recognised before technical completion; cost in work in
    /// process, billings as contract liability; an expected loss is provided at once.
    CompletedContract,
    /// Percentage of completion from the entered progress (output measure, PROJ-068).
    Progress,
    /// Revenue-based for resource-related contracts (PROJ-112): revenue is what is billed plus
    /// the sales value of the costs not yet billed (priced by the options' resource-related
    /// billing profile); the unbilled value is a contract asset (right to invoice).
    ResourceRelated,
    /// Revenue-based percentage of completion (PROJ-087): the percentage is the revenue billed
    /// over the planned revenue; cost of sales is that percentage of the planned cost; cost
    /// incurred beyond it is work in process, cost of sales beyond the cost incurred a reserve
    /// for unrealised costs; an onerous contract provides the loss still to come.
    RevenuePoc,
    /// Quantity-based percentage of completion (PROJ-087): the actual quantity on the options'
    /// quantity elements (hours confirmed, units installed) over the planned quantity; revenue
    /// and reserves as with the cost-based method.
    Quantity,
}

/// Profit realisation of the percentage-of-completion methods (PROJ-089).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfitRealisation {
    /// Revenue and margin in proportion to the progress.
    #[default]
    Poc,
    /// No profit before the outcome can be measured: revenue only up to the costs incurred
    /// (Ind AS 115 para 45, zero margin); a loss is still provided.
    CostRecovery,
}

/// When the expected loss of an onerous contract is provided (PROJ-089).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LossRealisation {
    /// As soon as the estimate shows it (Ind AS 37 onerous contract).
    #[default]
    Immediate,
    /// Only once the contract has billed revenue.
    WithActualRevenue,
    /// Never by project result valuation (provided outside, e.g. by a manual provision).
    Never,
}

/// Denominator of the cost-based percentage (PROJ-088).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RaBasis {
    #[default]
    Plan,
    /// Updated cost: actual cost plus the latest entered estimate of the cost to complete
    /// (plan cost while none is entered), so an overrun raises the denominator.
    EstimateAtCompletion,
    /// The greater of plan and actual: planned cost at least the actual cost, planned revenue at
    /// least the revenue billed (PROJ-088).
    GreaterOfPlanAndActual,
    /// Actual only: plan = actual (cost incurred, revenue billed), for contracts without a plan;
    /// nothing is deferred or anticipated (PROJ-088).
    Actual,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaOptions {
    #[serde(default)]
    pub method: Option<ProjectRaMethod>,
    #[serde(default)]
    pub basis: RaBasis,
    /// Cost types of uninstalled materials (excluded from progress, revenue at cost).
    #[serde(default)]
    pub uninstalled: BTreeSet<String>,
    /// Planned cost of the uninstalled materials (part of the key's plan cost and revenue).
    #[serde(default)]
    pub planned_uninstalled: Decimal,
    /// Project result valuation is frozen up to this period (fiscal year, period).
    #[serde(default)]
    pub cutoff: Option<(i32, u32)>,
    /// Open commitments count as cost in the percentage of completion (PROJ-085).
    #[serde(default)]
    pub commitments_as_cost: bool,
    /// Profit realisation (PROJ-089).
    #[serde(default)]
    pub profit: ProfitRealisation,
    /// Loss realisation (PROJ-089).
    #[serde(default)]
    pub loss: LossRealisation,
    /// Resource-related billing profile that prices unbilled costs (method `ResourceRelated`,
    /// PROJ-112).
    #[serde(default)]
    pub rrb_profile: Option<String>,
    /// Plan values from a plan version of the summarised elements (cost plan / unit costing as
    /// planned cost, billing plan as planned revenue) instead of the key's values (PROJ-088).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_version: Option<u32>,
    /// Quantity elements and planned quantity of the quantity-based method (PROJ-087).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub quantity_elements: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub planned_quantity: Decimal,
    /// Special costs (PROJ-133): pass-through cost types excluded from the measure of progress
    /// and recognised with revenue of their own at zero margin; their planned cost is part of
    /// the plan cost and revenue.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub special_costs: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub planned_special: Decimal,
    /// Direct revenues through special costs (PROJ-134): revenue elements on which the special
    /// costs are billed on; what is billed on them is their revenue (instead of revenue at
    /// cost), outside the percentage of completion. `planned_direct` is their part of the
    /// planned revenue.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub direct_revenues: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub planned_direct: Decimal,
}

impl RaOptions {
    /// Whether an expected loss is provided now, given the revenue billed so far (PROJ-089).
    pub fn loss_now(&self, billed: Decimal) -> bool {
        match self.loss {
            LossRealisation::Immediate => true,
            LossRealisation::WithActualRevenue => billed > Decimal::ZERO,
            LossRealisation::Never => false,
        }
    }
}

/// Open commitments of the summarised elements when the options count them as cost.
pub fn commitments(cfg: &Config, st: &State, wbs: &str) -> Decimal {
    if !options(cfg, wbs).is_some_and(|o| o.commitments_as_cost) {
        return Decimal::ZERO;
    }
    members(cfg, wbs).iter().map(|w| commit::commitment_of(cfg, st, w, None)).sum()
}

/// Progress of an element entered at a date (percent, PROJ-068).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEntry {
    pub element: String,
    pub date: Date,
    pub percent: Decimal,
}

/// Change of the transaction price of a contract (variable consideration, PROJ-094).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractPriceChange {
    pub element: String,
    pub date: Date,
    /// Increase (escalation) or decrease (liquidated damages) of the contract revenue.
    pub amount: Decimal,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceDelta {
    pub element: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub amount: Decimal,
    pub reason: String,
}

/// Estimate of the cost still to be incurred on a contract (PROJ-088).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostToComplete {
    pub element: String,
    pub date: Date,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressDelta {
    pub element: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub percent: Decimal,
    /// The value is a cost to complete (PROJ-088), not a percentage.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub to_complete: bool,
}

pub fn options<'a>(cfg: &'a Config, wbs: &str) -> Option<&'a RaOptions> {
    cfg.projects.results_analysis.get(wbs)
}

/// Elements summarised to a project-result-valuation element: its subtree without the subtrees of
/// lower elements that carry a key of their own (PROJ-086).
pub fn members(cfg: &Config, wbs: &str) -> BTreeSet<String> {
    let all = controlling::subtree(cfg, wbs);
    let own: Vec<String> =
        all.iter().filter(|w| w.as_str() != wbs && cfg.controlling.projects.get(*w).is_some_and(|m| m.results_analysis.is_some())).cloned().collect();
    let mut out = all;
    for w in own {
        for x in controlling::subtree(cfg, &w) {
            out.remove(&x);
        }
    }
    out
}

/// Contract revenue changes of the element up to a period.
pub fn price_changes(st: &State, wbs: &str, upto: (i32, u32)) -> Decimal {
    st.projects.price_changes.iter().filter(|p| p.element == wbs && (p.fiscal_year, p.period) <= upto).map(|p| p.amount).sum()
}

fn latest(v: Option<&Vec<(i32, u32, Decimal)>>, upto: (i32, u32)) -> Option<Decimal> {
    // The last entry of the latest period counts (entries are kept in posting order).
    v.and_then(|v| v.iter().filter(|(fy, p, _)| (*fy, *p) <= upto).max_by_key(|(fy, p, _)| (*fy, *p)).map(|(_, _, x)| *x))
}

/// Latest progress (percent) of the element up to a period.
pub fn progress(st: &State, wbs: &str, upto: (i32, u32)) -> Option<Decimal> {
    latest(st.projects.progress.get(wbs), upto)
}

/// Latest estimate of the cost to complete of the element up to a period.
pub fn cost_to_complete(st: &State, wbs: &str, upto: (i32, u32)) -> Option<Decimal> {
    latest(st.projects.to_complete.get(wbs), upto)
}

pub(crate) fn check_cutoff(cfg: &Config, wbs: &str, at: (i32, u32)) -> R<()> {
    if options(cfg, wbs).and_then(|o| o.cutoff).is_some_and(|c| at <= c) {
        return Err(err(ProjectsRejection::Invalid("project result valuation is frozen up to the cut-off period")));
    }
    Ok(())
}

fn ra_element(cfg: &Config, w: &str) -> R<()> {
    element(cfg, w)?;
    if cfg.controlling.projects.get(w).is_some_and(|m| m.results_analysis.is_none()) {
        return Err(err(ProjectsRejection::Invalid("not a project-result-valuation element")));
    }
    Ok(())
}

pub(crate) fn enter_progress(cfg: &Config, _st: &State, p: &ProgressEntry) -> R<Draft> {
    // Progress feeds project result valuation (progress method) and the earned value (PROJ-132).
    element(cfg, &p.element)?;
    if p.percent < Decimal::ZERO || p.percent > Decimal::ONE_HUNDRED {
        return Err(err(ProjectsRejection::Invalid("progress outside 0-100 %")));
    }
    let (fiscal_year, period) = fiscal(cfg, p.date)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Progress);
    rec.progress.push(ProgressDelta { element: p.element.clone(), fiscal_year, period, percent: p.percent, to_complete: false });
    draft(cfg, p.date, format!("Progress {} {}%", p.element, p.percent), rec)
}

pub(crate) fn enter_cost_to_complete(cfg: &Config, _st: &State, p: &CostToComplete) -> R<Draft> {
    ra_element(cfg, &p.element)?;
    if p.amount < Decimal::ZERO {
        return Err(err(ProjectsRejection::Invalid("negative cost to complete")));
    }
    let (fiscal_year, period) = fiscal(cfg, p.date)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Progress);
    rec.progress.push(ProgressDelta { element: p.element.clone(), fiscal_year, period, percent: p.amount, to_complete: true });
    draft(cfg, p.date, format!("Cost to complete {} {}", p.element, p.amount), rec)
}

pub(crate) fn change_price(cfg: &Config, _st: &State, p: &ContractPriceChange) -> R<Draft> {
    ra_element(cfg, &p.element)?;
    if p.amount.is_zero() || p.reason.trim().is_empty() {
        return Err(err(ProjectsRejection::Invalid("a price change needs an amount and a reason")));
    }
    let (fiscal_year, period) = fiscal(cfg, p.date)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::PriceChange);
    rec.price_changes.push(PriceDelta { element: p.element.clone(), fiscal_year, period, amount: p.amount, reason: p.reason.clone() });
    draft(cfg, p.date, format!("Contract price {} {} ({})", p.element, p.amount, p.reason), rec)
}

/// Plan cost and revenue of a project-result-valuation element from a plan version of its summarised
/// elements (all years): cost planning and unit costing as planned cost, the billing plan and
/// revenue planning as planned revenue (PROJ-088).
pub fn plan_values(cfg: &Config, st: &State, wbs: &str, version: u32) -> (Decimal, Decimal) {
    members(cfg, wbs)
        .iter()
        .map(|w| plan::plan_of(cfg, st, w, version, None, None))
        .fold((Decimal::ZERO, Decimal::ZERO), |a, b| (a.0 + b.0, a.1 + b.1))
}
