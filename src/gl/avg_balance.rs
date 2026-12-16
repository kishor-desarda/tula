//! Average daily balances (GL-210 - GL-213): end-of-day balances and period-to-date,
//! quarter-to-date and year-to-date average daily balances per account, per configurable
//! combination of characteristics and per transaction currency, in the transaction, company
//! and group currency.
//!
//! A pure read over the posted documents: nothing is posted, nothing is stored. The balance of
//! a day is the sum of every line whose posting date (the effective date) is on or before it,
//! so a back-dated posting (posted after documents with later dates) restates every day from
//! its date onwards by itself; `report_with` can also show the figures as they were known
//! after the first `n` documents of the posting order, and `restated_days` lists the days a
//! later posting changed.
//!
//! Opening balances follow the balance carry forward (`closing::carry_forward`): balance-sheet
//! accounts open with everything posted before the fiscal year; profit-and-loss accounts open
//! at zero, their earlier balance (and the retained earnings account's own earlier lines) sit
//! on the retained earnings account in company currency, without characteristics.
//!
//! Day basis (`DayBasis`): every calendar day with its own balance (default), every calendar
//! day with the balance of the last business day (a non-business day carries the balance of
//! the business day before it; postings dated on it count from the next business day), or
//! business days only (the divisor is the number of business days). Business days come from a
//! factory calendar in the settings.
//!
//! `verify` recomputes a report from the line items day by day and must agree with it; it also
//! checks the account totals against the state's daily index and that all balances add up to
//! zero. `interest` and `allocate` are simple hooks on the averages (no posting).

use crate::calendar::FactoryCalendar;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, String>;

/// Which days count and with which balance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DayBasis {
    /// Every calendar day with its own end-of-day balance.
    #[default]
    CalendarDays,
    /// Every calendar day; a non-business day takes the balance of the last business day.
    CalendarDaysCarry,
    /// Business days only, each with its end-of-day balance (postings of non-business days
    /// count from the next business day).
    BusinessDays,
}

/// A characteristic the balances are kept by (beside account and currency).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AvgDim {
    ProfitCenter,
    Segment,
    CostCenter,
    Partner,
    TradingPartner,
}

/// Settings of the average daily balances (`Config.gl.average_balances`; none = account and
/// currency only, calendar days).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvgBalanceSettings {
    /// Characteristics the balances are kept by; empty = per account and currency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dims: Vec<AvgDim>,
    #[serde(default)]
    pub basis: DayBasis,
    /// Business days (required by the business-day bases); must cover the fiscal year.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<FactoryCalendar>,
    /// Accounts tracked: inclusive ranges (from, to); empty = all accounts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<(String, String)>,
}

/// One balance: account, characteristics (only those of the settings, blank ones left out)
/// and transaction currency.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct AvgKey {
    pub account: String,
    pub dims: BTreeMap<AvgDim, String>,
    pub currency: String,
}

impl AvgKey {
    /// Key without characteristics.
    pub fn plain(account: &str, currency: &str) -> Self {
        AvgKey { account: account.to_string(), dims: BTreeMap::new(), currency: currency.to_string() }
    }
}

/// Amounts in transaction (key) currency, company currency and group currency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Amounts {
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

impl Amounts {
    pub fn new(doc: Decimal, local: Decimal, group: Decimal) -> Self {
        Amounts { doc, local, group }
    }

    fn add(self, o: Amounts) -> R<Amounts> {
        let f = || "average balances: amount overflow".to_string();
        Ok(Amounts {
            doc: self.doc.checked_add(o.doc).ok_or_else(f)?,
            local: self.local.checked_add(o.local).ok_or_else(f)?,
            group: self.group.checked_add(o.group).ok_or_else(f)?,
        })
    }

    pub fn is_zero(&self) -> bool {
        self.doc.is_zero() && self.local.is_zero() && self.group.is_zero()
    }
}

/// An average over a range of days ending on the report date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Average {
    /// First day of the range (period, quarter or year start).
    pub from: Date,
    /// Days counted (calendar or business days by the basis).
    pub days: i64,
    /// Sum of the counted daily balances (balance-days), unrounded.
    pub aggregate: Amounts,
    /// Aggregate divided by the days, rounded to each currency's decimals (zero without days).
    pub average: Amounts,
}

/// One balance of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AvgRow {
    pub key: AvgKey,
    /// Balance before the fiscal year start (opening balance of the year).
    pub opening: Amounts,
    /// Balance at the end of the report date.
    pub end_of_day: Amounts,
    pub ptd: Average,
    pub qtd: Average,
    pub ytd: Average,
}

/// Average daily balances on a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AvgReport {
    pub as_of: Date,
    pub fiscal_year: i32,
    pub period: u32,
    /// Fiscal quarter: periods 1-3, 4-6, 7-9, 10-12.
    pub quarter: u32,
    pub basis: DayBasis,
    /// Documents of the posting order taken into account.
    pub documents: usize,
    pub rows: Vec<AvgRow>,
}

impl AvgReport {
    pub fn row(&self, key: &AvgKey) -> Option<&AvgRow> {
        self.rows.iter().find(|r| &r.key == key)
    }
}

/// A day whose end-of-day balance a later posting changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Restated {
    pub key: AvgKey,
    pub date: Date,
    pub before: Amounts,
    pub after: Amounts,
}

/// The settings of the company (default when none are configured).
pub fn settings(cfg: &Config) -> AvgBalanceSettings {
    cfg.gl.average_balances.clone().unwrap_or_default()
}

/// Average daily balances on `as_of` with the company's settings and every posted document.
pub fn report(cfg: &Config, st: &State, as_of: Date) -> R<AvgReport> {
    report_with(cfg, st, &settings(cfg), as_of, None)
}

/// First day of a fiscal period.
pub fn period_start(cfg: &Config, fy: i32, period: u32) -> R<Date> {
    if period <= 1 {
        return Ok(crate::closing::year_start(cfg, fy));
    }
    crate::gl::fiscal::period_end(cfg, fy, period - 1).map(|e| e.add_days(1)).ok_or_else(|| format!("fiscal year {fy} has no period {}", period - 1))
}

/// Fiscal year, period, quarter and the period, quarter and year starts of a date.
fn frame(cfg: &Config, as_of: Date) -> R<(i32, u32, u32, [Date; 3])> {
    let (fy, period) = crate::engine::fiscal(cfg, as_of).map_err(|e| format!("{e:?}"))?;
    let quarter = (period.clamp(1, 12) - 1) / 3 + 1;
    let ys = crate::closing::year_start(cfg, fy);
    let qs = period_start(cfg, fy, (quarter - 1) * 3 + 1)?;
    let ps = period_start(cfg, fy, period)?;
    if !(ys <= qs && qs <= ps && ps <= as_of) {
        return Err(format!("fiscal periods of {fy} do not contain {as_of}"));
    }
    Ok((fy, period, quarter, [ps, qs, ys]))
}

fn in_ranges(settings: &AvgBalanceSettings, account: &str) -> bool {
    settings.accounts.is_empty() || settings.accounts.iter().any(|(f, t)| f.as_str() <= account && account <= t.as_str())
}

/// The balances one line moves, with the line's own amounts or (by profit centre or segment)
/// its general-ledger parts. Before `cut` (the fiscal year start) profit-and-loss lines and the
/// retained earnings account's own lines move the retained earnings account in company
/// currency without characteristics.
pub fn line_moves(cfg: &Config, settings: &AvgBalanceSettings, d: &Document, l: &Line, cut: Date) -> R<Vec<(AvgKey, Amounts)>> {
    if l.doc.is_zero() && l.local.is_zero() && l.group.is_zero() {
        return Ok(Vec::new());
    }
    if d.date < cut {
        let re_of_pl = cfg
            .accounts
            .get(&l.account)
            .and_then(|a| a.pl_type.as_ref())
            .map(|t| cfg.retained_earnings.get(t).ok_or_else(|| format!("P&L account type {t} has no retained earnings account")));
        let re = match re_of_pl {
            Some(r) => Some(r?),
            None => cfg.retained_earnings.values().find(|r| **r == l.account),
        };
        if let Some(re) = re {
            if !in_ranges(settings, re) {
                return Ok(Vec::new());
            }
            return Ok(vec![(AvgKey::plain(re, &cfg.local_currency), Amounts::new(l.local, l.local, l.group))]);
        }
    }
    if !in_ranges(settings, &l.account) {
        return Ok(Vec::new());
    }
    let currency = d.line_currency(l).to_string();
    let by_parts = settings.dims.iter().any(|x| matches!(x, AvgDim::ProfitCenter | AvgDim::Segment));
    let parts = if by_parts {
        crate::dims::gl_view(l)
    } else {
        vec![crate::dims::Part { profit_center: None, segment: None, doc: l.doc, local: l.local, group: l.group }]
    };
    let mut out = Vec::with_capacity(parts.len());
    for p in parts {
        let mut dims = BTreeMap::new();
        for x in &settings.dims {
            let v = match x {
                AvgDim::ProfitCenter => p.profit_center.clone(),
                AvgDim::Segment => p.segment.clone(),
                AvgDim::CostCenter => l.cost_center.clone(),
                AvgDim::Partner => l.partner.clone(),
                AvgDim::TradingPartner => l.trading_partner.clone(),
            };
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                dims.insert(*x, v);
            }
        }
        out.push((AvgKey { account: l.account.clone(), dims, currency: currency.clone() }, Amounts::new(p.doc, p.local, p.group)));
    }
    Ok(out)
}

/// Documents of the posting order taken into account.
fn known_documents(st: &State, known: Option<usize>) -> R<impl Iterator<Item = &Document>> {
    let n = known.unwrap_or(st.order.len());
    if n > st.order.len() {
        return Err(format!("only {} documents are posted, not {n}", st.order.len()));
    }
    Ok(st.order.iter().take(n).filter_map(|x| st.documents.get(x)))
}

/// Movements per balance and day up to `to`.
fn movements(
    cfg: &Config,
    st: &State,
    settings: &AvgBalanceSettings,
    cut: Date,
    to: Date,
    known: Option<usize>,
) -> R<BTreeMap<AvgKey, BTreeMap<Date, Amounts>>> {
    let mut out: BTreeMap<AvgKey, BTreeMap<Date, Amounts>> = BTreeMap::new();
    for d in known_documents(st, known)?.filter(|d| d.date <= to) {
        for l in &d.lines {
            for (k, a) in line_moves(cfg, settings, d, l, cut)? {
                let e = out.entry(k).or_default().entry(d.date).or_default();
                *e = e.add(a)?;
            }
        }
    }
    Ok(out)
}

/// The calendar of a business-day basis, checked to cover the days.
fn calendar(settings: &AvgBalanceSettings, from: Date, to: Date) -> R<Option<&FactoryCalendar>> {
    if settings.basis == DayBasis::CalendarDays {
        return Ok(None);
    }
    let c = settings.calendar.as_ref().ok_or("average balances: a business-day basis needs a factory calendar")?;
    c.check().map_err(|e| e.reason().to_string())?;
    if !c.covers(from) || !c.covers(to) {
        return Err(format!("average balances: the factory calendar does not cover {from} to {to}"));
    }
    Ok(Some(c))
}

/// The weighted balance of each counted day from `from` to `to`: (day, balance), given the
/// movements of one balance and its opening (balance before `from`).
fn counted_days(
    basis: DayBasis,
    cal: Option<&FactoryCalendar>,
    opening: Amounts,
    mv: &BTreeMap<Date, Amounts>,
    from: Date,
    to: Date,
) -> R<Vec<(Date, Amounts)>> {
    let working = |x: Date| cal.is_none_or(|c| c.is_working(x));
    let mut out = Vec::new();
    let mut bal = opening;
    let mut last_working = opening;
    let mut day = from;
    while day <= to {
        if let Some(a) = mv.get(&day) {
            bal = bal.add(*a)?;
        }
        let w = working(day);
        if w {
            last_working = bal;
        }
        match basis {
            DayBasis::CalendarDays => out.push((day, bal)),
            DayBasis::CalendarDaysCarry => out.push((day, last_working)),
            DayBasis::BusinessDays if w => out.push((day, bal)),
            DayBasis::BusinessDays => {}
        }
        day = day.add_days(1);
    }
    Ok(out)
}

fn decimals(cfg: &Config, cur: &str) -> R<u32> {
    crate::engine::decimals(cfg, cur).map_err(|e| format!("{e:?}"))
}

/// Average over the counted days on or after `from`.
fn average(cfg: &Config, currency: &str, days: &[(Date, Amounts)], from: Date) -> R<Average> {
    let mut agg = Amounts::default();
    let mut n: i64 = 0;
    for (_, a) in days.iter().filter(|(d, _)| *d >= from) {
        agg = agg.add(*a)?;
        n += 1;
    }
    make_average(cfg, currency, from, n, agg)
}

/// An average from its aggregate and number of days, rounded per currency.
fn make_average(cfg: &Config, currency: &str, from: Date, days: i64, aggregate: Amounts) -> R<Average> {
    let div = |x: Decimal, cur: &str| -> R<Decimal> {
        if days == 0 {
            return Ok(Decimal::ZERO);
        }
        let q = x.checked_div(Decimal::from(days)).ok_or("average balances: division overflow")?;
        Ok(crate::engine::round_to(q, decimals(cfg, cur)?))
    };
    let average = Amounts {
        doc: div(aggregate.doc, currency)?,
        local: div(aggregate.local, &cfg.local_currency)?,
        group: div(aggregate.group, &cfg.group_currency)?,
    };
    Ok(Average { from, days, aggregate, average })
}

/// Average daily balances on `as_of` with the given settings, counting the first `known`
/// documents of the posting order (none = all): the report as it stood after them.
pub fn report_with(cfg: &Config, st: &State, settings: &AvgBalanceSettings, as_of: Date, known: Option<usize>) -> R<AvgReport> {
    let (fiscal_year, period, quarter, [ps, qs, ys]) = frame(cfg, as_of)?;
    let cal = calendar(settings, ys, as_of)?;
    let mv = movements(cfg, st, settings, ys, as_of, known)?;
    let mut rows = Vec::with_capacity(mv.len());
    for (key, days) in mv {
        let mut opening = Amounts::default();
        for (_, a) in days.range(..ys) {
            opening = opening.add(*a)?;
        }
        let mut end_of_day = opening;
        for (_, a) in days.range(ys..=as_of) {
            end_of_day = end_of_day.add(*a)?;
        }
        let counted = counted_days(settings.basis, cal, opening, &days, ys, as_of)?;
        let ptd = average(cfg, &key.currency, &counted, ps)?;
        let qtd = average(cfg, &key.currency, &counted, qs)?;
        let ytd = average(cfg, &key.currency, &counted, ys)?;
        rows.push(AvgRow { key, opening, end_of_day, ptd, qtd, ytd });
    }
    let documents = known.unwrap_or(st.order.len());
    Ok(AvgReport { as_of, fiscal_year, period, quarter, basis: settings.basis, documents, rows })
}

/// End-of-day balances of every day from `from` to `to` (one fiscal year), counting the
/// first `known` documents (none = all).
pub fn daily_balances(
    cfg: &Config,
    st: &State,
    settings: &AvgBalanceSettings,
    from: Date,
    to: Date,
    known: Option<usize>,
) -> R<BTreeMap<AvgKey, Vec<(Date, Amounts)>>> {
    let (fy, ..) = frame(cfg, to)?;
    let ys = crate::closing::year_start(cfg, fy);
    if from < ys || from > to {
        return Err(format!("daily balances: {from} to {to} must lie in one fiscal year"));
    }
    let mv = movements(cfg, st, settings, ys, to, known)?;
    let mut out = BTreeMap::new();
    for (key, days) in mv {
        let mut opening = Amounts::default();
        for (_, a) in days.range(..from) {
            opening = opening.add(*a)?;
        }
        out.insert(key, counted_days(DayBasis::CalendarDays, None, opening, &days, from, to)?);
    }
    Ok(out)
}

/// Days of the fiscal year up to `as_of` whose end-of-day balance changed between the first
/// `before` and the first `after` documents of the posting order: what a back-dated posting
/// restated.
pub fn restated_days(cfg: &Config, st: &State, settings: &AvgBalanceSettings, as_of: Date, before: usize, after: usize) -> R<Vec<Restated>> {
    let (fy, ..) = frame(cfg, as_of)?;
    let ys = crate::closing::year_start(cfg, fy);
    let old = daily_balances(cfg, st, settings, ys, as_of, Some(before))?;
    let new = daily_balances(cfg, st, settings, ys, as_of, Some(after))?;
    let keys: BTreeSet<&AvgKey> = old.keys().chain(new.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        let o = old.get(k).map(Vec::as_slice).unwrap_or_default();
        let n = new.get(k).map(Vec::as_slice).unwrap_or_default();
        let mut day = ys;
        let mut i = 0usize;
        while day <= as_of {
            let b = o.get(i).map(|x| x.1).unwrap_or_default();
            let a = n.get(i).map(|x| x.1).unwrap_or_default();
            if a != b {
                out.push(Restated { key: k.clone(), date: day, before: b, after: a });
            }
            i += 1;
            day = day.add_days(1);
        }
    }
    Ok(out)
}

/// Documents posted after a document with a later date (back-dated postings): number, its
/// date and the latest date posted before it, in posting order.
pub fn back_dated(st: &State) -> Vec<(String, Date, Date)> {
    let mut latest: Option<Date> = None;
    let mut out = Vec::new();
    for d in st.order.iter().filter_map(|n| st.documents.get(n)) {
        if d.lines.is_empty() {
            continue;
        }
        if let Some(l) = latest.filter(|l| d.date < *l) {
            out.push((d.number.clone(), d.date, l));
        }
        latest = Some(latest.map_or(d.date, |l| l.max(d.date)));
    }
    out
}

/// Recompute a report from the line items, day by day and independently of its running
/// balances, and compare; also compare the account totals with the state's daily index (all
/// documents, no characteristics) and check that all balances add up to zero (all accounts).
pub fn verify(cfg: &Config, st: &State, settings: &AvgBalanceSettings, rep: &AvgReport) -> R<()> {
    let (_, _, _, [ps, qs, ys]) = frame(cfg, rep.as_of)?;
    let cal = calendar(settings, ys, rep.as_of)?;
    let docs: Vec<&Document> = known_documents(st, Some(rep.documents))?.collect();
    // Balance of every key at the end of a day, straight from the lines.
    let eod = |day: Date| -> R<BTreeMap<AvgKey, Amounts>> {
        let mut m: BTreeMap<AvgKey, Amounts> = BTreeMap::new();
        for d in docs.iter().filter(|d| d.date <= day) {
            for l in &d.lines {
                for (k, a) in line_moves(cfg, settings, d, l, ys)? {
                    let e = m.entry(k).or_default();
                    *e = e.add(a)?;
                }
            }
        }
        Ok(m)
    };
    let opening = eod(ys.add_days(-1))?;
    let mut agg: [BTreeMap<AvgKey, (Amounts, i64)>; 3] = Default::default();
    let mut carried = opening.clone();
    let mut day = ys;
    let mut last = BTreeMap::new();
    while day <= rep.as_of {
        let today = eod(day)?;
        let w = cal.is_none_or(|c| c.is_working(day));
        if w {
            carried = today.clone();
        }
        let counted = match settings.basis {
            DayBasis::CalendarDays => Some(&today),
            DayBasis::CalendarDaysCarry => Some(&carried),
            DayBasis::BusinessDays => w.then_some(&today),
        };
        if let Some(bal) = counted {
            for (i, start) in [ps, qs, ys].into_iter().enumerate() {
                if day < start {
                    continue;
                }
                let Some(slot) = agg.get_mut(i) else { continue };
                for r in &rep.rows {
                    let e = slot.entry(r.key.clone()).or_default();
                    e.0 = e.0.add(bal.get(&r.key).copied().unwrap_or_default())?;
                    e.1 += 1;
                }
            }
        }
        last = today;
        day = day.add_days(1);
    }
    let keys: BTreeSet<&AvgKey> = last.keys().chain(opening.keys()).collect();
    for k in &keys {
        if rep.row(k).is_none() {
            return Err(format!("average balances: {} {} is missing from the report", k.account, k.currency));
        }
    }
    for r in &rep.rows {
        let k = &r.key;
        let at = |m: &BTreeMap<AvgKey, Amounts>| m.get(k).copied().unwrap_or_default();
        if r.opening != at(&opening) || r.end_of_day != at(&last) {
            return Err(format!("average balances: {} {} opening or end-of-day balance differs from the line items", k.account, k.currency));
        }
        for (i, avg) in [&r.ptd, &r.qtd, &r.ytd].into_iter().enumerate() {
            let (a, n) = agg.get(i).and_then(|m| m.get(k)).copied().unwrap_or_default();
            let expect = make_average(cfg, &k.currency, avg.from, n, a)?;
            if *avg != expect {
                return Err(format!("average balances: {} {} average from {} differs from the line items", k.account, k.currency, avg.from));
            }
        }
    }
    // The state's daily index: totals per account and currency of balance-sheet accounts.
    if rep.documents == st.order.len() {
        let mut by_account: BTreeMap<(String, String), Amounts> = BTreeMap::new();
        for r in &rep.rows {
            let e = by_account.entry((r.key.account.clone(), r.key.currency.clone())).or_default();
            *e = e.add(r.end_of_day)?;
        }
        let res: BTreeSet<&String> = cfg.retained_earnings.values().collect();
        for ((account, currency), total) in &by_account {
            if res.contains(account) || cfg.accounts.get(account).is_some_and(|a| a.pl_type.is_some()) {
                continue;
            }
            let mut idx = Amounts::default();
            if let Some(days) = st.daily.get(&(account.clone(), currency.clone())) {
                for (_, (doc, local, group)) in days.range(..=rep.as_of) {
                    idx = idx.add(Amounts::new(*doc, *local, *group))?;
                }
            }
            if idx != *total {
                return Err(format!("average balances: {account} {currency} differs from the daily totals"));
            }
        }
    }
    // Every day's balances add up to zero in company and group currency.
    if settings.accounts.is_empty() {
        let mut sum = Amounts::default();
        for r in &rep.rows {
            for a in [r.end_of_day, r.ytd.aggregate] {
                sum = sum.add(Amounts::new(Decimal::ZERO, a.local, a.group))?;
            }
        }
        if !sum.local.is_zero() || !sum.group.is_zero() {
            return Err(format!("average balances do not add up to zero: local {} group {}", sum.local, sum.group));
        }
    }
    Ok(())
}

/// Simple interest on an average: aggregate (balance-days) x annual rate / 100 / days of the
/// year, rounded per currency. Nothing is posted; the caller posts it as a G/L entry.
pub fn interest(cfg: &Config, currency: &str, avg: &Average, annual_rate_pct: Decimal, year_days: u32) -> R<Amounts> {
    if year_days == 0 {
        return Err("interest: the days of the year must be positive".into());
    }
    let divisor = Decimal::from(year_days).checked_mul(Decimal::ONE_HUNDRED).ok_or("interest: overflow")?;
    let f = |x: Decimal, cur: &str| -> R<Decimal> {
        let v = x.checked_mul(annual_rate_pct).and_then(|v| v.checked_div(divisor)).ok_or("interest: overflow")?;
        Ok(crate::engine::round_to(v, decimals(cfg, cur)?))
    };
    Ok(Amounts {
        doc: f(avg.aggregate.doc, currency)?,
        local: f(avg.aggregate.local, &cfg.local_currency)?,
        group: f(avg.aggregate.group, &cfg.group_currency)?,
    })
}

/// Share `total` over balances in proportion to their weights (e.g. average balances), rounded
/// to `dp` decimals; the largest weight (the first of equal ones) takes the rounding remainder.
pub fn allocate(total: Decimal, dp: u32, weights: &[(AvgKey, Decimal)]) -> R<Vec<(AvgKey, Decimal)>> {
    if weights.iter().any(|(_, w)| w.is_sign_negative() && !w.is_zero()) {
        return Err("allocation: weights must not be negative".into());
    }
    let mut sum = Decimal::ZERO;
    for (_, w) in weights {
        sum = sum.checked_add(*w).ok_or("allocation: overflow")?;
    }
    if sum.is_zero() {
        return Err("allocation: the weights add up to zero".into());
    }
    let mut out = Vec::with_capacity(weights.len());
    let mut given = Decimal::ZERO;
    let mut largest: Option<(usize, Decimal)> = None;
    for (i, (k, w)) in weights.iter().enumerate() {
        let share = total.checked_mul(*w).and_then(|x| x.checked_div(sum)).ok_or("allocation: overflow")?;
        let share = crate::engine::round_to(share, dp);
        given = given.checked_add(share).ok_or("allocation: overflow")?;
        if largest.is_none_or(|(_, lw)| *w > lw) {
            largest = Some((i, *w));
        }
        out.push((k.clone(), share));
    }
    let rest = total.checked_sub(given).ok_or("allocation: overflow")?;
    if let Some((i, _)) = largest {
        if let Some(x) = out.get_mut(i) {
            x.1 = x.1.checked_add(rest).ok_or("allocation: overflow")?;
        }
    }
    Ok(out)
}
