//! Allocations in the ledger (GL-166 to GL-168), the period-end balance-sheet adjustment
//! (GL-130) and the ledger adjustment for cost-module flows across profit centres
//! (AST-B50). Each returns requests for the caller to post; nothing is posted here.

use super::{err, gl_view};
use crate::engine::decimals;
use crate::gl::model::Entry;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// How a segment's sender amount is shared among its receivers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AllocRule {
    /// Percentages (or any portions) per receiver, in receiver order.
    Percent(Vec<Decimal>),
    /// Fixed amounts per receiver; the sender is credited with their sum.
    Fixed(Vec<Decimal>),
    /// Statistical quantity per receiver profit centre and period (GL-168).
    KeyFigure(String),
    /// The receivers' posted amounts on these accounts in the period (tracing factor).
    Posted(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AllocMethod {
    /// Sender credited and receivers debited on one assessment account (GL-166).
    Assessment { account: String },
    /// Original accounts kept (GL-167).
    Distribution,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocSegment {
    pub name: String,
    pub sender_accounts: Vec<String>,
    pub sender_profit_center: String,
    pub receivers: Vec<String>,
    pub rule: AllocRule,
    pub method: AllocMethod,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocationCycle {
    pub doc_type: String,
    pub segments: Vec<AllocSegment>,
    /// Senders that receive from each other are solved together (reciprocal allocation);
    /// otherwise segments run in order and a later sender passes on what it received.
    #[serde(default)]
    pub iterative: bool,
}

/// A statistical quantity (headcount, area) of a profit centre in a period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyFigure {
    pub key: String,
    pub profit_center: String,
    pub year: i32,
    pub period: u32,
    pub value: Decimal,
}

/// Allocation settings (`Config.dims.allocation`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocSettings {
    #[serde(default)]
    pub cycles: BTreeMap<String, AllocationCycle>,
    #[serde(default)]
    pub key_figures: Vec<KeyFigure>,
    /// Balance-sheet adjustment: account -> adjustment account (GL-130).
    #[serde(default)]
    pub bs_adjustment: BTreeMap<String, String>,
}

/// Reference that marks the documents of a cycle run.
pub fn run_reference(cycle: &str, year: i32, period: u32) -> String {
    format!("ALLOC/{cycle}/{year}/{period:02}")
}

/// Period amounts per (account, profit centre) in company currency.
fn period_amounts(st: &State, year: i32, period: u32) -> BTreeMap<(String, Option<String>), Decimal> {
    let mut out: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.fiscal_year == year && d.period == period && super::in_leading(d)) {
        for l in &d.lines {
            for p in gl_view(l) {
                *out.entry((l.account.clone(), p.profit_center.clone())).or_default() += p.local;
            }
        }
    }
    out
}

fn weights(cfg: &Config, seg: &AllocSegment, amounts: &BTreeMap<(String, Option<String>), Decimal>, year: i32, period: u32) -> R<Vec<Decimal>> {
    let w: Vec<Decimal> = match &seg.rule {
        AllocRule::Percent(p) | AllocRule::Fixed(p) => p.clone(),
        AllocRule::KeyFigure(key) => seg
            .receivers
            .iter()
            .map(|r| {
                cfg.dims
                    .allocation
                    .key_figures
                    .iter()
                    .filter(|f| f.key == *key && f.profit_center == *r && f.year == year && f.period == period)
                    .map(|f| f.value)
                    .sum()
            })
            .collect(),
        AllocRule::Posted(accounts) => seg
            .receivers
            .iter()
            .map(|r| accounts.iter().map(|a| amounts.get(&(a.clone(), Some(r.clone()))).copied().unwrap_or_default()).sum())
            .collect(),
    };
    if w.len() != seg.receivers.len() || w.iter().copied().sum::<Decimal>().is_zero() {
        return Err(err(format!("segment {}: no allocation base for its receivers", seg.name)));
    }
    Ok(w)
}

/// The allocation document of a cycle for a period: a journal with typed profit centres
/// (balance splitting adds the zero-balance lines). A cycle already posted (and not
/// reversed) for the period is refused: reverse it and run again.
pub fn plan(cfg: &Config, st: &State, cycle: &str, year: i32, period: u32, date: Date) -> R<Request> {
    let c = cfg.dims.allocation.cycles.get(cycle).ok_or_else(|| err(format!("unknown allocation cycle {cycle}")))?;
    let reference = run_reference(cycle, year, period);
    if st.documents.values().any(|d| d.reference.as_deref() == Some(reference.as_str()) && d.reverses.is_none() && !st.reversed.contains(&d.number)) {
        return Err(err(format!("allocation cycle {cycle} already posted for {year}/{period:02}")));
    }
    let dp = decimals(cfg, &cfg.local_currency)?;
    let amounts = period_amounts(st, year, period);
    for s in &c.segments {
        if s.receivers.contains(&s.sender_profit_center) {
            return Err(err(format!("segment {}: the sender cannot receive from itself", s.name)));
        }
    }
    // Amount each segment sends per sender account, with what it receives from the other
    // segments (in order, or solved together when iterative).
    let base = |s: &AllocSegment, a: &str| amounts.get(&(a.to_string(), Some(s.sender_profit_center.clone()))).copied().unwrap_or_default();
    let recv_account = |s: &AllocSegment, a: &str| match &s.method {
        AllocMethod::Assessment { account } => account.clone(),
        AllocMethod::Distribution => a.to_string(),
    };
    let ws: Vec<Vec<Decimal>> = c.segments.iter().map(|s| weights(cfg, s, &amounts, year, period)).collect::<R<_>>()?;
    if c.iterative {
        let sends = solve_reciprocal(c, &ws, &base, &recv_account)?;
        return iterative_request(cfg, c, cycle, year, period, date, reference, &ws, &sends, dp);
    }
    // In order: a later sender passes on what the earlier ones sent it.
    let mut sends: Vec<BTreeMap<String, Decimal>> = vec![BTreeMap::new(); c.segments.len()];
    for (i, s) in c.segments.iter().enumerate() {
        let mut got: BTreeMap<String, Decimal> = BTreeMap::new();
        for (j, o) in c.segments.iter().enumerate().take(i) {
            let Some(pos) = o.receivers.iter().position(|r| *r == s.sender_profit_center) else { continue };
            let w = ws.get(j).cloned().unwrap_or_default();
            let sent = sends.get(j).cloned().unwrap_or_default();
            let mine = w.get(pos).copied().unwrap_or_default();
            if let AllocRule::Fixed(_) = o.rule {
                if let Some(a) = o.sender_accounts.first() {
                    *got.entry(recv_account(o, a)).or_default() += mine;
                }
                continue;
            }
            let sum: Decimal = w.iter().copied().sum();
            for (a, x) in sent {
                *got.entry(recv_account(o, &a)).or_default() += x * mine / sum;
            }
        }
        let mut out = BTreeMap::new();
        for a in &s.sender_accounts {
            let v = base(s, a) + got.get(a).copied().unwrap_or_default();
            if !v.is_zero() {
                out.insert(a.clone(), v);
            }
        }
        if let Some(slot) = sends.get_mut(i) {
            *slot = out;
        }
    }
    // Lines: credit the sender, debit the receivers (rounded; shares sum to the sent amount).
    let mut net: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for (i, s) in c.segments.iter().enumerate() {
        let w = ws.get(i).cloned().unwrap_or_default();
        let sent = sends.get(i).cloned().unwrap_or_default();
        let mut post = |to: String, sh: Vec<Decimal>| {
            let total: Decimal = sh.iter().copied().sum();
            *net.entry((to.clone(), s.sender_profit_center.clone())).or_default() -= total;
            for (r, v) in s.receivers.iter().zip(sh) {
                *net.entry((to.clone(), r.clone())).or_default() += v;
            }
        };
        if let AllocRule::Fixed(_) = s.rule {
            if let Some(a) = s.sender_accounts.first() {
                post(recv_account(s, a), w.clone());
            }
            continue;
        }
        for (a, x) in sent {
            let x = crate::engine::round_to(x, dp);
            post(recv_account(s, &a), super::split::spread(x, &w, dp)?);
        }
    }
    cycle_request(c, cycle, year, period, date, reference, net, cfg.local_currency.clone())
}

#[allow(clippy::too_many_arguments)]
fn cycle_request(
    c: &AllocationCycle,
    cycle: &str,
    year: i32,
    period: u32,
    date: Date,
    reference: String,
    net: BTreeMap<(String, String), Decimal>,
    currency: String,
) -> R<Request> {
    let lines: Vec<JournalLine> = net
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((account, pc), amount)| JournalLine { account, amount, profit_center: Some(pc), ..Default::default() })
        .collect();
    if lines.len() < 2 {
        return Err(err(format!("allocation cycle {cycle} has nothing to allocate in {year}/{period:02}")));
    }
    Ok(Request::Journal(Journal {
        doc_type: c.doc_type.clone(),
        date,
        currency,
        text: format!("Allocation cycle {cycle} {year}/{period:02}"),
        lines,
        import: false,
        reference: Some(reference),
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }))
}

fn overflow() -> Rejection {
    Rejection::Overflow
}

/// Reciprocal allocation (issue #98): what each segment sends per sender account, solved
/// exactly as one linear system (sent = own amount + shares received from the other
/// segments). A cycle whose senders pass amounts round among themselves without any leaving
/// to an outside receiver has no solution and is refused.
fn solve_reciprocal(
    c: &AllocationCycle,
    ws: &[Vec<Decimal>],
    base: &dyn Fn(&AllocSegment, &str) -> Decimal,
    recv_account: &dyn Fn(&AllocSegment, &str) -> String,
) -> R<Vec<BTreeMap<String, Decimal>>> {
    // Unknowns: (segment, sender account) for the segments that send a share of their amount.
    let mut idx: BTreeMap<(usize, String), usize> = BTreeMap::new();
    for (i, s) in c.segments.iter().enumerate() {
        for a in &s.sender_accounts {
            let n = idx.len();
            idx.entry((i, a.clone())).or_insert(n);
        }
    }
    let n = idx.len();
    let mut m: Vec<Vec<Decimal>> = vec![vec![Decimal::ZERO; n]; n];
    let mut b: Vec<Decimal> = vec![Decimal::ZERO; n];
    for ((i, a), &r) in &idx {
        let Some(s) = c.segments.get(*i) else { continue };
        let (Some(row), Some(rhs)) = (m.get_mut(r), b.get_mut(r)) else { continue };
        if let Some(x) = row.get_mut(r) {
            *x = Decimal::ONE;
        }
        *rhs = base(s, a);
        for (j, o) in c.segments.iter().enumerate() {
            if j == *i {
                continue;
            }
            let Some(pos) = o.receivers.iter().position(|x| *x == s.sender_profit_center) else { continue };
            let w = ws.get(j).map(Vec::as_slice).unwrap_or_default();
            let mine = w.get(pos).copied().unwrap_or_default();
            if let AllocRule::Fixed(_) = o.rule {
                if o.sender_accounts.first().is_some_and(|a0| recv_account(o, a0) == *a) {
                    *rhs = rhs.checked_add(mine).ok_or_else(overflow)?;
                }
                continue;
            }
            let sum = w.iter().try_fold(Decimal::ZERO, |t, x| t.checked_add(*x)).ok_or_else(overflow)?;
            let share = mine.checked_div(sum).ok_or_else(overflow)?;
            for a2 in &o.sender_accounts {
                if recv_account(o, a2) != *a {
                    continue;
                }
                let Some(&col) = idx.get(&(j, a2.clone())) else { continue };
                if let Some(x) = row.get_mut(col) {
                    *x = x.checked_sub(share).ok_or_else(overflow)?;
                }
            }
        }
    }
    let x = gauss(m, b).ok_or_else(|| {
        err("iterative allocation cycle has no solution: its senders pass amounts round among themselves and nothing leaves the cycle".to_string())
    })?;
    let mut sends: Vec<BTreeMap<String, Decimal>> = vec![BTreeMap::new(); c.segments.len()];
    for ((i, a), &r) in &idx {
        let v = x.get(r).copied().unwrap_or_default();
        if let (false, Some(slot)) = (v.is_zero(), sends.get_mut(*i)) {
            slot.insert(a.clone(), v);
        }
    }
    Ok(sends)
}

/// Solve `m x = b` by Gaussian elimination with partial pivoting; `None` for a singular (or
/// numerically singular) system or an overflow.
fn gauss(mut m: Vec<Vec<Decimal>>, mut b: Vec<Decimal>) -> Option<Vec<Decimal>> {
    let n = b.len();
    let tiny = Decimal::new(1, 12);
    for k in 0..n {
        let p = (k..n).max_by_key(|&r| m.get(r).and_then(|row| row.get(k)).map(|v| v.abs()).unwrap_or_default())?;
        m.swap(k, p);
        b.swap(k, p);
        let pivot_row = m.get(k)?.clone();
        let pivot = *pivot_row.get(k)?;
        if pivot.abs() < tiny {
            return None;
        }
        let bk = *b.get(k)?;
        for r in (k + 1)..n {
            let row = m.get_mut(r)?;
            let f = row.get(k)?.checked_div(pivot)?;
            if f.is_zero() {
                continue;
            }
            for (c, pv) in pivot_row.iter().enumerate().skip(k) {
                let x = row.get_mut(c)?;
                *x = x.checked_sub(f.checked_mul(*pv)?)?;
            }
            let br = b.get_mut(r)?;
            *br = br.checked_sub(f.checked_mul(bk)?)?;
        }
    }
    let mut x = vec![Decimal::ZERO; n];
    for k in (0..n).rev() {
        let row = m.get(k)?;
        let mut v = *b.get(k)?;
        for c in (k + 1)..n {
            v = v.checked_sub(row.get(c)?.checked_mul(*x.get(c)?)?)?;
        }
        *x.get_mut(k)? = v.checked_div(*row.get(k)?)?;
    }
    Some(x)
}

/// The document of an iterative cycle: the exact net amount per account and profit centre,
/// rounded once (so a sender the cycle empties ends at zero), the rounding difference of an
/// account on its largest line.
#[allow(clippy::too_many_arguments)]
fn iterative_request(
    cfg: &Config,
    c: &AllocationCycle,
    cycle: &str,
    year: i32,
    period: u32,
    date: Date,
    reference: String,
    ws: &[Vec<Decimal>],
    sends: &[BTreeMap<String, Decimal>],
    dp: u32,
) -> R<Request> {
    let recv_account = |s: &AllocSegment, a: &str| match &s.method {
        AllocMethod::Assessment { account } => account.clone(),
        AllocMethod::Distribution => a.to_string(),
    };
    let mut exact: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut add = |k: (String, String), v: Decimal| -> R<()> {
        let e = exact.entry(k).or_default();
        *e = e.checked_add(v).ok_or_else(overflow)?;
        Ok(())
    };
    for (i, s) in c.segments.iter().enumerate() {
        let w = ws.get(i).map(Vec::as_slice).unwrap_or_default();
        let sum = w.iter().try_fold(Decimal::ZERO, |t, x| t.checked_add(*x)).ok_or_else(overflow)?;
        if let AllocRule::Fixed(_) = s.rule {
            if let Some(a) = s.sender_accounts.first() {
                let to = recv_account(s, a);
                add((to.clone(), s.sender_profit_center.clone()), -sum)?;
                for (r, v) in s.receivers.iter().zip(w) {
                    add((to.clone(), r.clone()), *v)?;
                }
            }
            continue;
        }
        for (a, x) in sends.get(i).into_iter().flatten() {
            let to = recv_account(s, a);
            add((to.clone(), s.sender_profit_center.clone()), -*x)?;
            for (r, v) in s.receivers.iter().zip(w) {
                let sh = x.checked_mul(*v).and_then(|p| p.checked_div(sum)).ok_or_else(overflow)?;
                add((to.clone(), r.clone()), sh)?;
            }
        }
    }
    // Round per line; each account balances exactly, so its rounding difference goes on its
    // largest line.
    let mut net: BTreeMap<(String, String), Decimal> = exact.into_iter().map(|(k, v)| (k, crate::engine::round_to(v, dp))).collect();
    let accounts: std::collections::BTreeSet<String> = net.keys().map(|(a, _)| a.clone()).collect();
    for a in accounts {
        let mut rest = Decimal::ZERO;
        let mut big: Option<(String, Decimal)> = None;
        for ((acc, pc), v) in &net {
            if *acc != a {
                continue;
            }
            rest = rest.checked_sub(*v).ok_or_else(overflow)?;
            if big.as_ref().is_none_or(|(_, b)| v.abs() > b.abs()) {
                big = Some((pc.clone(), *v));
            }
        }
        if let (false, Some((pc, _))) = (rest.is_zero(), big) {
            if let Some(v) = net.get_mut(&(a, pc)) {
                *v = v.checked_add(rest).ok_or_else(overflow)?;
            }
        }
    }
    cycle_request(c, cycle, year, period, date, reference, net, cfg.local_currency.clone())
}

/// Period-end balance-sheet adjustment (GL-130): items open at the key date without profit
/// centre on the configured accounts are distributed to profit centres in proportion to the P&L lines of
/// their own documents, on the adjustment accounts; the entry reverses the next day.
pub fn bs_adjustment(cfg: &Config, st: &State, date: Date, doc_type: &str) -> R<Option<Request>> {
    let dp = decimals(cfg, &cfg.local_currency)?;
    let mut net: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
    // Items open at the key date: not cleared, or cleared only after it (a run after the
    // period end still sees the items paid since).
    let items: std::collections::BTreeSet<&ItemRef> = st.open.iter().chain(st.cleared.keys()).collect();
    for r in items {
        let Some(d) = st.documents.get(&r.document) else { continue };
        if d.date > date || !super::in_leading(d) || !crate::closing::open_at(st, r, date) {
            continue;
        }
        let Some(l) = d.lines.iter().find(|l| l.no == r.line) else { continue };
        let Some(adj) = cfg.dims.allocation.bs_adjustment.get(&l.account) else { continue };
        if !l.split.is_empty() || l.profit_center.is_some() {
            continue;
        }
        let mut w: BTreeMap<String, Decimal> = BTreeMap::new();
        for x in d.lines.iter().filter(|x| cfg.accounts.get(&x.account).is_some_and(|a| a.pl_type.is_some())) {
            for p in gl_view(x) {
                if let Some(pc) = p.profit_center {
                    *w.entry(pc).or_default() += p.local;
                }
            }
        }
        w.retain(|_, v| !v.is_zero());
        if w.is_empty() {
            continue;
        }
        let keys: Vec<String> = w.keys().cloned().collect();
        let vals: Vec<Decimal> = w.values().copied().collect();
        let sh = super::split::spread(l.local, &vals, dp)?;
        *net.entry((adj.clone(), None)).or_default() -= l.local;
        for (k, v) in keys.into_iter().zip(sh) {
            *net.entry((adj.clone(), Some(k))).or_default() += v;
        }
    }
    let lines: Vec<JournalLine> = net
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((account, pc), amount)| JournalLine { account, amount, profit_center: pc, ..Default::default() })
        .collect();
    if lines.len() < 2 {
        return Ok(None);
    }
    let journal = Journal {
        doc_type: doc_type.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text: format!("Balance sheet adjustment {date}"),
        lines,
        import: false,
        reference: Some(format!("BSADJ/{date}")),
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    };
    let mut e = Entry::new(journal);
    e.reverse_on = Some(date.add_days(1));
    e.reverse_reason = Some("02".to_string());
    Ok(Some(Request::Gl(crate::gl::model::GlRequest::Entry(e))))
}

/// A cost-module flow between two cost centres on an account (activity allocation,
/// assessment, settlement to a cost centre).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostFlow {
    pub account: String,
    pub sender: String,
    pub receiver: String,
    pub amount: Decimal,
}

/// Ledger adjustment for cost-module flows (AST-B50): only flows whose sender and receiver
/// cost centres belong to different profit centres, segments or (with functional areas kept)
/// functional areas change ledger balances; they are posted as credit sender / debit receiver
/// on the flow's account.
pub fn reconcile(cfg: &Config, date: Date, doc_type: &str, flows: &[CostFlow]) -> R<Option<Request>> {
    type Key = (Option<String>, Option<String>, Option<String>);
    let dims_of = |cc: &str, account: &str| -> R<Key> {
        let pc = super::derive::cost_center_at(cfg, cc, date)?.profit_center.clone();
        let seg = pc.as_ref().and_then(|p| cfg.dims.profit_centers.get(p)).and_then(|p| p.segment.clone());
        let fa = if super::func::active(cfg) { super::func::functional_area_of(cfg, account, Some(cc), date)? } else { None };
        Ok((pc, seg, fa))
    };
    let mut lines = Vec::new();
    for f in flows {
        if dims_of(&f.sender, &f.account)? == dims_of(&f.receiver, &f.account)? || f.amount.is_zero() {
            continue;
        }
        lines.push(JournalLine { account: f.account.clone(), amount: -f.amount, cost_center: Some(f.sender.clone()), ..Default::default() });
        lines.push(JournalLine { account: f.account.clone(), amount: f.amount, cost_center: Some(f.receiver.clone()), ..Default::default() });
    }
    if lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(Request::Journal(Journal {
        doc_type: doc_type.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text: "Reconciliation of cost accounting with the ledger".to_string(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })))
}
