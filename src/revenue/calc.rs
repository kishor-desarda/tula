//! Allocation of the transaction price, progress and recognised revenue per obligation, the
//! significant financing component, the period run, modifications and cost impairment.
//!
//! Recognised revenue of an obligation = base + allocated x (progress - base progress) /
//! (1 - base progress). Base and base progress are zero until a prospective modification or a
//! termination freezes what was recognised by then; the allocation then covers only what is
//! left (unrecognised consideration plus the change, by remaining selling prices). A catch-up
//! modification keeps the bases, so the next run posts the cumulative catch-up.

use super::*;
use crate::sales::{spread, SalesRecord};

pub fn months_between(a: Date, b: Date) -> i64 {
    (i64::from(b.y) * 12 + i64::from(b.m)) - (i64::from(a.y) * 12 + i64::from(a.m))
}

pub fn add_months(d: Date, months: u32) -> Date {
    let total = i64::from(d.y) * 12 + i64::from(d.m) - 1 + i64::from(months);
    let y = i32::try_from(total.div_euclid(12)).unwrap_or(d.y);
    let m = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
    Date::new(y, m, d.d.min(Date::days_in_month(y, m)))
}

/// Months of a period that has started by `date` (the month of `start` counts), at most `n`.
fn months_elapsed(start: Date, date: Date, n: u32) -> u32 {
    if date < start {
        return 0;
    }
    u32::try_from((months_between(start, date) + 1).clamp(0, i64::from(n))).unwrap_or(0)
}

/// Elapsed fraction (0..=1) of a period of `n` months from `start` at the end of `date`: the
/// whole months of the period that have passed plus the days served of the current month (the
/// date itself counts), so a month is earned day by day, not on its first day (issue #133).
pub fn time_fraction(start: Date, date: Date, n: u32) -> Decimal {
    if date < start || n == 0 {
        return Decimal::ZERO;
    }
    let mut k = months_between(start, date).max(0);
    let at = |k: i64| u32::try_from(k).ok().map(|k| add_months(start, k));
    if at(k).is_none_or(|d| d > date) {
        k -= 1;
    }
    let Some(kk) = u32::try_from(k).ok().filter(|k| *k < n) else { return Decimal::ONE };
    let (Some(from), Some(to)) = (at(k), kk.checked_add(1).map(|x| add_months(start, x))) else { return Decimal::ONE };
    let days = from.days_until(to);
    let served = from.days_until(date) + 1;
    if days <= 0 {
        return Decimal::ONE;
    }
    let part = Decimal::from(served.clamp(0, days)) / Decimal::from(days);
    ((Decimal::from(kk) + part) / Decimal::from(n)).clamp(Decimal::ZERO, Decimal::ONE)
}

fn dl(cfg: &Config) -> R<u32> {
    decimals(cfg, &cfg.local_currency)
}

/// Contractual price of an obligation: its own price, else the net value of its sales items.
pub fn obligation_price(st: &State, o: &Obligation) -> R<Decimal> {
    if let Some(p) = o.price {
        return Ok(p);
    }
    let mut sum = Decimal::ZERO;
    for (ord, item) in &o.items {
        let rec = crate::sales::order_record(st, ord)?;
        let v =
            rec.values.iter().find(|v| v.item == *item).ok_or_else(|| err(RevenueRejection::UnknownOrderItem { order: ord.clone(), item: *item }))?;
        sum += v.net_local;
    }
    Ok(sum)
}

/// Upper limits of a financing component (issue #102): a term of at most 100 years and an
/// annual rate of at most 100 %.
pub const FINANCING_MAX_MONTHS: u32 = 1200;

/// Financing component: monthly interest (compounded monthly) over the term; none inside the
/// practical expedient. Refused (overflow) when the amounts leave the decimal range.
pub fn financing_schedule(cfg: &Config, f: &Financing) -> R<Vec<Decimal>> {
    if f.months <= cfg.contracts.expedient_months {
        return Ok(Vec::new());
    }
    if f.months > FINANCING_MAX_MONTHS || f.rate < Decimal::ZERO || f.rate > Decimal::ONE_HUNDRED {
        return Err(Rejection::Overflow);
    }
    let dp = dl(cfg)?;
    let r = f.rate.checked_div(Decimal::from(1200)).ok_or(Rejection::Overflow)?;
    let interest = |bal: Decimal| bal.checked_mul(r).map(|x| round_to(x, dp)).ok_or(Rejection::Overflow);
    let (start, end) = match f.kind {
        FinancingKind::AdvanceReceived => {
            let mut fv = f.principal;
            for _ in 0..f.months {
                fv = fv.checked_add(interest(fv)?).ok_or(Rejection::Overflow)?;
            }
            (f.principal, fv)
        }
        FinancingKind::DeferredPayment => {
            let mut factor = Decimal::ONE;
            let step = Decimal::ONE.checked_add(r).ok_or(Rejection::Overflow)?;
            for _ in 0..f.months {
                factor = factor.checked_mul(step).ok_or(Rejection::Overflow)?;
            }
            (round_to(f.principal.checked_div(factor).ok_or(Rejection::Overflow)?, dp), f.principal)
        }
    };
    let mut out = Vec::new();
    let mut bal = start;
    for k in 0..f.months {
        let i = if k + 1 == f.months { end.checked_sub(bal).ok_or(Rejection::Overflow)? } else { interest(bal)? };
        bal = bal.checked_add(i).ok_or(Rejection::Overflow)?;
        out.push(i);
    }
    Ok(out)
}

/// Financing adjustment of the transaction price (+ advance, - deferred payment).
pub fn financing_adjustment(cfg: &Config, c: &Contract) -> R<Decimal> {
    let Some(f) = &c.financing else { return Ok(Decimal::ZERO) };
    let mut total = Decimal::ZERO;
    for i in financing_schedule(cfg, f)? {
        total = total.checked_add(i).ok_or(Rejection::Overflow)?;
    }
    Ok(match f.kind {
        FinancingKind::AdvanceReceived => total,
        FinancingKind::DeferredPayment => -total,
    })
}

fn financing_accrued(cfg: &Config, c: &Contract, date: Date) -> R<Decimal> {
    let Some(f) = &c.financing else { return Ok(Decimal::ZERO) };
    let s = financing_schedule(cfg, f)?;
    let n = months_elapsed(f.start, date, f.months) as usize;
    Ok(s.iter().take(n).copied().sum())
}

/// Transaction price: fixed price (or the obligations' prices) + variable consideration +
/// financing adjustment.
pub fn transaction_price(cfg: &Config, st: &State, cs: &ContractState) -> R<Decimal> {
    let c = &cs.contract;
    let base = match c.price {
        Some(p) => p,
        None => {
            let mut s = Decimal::ZERO;
            for o in &c.obligations {
                s += super::fx::obligation_price(cfg, st, c, o)?;
            }
            s
        }
    };
    let var: Decimal = c.variable.iter().map(|v| v.amount).sum();
    // Non-refundable upfront fees are part of the price (REV-052).
    let fees = super::upfront::fees_total(st, c)?;
    Ok(base + var + fees + financing_adjustment(cfg, c)?)
}

fn base_of(cs: &ContractState, o: &str) -> (Decimal, Decimal) {
    cs.bases.get(o).copied().unwrap_or((Decimal::ZERO, Decimal::ZERO))
}

/// Allocated transaction price per obligation (what is left to recognise after its base).
pub fn allocate(cfg: &Config, st: &State, cs: &ContractState) -> R<BTreeMap<String, Decimal>> {
    let c = &cs.contract;
    if cs.terminated {
        // A terminated contract keeps what it recognised (the bases); the unearned rest of the
        // price is not allocated.
        return Ok(c.obligations.iter().map(|o| (o.id.clone(), Decimal::ZERO)).collect());
    }
    let dp = super::fx::contract_decimals(cfg, c)?;
    let tp = transaction_price(cfg, st, cs)?;
    let mut direct: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut pool = tp;
    for o in &c.obligations {
        let (b, q) = base_of(cs, &o.id);
        pool -= b;
        let d: Decimal = c.variable.iter().filter(|v| v.obligation.as_deref() == Some(o.id.as_str())).map(|v| v.amount).sum();
        let d = d + super::upfront::fees_to(st, c, &o.id)?;
        let d = round_to(d * (Decimal::ONE - q), dp);
        pool -= d;
        direct.insert(o.id.clone(), d);
    }
    let weights: Vec<Decimal> = c
        .obligations
        .iter()
        .map(|o| {
            let q = base_of(cs, &o.id).1;
            if q >= Decimal::ONE {
                Decimal::ZERO
            } else {
                o.ssp * (Decimal::ONE - q)
            }
        })
        .collect();
    let mut shares = vec![Decimal::ZERO; c.obligations.len()];
    if c.discount_to.is_empty() {
        if weights.iter().all(|w| w.is_zero()) {
            if !pool.is_zero() {
                return Err(err(RevenueRejection::Allocation("no standalone selling prices to allocate by")));
            }
        } else {
            shares = spread(pool, &weights, dp)?;
        }
    } else {
        // Obligations outside the discount keep their selling price; the rest takes the discount.
        let mut rest = pool;
        let mut w_in = Vec::new();
        for (i, o) in c.obligations.iter().enumerate() {
            let w = weights.get(i).copied().unwrap_or_default();
            if c.discount_to.contains(&o.id) {
                w_in.push(w);
            } else {
                let v = round_to(w, dp);
                rest -= v;
                if let Some(x) = shares.get_mut(i) {
                    *x = v;
                }
                w_in.push(Decimal::ZERO);
            }
        }
        if rest < Decimal::ZERO {
            return Err(err(RevenueRejection::Allocation("discount larger than the obligations it is allocated to")));
        }
        if w_in.iter().all(|w| w.is_zero()) {
            if !rest.is_zero() {
                return Err(err(RevenueRejection::Allocation("no standalone selling prices to allocate by")));
            }
        } else {
            for (i, v) in spread(rest, &w_in, dp)?.into_iter().enumerate() {
                if let Some(x) = shares.get_mut(i) {
                    *x += v;
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    for (i, o) in c.obligations.iter().enumerate() {
        out.insert(o.id.clone(), shares.get(i).copied().unwrap_or_default() + direct.get(&o.id).copied().unwrap_or_default());
    }
    Ok(out)
}

/// Progress (fraction 0..=1) of an obligation at a date (with expected breakage, REV-053).
pub fn progress(st: &State, cs: &ContractState, o: &Obligation, date: Date) -> Decimal {
    super::upfront::with_breakage(o, raw_progress(st, cs, o, date))
}

fn raw_progress(st: &State, cs: &ContractState, o: &Obligation, date: Date) -> Decimal {
    match &o.method {
        Method::PointInTime { .. } => {
            if cs.events.get(&o.id).is_some_and(|d| *d <= date) {
                Decimal::ONE
            } else {
                Decimal::ZERO
            }
        }
        Method::Time { start, months } => time_fraction(*start, date, *months),
        Method::Progress => cs.progress.get(&o.id).copied().unwrap_or_default(),
        Method::Delivered => {
            let (mut del, mut ord) = (Decimal::ZERO, Decimal::ZERO);
            for (o, i) in &o.items {
                if let Some(it) = st.sales.orders.get(o).and_then(|x| x.items.get(i)) {
                    del += it.delivered;
                    ord += it.ordered;
                }
            }
            if ord.is_zero() {
                Decimal::ZERO
            } else {
                (del / ord).clamp(Decimal::ZERO, Decimal::ONE)
            }
        }
    }
}

/// Revenue that should be recognised per obligation at a date.
pub fn targets(cfg: &Config, st: &State, cs: &ContractState, date: Date) -> R<BTreeMap<String, Decimal>> {
    let dp = super::fx::contract_decimals(cfg, &cs.contract)?;
    let alloc = allocate(cfg, st, cs)?;
    let mut out = BTreeMap::new();
    for o in &cs.contract.obligations {
        let (b, q) = base_of(cs, &o.id);
        let a = alloc.get(&o.id).copied().unwrap_or_default();
        let t = if !cs.contract.collectable {
            super::fx::recognised(cfg, cs, &o.id)
        } else if cs.terminated || q >= Decimal::ONE {
            b
        } else {
            let p = progress(st, cs, o, date);
            if p >= Decimal::ONE {
                b + a
            } else if p <= q {
                b
            } else {
                b + round_to(a * (p - q) / (Decimal::ONE - q), dp)
            }
        };
        out.insert(o.id.clone(), t);
    }
    Ok(out)
}

/// Total consideration of the contract by obligation (base + allocated).
pub fn total_allocated(cfg: &Config, st: &State, cs: &ContractState) -> R<BTreeMap<String, Decimal>> {
    let alloc = allocate(cfg, st, cs)?;
    Ok(cs.contract.obligations.iter().map(|o| (o.id.clone(), base_of(cs, &o.id).0 + alloc.get(&o.id).copied().unwrap_or_default())).collect())
}

/// Sales orders of a billing document (the original's for a cancellation).
fn doc_orders(st: &State, d: &Document) -> Vec<String> {
    let orders = |d: &Document| -> Vec<String> {
        match d.sales.as_deref() {
            Some(SalesRecord::Billing(b)) => b.items.iter().map(|i| i.order.clone()).collect(),
            _ => Vec::new(),
        }
    };
    let own = orders(d);
    if !own.is_empty() {
        return own;
    }
    // A cancellation carries no items of its own: the original billing's orders.
    d.reverses.as_ref().and_then(|r| st.documents.get(r)).map(orders).unwrap_or_default()
}

/// Contract a billing-clearing line belongs to: by its assignment (contract or order), else by
/// the orders of its billing document.
pub(super) fn line_contract(st: &State, d: &Document, l: &Line) -> R<Option<String>> {
    if let Some(a) = &l.assignment {
        if st.contracts.contracts.contains_key(a) {
            return Ok(Some(a.clone()));
        }
        if let Some(c) = st.contracts.order_contract(a) {
            return Ok(Some(c.to_string()));
        }
    }
    let mut found: Option<String> = None;
    for o in doc_orders(st, d) {
        if let Some(c) = st.contracts.order_contract(&o) {
            match &found {
                Some(f) if f != c => return Err(err(RevenueRejection::MixedBilling(d.number.clone()))),
                _ => found = Some(c.to_string()),
            }
        }
    }
    Ok(found)
}

/// Billings of a contract on the clearing account (company, group), positive = billed.
pub fn billed(cfg: &Config, st: &State, contract: &str) -> R<(Decimal, Decimal)> {
    let acc = &cfg.contracts.billing_clearing;
    let (mut l, mut g) = (Decimal::ZERO, Decimal::ZERO);
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        // Revenue postings (runs, costs) are not billings; non-cash consideration is, and so is
        // a refund settled through the clearing account (REV-050). A contract or modification
        // record on a subscription document does not hide its billing lines.
        let own = |x: &Document| {
            x.revenue.as_deref().is_some_and(|r| {
                !matches!(r, RevenueRecord::NonCash { .. } | RevenueRecord::Returns(_) | RevenueRecord::Contract(_) | RevenueRecord::Modification(_))
            })
        };
        if own(d) || d.reverses.as_ref().and_then(|r| st.documents.get(r)).is_some_and(own) {
            continue;
        }
        for x in d.lines.iter().filter(|x| &x.account == acc) {
            if line_contract(st, d, x)?.as_deref() == Some(contract) {
                l -= x.local;
                g -= x.group;
            }
        }
    }
    Ok((l, g))
}

fn configured(cfg: &Config) -> R<()> {
    let k = &cfg.contracts;
    if k.doc_type.is_empty() || k.billing_clearing.is_empty() || k.contract_asset.is_empty() || k.contract_liability.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("revenue accounting accounts")));
    }
    Ok(())
}

struct Lines {
    lines: Vec<Line>,
}

impl Lines {
    fn push(&mut self, account: &str, local: Decimal, group: Decimal, contract: &str, text: &str) {
        if local.is_zero() && group.is_zero() {
            return;
        }
        let mut x = new_line(LineRole::Entered, account.to_string());
        (x.doc, x.local, x.group) = (local, local, group);
        x.assignment = Some(contract.to_string());
        x.text = Some(text.to_string());
        self.lines.push(x);
    }
}

fn group(cfg: &Config, v: Decimal, date: Date) -> R<Decimal> {
    translate(cfg, v, &cfg.local_currency, &cfg.group_currency, date)
}

/// One contract's run entry and lines at a date (None: nothing to post).
fn run_contract(cfg: &Config, st: &State, cs: &ContractState, date: Date) -> R<Option<(RunEntry, Vec<Line>)>> {
    let k = &cfg.contracts;
    let dp = dl(cfg)?;
    let id = cs.contract.id.as_str();
    let b = billed(cfg, st, id)?;
    let db = (b.0 - cs.billed.0, b.1 - cs.billed.1);
    let t = targets(cfg, st, cs, date)?;
    let mut e = RunEntry { contract: id.to_string(), billed: db, ..RunEntry::default() };
    let delivered = super::deferred::delivered(cfg, st, cs);
    for o in &cs.contract.obligations {
        if let Some(cost) = delivered.get(&o.id) {
            let (l, g) = super::deferred::release_target(cfg, st, cs, o, *cost, date)?;
            let done = cs.cost_released.get(&o.id).copied().unwrap_or_default();
            if l != done.0 || g != done.1 {
                e.cost_released.push((o.id.clone(), l - done.0, g - done.1));
            }
        }
        let v = t.get(&o.id).copied().unwrap_or_default() - cs.revenue.get(&o.id).copied().unwrap_or_default();
        if !v.is_zero() {
            e.revenue.push((o.id.clone(), v));
        }
        let a = super::agent::cost_target(cfg, st, cs, o, date)? - cs.agent.get(&o.id).copied().unwrap_or_default();
        if !a.is_zero() {
            e.agent.push((o.id.clone(), a));
        }
    }
    let acc = financing_accrued(cfg, &cs.contract, date)?;
    let (fe, fi) = match cs.contract.financing.as_ref().map(|f| f.kind) {
        Some(FinancingKind::AdvanceReceived) => (acc, Decimal::ZERO),
        Some(FinancingKind::DeferredPayment) => (Decimal::ZERO, acc),
        None => (Decimal::ZERO, Decimal::ZERO),
    };
    e.financing_expense = fe - cs.financing_expense;
    e.financing_income = fi - cs.financing_income;
    let rev_total: Decimal = t.values().copied().sum();
    let p = rev_total - b.0 - fe + fi;
    e.asset = p.max(Decimal::ZERO) - cs.asset;
    e.liability = (-p).max(Decimal::ZERO) - cs.liability;
    // Capitalised costs amortised with the transfer of the goods and services.
    let total: Decimal = total_allocated(cfg, st, cs)?.values().copied().sum();
    let frac = if cs.terminated {
        Decimal::ONE
    } else if total > Decimal::ZERO {
        (rev_total / total).clamp(Decimal::ZERO, Decimal::ONE)
    } else {
        Decimal::ZERO
    };
    // After an impairment the reduced carrying amount is spread over the progress still to
    // come (issue #105): the progress at the last run is the revenue recognised so far.
    let last = if total > Decimal::ZERO { (cs.revenue_total() / total).clamp(Decimal::ZERO, Decimal::ONE) } else { Decimal::ZERO };
    for (kind, pool) in &cs.costs {
        let target = if pool.impaired.is_zero() {
            round_to(pool.capitalised * frac, dp)
        } else {
            let carrying = pool.capitalised - pool.amortised - pool.impaired;
            let left = Decimal::ONE - last;
            if frac >= Decimal::ONE || left <= Decimal::ZERO {
                pool.amortised + carrying
            } else {
                let share = (frac - last).checked_div(left).ok_or(Rejection::Overflow)?;
                pool.amortised + round_to(carrying.checked_mul(share).ok_or(Rejection::Overflow)?, dp)
            }
        }
        .min(pool.capitalised - pool.impaired);
        let v = target - pool.amortised;
        if !v.is_zero() {
            e.amortised.push((*kind, v));
        }
    }
    if db.0.is_zero()
        && db.1.is_zero()
        && e.revenue.is_empty()
        && e.agent.is_empty()
        && e.cost_released.is_empty()
        && e.financing_expense.is_zero()
        && e.financing_income.is_zero()
        && e.amortised.is_empty()
    {
        return Ok(None);
    }
    let mut out = Lines { lines: Vec::new() };
    out.push(&k.billing_clearing, db.0, db.1, id, "billings taken over");
    for (o, v) in super::agent::net_revenue(&e) {
        let ob = cs.obligation(&o)?;
        out.push(&ob.revenue_account, -v, group(cfg, -v, date)?, id, &format!("revenue {o}"));
    }
    for (o, v) in &e.agent {
        let a = cs.obligation(o)?.agent.as_ref().map(|a| a.account.clone()).ok_or(err(RevenueRejection::NotConfigured("agent clearing account")))?;
        out.push(&a, -*v, group(cfg, -*v, date)?, id, &format!("supplier cost {o} (agent)"));
    }
    if !e.financing_expense.is_zero() {
        let a = k.financing_expense.clone().ok_or(err(RevenueRejection::NotConfigured("financing expense account")))?;
        out.push(&a, e.financing_expense, group(cfg, e.financing_expense, date)?, id, "significant financing component");
    }
    if !e.financing_income.is_zero() {
        let a = k.financing_income.clone().ok_or(err(RevenueRejection::NotConfigured("financing income account")))?;
        out.push(&a, -e.financing_income, group(cfg, -e.financing_income, date)?, id, "significant financing component");
    }
    let first_pos = out.lines.len();
    out.push(&k.contract_asset, e.asset, group(cfg, e.asset, date)?, id, "contract asset");
    out.push(&k.contract_liability, -e.liability, group(cfg, -e.liability, date)?, id, "contract liability");
    // Group currency: billings keep their billing-date value; the difference goes to the
    // contract position (else the largest revenue line).
    let gsum: Decimal = out.lines.iter().map(|l| l.group).sum();
    if !gsum.is_zero() {
        let pick = if out.lines.len() > first_pos {
            Some(first_pos)
        } else {
            out.lines.iter().enumerate().skip(usize::from(!db.0.is_zero() || !db.1.is_zero())).max_by_key(|(_, l)| l.local.abs()).map(|(i, _)| i)
        };
        match pick.and_then(|i| out.lines.get_mut(i)) {
            Some(l) => l.group -= gsum,
            None => out.push(&k.contract_asset, Decimal::ZERO, -gsum, id, "group currency difference"),
        }
    }
    for (o, v, g) in &e.cost_released {
        let to = cs.obligation(o)?.cost_account.clone().ok_or(err(RevenueRejection::NotConfigured("cost of sales account")))?;
        let from = k.deferred_cost.clone().ok_or(err(RevenueRejection::NotConfigured("deferred cost account")))?;
        // Group currency at the delivery's value, so the deferred account clears in both.
        out.push(&to, *v, *g, id, &format!("cost of sales {o}"));
        out.push(&from, -*v, -*g, id, &format!("deferred cost released {o}"));
    }
    for (kind, v) in &e.amortised {
        let asset = match kind {
            CostKind::Obtain => k.obtain_asset.clone(),
            CostKind::Fulfil => k.fulfil_asset.clone(),
        }
        .ok_or(err(RevenueRejection::NotConfigured("contract cost asset account")))?;
        let exp = k.amortisation.clone().ok_or(err(RevenueRejection::NotConfigured("amortisation account")))?;
        let g = group(cfg, *v, date)?;
        out.push(&exp, *v, g, id, "contract cost amortised");
        out.push(&asset, -*v, -g, id, "contract cost amortised");
    }
    Ok(Some((e, out.lines)))
}

/// Period run: per contract, billings taken over from the clearing account, revenue per
/// obligation up to the date, financing component, the net position as contract asset or
/// liability, amortisation of capitalised costs.
pub(crate) fn run(cfg: &Config, st: &State, r: &RevenueRun) -> R<Draft> {
    configured(cfg)?;
    let list: Vec<&ContractState> = match &r.contract {
        Some(id) => vec![contract_of(st, id)?],
        None => st.contracts.contracts.values().collect(),
    };
    let mut entries = Vec::new();
    let mut lines = Vec::new();
    for cs in list {
        let one = if super::fx::foreign(cfg, &cs.contract).is_some() {
            super::fx::run_contract(cfg, st, cs, r.date)?
        } else {
            run_contract(cfg, st, cs, r.date)?
        };
        if let Some((e, l)) = one {
            entries.push(e);
            lines.extend(l);
        }
    }
    if entries.is_empty() {
        return Err(err(RevenueRejection::NothingDue));
    }
    Ok(Draft {
        doc_type: cfg.contracts.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Contract revenue to {}", r.date),
        reference: r.contract.clone(),
        lines,
        revenue: Some(RevenueRecord::Run(entries)),
        ..Draft::default()
    })
}

/// Contract modification: validated against the changed contract; a prospective one and a
/// termination freeze what is recognised by the date.
pub(crate) fn modify(cfg: &Config, st: &State, m: &Modification) -> R<Draft> {
    if m.kind == ModKind::Separate {
        return super::separate::separate(cfg, st, m);
    }
    let cs = contract_of(st, &m.contract)?;
    if cs.terminated {
        return Err(err(RevenueRejection::Terminated(m.contract.clone())));
    }
    let mut bases = Vec::new();
    if matches!(m.kind, ModKind::Prospective | ModKind::Terminate) {
        let t = targets(cfg, st, cs, m.date)?;
        for o in &cs.contract.obligations {
            // A termination keeps the progress reached (the supplier cost of agent items and the
            // deferred cost stay at that progress, issue #101); revenue is frozen by
            // `terminated`.
            let q = progress(st, cs, o, m.date);
            bases.push((o.id.clone(), t.get(&o.id).copied().unwrap_or_default(), q));
        }
    }
    let rec = RevenueRecord::Modification(Box::new(ModRecord { modification: m.clone(), bases }));
    let mut tmp = st.contracts.clone();
    tmp.apply_record(&rec, m.date);
    let after = tmp.contracts.get(&m.contract).ok_or_else(|| err(RevenueRejection::UnknownContract(m.contract.clone())))?;
    validate(st, &m.contract, &after.contract)?;
    super::fx::validate(cfg, st, &after.contract)?;
    allocate(cfg, st, after)?;
    record_draft(cfg, m.date, format!("Modification {:?} of {}", m.kind, m.contract), &m.contract, rec)
}

/// Impairment of capitalised contract costs (Ind AS 115.101): carrying amount above the
/// remaining consideration less the costs still to be incurred; reversed when that recovers.
pub(crate) fn impairment(cfg: &Config, st: &State, i: &CostImpairment) -> R<Draft> {
    configured(cfg)?;
    let k = &cfg.contracts;
    let dp = dl(cfg)?;
    let cs = contract_of(st, &i.contract)?;
    let total: Decimal = total_allocated(cfg, st, cs)?.values().copied().sum();
    let limit = (total - cs.revenue_total() - i.remaining_cost).max(Decimal::ZERO);
    let kinds: Vec<(CostKind, Decimal, Decimal)> =
        cs.costs.iter().map(|(k, p)| (*k, p.capitalised - p.amortised, p.impaired)).filter(|x| !x.1.is_zero() || !x.2.is_zero()).collect();
    let net: Decimal = kinds.iter().map(|x| x.1).sum();
    // A reversal goes no further than the carrying amount without the impairment (Ind AS
    // 115.104): capitalised less the amortisation by progress (issue #105).
    let frac = if cs.terminated {
        Decimal::ONE
    } else if total > Decimal::ZERO {
        (cs.revenue_total() / total).clamp(Decimal::ZERO, Decimal::ONE)
    } else {
        Decimal::ZERO
    };
    let mut unimpaired = Decimal::ZERO;
    for kind in kinds.iter().map(|x| x.0) {
        let cap = cs.costs.get(&kind).map(|p| p.capitalised).unwrap_or_default();
        unimpaired += round_to(cap * (Decimal::ONE - frac), dp);
    }
    let target = (net - limit).max(net - unimpaired).clamp(Decimal::ZERO, net.max(Decimal::ZERO));
    let w: Vec<Decimal> = kinds.iter().map(|x| x.1).collect();
    let split = if w.iter().all(|x| x.is_zero()) { vec![Decimal::ZERO; w.len()] } else { spread(target, &w, dp)? };
    let exp = k.impairment.clone().ok_or(err(RevenueRejection::NotConfigured("impairment account")))?;
    let mut e = RunEntry { contract: i.contract.clone(), ..RunEntry::default() };
    let mut out = Lines { lines: Vec::new() };
    for (n, (kind, _, imp)) in kinds.iter().enumerate() {
        let v = split.get(n).copied().unwrap_or_default() - *imp;
        if v.is_zero() {
            continue;
        }
        let asset = match kind {
            CostKind::Obtain => k.obtain_asset.clone(),
            CostKind::Fulfil => k.fulfil_asset.clone(),
        }
        .ok_or(err(RevenueRejection::NotConfigured("contract cost asset account")))?;
        let g = group(cfg, v, i.date)?;
        out.push(&exp, v, g, &i.contract, "contract cost impairment");
        out.push(&asset, -v, -g, &i.contract, "contract cost impairment");
        e.impaired.push((*kind, v));
    }
    if e.impaired.is_empty() {
        return Err(err(RevenueRejection::NothingDue));
    }
    Ok(Draft {
        doc_type: k.doc_type.clone(),
        date: i.date,
        currency: cfg.local_currency.clone(),
        text: format!("Contract cost impairment {}", i.contract),
        reference: Some(i.contract.clone()),
        lines: out.lines,
        revenue: Some(RevenueRecord::Run(vec![e])),
        ..Draft::default()
    })
}
