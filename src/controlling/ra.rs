//! Project result valuation on projects (B27-B30, B59): for a project element with a project-result-valuation key
//! (its subtree is the project-result-valuation object), the cumulative values up to the period are
//! calculated and the difference to the values posted before is posted:
//! - cost-based percentage of completion (Ind AS 115 over time): revenue in excess of billings
//!   (contract asset) or billings in excess of revenue (contract liability), reserve for
//!   imminent loss (Ind AS 37 onerous contract, the whole expected loss), down payments
//!   received netted against the contract asset;
//! - work in process at actual cost (completed-contract style): cost not yet matched by
//!   billed revenue is work in process; cost of sales beyond actual cost is a reserve for
//!   unrealised costs; capitalisation categories per cost type;
//! - reserves in percent of the recognised revenue (complaints, commissions).
//!
//! Technically complete or closed: every value is cancelled (final project result valuation).

use super::*;
use crate::engine::round_to;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RaMethod {
    /// Cost-based percentage of completion.
    #[default]
    Poc,
    /// Work in process at actual cost, revenue when billed.
    WipActualCost,
}

/// Capitalisation of a cost type in work in process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Capitalisation {
    #[default]
    Required,
    /// Capitalised when the key's `capitalise_optional` is set.
    Optional,
    /// Never in work in process (e.g. selling costs).
    Prohibited,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaAccounts {
    pub wip: String,
    pub wip_change: String,
    pub contract_asset: String,
    pub contract_liability: String,
    /// P&L account adjusting revenue to the calculated revenue.
    pub revenue_adjustment: String,
    pub loss_reserve: String,
    pub loss_expense: String,
    pub unrealised_reserve: String,
    pub unrealised_expense: String,
    /// Contra account of customer advances: down payments shown against the contract asset.
    #[serde(default)]
    pub down_payment_offset: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaReserve {
    pub name: String,
    pub percent: Decimal,
    pub expense: String,
    pub provision: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultsAnalysisKey {
    #[serde(default)]
    pub method: RaMethod,
    pub planned_revenue: Decimal,
    pub planned_cost: Decimal,
    pub accounts: RaAccounts,
    #[serde(default)]
    pub capitalisation: BTreeMap<String, Capitalisation>,
    #[serde(default)]
    pub capitalise_optional: bool,
    #[serde(default)]
    pub reserves: Vec<RaReserve>,
    /// Customer down-payment (special-ledger) accounts whose lines carry the project element.
    #[serde(default)]
    pub down_payment_accounts: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RaCategory {
    Wip,
    ContractAsset,
    ContractLiability,
    LossReserve,
    UnrealisedCostReserve,
    DownPaymentOffset,
    Reserve(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaRun {
    pub wbs: String,
    pub date: Date,
}

/// Values of a project-result-valuation object.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RaValues {
    pub cost: Decimal,
    pub billed: Decimal,
    pub poc: Decimal,
    pub revenue: Decimal,
    pub targets: BTreeMap<RaCategory, Decimal>,
}

/// Calculate the cumulative project-result-valuation values of a WBS subtree up to a period.
pub fn calculate(cfg: &Config, st: &State, wbs: &str, upto: (i32, u32)) -> R<RaValues> {
    let key =
        wbs_master(cfg, wbs)?.results_analysis.as_ref().ok_or_else(|| err(ControllingRejection::NotConfigured("project-result-valuation key")))?;
    let dl = dl(cfg)?;
    // Project options (the project system spec PROJ-086…PROJ-099): summarisation range, method, basis,
    // uninstalled materials, contract price changes.
    let members = crate::projects::ra::members(cfg, wbs);
    let opt = crate::projects::ra::options(cfg, wbs).cloned().unwrap_or_default();
    let (mut cost, mut cost_cap, mut billed, mut dp) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut uninstalled = Decimal::ZERO;
    // Special costs, direct revenues and the quantity of the quantity elements (PROJ-087, PROJ-133,
    // PROJ-134; zero unless the project options name elements).
    let (mut special, mut direct, mut quantity) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for ((o, fy, p, el), v) in &st.controlling.values {
        let Obj::Wbs(w) = o else { continue };
        if !members.contains(w) || (*fy, *p) > upto {
            continue;
        }
        if opt.quantity_elements.contains(el) {
            quantity += v.quantity;
        }
        let cat = cfg.controlling.cost_elements.get(el).map(|e| e.category).unwrap_or_default();
        if cat.revenue() {
            billed -= v.local;
            if opt.direct_revenues.contains(el) {
                direct -= v.local;
            }
        } else {
            if opt.special_costs.contains(el) {
                special += v.local;
            }
            cost += v.local;
            if opt.uninstalled.contains(el) {
                uninstalled += v.local;
            }
            let cap = match key.capitalisation.get(el).copied().unwrap_or_default() {
                Capitalisation::Required => true,
                Capitalisation::Optional => key.capitalise_optional,
                Capitalisation::Prohibited => false,
            };
            if cap {
                cost_cap += v.local;
            }
        }
    }
    // Down payments received up to the period only (a later one of the same year is not netted).
    for ((o, fy, p, el), v) in &st.controlling.statistical_periods {
        let Obj::Wbs(w) = o else { continue };
        if members.contains(w) && (*fy, *p) <= upto && key.down_payment_accounts.contains(el) {
            dp -= v.local;
        }
    }
    // Open commitments as cost (project option, PROJ-085).
    let committed = crate::projects::ra::commitments(cfg, st, wbs);
    cost += committed;
    cost_cap += committed;
    let status = st.controlling.status_of(&Obj::wbs(wbs)).status;
    let mut out = RaValues { cost, billed, ..RaValues::default() };
    if matches!(status, Status::TechnicallyComplete | Status::Closed) {
        return Ok(out);
    }
    let mut set = |c: RaCategory, v: Decimal| {
        if v > Decimal::ZERO {
            out.targets.insert(c, round_to(v, dl));
        }
    };
    use crate::projects::ProjectRaMethod as M;
    let method = match (opt.method, key.method) {
        (Some(m), _) => m,
        (None, RaMethod::Poc) => M::CostPoc,
        (None, RaMethod::WipActualCost) => M::RevenueBased,
    };
    // Plan values of the key, or of a plan version of the summarised elements (PROJ-088).
    let (key_cost, key_revenue) = match opt.plan_version {
        Some(v) => crate::projects::ra::plan_values(cfg, st, wbs, v),
        None => (key.planned_cost, key.planned_revenue),
    };
    let mut planned_revenue = key_revenue + crate::projects::ra::price_changes(st, wbs, upto);
    // Estimate at completion: an overrun of the plan raises the denominator (PROJ-088).
    let planned_cost = match opt.basis {
        crate::projects::RaBasis::Plan => key_cost,
        crate::projects::RaBasis::EstimateAtCompletion => match crate::projects::ra::cost_to_complete(st, wbs, upto) {
            Some(etc) => cost + etc,
            None => key_cost,
        },
        crate::projects::RaBasis::GreaterOfPlanAndActual => {
            planned_revenue = planned_revenue.max(billed);
            key_cost.max(cost)
        }
        crate::projects::RaBasis::Actual => {
            planned_revenue = billed;
            cost
        }
    };
    match method {
        M::CostPoc | M::Progress | M::Quantity => {
            // Uninstalled materials: out of the measure of progress, revenue at cost (PROJ-092);
            // special costs likewise, with revenue at cost or the direct revenues billed for
            // them (PROJ-133, PROJ-134).
            let measured_plan = planned_cost - opt.planned_uninstalled - opt.planned_special;
            if measured_plan <= Decimal::ZERO {
                return Err(err(ControllingRejection::Invalid("planned cost of the project-result-valuation key")));
            }
            let (special_revenue, planned_special_revenue) =
                if opt.direct_revenues.is_empty() { (special, opt.planned_special) } else { (direct, opt.planned_direct) };
            let poc = match method {
                M::Progress => crate::projects::progress::of(cfg, st, wbs, upto).unwrap_or_default() / Decimal::ONE_HUNDRED,
                M::Quantity => {
                    if opt.planned_quantity <= Decimal::ZERO {
                        return Err(err(ControllingRejection::Invalid("planned quantity of the quantity-based method")));
                    }
                    quantity / opt.planned_quantity
                }
                _ => (cost - uninstalled - special) / measured_plan,
            };
            let poc = poc.min(Decimal::ONE).max(Decimal::ZERO);
            let mut revenue =
                round_to(poc * (planned_revenue - opt.planned_uninstalled - planned_special_revenue) + uninstalled + special_revenue, dl);
            // Profit realisation (PROJ-089): no margin before the outcome is measurable.
            if opt.profit == crate::projects::ProfitRealisation::CostRecovery {
                revenue = revenue.min(cost);
            }
            let diff = revenue - billed;
            set(RaCategory::ContractAsset, diff);
            set(RaCategory::ContractLiability, -diff);
            if planned_cost > planned_revenue && opt.loss_now(billed) {
                set(RaCategory::LossReserve, (Decimal::ONE - poc) * (planned_cost - planned_revenue));
            }
            if key.accounts.down_payment_offset.is_some() && diff > Decimal::ZERO {
                set(RaCategory::DownPaymentOffset, diff.min(dp));
            }
            for r in &key.reserves {
                set(RaCategory::Reserve(r.name.clone()), revenue * r.percent / Decimal::ONE_HUNDRED);
            }
            out.poc = poc;
            out.revenue = revenue;
        }
        M::CompletedContract => {
            // Nothing recognised before completion: billings deferred, cost in work in
            // process, an expected loss provided at once (Ind AS 37).
            set(RaCategory::ContractLiability, billed);
            set(RaCategory::Wip, cost_cap);
            if planned_cost > planned_revenue && opt.loss_now(billed) {
                set(RaCategory::LossReserve, planned_cost - planned_revenue);
            }
        }
        M::RevenueBased => {
            let cos = if planned_revenue > Decimal::ZERO { round_to(billed * planned_cost / planned_revenue, dl) } else { Decimal::ZERO };
            set(RaCategory::Wip, cost_cap - cos);
            set(RaCategory::UnrealisedCostReserve, cos - cost);
            for r in &key.reserves {
                set(RaCategory::Reserve(r.name.clone()), billed * r.percent / Decimal::ONE_HUNDRED);
            }
            out.revenue = billed;
        }
        M::RevenuePoc => {
            if planned_revenue <= Decimal::ZERO {
                return Err(err(ControllingRejection::Invalid("planned revenue of the project-result-valuation key")));
            }
            let poc = (billed / planned_revenue).min(Decimal::ONE).max(Decimal::ZERO);
            let cos = round_to(poc * planned_cost, dl);
            set(RaCategory::Wip, cost_cap - cos);
            set(RaCategory::UnrealisedCostReserve, cos - cost);
            if planned_cost > planned_revenue && opt.loss_now(billed) {
                set(RaCategory::LossReserve, (Decimal::ONE - poc) * (planned_cost - planned_revenue));
            }
            for r in &key.reserves {
                set(RaCategory::Reserve(r.name.clone()), billed * r.percent / Decimal::ONE_HUNDRED);
            }
            out.poc = poc;
            out.revenue = billed;
        }
        M::ResourceRelated => {
            // Right to invoice (PROJ-112): costs not yet billed at their sales value.
            let profile = opt
                .rrb_profile
                .as_ref()
                .and_then(|p| cfg.projects.rrb_profiles.get(p))
                .ok_or_else(|| err(ControllingRejection::NotConfigured("resource-related billing profile")))?;
            let unbilled = crate::projects::rrb::unbilled_value(cfg, st, wbs, profile, upto, dl);
            set(RaCategory::ContractAsset, unbilled);
            out.revenue = billed + unbilled;
        }
    }
    Ok(out)
}

/// (balance-sheet account, P&L or second balance-sheet account, sign of the balance-sheet side)
fn accounts<'a>(key: &'a ResultsAnalysisKey, c: &RaCategory) -> R<(&'a str, &'a str, Decimal, bool)> {
    let a = &key.accounts;
    let one = Decimal::ONE;
    Ok(match c {
        RaCategory::Wip => (a.wip.as_str(), a.wip_change.as_str(), one, false),
        RaCategory::ContractAsset => (a.contract_asset.as_str(), a.revenue_adjustment.as_str(), one, false),
        RaCategory::ContractLiability => (a.contract_liability.as_str(), a.revenue_adjustment.as_str(), -one, false),
        RaCategory::LossReserve => (a.loss_reserve.as_str(), a.loss_expense.as_str(), -one, false),
        RaCategory::UnrealisedCostReserve => (a.unrealised_reserve.as_str(), a.unrealised_expense.as_str(), -one, false),
        RaCategory::DownPaymentOffset => {
            let off = a.down_payment_offset.as_deref().ok_or_else(|| err(ControllingRejection::NotConfigured("down-payment offset account")))?;
            (off, a.contract_asset.as_str(), one, true)
        }
        RaCategory::Reserve(n) => {
            let r =
                key.reserves.iter().find(|r| &r.name == n).ok_or_else(|| err(ControllingRejection::Unknown { what: "reserve", id: n.clone() }))?;
            (r.provision.as_str(), r.expense.as_str(), -one, false)
        }
    })
}

pub(crate) fn run(cfg: &Config, st: &State, r: &RaRun) -> R<Draft> {
    let (fy, period) = fiscal(cfg, r.date)?;
    crate::projects::ra::check_cutoff(cfg, &r.wbs, (fy, period))?;
    let key =
        wbs_master(cfg, &r.wbs)?.results_analysis.as_ref().ok_or_else(|| err(ControllingRejection::NotConfigured("project-result-valuation key")))?;
    let vals = calculate(cfg, st, &r.wbs, (fy, period))?;
    let dt = doc_type(cfg)?;
    let obj = Obj::wbs(&r.wbs);
    let mut cats: BTreeSet<RaCategory> = vals.targets.keys().cloned().collect();
    cats.extend(st.controlling.ra.keys().filter(|(o, _)| *o == obj).map(|(_, c)| c.clone()));
    let mut rec = ControllingRecord::new(ControllingKind::ResultsAnalysis);
    let mut lines = Vec::new();
    for c in cats {
        let target = vals.targets.get(&c).copied().unwrap_or_default();
        let (bs, other, sign, counter) = accounts(key, &c)?;
        let posted = st.controlling.ra.get(&(obj.clone(), c.clone())).copied().unwrap_or_default();
        // Balance-sheet side in the account's sign: assets debit, reserves credit.
        let t_local = target * sign;
        let t_group = if t_local.is_zero() { Decimal::ZERO } else { group_of(cfg, &dt, t_local, r.date)? };
        let (l, g) = (t_local - posted.local, t_group - posted.group);
        if l.is_zero() && g.is_zero() {
            continue;
        }
        lines.push(ledger_line(bs, l, g, None));
        lines.push(ledger_line(other, -l, -g, None));
        rec.events.push(ControllingEvent::Ra {
            object: obj.clone(),
            category: c,
            account: bs.to_string(),
            counter: if counter { Some(other.to_string()) } else { None },
            local: l,
            group: g,
        });
    }
    if rec.events.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let mut d = draft(cfg, r.date, format!("Project result valuation {} {fy}/{period}", r.wbs), rec)?;
    d.lines = lines;
    Ok(d)
}
