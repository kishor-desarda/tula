//! Derived areas that post their depreciation (AST-118).
//!
//! A derived area (`Area::derived`) is a weighted sum of real areas, optionally divided by
//! `Area::derived_divisor` to give a mean, e.g. (book + tax) / 2. When such an area posts
//! depreciation (`AreaPosting::depreciation`), the depreciation run posts, per asset, its
//! derived accumulated ordinary and special depreciation up to the period less what runs have
//! already posted for it, on the derived area's own accounts. The derived values follow the
//! source areas at every run, so a later change in a source (a retirement, a changed key) is
//! caught up by the next run. Acquisition values of a derived area are not posted.

use super::calc;
use super::*;
use crate::engine::{decimals, round_to};

/// Accounts summed per (account, cost centre), as in the run.
pub(crate) type Sums = BTreeMap<(String, Option<String>), Decimal>;

/// Depreciation of the derived areas that post, for a run of period `p` of `fy` with value
/// date `vd`: register values into `values`, ledger amounts into `sums`, failures by asset into
/// `errors`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    cfg: &Config,
    st: &State,
    fy: i32,
    p: u32,
    vd: Date,
    dep_type: &str,
    values: &mut Vec<AssetValue>,
    sums: &mut Sums,
    errors: &mut Vec<String>,
) {
    for (aid, ar) in cfg.assets.areas.iter().filter(|(_, a)| !a.derived.is_empty() && a.posting.depreciation()) {
        for (asset, m) in &cfg.assets.assets {
            if let Err(e) = one(cfg, st, (aid.as_str(), ar), (asset.as_str(), m), (fy, p, vd), dep_type, values, sums) {
                errors.push(format!("{asset}/{aid}: {e:?}"));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn one(
    cfg: &Config,
    st: &State,
    (aid, ar): (&str, &Area),
    (asset, m): (&str, &AssetMaster),
    (fy, p, vd): (i32, u32, Date),
    dep_type: &str,
    values: &mut Vec<AssetValue>,
    sums: &mut Sums,
) -> R<()> {
    // Only assets managed in every source area, outside group assets, with values there.
    if !ar.derived.iter().all(|(src, _)| active(cfg, m, src) && !m.group.contains_key(src)) {
        return Ok(());
    }
    if !ar.derived.iter().any(|(src, _)| entries(st, asset).iter().any(|e| e.value.area == *src)) {
        return Ok(());
    }
    if ar.currency.as_ref().is_some_and(|c| *c != cfg.local_currency) {
        return fail(AssetError::Other(format!("derived area {aid} posts only in the company currency")));
    }
    let dp = decimals(cfg, &cfg.local_currency)?;
    let target = super::report::derived(cfg, st, asset, aid, fy, p)?;
    let cc = calc::cost_center(m, vd);
    for (kind, planned, exp, acc) in [
        (Kind::Ordinary, target.ordinary, AssetKey::ExpOrdinary, AssetKey::AccOrdinary),
        (Kind::Special, target.special, AssetKey::ExpSpecial, AssetKey::AccSpecial),
    ] {
        // Posted so far (negative register amounts).
        let posted: Decimal =
            entries(st, asset).iter().filter(|e| e.value.area == aid && e.value.kind == kind && e.value.expense).map(|e| e.value.amount).sum();
        let amount = round_to(planned + posted, dp);
        if amount.is_zero() {
            continue;
        }
        let mut v = AssetValue::new(asset, aid, dep_type, kind, Column::Depreciation, vd, -amount);
        v.ledger = -amount;
        v.expense = true;
        v.cost_center = cc.clone();
        values.push(v);
        *sums.entry((account(cfg, m, aid, exp)?, cc.clone())).or_default() += amount;
        *sums.entry((account(cfg, m, aid, acc)?, None)).or_default() -= amount;
    }
    Ok(())
}
