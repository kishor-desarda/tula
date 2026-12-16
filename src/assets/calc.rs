//! Depreciation calculation (AST-075..099): a pure simulation, period by period, of one
//! asset in one depreciation book from its first value to a point in time.
//!
//! Every value of the register is an event at a point (fiscal year, period, fraction of the
//! period) given by the key's period control for that kind of event. Within a period the
//! depreciation of each segment between events is the method's per-period amount times the
//! segment length, so acquisitions, retirements and transfers in mid-period (daily or
//! mid-period rules) are exact. Planned depreciation is the rounded cumulative sum; the run
//! posts planned minus posted.

use super::*;
use crate::engine::round_to;
use crate::model::*;
use crate::state::State;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

/// A point in time: fiscal year, period and the elapsed fraction of the period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pt {
    pub fy: i32,
    pub p: u32,
    pub f: Decimal,
}

impl Pt {
    pub fn start(fy: i32, p: u32) -> Self {
        Self { fy, p, f: Decimal::ZERO }
    }
    pub fn end(fy: i32, p: u32) -> Self {
        Self { fy, p, f: Decimal::ONE }
    }
    /// Periods from `other` to `self` (years of a fiscal-year variant count their own
    /// number of periods; other years 12).
    pub fn since(self, cfg: &Config, other: Pt) -> Decimal {
        let mut n = (i64::from(self.fy) - i64::from(other.fy)) * 12 + i64::from(self.p) - i64::from(other.p);
        if let Some(v) = cfg.gl.fiscal_variant.as_ref() {
            for y in v.years.iter().filter(|y| y.label >= other.fy && y.label < self.fy) {
                n += i64::try_from(y.period_ends.len()).unwrap_or(12) - 12;
            }
            for y in v.years.iter().filter(|y| y.label >= self.fy && y.label < other.fy) {
                n -= i64::try_from(y.period_ends.len()).unwrap_or(12) - 12;
            }
        }
        Decimal::from(n) + self.f - other.f
    }
}

/// Periods of a fiscal year in the calendar: the fiscal-year variant's count, else 12.
pub fn calendar_periods(cfg: &Config, fy: i32) -> u32 {
    crate::gl::fiscal::last_period(cfg, fy).max(1)
}

/// Periods of a year defined by the fiscal-year variant (None = not listed there).
pub fn variant_periods(cfg: &Config, fy: i32) -> Option<u32> {
    cfg.gl
        .fiscal_variant
        .as_ref()
        .and_then(|v| v.years.iter().find(|y| y.label == fy))
        .and_then(|y| u32::try_from(y.period_ends.len()).ok())
        .filter(|n| *n > 0)
}

fn next(cfg: &Config, fy: i32, p: u32) -> (i32, u32) {
    if p >= calendar_periods(cfg, fy) {
        (fy + 1, 1)
    } else {
        (fy, p + 1)
    }
}

/// Last day of a fiscal period (from the fiscal-year variant where it defines the year or
/// labels years by their end; else the monthly rule).
pub fn period_end(cfg: &Config, fy: i32, p: u32) -> Date {
    if let Some(d) = crate::gl::fiscal::period_end(cfg, fy, p) {
        return d;
    }
    if let Some(d) = crate::gl::fiscal::period_end(cfg, fy, calendar_periods(cfg, fy)) {
        return d;
    }
    let s = cfg.fiscal_year_start_month;
    let m = (s + p + 10) % 12 + 1;
    let y = if m >= s { fy } else { fy + 1 };
    Date::new(y, m, Date::days_in_month(y, m))
}

/// First day of a fiscal year (honours the fiscal-year variant).
pub fn year_start(cfg: &Config, fy: i32) -> Date {
    crate::closing::year_start(cfg, fy)
}

/// Point from which a value dated `date` counts under a period-control rule (AST-086, 087).
pub fn point(cfg: &Config, rule: Timing, date: Date) -> R<Pt> {
    let (fy, p) = fiscal(cfg, date)?;
    let half = Decimal::new(5, 1);
    Ok(match rule {
        Timing::ProRata => Pt::start(fy, p),
        Timing::UpToMidPeriod => {
            if date.d <= 15 {
                Pt::start(fy, p)
            } else {
                let (y, q) = next(cfg, fy, p);
                Pt::start(y, q)
            }
        }
        Timing::MidPeriod => Pt { fy, p, f: half },
        Timing::StartOfYear => Pt::start(fy, 1),
        Timing::MidYear => Pt::start(fy, 7),
        Timing::HalfYear => Pt::start(fy, if p <= 6 { 1 } else { 7 }),
        Timing::StartOfNextYear => Pt::start(fy + 1, 1),
        Timing::MidQuarter => Pt { fy, p: (p - 1) / 3 * 3 + 2, f: half },
        Timing::Daily => {
            let dim = Decimal::from(Date::days_in_month(date.y, date.m));
            Pt { fy, p, f: Decimal::from(date.d - 1) / dim }
        }
    })
}

/// Point at which a register value takes effect for the depreciation of `k`.
pub fn event_point(cfg: &Config, k: &DepreciationKey, v: &AssetValue) -> R<Pt> {
    let after = v.value_date.add_days(1);
    if v.column == Column::Opening {
        return point(cfg, Timing::ProRata, v.value_date);
    }
    match v.kind {
        Kind::Manual => return point(cfg, Timing::ProRata, v.value_date),
        Kind::Unplanned | Kind::WriteUp => return point(cfg, Timing::ProRata, after),
        Kind::Revaluation => return point(cfg, k.periods.revaluation, after),
        _ => {}
    }
    let ev = cfg.assets.transaction_types.get(&v.ttype).map(|t| t.event).unwrap_or_default();
    match ev {
        EventKind::Acquisition => point(cfg, k.periods.acquisition, v.value_date),
        EventKind::PostCapitalisation => point(cfg, k.periods.post_capitalisation, v.value_date),
        EventKind::Retirement => point(cfg, k.periods.retirement, after),
        EventKind::Transfer => point(cfg, k.periods.transfer, after),
        EventKind::Intercompany => point(cfg, k.periods.intercompany, after),
        EventKind::Revaluation => point(cfg, k.periods.revaluation, after),
    }
}

/// Values left out of a simulation (write-up cap, revaluation reserve transfer).
#[derive(Clone, Copy, Debug, Default)]
pub struct Exclude {
    pub unplanned: bool,
    pub revaluation: bool,
    /// Values whose event falls exactly on the end point are taken in (the simulation
    /// otherwise stops before them); used by the same-day write-up cap (AST-068).
    pub through: bool,
}

/// Planned depreciation of one period (rounded as the area rounds).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub fy: i32,
    pub p: u32,
    pub ordinary: Decimal,
    pub special: Decimal,
    pub cost_center: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Sim {
    pub rows: Vec<Row>,
    /// Acquisition value at the end point (cost, grants deducted, revaluation).
    pub gross: Decimal,
    /// Accumulated ordinary / special depreciation carried by values (legacy, transfers,
    /// retirements), as positive amounts.
    pub lump_o: Decimal,
    pub lump_s: Decimal,
    /// Unplanned depreciation net of write-ups (positive).
    pub unplanned: Decimal,
    pub life_used: Decimal,
    pub life_total: Decimal,
    pub floor: Decimal,
}

impl Sim {
    pub fn target_o(&self) -> Decimal {
        self.rows.iter().map(|r| r.ordinary).sum()
    }
    pub fn target_s(&self) -> Decimal {
        self.rows.iter().map(|r| r.special).sum()
    }
    pub fn target_until(&self, fy: i32, p: u32) -> (Decimal, Decimal) {
        self.rows.iter().filter(|r| (r.fy, r.p) <= (fy, p)).fold((Decimal::ZERO, Decimal::ZERO), |a, r| (a.0 + r.ordinary, a.1 + r.special))
    }
    pub fn acc_o(&self) -> Decimal {
        self.lump_o + self.target_o()
    }
    pub fn acc_s(&self) -> Decimal {
        self.lump_s + self.target_s()
    }
    pub fn nbv(&self) -> Decimal {
        self.gross - self.acc_o() - self.acc_s() - self.unplanned
    }
}

struct St {
    gross: Decimal,
    acc_o: Decimal,
    acc_s: Decimal,
    unpl: Decimal,
    lump_o: Decimal,
    lump_s: Decimal,
    life_total: Decimal,
    life_used: Decimal,
    scrap: Option<Decimal>,
    scrap_pct: Option<Decimal>,
    started: bool,
    stopped: bool,
    start_fy: i32,
    cap_date: Option<Date>,
    units_used: Decimal,
    /// Values at the start of the current fiscal year (base values of AST-085).
    ys_gross: Decimal,
    ys_acc_o: Decimal,
    ys_acc_s: Decimal,
    ys_unpl: Decimal,
    /// Write-ups (positive) included in `unpl`.
    writeups: Decimal,
    /// Replacement value in the current fiscal year (index series of the area).
    repl: Decimal,
}

impl St {
    fn nbv(&self) -> Decimal {
        self.gross - self.acc_o - self.acc_s - self.unpl
    }
    fn scrap_value(&self) -> Decimal {
        self.scrap.unwrap_or_else(|| self.scrap_pct.map_or(Decimal::ZERO, |p| self.gross * p / Decimal::ONE_HUNDRED))
    }
    fn cutoff_value(&self, k: &DepreciationKey) -> Decimal {
        k.cutoff_pct.map_or(Decimal::ZERO, |p| self.gross * p / Decimal::ONE_HUNDRED)
    }
    fn floor(&self, k: &DepreciationKey) -> Decimal {
        let scrap = match k.scrap {
            ScrapRule::Ignore => Decimal::ZERO,
            ScrapRule::ByCutOff => self.cutoff_value(k),
            ScrapRule::ReducesBase | ScrapRule::StopAtScrap => self.scrap_value(),
        };
        let memo = k.memo_value.unwrap_or_default().max(k.cutoff_pct.map_or(Decimal::ZERO, |p| self.gross * p / Decimal::ONE_HUNDRED));
        scrap.max(memo)
    }
    fn sl_scrap(&self, k: &DepreciationKey) -> Decimal {
        match k.scrap {
            ScrapRule::ReducesBase => self.scrap_value(),
            ScrapRule::ByCutOff => self.cutoff_value(k),
            ScrapRule::StopAtScrap | ScrapRule::Ignore => Decimal::ZERO,
        }
    }
    fn base(&self, k: &DepreciationKey) -> Decimal {
        let b = match k.base {
            BaseValue::Cost => self.gross,
            BaseValue::HalfCost => self.gross / Decimal::TWO,
            BaseValue::CostLessUnplanned => self.gross - self.unpl,
            BaseValue::CostLessSpecial => self.gross - self.acc_s,
            BaseValue::NetBookValue => self.nbv(),
            BaseValue::ReplacementValue => self.repl,
            BaseValue::HalfReplacementValue => self.repl / Decimal::TWO,
            BaseValue::CostLessUnplannedBeforeWriteUps => self.gross - (self.unpl + self.writeups),
            BaseValue::NbvWithoutSpecial => self.gross - self.acc_o - self.unpl,
            BaseValue::NbvBeforeYearDepreciation => self.gross - self.ys_acc_o - self.ys_acc_s - self.unpl,
            BaseValue::MeanNbv => {
                let opening = self.ys_gross - self.ys_acc_o - self.ys_acc_s - self.ys_unpl;
                (opening + self.gross - self.ys_acc_o - self.ys_acc_s - self.unpl) / Decimal::TWO
            }
            BaseValue::YearAcquisitions => self.gross - self.ys_gross,
        };
        // Maximum base valid at the capitalisation date (AST-095).
        let cap = self.cap_date.and_then(|d| k.max_base.iter().filter(|(from, _)| *from <= d).max_by_key(|(from, _)| *from).map(|(_, a)| *a));
        cap.map_or(b, |c| b.min(c))
    }
    /// Straight-line amount per period on the original base: (base - scrap) / life.
    fn sl_orig_rate(&self, k: &DepreciationKey) -> Decimal {
        if self.life_total > Decimal::ZERO {
            (self.base(k) - self.sl_scrap(k)) / self.life_total
        } else {
            Decimal::ZERO
        }
    }
    /// Takes the values at the start of a fiscal year.
    fn mark_year_start(&mut self) {
        self.ys_gross = self.gross;
        self.ys_acc_o = self.acc_o;
        self.ys_acc_s = self.acc_s;
        self.ys_unpl = self.unpl;
    }
    fn rem_rate(&self, k: &DepreciationKey) -> Decimal {
        let rem = self.life_total - self.life_used;
        let room = self.nbv() - self.floor(k);
        if rem > Decimal::ZERO {
            room / rem
        } else if k.changeover == Changeover::AfterLife {
            room / Decimal::from(12)
        } else if k.after_life == AfterLife::Continue {
            room
        } else {
            Decimal::ZERO
        }
    }
}

/// Gives a closure over both tracks one lifetime for the key they borrow.
fn seg_fn<'k, F: FnMut(&mut St, &mut Track<'k>, &mut Option<Track<'k>>, Decimal) -> (Decimal, Decimal)>(f: F) -> F {
    f
}

struct Track<'a> {
    key: &'a DepreciationKey,
    rate: Decimal,
    db_base: Decimal,
    changed: bool,
    pending: bool,
    /// Changed over to the straight-line amount on the original base (not the remaining life).
    fixed: bool,
}

fn life_years(s: &St) -> Decimal {
    (s.life_total / Decimal::from(12)).floor()
}

impl<'a> Track<'a> {
    fn new(key: &'a DepreciationKey) -> Self {
        Self { key, rate: Decimal::ZERO, db_base: Decimal::ZERO, changed: false, pending: false, fixed: false }
    }

    fn is_it(&self) -> bool {
        matches!(self.key.method, Method::IncomeTax(_) | Method::IncomeTaxAdditional(_))
    }

    fn recompute(&mut self, s: &St, fy: i32, p: u32, year_start: bool, delta: Decimal, it: &BTreeMap<i32, ItYear>) {
        let k = self.key;
        if self.changed {
            self.rate = if self.fixed { s.sl_orig_rate(k) } else { s.rem_rate(k) };
            return;
        }
        let pct_of = |x: Decimal| x / Decimal::from(1200);
        match &k.method {
            Method::RemainingLife => self.rate = s.rem_rate(k),
            Method::Declining { factor, max_pct, min_pct } => {
                let ly = life_years(s);
                let mut pct = if ly > Decimal::ZERO { *factor * Decimal::ONE_HUNDRED / ly } else { *max_pct };
                if *max_pct > Decimal::ZERO {
                    pct = pct.min(*max_pct);
                }
                pct = pct.max(*min_pct);
                if year_start {
                    let nbv = s.nbv();
                    let floor = s.floor(k);
                    let rem = s.life_total - s.life_used;
                    let db = nbv * pct / Decimal::ONE_HUNDRED;
                    let sl = if rem > Decimal::ZERO { (nbv - floor) * Decimal::from(12) / rem } else { nbv - floor };
                    let mut switch = self.pending;
                    match &k.changeover {
                        Changeover::None => {}
                        Changeover::StraightLineHigher => switch |= sl > db,
                        Changeover::StraightLineHigherNotStartYear => switch |= sl > db && fy != s.start_fy,
                        Changeover::NextYearStraightLineHigher => {
                            if sl > db {
                                self.pending = true;
                            }
                        }
                        Changeover::NbvPercentOfCost(x) => switch |= nbv <= s.gross * *x / Decimal::ONE_HUNDRED,
                        Changeover::NbvBelow(x) => switch |= nbv < *x,
                        Changeover::AfterLife => switch |= rem <= Decimal::ZERO,
                        Changeover::BelowStraightLineAmount => {
                            if s.started && db < s.sl_orig_rate(k) * Decimal::from(12) {
                                self.changed = true;
                                self.fixed = true;
                                self.rate = s.sl_orig_rate(k);
                                return;
                            }
                        }
                        Changeover::NbvPercentOfBase(x) => switch |= nbv <= s.base(k) * *x / Decimal::ONE_HUNDRED,
                    }
                    if switch && s.started {
                        self.changed = true;
                        self.rate = s.rem_rate(k);
                        return;
                    }
                    self.db_base = nbv;
                } else {
                    self.db_base += delta;
                }
                self.rate = pct_of(self.db_base * pct);
            }
            Method::WrittenDown(pct) => {
                if year_start {
                    self.db_base = s.nbv();
                } else {
                    self.db_base += delta;
                }
                self.rate = pct_of(self.db_base * *pct);
            }
            Method::SumOfYearsDigits => {
                let n = life_years(s);
                let done = (s.life_used / Decimal::from(12)).floor();
                let sum = n * (n + Decimal::ONE) / Decimal::TWO;
                self.rate =
                    if done < n && sum > Decimal::ZERO { (s.base(k) - s.sl_scrap(k)) * (n - done) / sum / Decimal::from(12) } else { Decimal::ZERO };
            }
            Method::MultiLevel(levels) => {
                let year_no = i64::from(fy - s.start_fy + 1);
                let level = levels.iter().filter(|l| i64::from(l.from_year) <= year_no).max_by_key(|l| l.from_year);
                self.rate = level.map_or(Decimal::ZERO, |l| {
                    let b = if l.on_nbv { s.nbv() } else { s.base(k) };
                    pct_of(b * l.pct)
                });
            }
            Method::IncomeTax(_) | Method::IncomeTaxAdditional(_) if year_start => {
                let y = it.get(&fy).cloned().unwrap_or_default();
                let annual = if matches!(k.method, Method::IncomeTax(_)) { y.depreciation } else { y.additional };
                self.rate = annual / Decimal::from(13 - p.min(12));
            }
            _ => {}
        }
    }

    /// Full-period amount at the current state (before shift and length).
    fn per_period(&self, s: &St, fy: i32) -> Decimal {
        if self.changed {
            return self.rate;
        }
        let k = self.key;
        match &k.method {
            Method::None | Method::Units { .. } | Method::Immediate => Decimal::ZERO,
            Method::StraightLine => {
                if s.life_total <= Decimal::ZERO || (s.life_used >= s.life_total && k.after_life == AfterLife::Stop) {
                    Decimal::ZERO
                } else {
                    (s.base(k) - s.sl_scrap(k)) / s.life_total
                }
            }
            Method::Percentage(x) => s.base(k) * *x / Decimal::from(1200),
            Method::TotalPercent { pct, years } => {
                if i64::from(fy - s.start_fy) < i64::from(*years) && *years > 0 {
                    s.base(k) * *pct / Decimal::from(1200 * i64::from(*years))
                } else {
                    Decimal::ZERO
                }
            }
            _ => self.rate,
        }
    }
}

/// One asset's simulation context.
fn needs_life(m: &Method) -> bool {
    matches!(m, Method::StraightLine | Method::RemainingLife | Method::Declining { .. } | Method::SumOfYearsDigits)
}

/// Decimals of the area's currency.
fn area_decimals(cfg: &Config, ar: &Area) -> u32 {
    cfg.currency_decimals.get(ar.currency.as_deref().unwrap_or(&cfg.local_currency)).copied().unwrap_or(2)
}

/// Rounded value as the area rounds (AST-096).
pub fn round_area(cfg: &Config, ar: &Area, v: Decimal) -> Decimal {
    let r = ar.rounding.unwrap_or(Rounding { decimals: area_decimals(cfg, ar), mode: RoundMode::Arithmetic, basis: RoundBasis::NetBookValue });
    round_mode(cfg, ar, v, r.decimals, r.mode)
}

fn round_mode(cfg: &Config, ar: &Area, v: Decimal, decimals: u32, mode: RoundMode) -> Decimal {
    let x = match mode {
        RoundMode::Arithmetic => v.round_dp_with_strategy(decimals, RoundingStrategy::MidpointAwayFromZero),
        RoundMode::Up => v.round_dp_with_strategy(decimals, RoundingStrategy::AwayFromZero),
        RoundMode::Down => v.round_dp_with_strategy(decimals, RoundingStrategy::ToZero),
    };
    let dp = area_decimals(cfg, ar);
    round_to(x, dp.max(decimals.min(dp)))
}

/// The year's rounded depreciation of one kind (AST-096). `nbv` is the net book value before
/// it (prior years as rounded, this year's values included) and `raw` the year's calculated
/// amount. On the net-book-value basis the value after the year is rounded and the
/// depreciation is the difference; when that rounding would turn the depreciation's sign, the
/// value is rounded down instead (source trace kept privately).
fn round_year(cfg: &Config, ar: &Area, r: Rounding, nbv: Decimal, raw: Decimal) -> Decimal {
    if raw.is_zero() {
        return raw;
    }
    match r.basis {
        RoundBasis::Depreciation => round_mode(cfg, ar, raw, r.decimals, r.mode),
        RoundBasis::NetBookValue => {
            let after = nbv - raw;
            if after.is_zero() {
                return raw;
            }
            let dep = nbv - round_mode(cfg, ar, after, r.decimals, r.mode);
            if !dep.is_zero() && dep.is_sign_negative() != raw.is_sign_negative() {
                nbv - round_mode(cfg, ar, after, r.decimals, RoundMode::Down)
            } else {
                dep
            }
        }
    }
}

fn assignment(m: &AssetMaster, date: Date) -> Option<&Assignment> {
    m.assignments.iter().filter(|a| a.from <= date).max_by_key(|a| a.from)
}

/// Cost centre of an asset at a date.
pub fn cost_center(m: &AssetMaster, date: Date) -> Option<String> {
    assignment(m, date).and_then(|a| a.cost_center.clone())
}

enum What<'a> {
    Val(&'a AssetValue),
    Change(&'a TermsChange),
    HeldForSale,
}

struct Ev<'a> {
    pt: Pt,
    order: usize,
    what: What<'a>,
}

/// Values of an asset (and of the members of a group asset) in an area, plus `extra`.
fn values_of<'a>(cfg: &'a Config, st: &'a State, asset: &str, area_id: &str, extra: &'a [AssetValue]) -> Vec<&'a AssetValue> {
    let mems = members(cfg, asset, area_id);
    let mut out: Vec<&AssetValue> = entries(st, asset).iter().map(|e| &e.value).filter(|v| v.area == area_id).collect();
    for mem in &mems {
        out.extend(entries(st, mem).iter().map(|e| &e.value).filter(|v| v.area == area_id));
    }
    out.extend(extra.iter().filter(|v| v.area == area_id && (v.asset == asset || mems.iter().any(|m| **m == v.asset))));
    out
}

/// Simulate an asset in an area up to (not including) `until`.
pub fn simulate(cfg: &Config, st: &State, asset: &str, area_id: &str, extra: &[AssetValue], until: Pt, ex: Exclude) -> R<Sim> {
    let m = master(cfg, asset)?;
    let ar = area(cfg, area_id)?;
    let vals = values_of(cfg, st, asset, area_id, extra);
    let mut sim = Sim::default();
    if m.group.contains_key(area_id) {
        // Member of a group asset: depreciation is calculated on the group.
        for v in &vals {
            if v.kind.is_apc() {
                sim.gross += v.amount;
            }
        }
        return Ok(sim);
    }
    let t = terms(cfg, m, area_id)?;
    let k = key(cfg, &t.key)?;
    let sk = match &t.special_key {
        Some(s) => Some(key(cfg, s)?),
        None => None,
    };
    let life_total = Decimal::from(t.life_years * 12 + t.life_periods);
    for kk in std::iter::once(k).chain(sk) {
        if needs_life(&kk.method) && life_total <= Decimal::ZERO {
            return fail(AssetError::NoLife { asset: asset.to_string(), area: area_id.to_string() });
        }
    }

    let mut manual: BTreeMap<(i32, u32), Decimal> = BTreeMap::new();
    let mut evs: Vec<Ev> = Vec::new();
    for (i, v) in vals.iter().enumerate() {
        let relevant = match v.kind {
            Kind::Cost | Kind::Grant => true,
            Kind::Revaluation => !ex.revaluation,
            Kind::Ordinary | Kind::Special => !v.expense,
            Kind::Unplanned | Kind::WriteUp => !ex.unplanned,
            Kind::Manual => {
                let (fy, p) = fiscal(cfg, v.value_date)?;
                *manual.entry((fy, p)).or_default() -= v.amount;
                false
            }
            _ => false,
        };
        if relevant {
            evs.push(Ev { pt: event_point(cfg, k, v)?, order: i + 1, what: What::Val(v) });
        }
    }
    for c in &t.changes {
        evs.push(Ev { pt: point(cfg, Timing::ProRata, c.from)?, order: 0, what: What::Change(c) });
    }
    if let Some(h) = m.held_for_sale {
        evs.push(Ev { pt: point(cfg, k.periods.retirement, h.add_days(1))?, order: 0, what: What::HeldForSale });
    }
    evs.sort_by_key(|e| (e.pt, e.order));
    let Some(first) = evs.iter().find(|e| matches!(e.what, What::Val(_))).map(|e| e.pt) else {
        return Ok(sim);
    };

    // Income-tax block years, if a method needs them.
    let it_rate = |kk: &DepreciationKey| match kk.method {
        Method::IncomeTax(r) | Method::IncomeTaxAdditional(r) => Some(r),
        _ => None,
    };
    let it = if it_rate(k).is_some() || sk.is_some_and(|s| it_rate(s).is_some()) {
        let rate = it_rate(k).unwrap_or_default();
        let add = sk.and_then(it_rate);
        it_years(cfg, ar, area_id, &vals, until.fy, rate, add, k.short_year_reduction)?
    } else {
        BTreeMap::new()
    };

    let mut s = St {
        gross: Decimal::ZERO,
        acc_o: Decimal::ZERO,
        acc_s: Decimal::ZERO,
        unpl: Decimal::ZERO,
        lump_o: Decimal::ZERO,
        lump_s: Decimal::ZERO,
        life_total,
        life_used: Decimal::ZERO,
        scrap: t.scrap,
        scrap_pct: t.scrap_pct,
        started: false,
        stopped: false,
        start_fy: first.fy,
        cap_date: None,
        units_used: Decimal::ZERO,
        ys_gross: Decimal::ZERO,
        ys_acc_o: Decimal::ZERO,
        ys_acc_s: Decimal::ZERO,
        ys_unpl: Decimal::ZERO,
        writeups: Decimal::ZERO,
        repl: Decimal::ZERO,
    };
    // Replacement value (AST-085): acquisition values by fiscal year and the area's index.
    let needs_repl = |kk: &DepreciationKey| matches!(kk.base, BaseValue::ReplacementValue | BaseValue::HalfReplacementValue);
    let series = if needs_repl(k) || sk.is_some_and(needs_repl) {
        match ar.index_series.as_ref().and_then(|x| cfg.assets.indexes.get(x)) {
            Some(x) => Some(x),
            None => return fail(AssetError::Other(format!("area {area_id} has no index series"))),
        }
    } else {
        None
    };
    let mut apc_years: BTreeMap<i32, Decimal> = BTreeMap::new();
    let replacement = |apc_years: &BTreeMap<i32, Decimal>, fy: i32| -> R<Decimal> {
        let Some(sr) = series else { return Ok(Decimal::ZERO) };
        let target = sr.get(&fy).copied().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("no index for {fy}"))))?;
        let mut out = Decimal::ZERO;
        for (y, amount) in apc_years {
            let base = sr.get(y).copied().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("no index for {y}"))))?;
            out += crate::engine::div(*amount * target, base)?;
        }
        Ok(out)
    };
    // Short fiscal year without reduction (AST-097): periods and life scaled to a full year.
    let year_factor = |fy: i32| -> Decimal {
        match variant_periods(cfg, fy).or_else(|| cfg.assets.short_years.get(&fy).copied()) {
            Some(n) if k.short_year_full && n > 0 && n < 12 => Decimal::from(12) / Decimal::from(n),
            _ => Decimal::ONE,
        }
    };
    let mut ord = Track::new(k);
    let mut spec = sk.map(Track::new);
    let gate = match t.start {
        Some(d) => Some(point(cfg, Timing::ProRata, d)?),
        None => None,
    };
    let below = ar.below_zero && k.below_zero;
    let (mut cum_o, mut cum_s, mut cum_o_r, mut cum_s_r) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    // Cumulative planned values (raw and rounded) at the start of the fiscal year (AST-096).
    let (mut y0_o, mut y0_s, mut y0_o_r, mut y0_s_r) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let dp = area_decimals(cfg, ar);
    let (mut fy, mut p) = (first.fy, first.p);
    let mut idx = 0usize;
    let mut first_iter = true;
    while (fy, p) <= (until.fy, until.p) {
        let limit = if (fy, p) == (until.fy, until.p) { until.f } else { Decimal::ONE };
        if p == 1 || first_iter {
            s.mark_year_start();
            s.repl = replacement(&apc_years, fy)?;
            ord.recompute(&s, fy, p, true, Decimal::ZERO, &it);
            if let Some(t2) = spec.as_mut() {
                t2.recompute(&s, fy, p, true, Decimal::ZERO, &it);
            }
            first_iter = false;
        }
        let day = period_end(cfg, fy, p);
        let asg = assignment(m, day);
        let shut = k.shutdown && asg.is_some_and(|a| a.shutdown);
        let mult = if k.shift == ShiftRule::None { Decimal::ONE } else { Decimal::ONE + asg.map_or(Decimal::ZERO, |a| a.shift) };
        let yf = year_factor(fy);
        let gate_ok = gate.is_none_or(|g| (fy, p) >= (g.fy, g.p));
        let mut pos = Decimal::ZERO;
        let (mut a_o, mut a_s) = (Decimal::ZERO, Decimal::ZERO);
        let mut seg = seg_fn(|s: &mut St, ord, spec, len: Decimal| -> (Decimal, Decimal) {
            if !s.started || s.stopped || !gate_ok || len <= Decimal::ZERO || shut {
                return (Decimal::ZERO, Decimal::ZERO);
            }
            let mut out = [Decimal::ZERO, Decimal::ZERO];
            for (slot, tr) in [Some(&mut *ord), spec.as_mut()].into_iter().enumerate() {
                let Some(tr) = tr else { continue };
                let raw = if tr.key.method == Method::Immediate {
                    s.nbv() - s.floor(tr.key)
                } else if tr.is_it() {
                    tr.per_period(s, fy) * len
                } else {
                    tr.per_period(s, fy) * len * mult * yf
                };
                let mut amt = raw;
                if !below && !tr.is_it() {
                    amt = amt.min((s.nbv() - s.floor(tr.key)).max(Decimal::ZERO));
                }
                if !tr.is_it() && !below {
                    amt = amt.max(Decimal::ZERO);
                }
                if slot == 0 {
                    s.acc_o += amt;
                } else {
                    s.acc_s += amt;
                }
                if let Some(o) = out.get_mut(slot) {
                    *o = amt;
                }
            }
            s.life_used += if k.shift == ShiftRule::IncreaseShortenLife { len * mult * yf } else { len * yf };
            let [o, sp] = out;
            (o, sp)
        });
        while let Some(e) = evs.get(idx) {
            // With `through`, an event exactly on the end point is still taken in.
            let at_end = ex.through && (e.pt.fy, e.pt.p, e.pt.f) == (until.fy, until.p, until.f);
            if (e.pt.fy, e.pt.p) > (fy, p) || ((e.pt.fy, e.pt.p) == (fy, p) && e.pt.f >= limit && !at_end) {
                break;
            }
            let f = if (e.pt.fy, e.pt.p) == (fy, p) { e.pt.f } else { pos };
            if f > pos {
                let (x, y) = seg(&mut s, &mut ord, &mut spec, f - pos);
                a_o += x;
                a_s += y;
                pos = f;
            }
            let before = s.nbv();
            let mut just_started = false;
            match &e.what {
                What::Val(v) => {
                    match v.kind {
                        Kind::Cost | Kind::Grant => s.gross += v.amount,
                        Kind::Revaluation => s.gross += v.amount,
                        Kind::Ordinary => {
                            s.acc_o -= v.amount;
                            s.lump_o -= v.amount;
                        }
                        Kind::Special => {
                            s.acc_s -= v.amount;
                            s.lump_s -= v.amount;
                        }
                        Kind::Unplanned | Kind::WriteUp => s.unpl -= v.amount,
                        _ => {}
                    }
                    if v.kind == Kind::WriteUp {
                        s.writeups += v.amount;
                    }
                    if series.is_some() && v.kind.is_apc() {
                        let (afy, _) = fiscal(cfg, v.orig_date.unwrap_or(v.value_date))?;
                        *apc_years.entry(afy).or_default() += v.amount;
                        s.repl = replacement(&apc_years, fy)?;
                    }
                    if v.kind == Kind::Cost && v.amount > Decimal::ZERO && !s.started {
                        s.started = true;
                        just_started = true;
                        s.start_fy = e.pt.fy;
                        s.cap_date = Some(v.orig_date.unwrap_or(v.value_date));
                        if let Some(o) = v.orig_date {
                            let op = point(cfg, k.periods.acquisition, o)?;
                            s.life_used = e.pt.since(cfg, op).max(Decimal::ZERO);
                        }
                    }
                }
                What::Change(c) => {
                    if c.life_years.is_some() || c.life_periods.is_some() {
                        s.life_total = Decimal::from(c.life_years.unwrap_or(t.life_years) * 12 + c.life_periods.unwrap_or(0));
                    }
                    if let Some(sc) = c.scrap {
                        s.scrap = Some(sc);
                    }
                    if let Some(nk) = &c.key {
                        ord = Track::new(key(cfg, nk)?);
                        ord.recompute(&s, fy, p, true, Decimal::ZERO, &it);
                    }
                }
                What::HeldForSale => s.stopped = true,
            }
            let delta = s.nbv() - before;
            // When depreciation starts, the changeover rules are checked as at a year start, so
            // a changeover can happen in the start year (AST-081).
            ord.recompute(&s, fy, p, just_started, delta, &it);
            if let Some(t2) = spec.as_mut() {
                t2.recompute(&s, fy, p, just_started, delta, &it);
            }
            idx += 1;
        }
        if limit > pos {
            let (x, y) = seg(&mut s, &mut ord, &mut spec, limit - pos);
            a_o += x;
            a_s += y;
        }
        if limit == Decimal::ONE && s.started && !s.stopped && !shut {
            // Unit of production: units of the period (AST-083).
            if let Method::Units { remaining } = k.method {
                let u: Decimal = m.units.iter().filter(|(y, q, _)| *y == fy && *q == p).map(|(_, _, u)| *u).sum();
                let total = t.total_units.unwrap_or_default();
                if total <= Decimal::ZERO {
                    return fail(AssetError::NoLife { asset: asset.to_string(), area: area_id.to_string() });
                }
                let depreciable = s.base(k) - s.sl_scrap(k);
                let mut amt = if remaining {
                    let left = total - s.units_used;
                    if left > Decimal::ZERO {
                        (depreciable - (s.acc_o - s.lump_o)) * u / left
                    } else {
                        Decimal::ZERO
                    }
                } else {
                    depreciable * u / total
                };
                amt = amt.min((s.nbv() - s.floor(k)).max(Decimal::ZERO)).max(Decimal::ZERO);
                s.acc_o += amt;
                a_o += amt;
                s.units_used += u;
            }
            // Manual depreciation replaces the planned amount of its period (AST-072).
            if let Some(mv) = manual.get(&(fy, p)) {
                s.acc_o += *mv - a_o;
                a_o = *mv;
            }
        }
        cum_o += a_o;
        cum_s += a_s;
        let year_end = limit == Decimal::ONE && next(cfg, fy, p).0 != fy;
        let (ro, rs) = match ar.rounding {
            None => (round_area(cfg, ar, cum_o), round_area(cfg, ar, cum_s)),
            // The year's amount rounded at its end; the periods in the currency's decimals.
            Some(r) if year_end => {
                let nbv = s.gross - s.unpl - s.lump_o - s.lump_s - y0_o_r - y0_s_r;
                let yo = round_year(cfg, ar, r, nbv, cum_o - y0_o);
                let ys = round_year(cfg, ar, r, nbv - yo, cum_s - y0_s);
                (round_to(y0_o_r + yo, dp), round_to(y0_s_r + ys, dp))
            }
            Some(_) => (round_to(y0_o_r + (cum_o - y0_o), dp), round_to(y0_s_r + (cum_s - y0_s), dp)),
        };
        sim.rows.push(Row { fy, p, ordinary: ro - cum_o_r, special: rs - cum_s_r, cost_center: asg.and_then(|a| a.cost_center.clone()) });
        cum_o_r = ro;
        cum_s_r = rs;
        if year_end {
            (y0_o, y0_s, y0_o_r, y0_s_r) = (cum_o, cum_s, ro, rs);
        }
        (fy, p) = next(cfg, fy, p);
    }
    sim.gross = s.gross;
    sim.lump_o = s.lump_o;
    sim.lump_s = s.lump_s;
    sim.unplanned = s.unpl;
    sim.life_used = s.life_used;
    sim.life_total = s.life_total;
    sim.floor = s.floor(k);
    Ok(sim)
}

// ---------------------------------------------------------------- income tax (India)

/// One year of an income-tax block (Income-tax Act s.32, s.43(6), s.50).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItYear {
    pub opening: Decimal,
    /// Additions put to use for 180 days or more in the year.
    pub additions_full: Decimal,
    /// Additions put to use for less than 180 days (half rate).
    pub additions_half: Decimal,
    pub proceeds: Decimal,
    pub depreciation: Decimal,
    /// Additional depreciation (new plant and machinery), incl. the half carried from last year.
    pub additional: Decimal,
    /// Half of the additional depreciation carried to next year.
    pub carry: Decimal,
    pub closing: Decimal,
    /// Short-term capital gain: proceeds above the block (s.50(1)).
    pub gain: Decimal,
    /// Short-term capital loss: block ceased with value left (s.50(2)).
    pub loss: Decimal,
}

fn eligible_additional(cfg: &Config, asset: &str, area_id: &str) -> bool {
    cfg.assets.assets.get(asset).is_some_and(|m| {
        terms(cfg, m, area_id)
            .ok()
            .and_then(|t| t.special_key.as_deref())
            .and_then(|s| cfg.assets.keys.get(s))
            .is_some_and(|k| matches!(k.method, Method::IncomeTaxAdditional(_)))
    })
}

/// Income-tax years of a block (or single asset) from its values.
#[allow(clippy::too_many_arguments)]
pub fn it_years(
    cfg: &Config,
    ar: &Area,
    area_id: &str,
    vals: &[&AssetValue],
    until_fy: i32,
    rate: Decimal,
    add_rate: Option<Decimal>,
    short: bool,
) -> R<BTreeMap<i32, ItYear>> {
    let mut out = BTreeMap::new();
    let mut first: Option<i32> = None;
    let mut dated: Vec<(i32, &AssetValue)> = Vec::new();
    for v in vals {
        let (fy, _) = fiscal(cfg, v.value_date)?;
        first = Some(first.map_or(fy, |f: i32| f.min(fy)));
        dated.push((fy, v));
    }
    let Some(first) = first else { return Ok(out) };
    let rnd = |x: Decimal| round_area(cfg, ar, x);
    let hundred = Decimal::ONE_HUNDRED;
    let mut closing = Decimal::ZERO;
    let mut carry = Decimal::ZERO;
    let mut had_assets = false;
    let mut cost_left = Decimal::ZERO;
    for y in first..=until_fy {
        let fy_end = year_start(cfg, y + 1).add_days(-1);
        let mut yr = ItYear { opening: closing, ..ItYear::default() };
        let mut add_full_eligible = Decimal::ZERO;
        let mut add_half_eligible = Decimal::ZERO;
        for (fy, v) in dated.iter().filter(|(fy, _)| *fy == y) {
            let _ = fy;
            match (v.kind, v.column) {
                (_, Column::Opening) => {
                    if matches!(v.kind, Kind::Cost | Kind::Ordinary | Kind::Special | Kind::Unplanned | Kind::Grant) {
                        yr.opening += v.amount;
                    }
                    if v.kind == Kind::Cost {
                        had_assets = true;
                        cost_left += v.amount;
                    }
                }
                (Kind::Cost, Column::Retirement) => cost_left += v.amount,
                (Kind::Cost | Kind::Grant, _) => {
                    if v.kind == Kind::Cost {
                        cost_left += v.amount;
                        if v.amount > Decimal::ZERO {
                            had_assets = true;
                        }
                    }
                    let days = v.value_date.days_until(fy_end) + 1;
                    let elig = eligible_additional(cfg, &v.asset, area_id) && v.kind == Kind::Cost;
                    if days >= 180 {
                        yr.additions_full += v.amount;
                        if elig {
                            add_full_eligible += v.amount;
                        }
                    } else {
                        yr.additions_half += v.amount;
                        if elig {
                            add_half_eligible += v.amount;
                        }
                    }
                }
                (Kind::Proceeds, _) => yr.proceeds += v.amount,
                _ => {}
            }
        }
        let factor = match (short, cfg.assets.short_years.get(&y).copied().or_else(|| variant_periods(cfg, y).filter(|n| *n < 12))) {
            (true, Some(n)) => Decimal::from(n) / Decimal::from(12),
            _ => Decimal::ONE,
        };
        let total = yr.opening + yr.additions_full + yr.additions_half - yr.proceeds;
        if total < Decimal::ZERO {
            yr.gain = -total;
            yr.closing = Decimal::ZERO;
        } else {
            let mut full = yr.opening + yr.additions_full - yr.proceeds;
            let mut half = yr.additions_half;
            if full < Decimal::ZERO {
                half += full;
                full = Decimal::ZERO;
            }
            yr.depreciation = rnd((full * rate + half * rate / Decimal::TWO) / hundred * factor);
            if let Some(a) = add_rate {
                let this = rnd(add_full_eligible * a / hundred + add_half_eligible * a / hundred / Decimal::TWO);
                yr.carry = rnd(add_half_eligible * a / hundred / Decimal::TWO);
                yr.additional = this + carry;
            }
            yr.additional = yr.additional.min(total - yr.depreciation).max(Decimal::ZERO);
            yr.closing = total - yr.depreciation - yr.additional;
            if had_assets && cost_left <= Decimal::ZERO && yr.closing > Decimal::ZERO {
                yr.loss = yr.closing;
                yr.closing = Decimal::ZERO;
            }
        }
        carry = yr.carry;
        closing = yr.closing;
        out.insert(y, yr);
    }
    Ok(out)
}
