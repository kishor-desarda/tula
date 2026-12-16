//! Contract state, changed only by the revenue records of posted documents (a reversal applies
//! its original's record with the opposite sign), so `check::audit` re-derives it.

use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostPool {
    pub capitalised: Decimal,
    pub amortised: Decimal,
    pub impaired: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractState {
    /// Current definition (creation plus modifications).
    pub contract: Contract,
    /// Obligation -> (revenue at the last prospective modification / termination, progress
    /// then).
    pub bases: BTreeMap<String, (Decimal, Decimal)>,
    pub terminated: bool,
    /// Measured progress (fraction) of progress-method obligations.
    pub progress: BTreeMap<String, Decimal>,
    /// Point-in-time obligations satisfied, with the event date.
    pub events: BTreeMap<String, Date>,
    /// Posted values (company currency; billed also in group currency).
    pub billed: (Decimal, Decimal),
    pub revenue: BTreeMap<String, Decimal>,
    pub financing_expense: Decimal,
    pub financing_income: Decimal,
    pub asset: Decimal,
    pub liability: Decimal,
    pub costs: BTreeMap<CostKind, CostPool>,
    /// Deferred cost of goods released to cost of sales, by obligation.
    pub cost_released: BTreeMap<String, (Decimal, Decimal)>,
    /// Non-cash consideration received (fair value), part of the billings.
    pub non_cash: Decimal,
    /// Supplier cost of agent items passed through so far, by obligation.
    pub agent: BTreeMap<String, Decimal>,
    /// Posted run entries with their posting date (reversals negated), for the disclosures.
    pub history: Vec<(Date, RunEntry)>,
    /// Contract in the customer's currency: position layers and values in that currency.
    pub fx: super::fx::FxState,
    /// Onerous contract provision (company currency).
    pub onerous: Decimal,
    /// Allowance for expected credit loss on the contract asset (company currency).
    pub allowance: Decimal,
    /// Right of return: refund liability and return asset by obligation (REV-050).
    pub returns: BTreeMap<String, super::returns::ReturnPosition>,
    /// Repurchase agreements by obligation (REV-051).
    pub repurchase: BTreeMap<String, super::repurchase::RepurchasePosition>,
}

impl ContractState {
    pub fn new(contract: Contract) -> Self {
        Self {
            contract,
            bases: BTreeMap::new(),
            terminated: false,
            progress: BTreeMap::new(),
            events: BTreeMap::new(),
            billed: (Decimal::ZERO, Decimal::ZERO),
            revenue: BTreeMap::new(),
            financing_expense: Decimal::ZERO,
            financing_income: Decimal::ZERO,
            asset: Decimal::ZERO,
            liability: Decimal::ZERO,
            costs: BTreeMap::new(),
            non_cash: Decimal::ZERO,
            cost_released: BTreeMap::new(),
            agent: BTreeMap::new(),
            history: Vec::new(),
            fx: super::fx::FxState::default(),
            onerous: Decimal::ZERO,
            allowance: Decimal::ZERO,
            returns: BTreeMap::new(),
            repurchase: BTreeMap::new(),
        }
    }

    pub fn obligation(&self, id: &str) -> R<&Obligation> {
        self.contract
            .obligations
            .iter()
            .find(|o| o.id == id)
            .ok_or_else(|| err(RevenueRejection::UnknownObligation { contract: self.contract.id.clone(), obligation: id.to_string() }))
    }

    pub fn revenue_total(&self) -> Decimal {
        self.revenue.values().copied().sum()
    }

    /// Latest expected satisfaction date of the obligations (time-based: end of the period).
    pub fn expected_end(&self) -> Option<Date> {
        self.contract
            .obligations
            .iter()
            .filter_map(|o| match (&o.expected_end, &o.method) {
                (Some(e), _) => Some(*e),
                (None, Method::Time { start, months }) => Some(calc::add_months(*start, *months)),
                _ => None,
            })
            .max()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContractsState {
    pub contracts: BTreeMap<String, ContractState>,
}

fn upsert_obligation(list: &mut Vec<Obligation>, o: &Obligation) {
    match list.iter_mut().find(|x| x.id == o.id) {
        Some(x) => *x = o.clone(),
        None => list.push(o.clone()),
    }
}

impl ContractsState {
    /// The contract a sales order belongs to.
    pub fn order_contract(&self, order: &str) -> Option<&str> {
        self.contracts.iter().find(|(_, c)| c.contract.orders.iter().any(|o| o == order)).map(|(k, _)| k.as_str())
    }

    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(orig) = d.reverses.as_ref().and_then(|r| docs.get(r)) {
            if let Some(rec) = orig.revenue.as_deref() {
                self.record(rec, Decimal::NEGATIVE_ONE, d.date);
            }
            return;
        }
        if let Some(rec) = d.revenue.as_deref() {
            self.record(rec, Decimal::ONE, d.date);
        }
    }

    /// Apply a record as if it were posted (used to validate a modification before posting).
    pub(crate) fn apply_record(&mut self, rec: &RevenueRecord, date: Date) {
        self.record(rec, Decimal::ONE, date);
    }

    fn record(&mut self, rec: &RevenueRecord, s: Decimal, date: Date) {
        match rec {
            RevenueRecord::Contract(c) => {
                self.contracts.insert(c.id.clone(), ContractState::new((**c).clone()));
            }
            RevenueRecord::Modification(m) => {
                let x = &m.modification;
                let Some(cs) = self.contracts.get_mut(&x.contract) else { return };
                let c = &mut cs.contract;
                if let Some(p) = x.price {
                    c.price = Some(p);
                }
                for o in x.change.iter().chain(x.add.iter()) {
                    upsert_obligation(&mut c.obligations, o);
                    for (ord, _) in &o.items {
                        if !c.orders.contains(ord) {
                            c.orders.push(ord.clone());
                        }
                    }
                }
                for o in &x.orders {
                    if !c.orders.contains(o) {
                        c.orders.push(o.clone());
                    }
                }
                for v in &x.variable {
                    match c.variable.iter_mut().find(|y| y.id == v.id) {
                        Some(y) => *y = v.clone(),
                        None => c.variable.push(v.clone()),
                    }
                }
                if let Some(b) = x.collectable {
                    c.collectable = b;
                }
                if let Some(t) = &x.discount_to {
                    c.discount_to = t.clone();
                }
                for (o, b, q) in &m.bases {
                    cs.bases.insert(o.clone(), (*b, *q));
                }
                if x.kind == ModKind::Terminate {
                    cs.terminated = true;
                }
            }
            RevenueRecord::Fulfilment { fulfilment: f, fraction } => {
                let Some(cs) = self.contracts.get_mut(&f.contract) else { return };
                match f.progress {
                    Progress::Event(_) => {
                        cs.events.insert(f.obligation.clone(), f.date);
                    }
                    _ => {
                        cs.progress.insert(f.obligation.clone(), *fraction);
                    }
                }
            }
            RevenueRecord::Cost { contract, kind, amount } => {
                if let Some(cs) = self.contracts.get_mut(contract) {
                    cs.costs.entry(*kind).or_default().capitalised += s * *amount;
                }
            }
            RevenueRecord::NonCash { contract, amount } => {
                if let Some(cs) = self.contracts.get_mut(contract) {
                    cs.non_cash += s * *amount;
                }
            }
            RevenueRecord::Repurchase(e) => {
                if let Some(cs) = self.contracts.get_mut(&e.contract) {
                    cs.repurchase.entry(e.obligation.clone()).or_default().apply(e, s);
                }
            }
            RevenueRecord::Returns(e) => {
                if let Some(cs) = self.contracts.get_mut(&e.contract) {
                    cs.returns.entry(e.obligation.clone()).or_default().apply(e, s);
                }
            }
            RevenueRecord::Run(entries) => {
                for e in entries {
                    let Some(cs) = self.contracts.get_mut(&e.contract) else { continue };
                    cs.billed.0 += s * e.billed.0;
                    cs.billed.1 += s * e.billed.1;
                    for (o, v) in &e.revenue {
                        *cs.revenue.entry(o.clone()).or_default() += s * *v;
                    }
                    cs.financing_expense += s * e.financing_expense;
                    cs.financing_income += s * e.financing_income;
                    cs.asset += s * e.asset;
                    cs.liability += s * e.liability;
                    for (k, v) in &e.amortised {
                        cs.costs.entry(*k).or_default().amortised += s * *v;
                    }
                    for (k, v) in &e.impaired {
                        cs.costs.entry(*k).or_default().impaired += s * *v;
                    }
                    for (o, v) in &e.agent {
                        *cs.agent.entry(o.clone()).or_default() += s * *v;
                    }
                    for (o, l, g) in &e.cost_released {
                        let x = cs.cost_released.entry(o.clone()).or_default();
                        (x.0, x.1) = (x.0 + s * *l, x.1 + s * *g);
                    }
                    cs.onerous += s * e.onerous;
                    cs.allowance += s * e.allowance;
                    if let Some(x) = &e.fx {
                        cs.fx.apply(x, s);
                    }
                    let mut h = e.clone();
                    // The contract-currency detail lives in `fx`; history keeps the company
                    // currency.
                    h.fx = None;
                    if s < Decimal::ZERO {
                        h.billed = (-h.billed.0, -h.billed.1);
                        for x in &mut h.revenue {
                            x.1 = -x.1;
                        }
                        h.financing_expense = -h.financing_expense;
                        h.financing_income = -h.financing_income;
                        h.asset = -h.asset;
                        h.liability = -h.liability;
                        for x in h.amortised.iter_mut().chain(h.impaired.iter_mut()) {
                            x.1 = -x.1;
                        }
                        for x in &mut h.agent {
                            x.1 = -x.1;
                        }
                        for x in &mut h.cost_released {
                            (x.1, x.2) = (-x.1, -x.2);
                        }
                        h.onerous = -h.onerous;
                        h.allowance = -h.allowance;
                    }
                    cs.history.push((date, h));
                }
            }
        }
    }
}
