//! Settlement of an order or project element to a fixed asset or an asset under construction
//! (AST-B15, AST-B55, AST-044): the settled amount is capitalised on the receiving asset with
//! the transaction type of the receiving side of a settlement, in every depreciation book the
//! asset is managed in. A settlement profile can keep the share of named cost types out of
//! named areas (capitalised borrowing cost in the book area only). The asset values ride on the
//! settlement document, so the register, its reversal and the audit follow the document.
//! Only an order's settlement uses the settlement transaction type; other senders outside a
//! capital project (a project element without investment profile) keep the ordinary acquisition
//! type, as they posted before.

use super::*;
use crate::assets::post::{area_amounts, check_signs, dp_of, ttype, usable};
use crate::assets::{self, AssetKey, AssetValue, Category, Kind};
use crate::engine::{round_to, share};

/// Ledger lines and asset values for `asset` receiving `(local, group)` of a settlement.
#[allow(clippy::too_many_arguments)]
pub(crate) fn receiver(
    cfg: &Config,
    st: &State,
    date: Date,
    sender: &Obj,
    asset: &str,
    by_el: &BTreeMap<String, Val>,
    profile: &SettlementProfile,
    (l, g): (Decimal, Decimal),
) -> R<(Vec<Line>, Vec<AssetValue>)> {
    let m = assets::master(cfg, asset)?;
    usable(cfg, st, asset, m, true)?;
    assets::year_open(cfg, date, false)?;
    let cat = match sender {
        Obj::Order(_) => Category::SettlementIn,
        _ if l < Decimal::ZERO => Category::CreditMemo,
        _ => Category::Acquisition,
    };
    let (tid, t) = ttype(cfg, None, cat, &[cat])?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    // Areas that do not take the share of excluded cost types.
    let total: Decimal = by_el.values().map(|v| v.local).sum();
    let mut overrides: BTreeMap<String, Decimal> = BTreeMap::new();
    for (aid, els) in &profile.area_exclusions {
        let ar = assets::area(cfg, aid)?;
        if !assets::active(cfg, m, aid) {
            continue;
        }
        let excluded: Decimal = by_el.iter().filter(|(e, _)| els.contains(*e)).map(|(_, v)| v.local).sum();
        let part = if total.is_zero() { Decimal::ZERO } else { share(l, excluded, total, dp_of(cfg, ar)?)? };
        overrides.insert(aid.clone(), l - part);
    }
    let lead = cfg.assets.leading_area.as_str();
    // The leading area posts the ledger: it must take the whole settled amount, or the
    // settlement document would not balance.
    if overrides.get(lead).is_some_and(|x| *x != l) {
        return Err(err(ControllingRejection::Invalid("cost types cannot be kept out of the leading asset depreciation book")));
    }
    let amounts = area_amounts(cfg, m, &tid, t, l, date, &overrides)?;
    let (mut lines, mut values) = (Vec::new(), Vec::new());
    for (aid, amt) in amounts {
        let ar = assets::area(cfg, &aid)?;
        let amt = round_to(amt, dp_of(cfg, ar)?);
        let mut v = AssetValue::new(asset, &aid, &tid, Kind::Cost, t.column, date, amt);
        if ar.posting.values_now() && !amt.is_zero() {
            v.ledger = amt;
            let cost = assets::account(cfg, m, &aid, AssetKey::Cost)?;
            if aid == lead {
                lines.push(asset_line(&cost, asset, amt, g));
            } else {
                let grp = if l.is_zero() { Decimal::ZERO } else { share(g, amt, l, dg)? };
                lines.push(asset_line(&cost, asset, amt, grp));
                lines.push(asset_line(&assets::account(cfg, m, &aid, AssetKey::AreaOffset)?, asset, -amt, -grp));
            }
        }
        values.push(v);
    }
    check_signs(cfg, st, &values)?;
    Ok((lines, values))
}

fn asset_line(account: &str, asset: &str, local: Decimal, group: Decimal) -> Line {
    let mut x = crate::engine::new_line(LineRole::Asset, account.to_string());
    (x.doc, x.local, x.group) = (local, local, group);
    x.asset = Some(asset.to_string());
    x
}
