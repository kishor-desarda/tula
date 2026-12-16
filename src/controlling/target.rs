//! Cost centre target costs and variances (AST-B58). A read-only report of the cost module:
//! nothing is posted.
//!
//! A cost centre plan holds, per fiscal year, plan costs by element split into a fixed and a
//! variable part, and the plan quantity of each activity type the cost centre provides. Plan
//! values are spread evenly over the periods of the year. For the periods 1 to `upto`:
//! - operating rate of an activity type = activity allocated (actual quantity) / plan quantity;
//! - target cost of a row = fixed plan + variable plan x the operating rate of the row's
//!   activity type (a row without activity type, or with an activity type without plan
//!   quantity, is fully fixed);
//! - actual cost of an element = the cost centre's values on it, without the credits of its own
//!   activity allocations;
//! - input variance = actual - target (per element and in total); output variance = target -
//!   credit of the activity allocations; total variance = actual - credit = what remains on the
//!   cost centre.
//!
//! Amounts are in company currency, rounded to its decimals per row.

use super::*;
use crate::engine::{div, mul, round_to};

/// One plan row of a cost centre: annual fixed and variable plan cost of an element.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRow {
    pub element: String,
    /// Activity type whose operating rate drives the variable part.
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub fixed: Decimal,
    #[serde(default)]
    pub variable: Decimal,
}

/// Plan of a cost centre for a fiscal year.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCenterPlan {
    pub cost_center: String,
    pub fiscal_year: i32,
    /// Plan quantity of each activity type for the year.
    #[serde(default)]
    pub activities: BTreeMap<String, Decimal>,
    #[serde(default)]
    pub rows: Vec<PlanRow>,
}

/// Plan, target and actual cost of one element.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetRow {
    pub element: String,
    pub plan: Decimal,
    pub target: Decimal,
    pub actual: Decimal,
    /// Actual minus target.
    pub variance: Decimal,
}

/// Plan and actual output of one activity type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityOutput {
    pub activity: String,
    pub plan_quantity: Decimal,
    pub actual_quantity: Decimal,
    /// Actual / plan quantity (none without plan quantity).
    pub operating_rate: Option<Decimal>,
    /// Credited to the cost centre by its activity allocations (positive).
    pub credit: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostCenterVariance {
    pub cost_center: String,
    pub fiscal_year: i32,
    /// Periods 1 to `upto`.
    pub upto: u32,
    pub rows: Vec<TargetRow>,
    pub activities: Vec<ActivityOutput>,
    pub plan: Decimal,
    pub target: Decimal,
    pub actual: Decimal,
    pub credit: Decimal,
    /// Actual - target.
    pub input_variance: Decimal,
    /// Target - credit.
    pub output_variance: Decimal,
    /// Actual - credit (input plus output variance).
    pub total_variance: Decimal,
}

/// Credits of a cost centre's own activity allocations in periods 1..=upto of a year, per
/// activity type: (element, value credited, quantity), read from the documents (reversals
/// count against their originals in their own period).
fn credits(st: &State, cc: &str, fy: i32, upto: u32) -> R<BTreeMap<String, (String, Decimal, Decimal)>> {
    let me = Obj::cc(cc);
    let mut out: BTreeMap<String, (String, Decimal, Decimal)> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.fiscal_year != fy || d.period == 0 || d.period > upto {
            continue;
        }
        let orig = d.reverses.as_ref().and_then(|o| st.documents.get(o)).and_then(|o| o.controlling.as_deref());
        let recs = [(orig, Decimal::NEGATIVE_ONE), (d.controlling.as_deref(), Decimal::ONE)];
        for (rec, sign) in recs {
            let Some(rec) = rec else { continue };
            for e in &rec.entries {
                let Some(Resource::Activity { cost_center, activity }) = &e.resource else { continue };
                if e.statistical || e.object != me || cost_center != cc {
                    continue;
                }
                let slot = out.entry(activity.clone()).or_insert_with(|| (e.element.clone(), Decimal::ZERO, Decimal::ZERO));
                slot.1 = slot.1.checked_sub(mul(e.local, sign)?).ok_or(Rejection::Overflow)?;
                slot.2 = slot.2.checked_sub(mul(e.quantity, sign)?).ok_or(Rejection::Overflow)?;
            }
        }
    }
    Ok(out)
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

/// Target costs and variances of a cost centre for periods 1 to `upto` of a fiscal year.
pub fn cost_center_variance(cfg: &Config, st: &State, cost_center: &str, fiscal_year: i32, upto: u32) -> R<CostCenterVariance> {
    check_cost_center(cfg, cost_center)?;
    let periods = crate::assets::calc::calendar_periods(cfg, fiscal_year);
    if upto == 0 || upto > periods {
        return Err(err(ControllingRejection::Invalid("period outside the fiscal year")));
    }
    let dl = dl(cfg)?;
    // Share of the year covered (multiplied first, so whole numbers stay exact).
    let part = |x: Decimal| -> R<Decimal> { div(mul(x, Decimal::from(upto))?, Decimal::from(periods)) };
    let empty = CostCenterPlan::default();
    let plan = cfg.controlling.plans.iter().find(|p| p.cost_center == cost_center && p.fiscal_year == fiscal_year).unwrap_or(&empty);
    let credits = credits(st, cost_center, fiscal_year, upto)?;
    let mut out = CostCenterVariance { cost_center: cost_center.to_string(), fiscal_year, upto, ..CostCenterVariance::default() };
    // Operating rates.
    let mut rates: BTreeMap<String, Decimal> = BTreeMap::new();
    let names: BTreeSet<&String> = plan.activities.keys().chain(credits.keys()).collect();
    for a in names {
        let plan_q = part(plan.activities.get(a).copied().unwrap_or_default())?;
        let (credit, actual_q) = credits.get(a).map(|(_, v, q)| (*v, *q)).unwrap_or_default();
        let rate = if plan_q.is_zero() { None } else { Some(div(actual_q, plan_q)?) };
        if let Some(r) = rate {
            rates.insert(a.clone(), r);
        }
        out.credit = add(out.credit, credit)?;
        out.activities.push(ActivityOutput { activity: a.clone(), plan_quantity: plan_q, actual_quantity: actual_q, operating_rate: rate, credit });
    }
    // Plan and target per element.
    let mut rows: BTreeMap<String, TargetRow> = BTreeMap::new();
    for r in &plan.rows {
        let fixed = part(r.fixed)?;
        let variable = part(r.variable)?;
        let rate = r.activity.as_ref().and_then(|a| rates.get(a)).copied().unwrap_or(Decimal::ONE);
        let row = rows.entry(r.element.clone()).or_insert_with(|| TargetRow { element: r.element.clone(), ..TargetRow::default() });
        row.plan = add(row.plan, round_to(add(fixed, variable)?, dl))?;
        row.target = add(row.target, round_to(add(fixed, mul(variable, rate)?)?, dl))?;
    }
    // Actual per element, own activity credits added back.
    let me = Obj::cc(cost_center);
    for ((o, fy, p, el), v) in &st.controlling.values {
        if *o != me || *fy != fiscal_year || *p == 0 || *p > upto {
            continue;
        }
        let row = rows.entry(el.clone()).or_insert_with(|| TargetRow { element: el.clone(), ..TargetRow::default() });
        row.actual = add(row.actual, v.local)?;
    }
    for (el, v, _) in credits.values() {
        let row = rows.entry(el.clone()).or_insert_with(|| TargetRow { element: el.clone(), ..TargetRow::default() });
        row.actual = add(row.actual, *v)?;
    }
    for (_, mut row) in rows {
        if row.plan.is_zero() && row.target.is_zero() && row.actual.is_zero() {
            continue;
        }
        row.variance = sub(row.actual, row.target)?;
        out.plan = add(out.plan, row.plan)?;
        out.target = add(out.target, row.target)?;
        out.actual = add(out.actual, row.actual)?;
        out.rows.push(row);
    }
    out.input_variance = sub(out.actual, out.target)?;
    out.output_variance = sub(out.target, out.credit)?;
    out.total_variance = sub(out.actual, out.credit)?;
    Ok(out)
}
