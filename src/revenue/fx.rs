//! Contracts in the customer's currency (REV-018): selling prices, the transaction price, its
//! allocation and the contract position are held in the contract currency; the company
//! currency follows the foreign-currency standard's rule for advance consideration:
//! revenue covered by an advance is translated at the advance's rate, the rest at the rate of
//! the date the goods or services are transferred.
//!
//! The contract position is kept as layers in the contract currency, each with the company
//! currency value at which it arose: a contract liability layer is an advance (billed before
//! the transfer, at the billing's own value), a contract asset layer is revenue not yet billed
//! (at the rate it was recognised at). A run takes the new billings and revenue in date order:
//! revenue first uses the liability layers (first in, first out, at their value), then the
//! down payments open on the contract's orders at the transfer (at the down payment's value),
//! then the transfer date's rate. A billing first clears asset layers (first in, first out);
//! the difference between the billing's value and the asset's is a realised exchange
//! difference; what is left is a new liability layer. Down payments settled by a billing
//! keep their own value inside it.

use super::*;
use crate::sales::state::DpItem;
use crate::sales::SalesRecord;
use std::collections::BTreeSet;

/// A piece of the contract position in the contract currency and its company currency value:
/// positive = contract asset, negative = contract liability.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    pub fc: Decimal,
    pub local: Decimal,
}

/// What a run did to a contract in the customer's currency (part of its run entry).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxRun {
    /// Number of the run for this contract (only the latest is reversed).
    pub seq: u32,
    /// Billing documents taken over: (document, contract currency, company currency).
    #[serde(default)]
    pub billings: Vec<(String, Decimal, Decimal)>,
    /// Revenue per obligation in the contract currency (the entry's `revenue` holds the
    /// company currency).
    #[serde(default)]
    pub revenue: Vec<(String, Decimal)>,
    /// Down payments whose value translated revenue: (item, contract currency, company
    /// currency).
    #[serde(default)]
    pub advances: Vec<(String, Decimal, Decimal)>,
    /// Realised exchange difference: gain positive, loss negative.
    #[serde(default)]
    pub gain: Decimal,
    #[serde(default)]
    pub before: Vec<Layer>,
    #[serde(default)]
    pub after: Vec<Layer>,
}

/// Contract-currency state of a contract (empty for a company-currency contract).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FxState {
    pub seq: u32,
    /// Billing documents taken over.
    pub docs: BTreeSet<String>,
    /// Billed in the contract currency.
    pub billed: Decimal,
    /// Recognised revenue per obligation in the contract currency.
    pub revenue: BTreeMap<String, Decimal>,
    /// Down payments used to translate revenue (contract, company currency).
    pub advances: BTreeMap<String, (Decimal, Decimal)>,
    /// Realised exchange differences posted (gain positive).
    pub gain: Decimal,
    pub layers: Vec<Layer>,
}

impl FxState {
    pub(crate) fn apply(&mut self, x: &FxRun, s: Decimal) {
        let pos = s > Decimal::ZERO;
        self.seq = if pos { x.seq } else { x.seq.saturating_sub(1) };
        for (d, fc, _) in &x.billings {
            if pos {
                self.docs.insert(d.clone());
            } else {
                self.docs.remove(d);
            }
            self.billed += s * *fc;
        }
        for (o, v) in &x.revenue {
            *self.revenue.entry(o.clone()).or_default() += s * *v;
        }
        for (k, f, l) in &x.advances {
            let e = self.advances.entry(k.clone()).or_default();
            (e.0, e.1) = (e.0 + s * *f, e.1 + s * *l);
        }
        self.gain += s * x.gain;
        self.layers = if pos { x.after.clone() } else { x.before.clone() };
    }
}

/// The contract currency when it differs from the company currency.
pub fn foreign<'a>(cfg: &Config, c: &'a Contract) -> Option<&'a str> {
    c.currency.as_deref().filter(|x| *x != cfg.local_currency)
}

/// Decimals of the contract currency (allocation and targets round to it).
pub(crate) fn contract_decimals(cfg: &Config, c: &Contract) -> R<u32> {
    decimals(cfg, foreign(cfg, c).unwrap_or(&cfg.local_currency))
}

/// Refuse a feature that is not available for a contract in the customer's currency.
pub(crate) fn refuse(cfg: &Config, c: &Contract, what: &'static str) -> R<()> {
    if foreign(cfg, c).is_some() {
        return Err(err(RevenueRejection::ContractCurrency(what)));
    }
    Ok(())
}

/// Recognised revenue of an obligation in the contract currency.
pub fn recognised(cfg: &Config, cs: &ContractState, o: &str) -> Decimal {
    let m = if foreign(cfg, &cs.contract).is_some() { &cs.fx.revenue } else { &cs.revenue };
    m.get(o).copied().unwrap_or_default()
}

/// Contractual price of an obligation in the contract currency: its own price, else the net
/// value of its sales items in their document currency (which must be the contract's).
pub(crate) fn obligation_price(cfg: &Config, st: &State, c: &Contract, o: &Obligation) -> R<Decimal> {
    let Some(cur) = foreign(cfg, c) else { return calc::obligation_price(st, o) };
    if let Some(p) = o.price {
        return Ok(p);
    }
    let mut sum = Decimal::ZERO;
    for (ord, item) in &o.items {
        let rec = crate::sales::order_record(st, ord)?;
        if rec.order.currency != cur {
            return Err(err(RevenueRejection::ContractCurrency("sales order in another currency")));
        }
        let v =
            rec.values.iter().find(|v| v.item == *item).ok_or_else(|| err(RevenueRejection::UnknownOrderItem { order: ord.clone(), item: *item }))?;
        sum = sum.checked_add(v.net_doc).ok_or(Rejection::Overflow)?;
    }
    Ok(sum)
}

/// A contract in the customer's currency: the currency is known, its orders are in it, and
/// the features valued in the company currency (financing component, agent items, deferred
/// cost of goods) are not used.
pub(crate) fn validate(cfg: &Config, st: &State, c: &Contract) -> R<()> {
    let Some(cur) = foreign(cfg, c) else { return Ok(()) };
    decimals(cfg, cur)?;
    if c.financing.is_some() {
        return Err(err(RevenueRejection::ContractCurrency("financing component")));
    }
    for o in &c.obligations {
        if o.agent.is_some() {
            return Err(err(RevenueRejection::ContractCurrency("agent item")));
        }
        if o.cost_account.is_some() {
            return Err(err(RevenueRejection::ContractCurrency("deferred cost of goods")));
        }
        obligation_price(cfg, st, c, o)?;
    }
    for ord in &c.orders {
        if crate::sales::order_record(st, ord).is_ok_and(|r| r.order.currency != cur) {
            return Err(err(RevenueRejection::ContractCurrency("sales order in another currency")));
        }
    }
    Ok(())
}

/// Only the latest run of a contract in the customer's currency is reversed (its layers are
/// restored to what they were before it).
pub(crate) fn reversal_allowed(st: &State, d: &Document, entries: &[RunEntry]) -> R<()> {
    for e in entries {
        if let Some(x) = &e.fx {
            if st.contracts.contracts.get(&e.contract).map(|c| c.fx.seq) != Some(x.seq) {
                return Err(Rejection::ReversalBlocked {
                    document: d.number.clone(),
                    reason: "a later run of the contract in its own currency must be reversed first",
                });
            }
        }
    }
    Ok(())
}

/// Contract-currency position = recognised - billed = the layers; the company currency asset
/// and liability are the layers' values.
pub(crate) fn audit(cfg: &Config, id: &str, c: &ContractState) -> Result<(), String> {
    if foreign(cfg, &c.contract).is_none() {
        return Ok(());
    }
    let x = &c.fx;
    let fc: Decimal = x.layers.iter().map(|l| l.fc).sum();
    let rev: Decimal = x.revenue.values().copied().sum();
    if rev - x.billed != fc {
        return Err(format!("contract {id}: position {} in its currency but layers {fc}", rev - x.billed));
    }
    let asset: Decimal = x.layers.iter().filter(|l| l.fc > Decimal::ZERO).map(|l| l.local).sum();
    let liab: Decimal = x.layers.iter().filter(|l| l.fc < Decimal::ZERO).map(|l| -l.local).sum();
    if asset != c.asset || liab != c.liability {
        return Err(format!("contract {id}: layers asset {asset} liability {liab}, contract {} and {}", c.asset, c.liability));
    }
    Ok(())
}

fn key(it: &ItemRef) -> String {
    format!("{}/{}", it.document, it.line)
}

/// Down payment net of its tax (contract currency, company currency).
fn net(x: &DpItem) -> (Decimal, Decimal) {
    let doc: Decimal = x.tax.iter().map(|t| t.1).sum();
    let local: Decimal = x.tax.iter().map(|t| t.2).sum();
    (x.doc - doc, x.local - local)
}

struct Billing {
    number: String,
    date: Date,
    fc: Decimal,
    local: Decimal,
    group: Decimal,
    /// Down payments settled by the billing (signed like the billing).
    advances: Vec<(String, Decimal, Decimal)>,
}

/// Billings of the contract on the clearing account not yet taken over, in posting order.
fn new_billings(cfg: &Config, st: &State, cs: &ContractState, cur: &str) -> R<Vec<Billing>> {
    let acc = &cfg.contracts.billing_clearing;
    let id = cs.contract.id.as_str();
    let own = |x: &Document| {
        x.revenue
            .as_deref()
            .is_some_and(|r| !matches!(r, RevenueRecord::NonCash { .. } | RevenueRecord::Contract(_) | RevenueRecord::Modification(_)))
    };
    let mut out = Vec::new();
    for n in &st.order {
        if cs.fx.docs.contains(n) {
            continue;
        }
        let Some(d) = st.documents.get(n) else { continue };
        if own(d) || d.reverses.as_ref().and_then(|r| st.documents.get(r)).is_some_and(own) {
            continue;
        }
        let (mut fc, mut local, mut group, mut any) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, false);
        for x in d.lines.iter().filter(|x| &x.account == acc) {
            if calc::line_contract(st, d, x)?.as_deref() == Some(id) {
                fc -= x.doc;
                local -= x.local;
                group -= x.group;
                any = true;
            }
        }
        if !any {
            continue;
        }
        if d.currency != cur {
            return Err(err(RevenueRejection::ContractCurrency("billing in another currency")));
        }
        // Down payments the billing settles (a cancellation: its original's, taken back).
        let (rec, sign) = match d.reverses.as_ref().and_then(|r| st.documents.get(r)) {
            Some(o) => (o.sales.as_deref(), Decimal::NEGATIVE_ONE),
            None => (d.sales.as_deref(), Decimal::ONE),
        };
        let advances = match rec {
            Some(SalesRecord::Billing(b)) => b
                .dp_settled
                .iter()
                .filter_map(|it| {
                    let x = st.sales.dp_items.get(it)?;
                    let (f, l) = net(x);
                    Some((key(it), sign * f, sign * l))
                })
                .collect(),
            _ => Vec::new(),
        };
        out.push(Billing { number: n.clone(), date: d.date, fc, local, group, advances });
    }
    Ok(out)
}

/// Down payments on the contract's orders open at `t` (received by then, not settled by a
/// billing dated by then), less what earlier revenue used: (item, contract, company currency).
fn open_advances(
    st: &State,
    cs: &ContractState,
    cur: &str,
    t: Date,
    later: &BTreeSet<String>,
    used: &BTreeMap<String, (Decimal, Decimal)>,
) -> Vec<(String, Decimal, Decimal)> {
    let mut out = Vec::new();
    for (it, x) in &st.sales.dp_items {
        if !cs.contract.orders.contains(&x.order) {
            continue;
        }
        let Some(d) = st.documents.get(&it.document) else { continue };
        let k = key(it);
        if d.date > t || d.currency != cur || (x.settled && !later.contains(&k)) {
            continue;
        }
        let (f, l) = net(x);
        let (uf, ul) = used.get(&k).copied().unwrap_or_default();
        if f - uf > Decimal::ZERO {
            out.push((k, f - uf, l - ul));
        }
    }
    out
}

/// `part` of `whole` of a company currency value `value` (rounded; the whole when equal).
fn share(value: Decimal, part: Decimal, whole: Decimal, dp: u32) -> R<Decimal> {
    if part == whole || whole.is_zero() {
        return Ok(value);
    }
    Ok(round_to(value.checked_mul(part).and_then(|x| x.checked_div(whole)).ok_or(Rejection::Overflow)?, dp))
}

/// Take up to `amount` (> 0, contract currency) from the layers, oldest first or newest
/// first; returns the contract and company currency magnitudes taken.
fn take(layers: &mut Vec<Layer>, amount: Decimal, fifo: bool, dp: u32) -> R<(Decimal, Decimal)> {
    let (mut f, mut l, mut left) = (Decimal::ZERO, Decimal::ZERO, amount);
    while left > Decimal::ZERO && !layers.is_empty() {
        let idx = if fifo { 0 } else { layers.len() - 1 };
        let Some(x) = layers.get_mut(idx) else { break };
        let size = x.fc.abs();
        if size <= left {
            f += size;
            l += x.local.abs();
            left -= size;
            layers.remove(idx);
        } else {
            let part = share(x.local.abs(), left, size, dp)?;
            let sign = if x.fc < Decimal::ZERO { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
            x.fc -= sign * left;
            x.local -= sign * part;
            f += left;
            l += part;
            left = Decimal::ZERO;
        }
    }
    Ok((f, l))
}

fn is_asset(layers: &[Layer]) -> bool {
    layers.first().is_some_and(|x| x.fc > Decimal::ZERO)
}

fn is_liability(layers: &[Layer]) -> bool {
    layers.first().is_some_and(|x| x.fc < Decimal::ZERO)
}

/// A billing piece (contract currency `b`, company currency `v`) against the layers; returns
/// the exchange gain (positive) or loss (negative).
fn bill(layers: &mut Vec<Layer>, b: Decimal, v: Decimal, dp: u32) -> R<Decimal> {
    if b.is_zero() {
        return Ok(v);
    }
    let (size, value) = (b.abs(), v.abs());
    let mut gain = Decimal::ZERO;
    let (mut left, mut rest) = (size, value);
    if b > Decimal::ZERO && is_asset(layers) {
        // A billing clears the oldest unbilled revenue at the billing's value.
        let (f, l) = take(layers, size, true, dp)?;
        let s = share(value, f, size, dp)?;
        gain += s - l;
        (left, rest) = (size - f, value - s);
    } else if b < Decimal::ZERO && is_liability(layers) {
        // A credit takes back the newest advance at the credit's value.
        let (f, l) = take(layers, size, false, dp)?;
        let s = share(value, f, size, dp)?;
        gain += l - s;
        (left, rest) = (size - f, value - s);
    }
    // What is left of the billing, signed like the billing (contract currency) and like its
    // value (company currency).
    let b_left = if b > Decimal::ZERO { left } else { -left };
    let v_left = if v < Decimal::ZERO { -rest } else { rest };
    if left > Decimal::ZERO {
        // A billing ahead of revenue is an advance (liability); a credit beyond the advances
        // is revenue not billed any more (asset), each at the billing's own value.
        layers.push(Layer { fc: -b_left, local: -v_left });
    } else if !v_left.is_zero() {
        // Value left without a contract-currency amount: an exchange difference.
        gain += v_left;
    }
    Ok(gain)
}

fn group(cfg: &Config, v: Decimal, date: Date) -> R<Decimal> {
    translate(cfg, v, &cfg.local_currency, &cfg.group_currency, date)
}

fn push(lines: &mut Vec<Line>, account: &str, local: Decimal, group: Decimal, contract: &str, text: &str) {
    if local.is_zero() && group.is_zero() {
        return;
    }
    let mut x = new_line(LineRole::Entered, account.to_string());
    (x.doc, x.local, x.group) = (local, local, group);
    x.assignment = Some(contract.to_string());
    x.text = Some(text.to_string());
    lines.push(x);
}

enum Ev {
    Bill(usize),
    Rev(String, Decimal, Date),
}

/// One run of a contract in the customer's currency at a date (None: nothing to post).
pub(crate) fn run_contract(cfg: &Config, st: &State, cs: &ContractState, date: Date) -> R<Option<(RunEntry, Vec<Line>)>> {
    let Some(cur) = foreign(cfg, &cs.contract) else { return Ok(None) };
    let k = &cfg.contracts;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let id = cs.contract.id.as_str();
    let bills = new_billings(cfg, st, cs, cur)?;
    let t = calc::targets(cfg, st, cs, date)?;
    let mut evs: Vec<(Date, u8, usize, Ev)> = Vec::new();
    for (i, b) in bills.iter().enumerate() {
        evs.push((b.date, 0, i, Ev::Bill(i)));
    }
    for (i, o) in cs.contract.obligations.iter().enumerate() {
        let v = t.get(&o.id).copied().unwrap_or_default() - recognised(cfg, cs, &o.id);
        if v.is_zero() {
            continue;
        }
        // Transfer date: the event of a point-in-time obligation, else the run's date.
        let when = match (&o.method, cs.events.get(&o.id)) {
            (Method::PointInTime { .. }, Some(e)) if v > Decimal::ZERO && *e <= date => *e,
            _ => date,
        };
        evs.push((when, 1, i, Ev::Rev(o.id.clone(), v, when)));
    }
    if evs.is_empty() {
        return Ok(None);
    }
    evs.sort_by_key(|a| (a.0, a.1, a.2));
    let mut layers = cs.fx.layers.clone();
    let mut used = cs.fx.advances.clone();
    let mut x = FxRun { seq: cs.fx.seq.saturating_add(1), before: cs.fx.layers.clone(), ..FxRun::default() };
    let mut rev_local: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut rev_fc: BTreeMap<String, Decimal> = BTreeMap::new();
    for (_, _, _, ev) in evs {
        match ev {
            Ev::Bill(i) => {
                let Some(b) = bills.get(i) else { continue };
                let (mut f, mut l) = (b.fc, b.local);
                for (_, af, al) in &b.advances {
                    x.gain += bill(&mut layers, *af, *al, dl)?;
                    (f, l) = (f - *af, l - *al);
                }
                x.gain += bill(&mut layers, f, l, dl)?;
            }
            Ev::Rev(o, v, when) => {
                *rev_fc.entry(o.clone()).or_default() += v;
                let mut local = Decimal::ZERO;
                let mut left = v.abs();
                if v > Decimal::ZERO {
                    // Advances billed before the transfer, at their value.
                    if is_liability(&layers) {
                        let (f, l) = take(&mut layers, left, true, dl)?;
                        left -= f;
                        local += l;
                    }
                    // Down payments open at the transfer, at their value.
                    if left > Decimal::ZERO {
                        let later: BTreeSet<String> = bills
                            .iter()
                            .filter(|b| b.date > when)
                            .flat_map(|b| b.advances.iter().filter(|a| a.1 > Decimal::ZERO).map(|a| a.0.clone()))
                            .collect();
                        for (key, af, al) in open_advances(st, cs, cur, when, &later, &used) {
                            if left <= Decimal::ZERO {
                                break;
                            }
                            let f = af.min(left);
                            let l = share(al, f, af, dl)?;
                            layers.push(Layer { fc: f, local: l });
                            let u = used.entry(key.clone()).or_default();
                            (u.0, u.1) = (u.0 + f, u.1 + l);
                            x.advances.push((key, f, l));
                            left -= f;
                            local += l;
                        }
                    }
                    // The rest at the rate of the transfer date.
                    if left > Decimal::ZERO {
                        let l = translate(cfg, left, cur, &cfg.local_currency, when)?;
                        layers.push(Layer { fc: left, local: l });
                        local += l;
                    }
                    *rev_local.entry(o).or_default() += local;
                } else {
                    // Revenue taken back: the newest unbilled revenue at its value, the rest
                    // becomes a liability at the run date's rate.
                    if is_asset(&layers) {
                        let (f, l) = take(&mut layers, left, false, dl)?;
                        left -= f;
                        local += l;
                    }
                    if left > Decimal::ZERO {
                        let l = translate(cfg, left, cur, &cfg.local_currency, date)?;
                        layers.push(Layer { fc: -left, local: -l });
                        local += l;
                    }
                    *rev_local.entry(o).or_default() -= local;
                }
            }
        }
    }
    let mut e = RunEntry { contract: id.to_string(), ..RunEntry::default() };
    for b in &bills {
        e.billed.0 += b.local;
        e.billed.1 += b.group;
        x.billings.push((b.number.clone(), b.fc, b.local));
    }
    e.revenue = rev_local.into_iter().collect();
    x.revenue = rev_fc.into_iter().collect();
    let asset: Decimal = layers.iter().filter(|l| l.fc > Decimal::ZERO).map(|l| l.local).sum();
    let liability: Decimal = layers.iter().filter(|l| l.fc < Decimal::ZERO).map(|l| -l.local).sum();
    e.asset = asset - cs.asset;
    e.liability = liability - cs.liability;
    x.after = layers;
    let gain = x.gain;

    let mut out: Vec<Line> = Vec::new();
    push(&mut out, &k.billing_clearing, e.billed.0, e.billed.1, id, "billings taken over");
    for (o, v) in &e.revenue {
        let ob = cs.obligation(o)?;
        push(&mut out, &ob.revenue_account, -*v, group(cfg, -*v, date)?, id, &format!("revenue {o}"));
    }
    let first_pos = out.len();
    push(&mut out, &k.contract_asset, e.asset, group(cfg, e.asset, date)?, id, "contract asset");
    push(&mut out, &k.contract_liability, -e.liability, group(cfg, -e.liability, date)?, id, "contract liability");
    let after_pos = out.len();
    if !gain.is_zero() {
        let acc = crate::engine::determine_side(cfg, AutoKey::RealisedExchange, None, gain > Decimal::ZERO)?;
        push(&mut out, &acc, -gain, group(cfg, -gain, date)?, id, "exchange difference on billing");
    }
    // Group currency: billings keep their own value; the difference goes to the contract
    // position (else the exchange difference, else the largest revenue line).
    let gsum: Decimal = out.iter().map(|l| l.group).sum();
    if !gsum.is_zero() {
        let pick = if after_pos > first_pos {
            Some(first_pos)
        } else if out.len() > after_pos {
            Some(after_pos)
        } else {
            out.iter().enumerate().skip(usize::from(!bills.is_empty())).max_by_key(|(_, l)| l.local.abs()).map(|(i, _)| i)
        };
        match pick.and_then(|i| out.get_mut(i)) {
            Some(l) => l.group -= gsum,
            None => push(&mut out, &k.contract_asset, Decimal::ZERO, -gsum, id, "group currency difference"),
        }
    }
    e.fx = Some(Box::new(x));
    Ok(Some((e, out)))
}
