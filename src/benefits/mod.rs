//! Employee benefits and share-based payment (the benefits spec).
//!
//! Plans are configuration (`BenefitsConfig.plans`), each of a kind with its own accounts:
//!
//! * short-term benefits (leave encashment, bonus): the provision is brought to the balance the
//!   company measures at a date; the difference posts to expense by cost object. Payment goes
//!   through payroll (a wage type whose expense account is the provision, assigned to the plan);
//! * defined contribution plans: the contribution for a period is expense and a payable to the
//!   fund (outside payroll; inside payroll it is an employer contribution wage type);
//! * defined benefit plans and other long-term benefits: the actuary's figures are inputs. The
//!   period cost (current and past service cost, interest on the obligation and on plan assets,
//!   interest on the asset-ceiling effect), contributions to the fund, benefits paid from the
//!   plan or by the company and settlements post as given; a valuation at a date (closing
//!   obligation, plan assets and asset-ceiling effect) posts the remeasurement: to other
//!   comprehensive income for a defined benefit plan, to profit or loss for other long-term
//!   benefits. Country formulas (e.g. a statutory gratuity) are the actuary's or a compliance
//!   pack's: the kernel holds none;
//! * share-based payment, equity-settled: the grant-date fair value of each tranche is spread
//!   over its vesting period with true-ups for the number expected to vest (forfeitures);
//!   exercise moves the reserve to share capital and premium with the cash received; a vested
//!   option that lapses may be transferred within equity;
//! * share-based payment, cash-settled: the liability is remeasured at each run at the fair value
//!   of the date for the units expected to vest and the vested part of the period; settlement
//!   releases the liability with the difference to expense.
//!
//! Plan and grant lines carry the plan or grant id as assignment; amounts are worked out from
//! the ledger balances by assignment. The grant register is re-derived from `Document.benefits`
//! and audited against the reserve and liability balances.

use crate::engine::{account, decimals, round_to, Draft, MAX_AMOUNT};
use crate::model::*;
use crate::payroll::{assign, distribute, line, CostShare};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

fn invalid(s: impl Into<String>) -> Rejection {
    Rejection::BenefitsInvalid(s.into())
}

// ---------------------------------------------------------------- configuration

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PlanKind {
    ShortTerm,
    DefinedContribution,
    DefinedBenefit,
    OtherLongTerm,
    EquitySettled,
    CashSettled,
}

/// Account roles of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BRole {
    /// Short-term and defined contribution expense; share-based payment expense.
    Expense,
    /// Short-term provision.
    Provision,
    /// Defined contribution payable (to the fund).
    ContributionPayable,
    /// Defined benefit obligation (present value).
    Obligation,
    /// Plan assets (fair value).
    PlanAssets,
    /// Effect of the asset ceiling (contra to plan assets).
    AssetCeiling,
    CurrentServiceCost,
    /// Past service cost and curtailment (fallback: current service cost).
    PastServiceCost,
    /// Interest on the obligation (and on the asset-ceiling effect).
    InterestCost,
    /// Interest on plan assets (fallback: interest cost, i.e. net interest).
    InterestIncome,
    /// Actuarial gains and losses on the obligation (other comprehensive income for defined
    /// benefit plans; for other long-term benefits a profit-and-loss account, fallback current
    /// service cost).
    Remeasurement,
    /// Return on plan assets excluding interest (fallback: remeasurement).
    AssetRemeasurement,
    /// Change in the asset-ceiling effect excluding interest (fallback: remeasurement).
    CeilingRemeasurement,
    /// Gain or loss on settlement (fallback: past service cost).
    SettlementGainLoss,
    /// Contributions to the plan: bank clearing or the fund's payable (vendor account with the
    /// plan's partner).
    Funding,
    /// Benefits the company pays itself: payable to the employee.
    BenefitPayable,
    /// Equity-settled: share-based payment reserve (equity).
    Reserve,
    /// Cash-settled: liability.
    Liability,
    /// Exercise: cash received from employees (bank clearing or receivable).
    ExerciseReceipt,
    ShareCapital,
    SharePremium,
    /// Vested options lapsed: transfer of the reserve within equity (none: the reserve stays).
    LapseTransfer,
    /// Cash-settled: payable on settlement.
    Settlement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub kind: PlanKind,
    pub currency: String,
    pub accounts: BTreeMap<BRole, String>,
    /// Fund, trust or insurer: partner of the contribution payable and of funding items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    /// Equity-settled: nominal value per share issued on exercise.
    #[serde(default)]
    pub nominal: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenefitsConfig {
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    pub plans: BTreeMap<String, Plan>,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenefitsRequest {
    /// Short-term: provision brought to the measured balance.
    Accrue(Accrual),
    /// Defined contribution for a period (outside payroll).
    Contribute(Contribution),
    /// Defined benefit / other long-term: period cost from the actuary.
    Cost(PlanCost),
    /// Contribution paid into the plan's assets.
    Fund(PlanAmount),
    /// Benefits paid to employees.
    Pay(BenefitPaid),
    /// Settlement of all or part of the obligation.
    Settle(Settlement),
    /// Actuarial valuation: the remeasurement.
    Remeasure(Valuation),
    /// Share-based payment: grant (a register entry without value).
    Grant(Box<Grant>),
    /// Share-based payment: expense true-up (equity) or remeasurement (cash) at a date.
    Run(ShareRun),
    /// Exercise (equity) or settlement (cash) of vested instruments.
    Exercise(Exercise),
    /// Vested instruments that lapse unexercised.
    Lapse(Lapse),
}

impl BenefitsRequest {
    pub fn transaction(&self) -> &'static str {
        "Benefits"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accrual {
    pub plan: String,
    pub date: Date,
    /// The obligation measured at the date (positive).
    pub balance: Decimal,
    /// Assignment of the provision (default: the plan id), e.g. a plan year.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contribution {
    pub plan: String,
    pub date: Date,
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanCost {
    pub plan: String,
    pub date: Date,
    #[serde(default)]
    pub current_service_cost: Decimal,
    #[serde(default)]
    pub past_service_cost: Decimal,
    #[serde(default)]
    pub interest_cost: Decimal,
    #[serde(default)]
    pub interest_income: Decimal,
    /// Interest on the effect of the asset ceiling.
    #[serde(default)]
    pub ceiling_interest: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanAmount {
    pub plan: String,
    pub date: Date,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenefitPaid {
    pub plan: String,
    pub date: Date,
    pub amount: Decimal,
    /// Paid out of the plan's assets (else by the company).
    pub from_assets: bool,
    /// Employee paid by the company (when the payable is a vendor account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settlement {
    pub plan: String,
    pub date: Date,
    /// Obligation settled (present value at the settlement date).
    pub obligation: Decimal,
    /// Plan assets distributed.
    #[serde(default)]
    pub assets: Decimal,
    /// Paid by the company directly.
    #[serde(default)]
    pub paid: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Valuation {
    pub plan: String,
    pub date: Date,
    /// Closing present value of the obligation (positive).
    pub obligation: Decimal,
    /// Closing fair value of plan assets.
    #[serde(default)]
    pub assets: Decimal,
    /// Effect of the asset ceiling (positive: the part of the surplus not recognised).
    #[serde(default)]
    pub ceiling: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tranche {
    pub vest: Date,
    /// Instruments (options, shares, units) granted in the tranche.
    pub instruments: Decimal,
    /// Grant-date fair value per instrument.
    pub fair_value: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub id: String,
    pub plan: String,
    pub date: Date,
    pub tranches: Vec<Tranche>,
    /// Equity-settled: price the employee pays per share on exercise.
    #[serde(default)]
    pub exercise_price: Decimal,
    /// Employee (or group) of the grant; partner of a cash settlement item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub employee: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRun {
    pub grant: String,
    pub date: Date,
    /// Per tranche the instruments expected to vest (after the vesting date: those vested).
    pub expected: Vec<Decimal>,
    /// Cash-settled: fair value per unit at the date, per tranche.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fair_value: Vec<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exercise {
    pub grant: String,
    pub date: Date,
    pub tranche: usize,
    pub instruments: Decimal,
    /// Cash-settled: amount paid to the employee.
    #[serde(default)]
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lapse {
    pub grant: String,
    pub date: Date,
    pub tranche: usize,
    pub instruments: Decimal,
}

// ---------------------------------------------------------------- records and state

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenefitRecord {
    /// Plan or grant id.
    pub id: String,
    pub event: BenefitEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenefitEvent {
    Accrued {
        balance: Decimal,
    },
    Contributed {
        amount: Decimal,
    },
    Cost {
        amount: Decimal,
    },
    Funded {
        amount: Decimal,
    },
    Paid {
        amount: Decimal,
    },
    Settled {
        gain_loss: Decimal,
    },
    /// Remeasurement posted (gain negative).
    Remeasured {
        amount: Decimal,
    },
    Granted {
        grant: Box<Grant>,
        cash: bool,
    },
    /// Per tranche: expected instruments and cumulative amount (equity: expense recognised;
    /// cash: liability measured before settlements).
    Ran {
        date: Date,
        expected: Vec<Decimal>,
        cumulative: Vec<Decimal>,
    },
    Exercised {
        tranche: usize,
        instruments: Decimal,
        release: Decimal,
    },
    Lapsed {
        tranche: usize,
        instruments: Decimal,
        release: Decimal,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrancheItem {
    pub expected: Decimal,
    pub cumulative: Decimal,
    /// Moved out of the reserve or liability by exercise, settlement or lapse.
    pub released: Decimal,
    pub exercised: Decimal,
    pub lapsed: Decimal,
}

impl TrancheItem {
    /// Reserve (equity) or liability (cash) still held for the tranche.
    pub fn carrying(&self) -> Decimal {
        self.cumulative - self.released
    }
    /// Vested or expected instruments neither exercised nor lapsed.
    pub fn outstanding(&self) -> Decimal {
        self.expected - self.exercised - self.lapsed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantItem {
    pub grant: Grant,
    pub cash: bool,
    pub tranches: Vec<TrancheItem>,
    pub ran_to: Option<Date>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BenefitsState {
    /// Events per plan or grant: (document, event).
    pub events: BTreeMap<String, Vec<(String, BenefitEvent)>>,
    pub grants: BTreeMap<String, GrantItem>,
}

fn fold(events: &[(String, BenefitEvent)]) -> Option<GrantItem> {
    let mut it: Option<GrantItem> = None;
    for (_, e) in events {
        match e {
            BenefitEvent::Granted { grant, cash } => {
                it = Some(GrantItem {
                    grant: (**grant).clone(),
                    cash: *cash,
                    tranches: vec![TrancheItem::default(); grant.tranches.len()],
                    ran_to: None,
                })
            }
            BenefitEvent::Ran { date, expected, cumulative } => {
                if let Some(i) = &mut it {
                    for (t, (x, c)) in i.tranches.iter_mut().zip(expected.iter().zip(cumulative)) {
                        t.expected = *x;
                        t.cumulative = *c;
                    }
                    i.ran_to = Some(*date);
                }
            }
            BenefitEvent::Exercised { tranche, instruments, release } => {
                if let Some(t) = it.as_mut().and_then(|i| i.tranches.get_mut(*tranche)) {
                    t.exercised += *instruments;
                    t.released += *release;
                }
            }
            BenefitEvent::Lapsed { tranche, instruments, release } => {
                if let Some(t) = it.as_mut().and_then(|i| i.tranches.get_mut(*tranche)) {
                    t.lapsed += *instruments;
                    t.released += *release;
                }
            }
            _ => {}
        }
    }
    it
}

impl BenefitsState {
    pub fn apply(&mut self, d: &Document) {
        let mut touched: BTreeSet<String> = BTreeSet::new();
        if let Some(orig) = &d.reverses {
            for (id, ev) in &mut self.events {
                if ev.iter().any(|(n, _)| n == orig) {
                    ev.retain(|(n, _)| n != orig);
                    touched.insert(id.clone());
                }
            }
        }
        for r in &d.benefits {
            self.events.entry(r.id.clone()).or_default().push((d.number.clone(), r.event.clone()));
            touched.insert(r.id.clone());
        }
        for id in touched {
            let ev = self.events.get(&id).cloned().unwrap_or_default();
            if ev.is_empty() {
                self.events.remove(&id);
            }
            match fold(&ev) {
                Some(g) => {
                    self.grants.insert(id, g);
                }
                None => {
                    self.grants.remove(&id);
                }
            }
        }
    }
}

/// A benefits document may be reversed only while it is the latest event of its plans and
/// grants.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    for r in &orig.benefits {
        let last = st.benefits.events.get(&r.id).and_then(|e| e.last()).map(|(n, _)| n.as_str());
        if last != Some(orig.number.as_str()) {
            return Err(Rejection::ReversalBlocked {
                document: orig.number.clone(),
                reason: "a later event of the plan or grant exists; reverse it first",
            });
        }
    }
    Ok(())
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = BenefitsState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.benefits {
        return Err("benefits register differs from the documents".into());
    }
    // Reserve (equity-settled) or liability (cash-settled) per grant = the register's.
    for (id, g) in &s.grants {
        let Some(plan) = cfg.benefits.as_ref().and_then(|b| b.plans.get(&g.grant.plan)) else { continue };
        let role = if g.cash { BRole::Liability } else { BRole::Reserve };
        let Some(acct) = plan.accounts.get(&role) else { continue };
        let ledger = -balance(st, &[], acct, id);
        let register: Decimal = g.tranches.iter().map(TrancheItem::carrying).sum();
        if ledger != register {
            return Err(format!("grant {id}: {ledger} on the ledger, {register} by the register"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- helpers

fn plan<'a>(cfg: &'a Config, id: &str) -> R<(&'a BenefitsConfig, &'a Plan)> {
    let bc = cfg.benefits.as_deref().ok_or_else(|| invalid("employee benefits are not configured"))?;
    let p = bc.plans.get(id).ok_or_else(|| invalid(format!("unknown plan {id}")))?;
    Ok((bc, p))
}

fn acct(cfg: &Config, p: &Plan, role: BRole) -> R<String> {
    use BRole::*;
    let fallback = match role {
        PastServiceCost => Some(CurrentServiceCost),
        InterestIncome => Some(InterestCost),
        AssetRemeasurement | CeilingRemeasurement => Some(Remeasurement),
        SettlementGainLoss => Some(PastServiceCost),
        Remeasurement if p.kind == PlanKind::OtherLongTerm => Some(CurrentServiceCost),
        _ => None,
    };
    match (p.accounts.get(&role), fallback) {
        (Some(a), _) => {
            account(cfg, a)?;
            Ok(a.clone())
        }
        (None, Some(f)) => acct(cfg, p, f),
        (None, None) => Err(invalid(format!("no benefits account for {role:?}"))),
    }
}

/// Document-currency balance of an account for an assignment, the draft's lines included.
fn balance(st: &State, lines: &[Line], account: &str, id: &str) -> Decimal {
    let posted: Decimal = st
        .documents
        .values()
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.account == account && l.assignment.as_deref() == Some(id))
        .map(|l| l.doc)
        .sum();
    posted + lines.iter().filter(|l| l.account == account && l.assignment.as_deref() == Some(id)).map(|l| l.doc).sum::<Decimal>()
}

fn base(bc: &BenefitsConfig, p: &Plan, date: Date, text: String) -> Draft {
    Draft { doc_type: bc.doc_type.clone(), date, currency: p.currency.clone(), text, ..Draft::default() }
}

fn push(cfg: &Config, d: &mut Draft, account: &str, amount: Decimal, id: &str, text: &str) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let mut l = line(cfg, account, &d.currency, amount, d.date)?;
    l.assignment = Some(id.to_string());
    l.text = Some(text.to_string());
    d.lines.push(l);
    Ok(())
}

/// A partner line (fund, employee) on a vendor account; a G/L line otherwise.
fn push_partner(cfg: &Config, d: &mut Draft, account: &str, amount: Decimal, (id, text): (&str, &str), party: (Option<&str>, Option<Date>)) -> R<()> {
    let (partner, due) = party;
    if amount.is_zero() {
        return Ok(());
    }
    let mut l = line(cfg, account, &d.currency, amount, d.date)?;
    l.assignment = Some(id.to_string());
    l.text = Some(text.to_string());
    if matches!(l.role, LineRole::Vendor | LineRole::Customer) {
        let p = partner.ok_or_else(|| invalid(format!("account {account} needs a partner")))?;
        if !cfg.partners.contains_key(p) {
            return Err(invalid(format!("unknown partner {p}")));
        }
        l.partner = Some(p.to_string());
        l.baseline = Some(due.unwrap_or(d.date));
    }
    d.lines.push(l);
    Ok(())
}

/// Expense distributed over cost objects.
fn push_cost(cfg: &Config, d: &mut Draft, account: &str, amount: Decimal, shares: &[CostShare], id: &str, text: &str) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let dp = decimals(cfg, &d.currency)?;
    for (s, part) in distribute(round_to(amount, dp), shares, dp)? {
        if part.is_zero() {
            continue;
        }
        let mut l = line(cfg, account, &d.currency, part, d.date)?;
        assign(&mut l, s.as_ref());
        l.assignment = Some(id.to_string());
        l.text = Some(text.to_string());
        d.lines.push(l);
    }
    Ok(())
}

fn check_amounts(xs: &[Decimal], negative_ok: bool) -> R<()> {
    for x in xs {
        if x.abs() > MAX_AMOUNT || (!negative_ok && *x < Decimal::ZERO) {
            return Err(invalid(format!("amount {x} is negative or too large")));
        }
    }
    Ok(())
}

fn kind_is(p: &Plan, id: &str, kinds: &[PlanKind]) -> R<()> {
    if kinds.contains(&p.kind) {
        Ok(())
    } else {
        Err(invalid(format!("plan {id} is a {:?} plan", p.kind)))
    }
}

fn finish(d: &mut Draft, id: &str, event: BenefitEvent) {
    if d.lines.is_empty() {
        d.event = true;
    }
    d.benefits.push(BenefitRecord { id: id.to_string(), event });
}

// ---------------------------------------------------------------- posting

pub(crate) fn post(cfg: &Config, st: &State, r: &BenefitsRequest) -> R<Draft> {
    use BRole::*;
    use PlanKind::*;
    match r {
        BenefitsRequest::Accrue(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[ShortTerm])?;
            check_amounts(&[x.balance], false)?;
            let key = x.key.clone().unwrap_or_else(|| x.plan.clone());
            let prov = acct(cfg, p, Provision)?;
            let dp = decimals(cfg, &p.currency)?;
            let mut d = base(bc, p, x.date, format!("Benefit accrual {key}"));
            // Provision (credit balance) brought to the measured obligation.
            let change = -round_to(x.balance, dp) - balance(st, &[], &prov, &key);
            push(cfg, &mut d, &prov, change, &key, "Benefit provision")?;
            push_cost(cfg, &mut d, &acct(cfg, p, Expense)?, -change, &x.cost, &key, "Benefit expense")?;
            finish(&mut d, &key, BenefitEvent::Accrued { balance: x.balance });
            Ok(d)
        }
        BenefitsRequest::Contribute(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedContribution])?;
            check_amounts(&[x.amount], true)?;
            let mut d = base(bc, p, x.date, format!("Contribution {}", x.plan));
            push_cost(cfg, &mut d, &acct(cfg, p, Expense)?, x.amount, &x.cost, &x.plan, "Contribution expense")?;
            push_partner(
                cfg,
                &mut d,
                &acct(cfg, p, ContributionPayable)?,
                -x.amount,
                (x.plan.as_str(), "Contribution payable"),
                (p.partner.as_deref(), x.due),
            )?;
            finish(&mut d, &x.plan, BenefitEvent::Contributed { amount: x.amount });
            Ok(d)
        }
        BenefitsRequest::Cost(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedBenefit, OtherLongTerm])?;
            check_amounts(&[x.current_service_cost, x.past_service_cost, x.interest_cost, x.interest_income, x.ceiling_interest], true)?;
            let id = &x.plan;
            let mut d = base(bc, p, x.date, format!("Benefit cost {id}"));
            push_cost(cfg, &mut d, &acct(cfg, p, CurrentServiceCost)?, x.current_service_cost, &x.cost, id, "Current service cost")?;
            push_cost(cfg, &mut d, &acct(cfg, p, PastServiceCost)?, x.past_service_cost, &x.cost, id, "Past service cost")?;
            push(cfg, &mut d, &acct(cfg, p, InterestCost)?, x.interest_cost, id, "Interest on the obligation")?;
            let obligation = x.current_service_cost + x.past_service_cost + x.interest_cost;
            push(cfg, &mut d, &acct(cfg, p, Obligation)?, -obligation, id, "Benefit obligation")?;
            if !x.interest_income.is_zero() {
                push(cfg, &mut d, &acct(cfg, p, PlanAssets)?, x.interest_income, id, "Interest on plan assets")?;
                push(cfg, &mut d, &acct(cfg, p, InterestIncome)?, -x.interest_income, id, "Interest on plan assets")?;
            }
            if !x.ceiling_interest.is_zero() {
                push(cfg, &mut d, &acct(cfg, p, InterestCost)?, x.ceiling_interest, id, "Interest on the asset-ceiling effect")?;
                push(cfg, &mut d, &acct(cfg, p, AssetCeiling)?, -x.ceiling_interest, id, "Asset-ceiling effect")?;
            }
            let total = obligation + x.ceiling_interest - x.interest_income;
            finish(&mut d, id, BenefitEvent::Cost { amount: total });
            Ok(d)
        }
        BenefitsRequest::Fund(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedBenefit, OtherLongTerm])?;
            check_amounts(&[x.amount], false)?;
            let mut d = base(bc, p, x.date, format!("Contribution to plan {}", x.plan));
            push(cfg, &mut d, &acct(cfg, p, PlanAssets)?, x.amount, &x.plan, "Plan assets")?;
            push_partner(
                cfg,
                &mut d,
                &acct(cfg, p, Funding)?,
                -x.amount,
                (x.plan.as_str(), "Contribution to the plan"),
                (p.partner.as_deref(), None),
            )?;
            finish(&mut d, &x.plan, BenefitEvent::Funded { amount: x.amount });
            Ok(d)
        }
        BenefitsRequest::Pay(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedBenefit, OtherLongTerm])?;
            check_amounts(&[x.amount], false)?;
            let mut d = base(bc, p, x.date, format!("Benefits paid {}", x.plan));
            push(cfg, &mut d, &acct(cfg, p, Obligation)?, x.amount, &x.plan, "Benefits paid")?;
            if x.from_assets {
                push(cfg, &mut d, &acct(cfg, p, PlanAssets)?, -x.amount, &x.plan, "Benefits paid from plan assets")?;
            } else {
                push_partner(
                    cfg,
                    &mut d,
                    &acct(cfg, p, BenefitPayable)?,
                    -x.amount,
                    (x.plan.as_str(), "Benefits payable"),
                    (x.partner.as_deref(), None),
                )?;
            }
            finish(&mut d, &x.plan, BenefitEvent::Paid { amount: x.amount });
            Ok(d)
        }
        BenefitsRequest::Settle(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedBenefit, OtherLongTerm])?;
            check_amounts(&[x.obligation, x.assets, x.paid], false)?;
            let mut d = base(bc, p, x.date, format!("Settlement {}", x.plan));
            push(cfg, &mut d, &acct(cfg, p, Obligation)?, x.obligation, &x.plan, "Obligation settled")?;
            push(cfg, &mut d, &acct(cfg, p, PlanAssets)?, -x.assets, &x.plan, "Plan assets distributed")?;
            push_partner(
                cfg,
                &mut d,
                &acct(cfg, p, BenefitPayable)?,
                -x.paid,
                (x.plan.as_str(), "Settlement payable"),
                (x.partner.as_deref(), None),
            )?;
            // Loss (debit) when more is given up than the obligation settled.
            let loss = x.assets + x.paid - x.obligation;
            push(cfg, &mut d, &acct(cfg, p, SettlementGainLoss)?, loss, &x.plan, "Gain or loss on settlement")?;
            finish(&mut d, &x.plan, BenefitEvent::Settled { gain_loss: loss });
            Ok(d)
        }
        BenefitsRequest::Remeasure(x) => {
            let (bc, p) = plan(cfg, &x.plan)?;
            kind_is(p, &x.plan, &[DefinedBenefit, OtherLongTerm])?;
            check_amounts(&[x.obligation, x.assets, x.ceiling], false)?;
            let dp = decimals(cfg, &p.currency)?;
            let id = &x.plan;
            let mut d = base(bc, p, x.date, format!("Remeasurement {id}"));
            // Obligation (credit) to the actuary's closing value: the actuarial gain or loss.
            let ob = acct(cfg, p, Obligation)?;
            let ob_change = -round_to(x.obligation, dp) - balance(st, &[], &ob, id);
            push(cfg, &mut d, &ob, ob_change, id, "Benefit obligation remeasured")?;
            push(cfg, &mut d, &acct(cfg, p, Remeasurement)?, -ob_change, id, "Actuarial gain or loss")?;
            let mut total = -ob_change;
            if !x.assets.is_zero() || p.accounts.contains_key(&PlanAssets) {
                let pa = acct(cfg, p, PlanAssets)?;
                let pa_change = round_to(x.assets, dp) - balance(st, &[], &pa, id);
                push(cfg, &mut d, &pa, pa_change, id, "Plan assets remeasured")?;
                push(cfg, &mut d, &acct(cfg, p, AssetRemeasurement)?, -pa_change, id, "Return on plan assets excluding interest")?;
                total -= pa_change;
            }
            if !x.ceiling.is_zero() || p.accounts.contains_key(&AssetCeiling) {
                let ce = acct(cfg, p, AssetCeiling)?;
                let ce_change = -round_to(x.ceiling, dp) - balance(st, &[], &ce, id);
                push(cfg, &mut d, &ce, ce_change, id, "Asset-ceiling effect")?;
                push(cfg, &mut d, &acct(cfg, p, CeilingRemeasurement)?, -ce_change, id, "Change in the asset-ceiling effect")?;
                total -= ce_change;
            }
            finish(&mut d, id, BenefitEvent::Remeasured { amount: total });
            Ok(d)
        }
        BenefitsRequest::Grant(g) => grant(cfg, st, g),
        BenefitsRequest::Run(x) => run(cfg, st, x),
        BenefitsRequest::Exercise(x) => exercise(cfg, st, x),
        BenefitsRequest::Lapse(x) => lapse(cfg, st, x),
    }
}

fn grant(cfg: &Config, st: &State, g: &Grant) -> R<Draft> {
    let (bc, p) = plan(cfg, &g.plan)?;
    kind_is(p, &g.plan, &[PlanKind::EquitySettled, PlanKind::CashSettled])?;
    if g.id.trim().is_empty() || st.benefits.events.contains_key(&g.id) || bc.plans.contains_key(&g.id) {
        return Err(invalid(format!("grant id {} is empty or taken", g.id)));
    }
    if g.tranches.is_empty() || g.tranches.len() > 100 || !g.date.valid() {
        return Err(invalid(format!("grant {}: 1 to 100 tranches and a valid date", g.id)));
    }
    for t in &g.tranches {
        check_amounts(&[t.instruments, t.fair_value], false)?;
        if !t.vest.valid() || t.vest < g.date {
            return Err(invalid(format!("grant {}: a tranche vests before the grant", g.id)));
        }
    }
    check_amounts(&[g.exercise_price], false)?;
    distribute(Decimal::ZERO, &g.cost, 2)?;
    let mut d = base(bc, p, g.date, format!("Share-based payment grant {}", g.id));
    finish(&mut d, &g.id, BenefitEvent::Granted { grant: Box::new(g.clone()), cash: p.kind == PlanKind::CashSettled });
    Ok(d)
}

fn grant_item<'a>(cfg: &'a Config, st: &'a State, id: &str) -> R<(&'a GrantItem, &'a BenefitsConfig, &'a Plan)> {
    let g = st.benefits.grants.get(id).ok_or_else(|| invalid(format!("unknown grant {id}")))?;
    let (bc, p) = plan(cfg, &g.grant.plan)?;
    Ok((g, bc, p))
}

/// Part of the vesting period of a tranche that has passed at a date (0 to 1).
fn elapsed(grant: Date, vest: Date, at: Date) -> R<Decimal> {
    let total = grant.days_until(vest);
    if total <= 0 || at >= vest {
        return Ok(Decimal::ONE);
    }
    let done = grant.days_until(at).max(0);
    Decimal::from(done).checked_div(Decimal::from(total)).ok_or(Rejection::Overflow)
}

fn run(cfg: &Config, st: &State, x: &ShareRun) -> R<Draft> {
    let (g, bc, p) = grant_item(cfg, st, &x.grant)?;
    if x.date < g.grant.date || g.ran_to.is_some_and(|r| x.date <= r) {
        return Err(invalid(format!("grant {}: a run must be after the grant and the last run", x.grant)));
    }
    let n = g.tranches.len();
    if x.expected.len() != n || (g.cash && x.fair_value.len() != n) {
        return Err(invalid(format!("grant {}: give the expected number (and for cash, the fair value) of each of its {n} tranches", x.grant)));
    }
    check_amounts(&x.expected, false)?;
    check_amounts(&x.fair_value, false)?;
    let dp = decimals(cfg, &p.currency)?;
    let mut expected = Vec::with_capacity(n);
    let mut cumulative = Vec::with_capacity(n);
    let mut delta = Decimal::ZERO;
    for (i, (t, item)) in g.grant.tranches.iter().zip(&g.tranches).enumerate() {
        let exp = x.expected.get(i).copied().unwrap_or_default();
        if exp > t.instruments || exp < item.exercised + item.lapsed {
            return Err(invalid(format!("grant {} tranche {i}: {exp} expected of {} granted", x.grant, t.instruments)));
        }
        let part = elapsed(g.grant.date, t.vest, x.date)?;
        let cum = if g.cash {
            // Liability for the units still outstanding at today's fair value, plus what
            // settlements have released (the cumulative is gross of releases).
            let fv = x.fair_value.get(i).copied().unwrap_or_default();
            let target = round_to(
                fv.checked_mul(exp - item.exercised - item.lapsed).ok_or(Rejection::Overflow)?.checked_mul(part).ok_or(Rejection::Overflow)?,
                dp,
            );
            target + item.released
        } else {
            round_to(t.fair_value.checked_mul(exp).ok_or(Rejection::Overflow)?.checked_mul(part).ok_or(Rejection::Overflow)?, dp)
        };
        if cum.abs() > MAX_AMOUNT {
            return Err(invalid("amount too large"));
        }
        delta += cum - item.cumulative;
        expected.push(exp);
        cumulative.push(cum);
    }
    let id = &x.grant;
    let mut d = base(bc, p, x.date, format!("Share-based payment {id} at {}", x.date));
    let side = if g.cash { BRole::Liability } else { BRole::Reserve };
    push_cost(cfg, &mut d, &acct(cfg, p, BRole::Expense)?, delta, &g.grant.cost, id, "Share-based payment expense")?;
    push(cfg, &mut d, &acct(cfg, p, side)?, -delta, id, if g.cash { "Share-based payment liability" } else { "Share-based payment reserve" })?;
    finish(&mut d, id, BenefitEvent::Ran { date: x.date, expected, cumulative });
    Ok(d)
}

/// Checks of an exercise or lapse; the reserve or liability share of the instruments.
fn release_of(g: &GrantItem, id: &str, tranche: usize, instruments: Decimal, date: Date, dp: u32) -> R<Decimal> {
    let t = g.grant.tranches.get(tranche).ok_or_else(|| invalid(format!("grant {id} has no tranche {tranche}")))?;
    let item = g.tranches.get(tranche).ok_or_else(|| invalid(format!("grant {id} has no tranche {tranche}")))?;
    if date < t.vest || g.ran_to.is_none_or(|r| r < t.vest) {
        return Err(invalid(format!("grant {id} tranche {tranche}: not vested, or not run to its vesting date {}", t.vest)));
    }
    let out = item.outstanding();
    if instruments <= Decimal::ZERO || instruments > out {
        return Err(invalid(format!("grant {id} tranche {tranche}: {instruments} of {out} outstanding")));
    }
    if instruments == out {
        return Ok(item.carrying());
    }
    Ok(round_to(item.carrying().checked_mul(instruments).ok_or(Rejection::Overflow)?.checked_div(out).ok_or(Rejection::Overflow)?, dp))
}

fn exercise(cfg: &Config, st: &State, x: &Exercise) -> R<Draft> {
    let (g, bc, p) = grant_item(cfg, st, &x.grant)?;
    check_amounts(&[x.instruments, x.amount], false)?;
    let dp = decimals(cfg, &p.currency)?;
    let release = release_of(g, &x.grant, x.tranche, x.instruments, x.date, dp)?;
    let id = &x.grant;
    let mut d = base(bc, p, x.date, format!("Exercise {id}"));
    if g.cash {
        // Liability released; the difference to the amount paid is expense.
        push(cfg, &mut d, &acct(cfg, p, BRole::Liability)?, release, id, "Share-based payment liability settled")?;
        push_cost(cfg, &mut d, &acct(cfg, p, BRole::Expense)?, round_to(x.amount, dp) - release, &g.grant.cost, id, "Share-based payment expense")?;
        let partner = g.grant.employee.as_deref();
        push_partner(cfg, &mut d, &acct(cfg, p, BRole::Settlement)?, -round_to(x.amount, dp), (id.as_str(), "Cash settlement"), (partner, None))?;
    } else {
        let cash = round_to(x.instruments.checked_mul(g.grant.exercise_price).ok_or(Rejection::Overflow)?, dp);
        let capital = round_to(x.instruments.checked_mul(p.nominal).ok_or(Rejection::Overflow)?, dp);
        push(cfg, &mut d, &acct(cfg, p, BRole::ExerciseReceipt)?, cash, id, "Exercise price received")?;
        push(cfg, &mut d, &acct(cfg, p, BRole::Reserve)?, release, id, "Share-based payment reserve")?;
        push(cfg, &mut d, &acct(cfg, p, BRole::ShareCapital)?, -capital, id, "Share capital")?;
        push(cfg, &mut d, &acct(cfg, p, BRole::SharePremium)?, capital - cash - release, id, "Share premium")?;
    }
    finish(&mut d, id, BenefitEvent::Exercised { tranche: x.tranche, instruments: x.instruments, release });
    Ok(d)
}

fn lapse(cfg: &Config, st: &State, x: &Lapse) -> R<Draft> {
    let (g, bc, p) = grant_item(cfg, st, &x.grant)?;
    check_amounts(&[x.instruments], false)?;
    let dp = decimals(cfg, &p.currency)?;
    let mut release = release_of(g, &x.grant, x.tranche, x.instruments, x.date, dp)?;
    let id = &x.grant;
    let mut d = base(bc, p, x.date, format!("Lapse {id}"));
    if g.cash {
        // The liability for units that lapse is written back to expense.
        push(cfg, &mut d, &acct(cfg, p, BRole::Liability)?, release, id, "Share-based payment liability lapsed")?;
        push_cost(cfg, &mut d, &acct(cfg, p, BRole::Expense)?, -release, &g.grant.cost, id, "Share-based payment expense")?;
    } else if let Some(to) = p.accounts.get(&BRole::LapseTransfer) {
        // Expense is not reversed; the reserve may be transferred within equity.
        account(cfg, to)?;
        push(cfg, &mut d, &acct(cfg, p, BRole::Reserve)?, release, id, "Share-based payment reserve")?;
        push(cfg, &mut d, to, -release, id, "Lapsed options transferred")?;
    } else {
        release = Decimal::ZERO;
    }
    finish(&mut d, id, BenefitEvent::Lapsed { tranche: x.tranche, instruments: x.instruments, release });
    Ok(d)
}
