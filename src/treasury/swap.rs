//! Interest-rate swaps (TRY-062): a fixed-for-floating swap on a notional, net interest accrued
//! period by period (actual/365 on both legs) and settled net with the bank, and key-date fair
//! values from the bank's statement, posted with the reset method of the forwards (reversed the
//! next day): to P&L, or for a designated cash-flow hedge of a floating-rate borrowing the
//! effective part to the hedge reserve (lower of the cumulative changes). The net settlements
//! go to the interest account, so the hedged interest expense shows at the fixed rate.

use super::*;
use crate::engine::{div, mul};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapDeal {
    pub id: String,
    pub product: String,
    pub currency: String,
    pub notional: Decimal,
    /// Fixed leg, % per year.
    pub fixed_rate: Decimal,
    /// We pay fixed and receive floating (hedge of a floating-rate borrowing); false: we
    /// receive fixed and pay floating.
    pub pay_fixed: bool,
    pub start: Date,
    pub maturity: Date,
    /// Settlement every N months from the start (the last period ends at maturity).
    pub frequency_months: u32,
    /// Floating rate fixed for the first period, % per year.
    pub floating_rate: Decimal,
    #[serde(default)]
    pub hedge: Option<fx::Hedge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapSettle {
    pub id: String,
    pub date: Date,
    pub bank: String,
    /// Floating rate fixed for the next period, % per year (required unless it is the last).
    #[serde(default)]
    pub next_rate: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapValue {
    pub id: String,
    pub date: Date,
    /// Clean fair value (accrued net interest excluded), gain positive, document currency.
    pub fair_value: Decimal,
    /// Cumulative change of the hedged item's value (opposite sign when the hedge works).
    #[serde(default)]
    pub hedged_change: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapState {
    pub deal: SwapDeal,
    /// Index of the current settlement period.
    pub period: u32,
    /// Floating rate of the current period.
    pub rate: Decimal,
    pub accrued_to: Date,
    /// Net interest accrued in the current period (gain positive, rounded).
    pub posted: Decimal,
    /// Valuations not yet reversed: (document, date, fair value, reserve part).
    pub pending: Vec<(String, Date, Decimal, Decimal)>,
    pub closed_on: Option<Date>,
}

impl SwapState {
    /// Start and end of the current period.
    pub fn period_dates(&self) -> (Date, Date) {
        let d = &self.deal;
        let k = i64::from(self.period);
        (math::point(d.start, k, d.frequency_months).min(d.maturity), math::point(d.start, k + 1, d.frequency_months).min(d.maturity))
    }
}

pub(crate) fn fold(s: &mut Option<SwapState>, doc: &str, e: &TrEvent) {
    match e {
        TrEvent::SwapCreated(c) => {
            *s = Some(SwapState {
                deal: (**c).clone(),
                period: 0,
                rate: c.floating_rate,
                accrued_to: c.start,
                posted: Decimal::ZERO,
                pending: Vec::new(),
                closed_on: None,
            })
        }
        TrEvent::SwapAccrued { to, amount } => {
            if let Some(w) = s {
                w.accrued_to = *to;
                w.posted = *amount;
            }
        }
        TrEvent::SwapSettled { date, next_rate } => {
            if let Some(w) = s {
                let (_, end) = w.period_dates();
                if end >= w.deal.maturity {
                    w.closed_on = Some(*date);
                }
                w.period = w.period.saturating_add(1);
                w.rate = next_rate.unwrap_or(w.rate);
                w.posted = Decimal::ZERO;
                w.accrued_to = end;
            }
        }
        TrEvent::SwapValued { date, fair_value, reserve } => {
            if let Some(w) = s {
                w.pending.push((doc.to_string(), *date, *fair_value, *reserve));
            }
        }
        _ => {}
    }
}

fn state<'a>(st: &'a State, id: &str) -> R<&'a SwapState> {
    st.treasury.open(id, Kind::Swap)?.swap.as_ref().ok_or_else(|| invalid(format!("swap {id} has no contract")))
}

fn no_pending(w: &SwapState) -> R<()> {
    if let Some((doc, date, _, _)) = w.pending.first() {
        return Err(invalid(format!("valuation {doc} of {} on {date} must be reversed first", w.deal.id)));
    }
    Ok(())
}

pub(crate) fn create(cfg: &Config, st: &State, x: &SwapDeal) -> R<Draft> {
    new_id(st, &x.id)?;
    product(cfg, &x.product, Kind::Swap)?;
    decimals(cfg, &x.currency)?;
    positive(x.notional, "notional")?;
    bounded(&[x.notional])?;
    rates(&[x.fixed_rate, x.floating_rate])?;
    term(x.frequency_months, "frequency in months")?;
    if x.fixed_rate < Decimal::ZERO || x.floating_rate < Decimal::ZERO || x.frequency_months == 0 || x.maturity <= x.start || !x.start.valid() {
        return Err(invalid(format!("swap {}: rates, frequency or dates invalid", x.id)));
    }
    if x.hedge.as_ref().is_some_and(|h| h.category != fx::HedgeCategory::CashFlow) {
        return Err(invalid(format!("swap {}: only cash-flow hedges of floating-rate interest are designated", x.id)));
    }
    let text = format!("Interest-rate swap {} {} {} fixed {}%", x.id, x.notional, x.currency, x.fixed_rate);
    Ok(record_only(cfg, x.start, &x.currency, text, TrRecord { id: x.id.clone(), event: TrEvent::SwapCreated(Box::new(x.clone())) }))
}

/// Net interest of the current period from its start to `to` (capped at its end), gain
/// positive, rounded: notional x (floating - fixed) x days / 365 when we pay fixed.
fn net_to(cfg: &Config, w: &SwapState, to: Date) -> R<Decimal> {
    let d = &w.deal;
    let (from, end) = w.period_dates();
    let to = to.min(end);
    let spread = if d.pay_fixed { w.rate - d.fixed_rate } else { d.fixed_rate - w.rate };
    let v = mul(mul(d.notional, div(spread, Decimal::ONE_HUNDRED)?)?, math::year_fraction_365(from, to)?)?;
    Ok(round_to(v, decimals(cfg, &d.currency)?))
}

fn accrual_lines(cfg: &Config, w: &SwapState, to: Date, date: Date, d: &mut Draft) -> R<Decimal> {
    let deal = &w.deal;
    let cum = net_to(cfg, w, to)?;
    let diff = cum - w.posted;
    if !diff.is_zero() {
        let text = format!("Swap {} net interest to {to}", deal.id);
        d.lines.push(line(cfg, &acct(cfg, &deal.product, Role::Accrued)?, &deal.currency, diff, date, &deal.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, &deal.product, Role::Interest)?, &deal.currency, -diff, date, &deal.id, &text)?);
    }
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::SwapAccrued { to, amount: cum } });
    Ok(cum)
}

pub(crate) fn accrue_only(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let w = state(st, id)?;
    if date <= w.accrued_to {
        return Err(invalid(format!("swap {id} is accrued up to {} already", w.accrued_to)));
    }
    let (_, end) = w.period_dates();
    let mut d = base(cfg, date, &w.deal.currency, format!("Swap {id} accrual"));
    accrual_lines(cfg, w, date.min(end), date, &mut d)?;
    Ok(d)
}

pub(crate) fn settle(cfg: &Config, st: &State, x: &SwapSettle) -> R<Draft> {
    let w = state(st, &x.id)?;
    no_pending(w)?;
    account(cfg, &x.bank)?;
    let deal = &w.deal;
    let (_, end) = w.period_dates();
    if x.date < end {
        return Err(invalid(format!("swap {}: the period ends on {end}", x.id)));
    }
    let last = end >= deal.maturity;
    match (last, x.next_rate) {
        (false, None) => return Err(invalid(format!("swap {}: the floating rate of the next period is needed", x.id))),
        (true, Some(_)) => return Err(invalid(format!("swap {}: the last period has no next rate", x.id))),
        (_, Some(r)) => rates(&[r])?,
        _ => {}
    }
    let mut d = base(cfg, x.date, &deal.currency, format!("Swap {} net settlement of the period to {end}", x.id));
    let net = accrual_lines(cfg, w, end, x.date, &mut d)?;
    if !net.is_zero() {
        let text = format!("Swap {} net settlement {end}", x.id);
        d.lines.push(line(cfg, &x.bank, &deal.currency, net, x.date, &deal.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, &deal.product, Role::Accrued)?, &deal.currency, -net, x.date, &deal.id, &text)?);
    }
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::SwapSettled { date: x.date, next_rate: x.next_rate } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

pub(crate) fn value(cfg: &Config, st: &State, x: &SwapValue) -> R<Draft> {
    let w = state(st, &x.id)?;
    no_pending(w)?;
    let deal = &w.deal;
    let cur = deal.currency.clone();
    bounded(&[x.fair_value, x.hedged_change.unwrap_or_default()])?;
    let fv = round_to(x.fair_value, decimals(cfg, &cur)?);
    let mut d = base(cfg, x.date, &cur, format!("Valuation of swap {} at {}", deal.id, x.date));
    if !fv.is_zero() {
        let role = if fv > Decimal::ZERO { Role::Asset } else { Role::Liability };
        d.lines.push(line(cfg, &acct(cfg, &deal.product, role)?, &cur, fv, x.date, &deal.id, "Fair value of swap")?);
    }
    let reserve = match (&deal.hedge, x.hedged_change) {
        (None, _) => Decimal::ZERO,
        (Some(_), None) => fv,
        (Some(_), Some(h)) => {
            let lower = fv.abs().min(h.abs());
            if fv < Decimal::ZERO {
                -lower
            } else {
                lower
            }
        }
    };
    if !reserve.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &deal.product, Role::Reserve)?, &cur, -reserve, x.date, &deal.id, "Effective part of the hedge")?);
    }
    let pl = fv - reserve;
    if !pl.is_zero() {
        let role = if pl > Decimal::ZERO { Role::Gain } else { Role::Loss };
        d.lines.push(line(cfg, &acct(cfg, &deal.product, role)?, &cur, -pl, x.date, &deal.id, "Fair value change of swap")?);
    }
    d.reverse_on = Some(x.date.add_days(1));
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::SwapValued { date: x.date, fair_value: fv, reserve } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}
