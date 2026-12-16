//! Non-current assets held for sale (the property spec part D, IFRS 5 / its national equivalents).
//! The asset stays in the asset register (its values are unchanged; depreciation stops by the
//! master's held-for-sale date, AST-060). Its carrying amount at the classification date is
//! shown on the held-for-sale account against an offset account that reduces the asset
//! accounts in the balance sheet, and an allowance writes it down to fair value less costs to
//! sell. A later increase reverses the allowance, at most to the impairment recognised on the
//! asset before (IFRS 5.21-22). A sale by the register clears the presentation and releases
//! the allowance into the result on disposal; when the classification ends the presentation is
//! reversed and the allowance released, and depreciation resumes (the run catches up what would
//! have been recognised, IFRS 5.27(a)); a lower recoverable amount is an impairment of the
//! register (IFRS 5.27(b)).

use super::*;
use crate::assets::Share;

fn active(st: &State, asset: &str) -> R<HeldItem> {
    match held_item(st, asset) {
        Some(h) if h.ended.is_none() => Ok(h),
        _ => Err(invalid(format!("asset {asset} is not held for sale"))),
    }
}

fn fvlcs(x: &HoldForSale) -> R<Decimal> {
    if x.fair_value < Decimal::ZERO || x.costs_to_sell < Decimal::ZERO || big(x.fair_value) || big(x.costs_to_sell) {
        return Err(invalid("fair value and costs to sell must not be negative".to_string()));
    }
    Ok(x.fair_value - x.costs_to_sell)
}

/// Allowance lines moving the allowance from `from` to `to` (positive = write-down).
fn allowance_lines(cfg: &Config, d: &mut Draft, asset: &str, from: Decimal, to: Decimal, date: Date, result: &str) -> R<()> {
    let delta = to - from;
    if delta.is_zero() {
        return Ok(());
    }
    let cur = cfg.local_currency.clone();
    let text = if delta > Decimal::ZERO { "Write-down to fair value less costs to sell" } else { "Reversal of write-down" };
    d.lines.push(line(cfg, result, &cur, delta, date, asset, text)?);
    d.lines.push(line(cfg, &acct(cfg, PRole::HeldForSaleAllowance)?, &cur, -delta, date, asset, text)?);
    Ok(())
}

/// Presentation pair: carrying amount onto (`sign` 1) or off (-1) the held-for-sale account.
fn presentation(cfg: &Config, d: &mut Draft, asset: &str, carrying: Decimal, sign: Decimal, date: Date) -> R<()> {
    let cur = cfg.local_currency.clone();
    let text = "Asset held for sale";
    d.lines.push(line(cfg, &acct(cfg, PRole::HeldForSale)?, &cur, sign * carrying, date, asset, text)?);
    d.lines.push(line(cfg, &acct(cfg, PRole::HeldForSaleContra)?, &cur, -sign * carrying, date, asset, text)?);
    Ok(())
}

pub(super) fn hold(cfg: &Config, st: &State, x: &HoldForSale) -> R<Draft> {
    let m = crate::assets::master(cfg, &x.asset)?;
    if m.held_for_sale != Some(x.date) {
        return Err(invalid(format!("asset {}: set its held-for-sale date to {} first (depreciation stops after it)", x.asset, x.date)));
    }
    if held_item(st, &x.asset).is_some_and(|h| h.ended.is_none()) {
        return Err(invalid(format!("asset {} is held for sale already", x.asset)));
    }
    if let Some(g) = group_of_asset(st, &x.asset) {
        return Err(invalid(format!("asset {} is held for sale in disposal group {g}", x.asset)));
    }
    let net = fvlcs(x)?;
    let lead = cfg.assets.leading_area.clone();
    let (fy, _) = crate::engine::fiscal(cfg, x.date)?;
    let o = crate::assets::post::leaving(cfg, st, &x.asset, m, &lead, Decimal::ONE, true, x.date, fy)?;
    let carrying = o.nbv();
    if carrying <= Decimal::ZERO {
        return Err(invalid(format!("asset {} has no carrying amount", x.asset)));
    }
    let allowance = (carrying - net).max(Decimal::ZERO);
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Asset {} held for sale", x.asset))?;
    presentation(cfg, &mut d, &x.asset, carrying, Decimal::ONE, x.date)?;
    allowance_lines(cfg, &mut d, &x.asset, Decimal::ZERO, allowance, x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    d.property.push(PropertyRecord { id: x.asset.clone(), event: PropertyEvent::Held { date: x.date, carrying, allowance } });
    Ok(d)
}

pub(super) fn remeasure(cfg: &Config, st: &State, x: &HoldForSale) -> R<Draft> {
    let h = active(st, &x.asset)?;
    if x.date < h.date {
        return Err(invalid(format!("asset {} is held for sale from {}", x.asset, h.date)));
    }
    let net = fvlcs(x)?;
    // Impairment recognised on the asset before (negative register value): a gain may reverse it.
    let t = crate::assets::post::totals(st, &x.asset, &cfg.assets.leading_area, &[]);
    let floor = t.unplanned.min(Decimal::ZERO);
    let target = (h.carrying - net).max(floor);
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Asset {} held for sale remeasured", x.asset))?;
    allowance_lines(cfg, &mut d, &x.asset, h.allowance, target, x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    d.property.push(PropertyRecord { id: x.asset.clone(), event: PropertyEvent::HeldRemeasured { date: x.date, allowance: target } });
    d.event = d.lines.is_empty();
    Ok(d)
}

pub(super) fn sell(cfg: &Config, st: &State, x: &SellHeld) -> R<Draft> {
    let r = &x.retirement;
    let [it] = r.items.as_slice() else { return Err(invalid("sell one asset held for sale at a time".to_string())) };
    if it.share != Share::Full {
        return Err(invalid(format!("asset {}: an asset held for sale is sold whole", it.asset)));
    }
    let h = active(st, &it.asset)?;
    let mut d = crate::assets::post::retirement(cfg, st, r)?;
    presentation(cfg, &mut d, &it.asset, h.carrying, -Decimal::ONE, r.date)?;
    let result = acct(cfg, PRole::DisposalResult).or_else(|_| acct(cfg, PRole::HeldForSaleResult))?;
    allowance_lines(cfg, &mut d, &it.asset, h.allowance, Decimal::ZERO, r.date, &result)?;
    d.property.push(PropertyRecord { id: it.asset.clone(), event: PropertyEvent::HeldEnded { date: r.date, sold: true } });
    Ok(d)
}

pub(super) fn unhold(cfg: &Config, st: &State, x: &Unhold) -> R<Draft> {
    let h = active(st, &x.asset)?;
    let m = crate::assets::master(cfg, &x.asset)?;
    if m.held_for_sale.is_some() {
        return Err(invalid(format!("asset {}: remove its held-for-sale date first (depreciation resumes)", x.asset)));
    }
    if x.date < h.date {
        return Err(invalid(format!("asset {} is held for sale from {}", x.asset, h.date)));
    }
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Asset {} no longer held for sale", x.asset))?;
    presentation(cfg, &mut d, &x.asset, h.carrying, -Decimal::ONE, x.date)?;
    allowance_lines(cfg, &mut d, &x.asset, h.allowance, Decimal::ZERO, x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    d.property.push(PropertyRecord { id: x.asset.clone(), event: PropertyEvent::HeldEnded { date: x.date, sold: false } });
    Ok(d)
}
