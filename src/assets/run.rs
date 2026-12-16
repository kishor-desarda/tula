//! Depreciation run (AST-100..106), periodic posting of areas that post values periodically,
//! asset year close and fiscal-year change (AST-108, 109), asset numbering.
//!
//! The run posts, per asset and area, the planned depreciation up to the period less what is
//! already posted (catch-up), or spreads the rest of the year's planned depreciation evenly
//! over the remaining posting periods (smoothing). The ledger gets one line per account and
//! cost centre; the per-asset amounts are kept as register values on the same document.

use super::calc::{self, Exclude, Pt};
use super::post::{totals, Build};
use super::*;
use crate::engine::{decimals, round_to, Draft};
use std::collections::BTreeSet;

/// Number of periods of an asset fiscal year: the fiscal-year variant's count where it
/// defines the year, else the asset short years (AST-109), else 12.
pub fn periods_in(cfg: &Config, fy: i32) -> u32 {
    calc::variant_periods(cfg, fy).or_else(|| cfg.assets.short_years.get(&fy).copied()).unwrap_or(12)
}

fn rhythm(cfg: &Config) -> u32 {
    cfg.assets.areas.get(&cfg.assets.leading_area).map_or(1, |a| a.rhythm.max(1))
}

/// Posting periods of a year by the leading area's rhythm; the last period always posts.
pub fn posting_periods(cfg: &Config, fy: i32) -> Vec<u32> {
    let n = periods_in(cfg, fy);
    let r = rhythm(cfg);
    (1..=n).filter(|p| p % r == 0 || *p == n).collect()
}

/// Last regular run of a year (unplanned-only runs do not move the sequence).
pub fn last_run(st: &State, fy: i32) -> Option<u32> {
    runs(st).into_iter().filter(|(_, r)| r.fiscal_year == fy && r.mode != RunMode::Unplanned).map(|(_, r)| r.period).max()
}

/// Last period posted in a year: by runs, or by the old system before a legacy transfer.
fn last_posted(cfg: &Config, st: &State, fy: i32) -> Option<u32> {
    let legacy = cfg.assets.legacy_posted_until.filter(|(y, _)| *y == fy).map(|(_, p)| p);
    match (last_run(st, fy), legacy) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The period the next regular run must post.
pub fn expected_run(cfg: &Config, st: &State, fy: i32) -> Option<(i32, u32)> {
    if let Some(prev) = last_posted(cfg, st, fy - 1) {
        if prev < periods_in(cfg, fy - 1) {
            let next = posting_periods(cfg, fy - 1).into_iter().find(|p| *p > prev)?;
            return Some((fy - 1, next));
        }
    }
    let pp = posting_periods(cfg, fy);
    match last_posted(cfg, st, fy) {
        None => pp.first().map(|p| (fy, *p)),
        Some(l) => pp.into_iter().find(|p| *p > l).map(|p| (fy, p)),
    }
}

fn sequence(cfg: &Config, st: &State, r: &DepreciationRun) -> R<()> {
    let req = (r.fiscal_year, r.period);
    if !posting_periods(cfg, r.fiscal_year).contains(&r.period) {
        return fail(AssetError::NotPostingPeriod(r.period));
    }
    let expected = expected_run(cfg, st, r.fiscal_year);
    let last = last_run(st, r.fiscal_year).map(|p| (r.fiscal_year, p));
    let ok = match r.mode {
        RunMode::Next => expected == Some(req),
        RunMode::Repeat => last == Some(req),
        RunMode::Restart | RunMode::Unplanned => last == Some(req) || expected == Some(req),
    };
    if ok {
        Ok(())
    } else {
        fail(AssetError::RunSequence { expected: if r.mode == RunMode::Repeat { last } else { expected }, requested: req })
    }
}

/// Documents of earlier runs that posted the period.
fn run_docs_of(st: &State, fy: i32, p: u32) -> BTreeSet<String> {
    runs(st).into_iter().filter(|(_, r)| r.fiscal_year == fy && r.period == p).map(|(n, _)| n).collect()
}

/// Posted calculated depreciation of an asset in an area (negative amounts), split into the
/// part posted by runs of the given period and the rest.
fn posted(st: &State, asset: &str, aid: &str, kind: Kind, this: &BTreeSet<String>) -> (Decimal, Decimal) {
    let mut before = Decimal::ZERO;
    let mut now = Decimal::ZERO;
    for e in entries(st, asset).iter().filter(|e| e.value.area == aid && e.value.kind == kind && e.value.expense) {
        if this.contains(&e.document) {
            now += e.value.amount;
        } else {
            before += e.value.amount;
        }
    }
    (before, now)
}

/// Amount of one kind of planned depreciation the run posts now (positive = expense).
#[allow(clippy::too_many_arguments)]
fn due(smoothing: bool, target_p: Decimal, target_ye: Decimal, before: Decimal, now: Decimal, remaining: u32, dp: u32) -> Decimal {
    if smoothing && target_p.is_zero() && before.is_zero() && now.is_zero() {
        // Depreciation has not started yet: nothing to spread.
        Decimal::ZERO
    } else if smoothing && remaining > 1 {
        let this_period = round_to((target_ye + before) / Decimal::from(remaining), dp);
        this_period + now
    } else if smoothing {
        target_ye + before + now
    } else {
        target_p + before + now
    }
}

/// Unplanned depreciation or write-up the run takes to the ledger (expense or income). In an
/// area that posts its values periodically, values that only move with the asset (retirement,
/// transfer, opening values) are balance-sheet moves for the periodic posting instead (#164).
fn by_run(ar: &Area, v: &AssetValue) -> bool {
    matches!(v.kind, Kind::Unplanned | Kind::WriteUp)
        && (!ar.posting.values_periodic() || v.expense || matches!(v.column, Column::Depreciation | Column::WriteUp))
}

pub(crate) fn run(cfg: &Config, st: &State, r: &DepreciationRun) -> R<Draft> {
    let fy = r.fiscal_year;
    if r.period == 0 || r.period > periods_in(cfg, fy) {
        return fail(AssetError::NotPostingPeriod(r.period));
    }
    let date = r.date.unwrap_or_else(|| calc::period_end(cfg, fy, r.period));
    let (dfy, _) = fiscal(cfg, date)?;
    if dfy != fy {
        return Err(Rejection::BadDate(date));
    }
    year_open(cfg, date, false)?;
    sequence(cfg, st, r)?;
    let this = run_docs_of(st, fy, r.period);
    let remaining = u32::try_from(posting_periods(cfg, fy).into_iter().filter(|p| *p >= r.period).count()).unwrap_or(1);
    let until_p = Pt::end(fy, r.period);
    let until_ye = Pt::end(fy, periods_in(cfg, fy));
    let vd = calc::period_end(cfg, fy, r.period);
    let mut b = Build::new(cfg, date, &cfg.local_currency, &cfg.assets.run_doc_type)?;
    let mut errors: Vec<String> = Vec::new();
    let dep_type = cfg.assets.default_types.get(&Category::Depreciation).cloned().unwrap_or_else(|| "DEP".to_string());
    // Summarised ledger amounts per (account, cost centre).
    let mut sums: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
    for (asset, m) in &cfg.assets.assets {
        for (aid, ar) in real_areas(cfg) {
            if !ar.posting.depreciation() || !active(cfg, m, aid) || m.group.contains_key(aid) {
                continue;
            }
            if entries(st, asset).iter().all(|e| e.value.area != *aid) && members(cfg, asset, aid).is_empty() {
                continue;
            }
            let dp = decimals(cfg, ar.currency.as_deref().unwrap_or(&cfg.local_currency))?;
            let cc = calc::cost_center(m, vd);
            let post_value = |b: &mut Build,
                              kind: Kind,
                              amount: Decimal,
                              exp: AssetKey,
                              acc: AssetKey,
                              sums: &mut BTreeMap<(String, Option<String>), Decimal>|
             -> R<()> {
                if amount.is_zero() {
                    return Ok(());
                }
                let mut v = AssetValue::new(
                    asset,
                    aid,
                    &dep_type,
                    kind,
                    Column::Depreciation,
                    vd,
                    if kind == Kind::Unplanned { Decimal::ZERO } else { -amount },
                );
                v.ledger = -amount;
                v.expense = true;
                v.cost_center = cc.clone();
                b.values.push(v);
                *sums.entry((account(cfg, m, aid, exp)?, cc.clone())).or_default() += amount;
                *sums.entry((account(cfg, m, aid, acc)?, None)).or_default() -= amount;
                Ok(())
            };
            // Unplanned depreciation and write-ups entered but not yet posted.
            let outstanding: Decimal =
                entries(st, asset).iter().filter(|e| e.value.area == *aid && by_run(ar, &e.value)).map(|e| e.value.amount - e.value.ledger).sum();
            if let Err(e) = post_value(&mut b, Kind::Unplanned, -outstanding, AssetKey::ExpUnplanned, AssetKey::AccUnplanned, &mut sums) {
                errors.push(format!("{asset}/{aid}: {e:?}"));
            }
            if r.mode == RunMode::Unplanned {
                continue;
            }
            let sim_p = match calc::simulate(cfg, st, asset, aid, &[], until_p, Exclude::default()) {
                Ok(s) => s,
                Err(e) => {
                    errors.push(format!("{asset}/{aid}: {e:?}"));
                    continue;
                }
            };
            let sim_ye = if ar.smoothing { calc::simulate(cfg, st, asset, aid, &[], until_ye, Exclude::default())? } else { sim_p.clone() };
            let nbv_before = totals(st, asset, aid, &[]).nbv();
            let (bo, no) = posted(st, asset, aid, Kind::Ordinary, &this);
            let (bs, ns) = posted(st, asset, aid, Kind::Special, &this);
            let d_o = due(ar.smoothing, sim_p.target_o(), sim_ye.target_o(), bo, no, remaining, dp);
            let d_s = due(ar.smoothing, sim_p.target_s(), sim_ye.target_s(), bs, ns, remaining, dp);
            if let Err(e) = post_value(&mut b, Kind::Ordinary, d_o, AssetKey::ExpOrdinary, AssetKey::AccOrdinary, &mut sums) {
                errors.push(format!("{asset}/{aid}: {e:?}"));
            }
            if let Err(e) = post_value(&mut b, Kind::Special, d_s, AssetKey::ExpSpecial, AssetKey::AccSpecial, &mut sums) {
                errors.push(format!("{asset}/{aid}: {e:?}"));
            }
            // Deferred grant income and revaluation reserve follow the depreciation, in
            // proportion to the book value written off (Ind AS 20 ¶26, Ind AS 16 ¶41).
            let delta = d_o + d_s;
            if !delta.is_zero() && nbv_before > Decimal::ZERO && ar.posting.values_now() {
                let t = totals(st, asset, aid, &[]);
                for (kind, left, from, to, enabled) in [
                    (Kind::GrantDeferred, -t.deferred, AssetKey::GrantDeferred, AssetKey::GrantIncome, true),
                    (Kind::RevaluationReserve, -t.reserve, AssetKey::RevaluationReserve, AssetKey::RetainedEarnings, ar.reserve_transfer),
                ] {
                    if !enabled || left <= Decimal::ZERO {
                        continue;
                    }
                    let x = round_to(left * delta / nbv_before, dp).min(left);
                    if x.is_zero() {
                        continue;
                    }
                    let mut v = AssetValue::new(asset, aid, &dep_type, kind, Column::Depreciation, vd, x);
                    v.ledger = x;
                    b.values.push(v);
                    *sums.entry((account(cfg, m, aid, from)?, None)).or_default() += x;
                    *sums.entry((account(cfg, m, aid, to)?, None)).or_default() -= x;
                }
            }
        }
    }
    // Derived areas that post their depreciation (AST-118).
    if r.mode != RunMode::Unplanned {
        super::derived::run(cfg, st, fy, r.period, vd, &dep_type, &mut b.values, &mut sums, &mut errors);
    }
    if !errors.is_empty() {
        return fail(AssetError::RunErrors(errors));
    }
    for ((acc, cc), amount) in sums {
        let mut l = b.loc(LineRole::Asset, acc, amount, None);
        l.cost_center = cc;
        b.add(l)?;
    }
    post::check_signs(cfg, st, &b.values)?;
    let text = format!("Depreciation {}/{:02} {:?}", fy, r.period, r.mode);
    Ok(b.draft(&cfg.assets.run_doc_type, text, None, Some(RunRecord { fiscal_year: fy, period: r.period, mode: r.mode })))
}

/// Periodic posting of areas that post their values periodically (AST-106): every register
/// value of such an area not yet in the ledger is posted against the area offset account.
pub(crate) fn periodic(cfg: &Config, st: &State, r: &PeriodicPosting) -> R<Draft> {
    year_open(cfg, r.date, false)?;
    let ptype = cfg.assets.default_types.get(&Category::Adjustment).cloned().unwrap_or_else(|| "PER".to_string());
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let mut sums: BTreeMap<String, Decimal> = BTreeMap::new();
    for (asset, m) in &cfg.assets.assets {
        for (aid, ar) in real_areas(cfg) {
            if !ar.posting.values_periodic() {
                continue;
            }
            let mut open: BTreeMap<Kind, Decimal> = BTreeMap::new();
            for e in entries(st, asset).iter().filter(|e| e.value.area == *aid && !e.value.expense) {
                let unplanned = matches!(e.value.kind, Kind::Unplanned | Kind::WriteUp) && !by_run(ar, &e.value);
                if unplanned
                    || matches!(e.value.kind, Kind::Cost | Kind::Grant | Kind::Revaluation | Kind::Ordinary | Kind::Special | Kind::DownPayment)
                {
                    *open.entry(e.value.kind).or_default() += e.value.amount - e.value.ledger;
                }
            }
            for (kind, x) in open {
                if x.is_zero() {
                    continue;
                }
                let mut v = AssetValue::new(asset, aid, &ptype, kind, Column::Statistical, r.date, Decimal::ZERO);
                v.ledger = x;
                b.values.push(v);
                let k = kind.key().ok_or_else(|| Rejection::Internal("periodic kind".into()))?;
                *sums.entry(account(cfg, m, aid, k)?).or_default() += x;
                *sums.entry(account(cfg, m, aid, AssetKey::AreaOffset)?).or_default() -= x;
            }
        }
    }
    for (acc, amount) in sums {
        let l = b.loc(LineRole::Asset, acc, amount, None);
        b.add(l)?;
    }
    Ok(b.draft(&cfg.assets.doc_type, format!("Periodic asset posting {}", r.date), None, None))
}

// ---------------------------------------------------------------- year close, year change

/// Close an asset fiscal year (AST-108): every regular run of the year posted, no asset with
/// errors. Returns the reasons it cannot close.
pub fn close_year(cfg: &mut Config, st: &State, fy: i32) -> Result<(), Vec<String>> {
    let mut why = Vec::new();
    if let Some(c) = cfg.assets.closed_year {
        if fy != c + 1 {
            why.push(format!("year {} is the next to close", c + 1));
        }
    }
    let last = periods_in(cfg, fy);
    if last_run(st, fy) != Some(last) && any_depreciating(cfg) {
        why.push(format!("depreciation of {fy} is not posted up to period {last}"));
    }
    // Planned depreciation of the year equals posted for every asset.
    for (asset, m) in &cfg.assets.assets {
        for (aid, ar) in real_areas(cfg) {
            if !ar.posting.depreciation()
                || !active(cfg, m, aid)
                || m.group.contains_key(aid)
                || entries(st, asset).iter().all(|e| e.value.area != *aid)
            {
                continue;
            }
            match calc::simulate(cfg, st, asset, aid, &[], Pt::end(fy, last), Exclude::default()) {
                Ok(s) => {
                    let t = totals(st, asset, aid, &[]);
                    let outstanding: Decimal = entries(st, asset)
                        .iter()
                        .filter(|e| e.value.area == *aid && by_run(ar, &e.value))
                        .map(|e| e.value.amount - e.value.ledger)
                        .sum();
                    if s.target_o() + t.posted_o != Decimal::ZERO || s.target_s() + t.posted_s != Decimal::ZERO || !outstanding.is_zero() {
                        why.push(format!("{asset}/{aid}: planned and posted depreciation differ"));
                    }
                }
                Err(e) => why.push(format!("{asset}/{aid}: {e:?}")),
            }
        }
    }
    if why.is_empty() {
        cfg.assets.closed_year = Some(fy);
        Ok(())
    } else {
        Err(why)
    }
}

fn any_depreciating(cfg: &Config) -> bool {
    cfg.assets.areas.values().any(|a| a.posting.depreciation())
}

/// Open the next asset fiscal year (AST-109). At most two years are open: the previous one
/// must be closed first.
pub fn fiscal_year_change(cfg: &mut Config, new_fy: i32) -> Result<(), String> {
    if let Some(cur) = cfg.assets.current_year {
        if new_fy != cur + 1 {
            return Err(format!("the next year to open is {}", cur + 1));
        }
        if cfg.assets.closed_year.is_none_or(|c| c < cur - 1) {
            return Err(format!("close year {} first", cur - 1));
        }
    }
    cfg.assets.current_year = Some(new_fy);
    Ok(())
}

/// Create an asset master with the next number of its class's range (AST-001, 002). Returns
/// the number.
pub fn create_asset(cfg: &mut Config, mut m: AssetMaster, sub_of: Option<&str>) -> Result<String, Rejection> {
    let class = cfg.assets.classes.get(&m.class).ok_or_else(|| Rejection::Asset(AssetError::UnknownClass(m.class.clone())))?.clone();
    if class.locked {
        return fail(AssetError::ClassLocked(m.class.clone()));
    }
    let number = match sub_of {
        Some(main) => {
            if !cfg.assets.assets.contains_key(main) {
                return fail(AssetError::UnknownAsset(main.to_string()));
            }
            let next = cfg.assets.assets.values().filter(|x| x.main == main).count() + 1;
            m.main = main.to_string();
            m.sub = u32::try_from(next).unwrap_or(u32::MAX);
            format!("{main}-{next}")
        }
        None => {
            let used = cfg.assets.assets.keys().filter(|k| k.starts_with(&class.number_prefix) && !k.contains('-')).count();
            let n = used + 1;
            let s = format!("{}{:0width$}", class.number_prefix, n, width = class.number_digits as usize);
            if s.len() > class.number_prefix.len() + class.number_digits as usize {
                return Err(Rejection::RangeExhausted { doc_type: m.class.clone() });
            }
            s
        }
    };
    cfg.assets.assets.insert(number.clone(), m);
    Ok(number)
}
