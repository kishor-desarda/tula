//! Cost of hedging (TRY-084, TRY-086, TRY-087): a forward or a currency option designated as a
//! hedge with an element excluded from the designation: the forward element or a currency
//! basis spread of a forward, or the time value of an option.
//!
//! Only the rest (the spot element of a forward, the intrinsic value of an option) is the
//! hedging instrument: in a cash-flow hedge its effective part goes to the hedge reserve, in a
//! fair-value hedge its change goes to profit or loss against the hedged-item adjustment, as
//! without an excluded element. The change of the excluded element's fair value since
//! designation goes to the cost-of-hedging reserve (OCI, `Role::CostReserve`); its value at
//! designation is amortised from that reserve to profit or loss straight-line by days from the
//! deal date to the maturity (`Accrue` on the deal, `Role::HedgeCost`, fallback gain or loss).
//!
//! The amount amortised (gain positive) is minus the excluded element's value at designation:
//! by default for a forward the forward points, notional x (contracted rate - spot rate at
//! designation) for a sale and the opposite for a purchase; for an option its intrinsic value
//! at the spot rate at designation less the premium (the time value paid, a cost). Valuations
//! follow the reset method of the deal (posted and reversed next day), so the reserve holds the
//! amortisation between valuations. At delivery the amortisation of the part delivered is
//! completed and its excluded element realised into the reserve (which leaves that part at
//! zero); the rest of a part-delivered forward keeps amortising. When the hedge is
//! de-designated the reserve balance goes to profit or loss and the amortisation stops. An
//! option is exercised or closed in full.

use super::fx::{result, DealKind, ForwardDeal, ForwardState, ForwardValue, HedgeStatus};
use super::*;
use crate::engine::{div, mul};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExcludedKind {
    /// The forward points (forward rate less spot rate) of a forward.
    #[default]
    ForwardElement,
    /// A currency basis spread of a forward (its values are given by the valuation).
    CurrencyBasis,
    /// The time value of an option (fair value less intrinsic value).
    TimeValue,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedElement {
    #[serde(default)]
    pub kind: ExcludedKind,
    /// Spot rate at designation (company currency per unit): the forward element at
    /// designation is notional x (contracted rate - spot rate) for a sale, the opposite for a
    /// purchase; an option's time value is the premium less its intrinsic value at this rate.
    #[serde(default)]
    pub spot_rate: Option<Decimal>,
    /// Amount to amortise to profit or loss over the life (company currency, gain positive:
    /// minus the excluded element's value at designation); default: from `spot_rate`.
    #[serde(default)]
    pub amount: Option<Decimal>,
}

fn element(f: &ForwardState) -> Option<&ExcludedElement> {
    f.deal.hedge.as_ref().and_then(|h| h.excluded.as_ref())
}

/// The deal is an active hedge with an excluded element.
pub(crate) fn applies(f: &ForwardState) -> bool {
    element(f).is_some() && f.hedge == HedgeStatus::Active
}

fn is_option(deal: &ForwardDeal) -> bool {
    deal.kind != DealKind::Forward
}

pub(crate) fn check_deal(x: &ForwardDeal) -> R<()> {
    let Some(h) = &x.hedge else { return Ok(()) };
    let Some(e) = &h.excluded else {
        if is_option(x) {
            return Err(invalid("an option is designated as a hedge with its time value excluded".into()));
        }
        return Ok(());
    };
    match (is_option(x), e.kind) {
        (false, ExcludedKind::ForwardElement | ExcludedKind::CurrencyBasis) | (true, ExcludedKind::TimeValue) => {}
        _ => {
            return Err(invalid(
                "the excluded element is the forward element or a currency basis of a forward, or the time value of an option".into(),
            ))
        }
    }
    match (e.spot_rate, e.amount) {
        (None, None) => Err(invalid("the excluded element needs the spot rate at designation or its value".into())),
        (Some(s), _) if s <= Decimal::ZERO => Err(invalid("spot rate must be positive".into())),
        (_, Some(a)) if a.abs() > crate::engine::MAX_AMOUNT => Err(invalid("amount too large".into())),
        _ => Ok(()),
    }
}

/// Intrinsic value of an option on `amount` at `spot` (company currency, never negative).
fn intrinsic(deal: &ForwardDeal, amount: Decimal, spot: Decimal) -> R<Decimal> {
    Ok(result(deal, amount, spot)?.max(Decimal::ZERO))
}

/// The value of the hedging part (spot element, intrinsic value) of `amount` at `spot`.
fn designated_value(deal: &ForwardDeal, amount: Decimal, spot: Decimal) -> R<Decimal> {
    if is_option(deal) {
        intrinsic(deal, amount, spot)
    } else {
        result(deal, amount, spot)
    }
}

/// Amount amortised over the whole life (rounded, gain positive).
fn total(cfg: &Config, f: &ForwardState) -> R<Decimal> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let e = element(f).ok_or_else(|| invalid(format!("{} has no excluded element", f.deal.id)))?;
    match (e.amount, e.spot_rate) {
        (Some(a), _) => Ok(round_to(a, dl)),
        (None, Some(s)) if is_option(&f.deal) => Ok(round_to(intrinsic(&f.deal, f.deal.notional, s)? - f.deal.premium, dl)),
        (None, Some(s)) => Ok(round_to(result(&f.deal, f.deal.notional, s)?, dl)),
        (None, None) => Err(invalid("the excluded element needs the spot rate at designation or its value".into())),
    }
}

/// The part of the total belonging to `settled` of the notional (rounded).
fn share(cfg: &Config, f: &ForwardState, settled: Decimal) -> R<Decimal> {
    let t = total(cfg, f)?;
    if settled >= f.deal.notional {
        return Ok(t);
    }
    if settled.is_zero() {
        return Ok(Decimal::ZERO);
    }
    Ok(round_to(div(mul(t, settled)?, f.deal.notional)?, decimals(cfg, &cfg.local_currency)?))
}

/// Date the amortisation runs to, for the accrual planner (active deals only).
pub(crate) fn amortised_to(f: &ForwardState) -> Option<Date> {
    (applies(f) && f.closed_on.is_none()).then_some(f.amortised_to)
}

/// Cumulative amortisation at `date` once `settled` of the notional is delivered: the parts
/// delivered in full, the open part straight-line by days over the deal's life.
fn target(cfg: &Config, f: &ForwardState, date: Date, settled: Decimal) -> R<Decimal> {
    let t = total(cfg, f)?;
    let done = share(cfg, f, settled)?;
    let open = t - done;
    let life = f.deal.deal_date.days_until(f.deal.maturity);
    if life <= 0 || date >= f.deal.maturity {
        return Ok(t);
    }
    let run = f.deal.deal_date.days_until(date).max(0);
    Ok(done + round_to(div(mul(open, Decimal::from(run))?, Decimal::from(life))?, decimals(cfg, &cfg.local_currency)?))
}

/// Lines amortising `delta` (gain positive) from the reserve to profit or loss.
fn amortise_lines(cfg: &Config, f: &ForwardState, delta: Decimal, date: Date, d: &mut Draft) -> R<()> {
    if delta.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    let p = &f.deal.product;
    let text = "Cost of hedging amortised";
    let pl = acct(cfg, p, Role::HedgeCost).or_else(|_| acct(cfg, p, if delta > Decimal::ZERO { Role::Gain } else { Role::Loss }))?;
    d.lines.push(line(cfg, &acct(cfg, p, Role::CostReserve)?, &lc, delta, date, &f.deal.id, text)?);
    d.lines.push(line(cfg, &pl, &lc, -delta, date, &f.deal.id, text)?);
    Ok(())
}

/// Amortisation up to `date` (`Accrue` on a forward or option).
pub(crate) fn amortise(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let f = st.treasury.open(id, Kind::Forward)?.forward.as_ref().ok_or_else(|| invalid(format!("deal {id} has no contract")))?;
    if !applies(f) {
        return Err(invalid(format!("{id} has nothing to accrue")));
    }
    super::fx::no_pending(f)?;
    if date < f.amortised_to {
        return Err(invalid(format!("{id}: cost of hedging amortised to {} already", f.amortised_to)));
    }
    let delta = target(cfg, f, date, f.settled)? - f.amortised;
    let lc = cfg.local_currency.clone();
    let mut d = base(cfg, date, &lc, format!("Cost of hedging of {id} to {date}"));
    amortise_lines(cfg, f, delta, date, &mut d)?;
    if d.lines.is_empty() {
        d.event = true;
    }
    d.treasury.push(TrRecord { id: id.to_string(), event: TrEvent::HedgeCostAmortised { to: date, amount: delta } });
    Ok(d)
}

/// Change of the excluded element's fair value since designation at a valuation (open part,
/// gain positive); none unless the deal is an active hedge with an excluded element. `fv` is
/// the deal's fair value at the date.
pub(crate) fn excluded_change(cfg: &Config, f: &ForwardState, x: &ForwardValue, fv: Decimal) -> R<Option<Decimal>> {
    if !applies(f) {
        return Ok(None);
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let value = match (x.excluded_value, x.spot_rate) {
        (Some(v), _) => {
            bounded(&[v])?;
            round_to(v, dl)
        }
        (None, Some(s)) => {
            positive(s, "spot rate")?;
            fv - round_to(designated_value(&f.deal, f.open_amount(), s)?, dl)
        }
        (None, None) => return Err(invalid(format!("deal {}: the valuation needs the spot rate or the excluded element's value", f.deal.id))),
    };
    // Value at designation of the open part: minus its share of the amount amortised.
    let open = total(cfg, f)? - share(cfg, f, f.settled)?;
    Ok(Some(value + open))
}

/// The excluded element's change (gain positive) to the cost-of-hedging reserve.
pub(crate) fn reserve_line(cfg: &Config, f: &ForwardState, amount: Decimal, date: Date, d: &mut Draft) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    d.lines.push(line(
        cfg,
        &acct(cfg, &f.deal.product, Role::CostReserve)?,
        &lc,
        -amount,
        date,
        &f.deal.id,
        "Excluded element to cost-of-hedging reserve",
    )?);
    Ok(())
}

/// At delivery, exercise or cancellation of `amount`: the amortisation of that part completed
/// (and of the rest brought to the date) and its excluded element realised into the reserve.
/// Returns the hedging part's realised change since designation: the result `r` less the
/// premium of an option, less the excluded element realised.
pub(crate) fn realised(cfg: &Config, f: &ForwardState, r: Decimal, amount: Decimal, date: Date, d: &mut Draft) -> R<Decimal> {
    if !applies(f) {
        return Ok(r);
    }
    let settled = f.settled + amount;
    let part = share(cfg, f, settled)? - share(cfg, f, f.settled)?;
    let delta = target(cfg, f, date, settled)? - f.amortised;
    amortise_lines(cfg, f, delta, date, d)?;
    d.treasury.push(TrRecord { id: f.deal.id.clone(), event: TrEvent::HedgeCostAmortised { to: date, amount: delta } });
    reserve_line(cfg, f, part, date, d)?;
    let r = if is_option(&f.deal) { r - f.deal.premium } else { r };
    Ok(r - part)
}

/// The premium of an option hedge is part of its realised change (see `realised`), not an
/// expense of its own.
pub(crate) fn premium_in_hedge(f: &ForwardState) -> bool {
    applies(f) && is_option(&f.deal)
}

/// At de-designation: the reserve balance of the deal to profit or loss.
pub(crate) fn clear(cfg: &Config, st: &State, f: &ForwardState, date: Date, d: &mut Draft) -> R<()> {
    let p = &f.deal.product;
    let reserve = acct(cfg, p, Role::CostReserve)?;
    let b = balance(st, &reserve, &f.deal.id).1;
    if b.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    let text = "Cost-of-hedging reserve to profit or loss";
    let pl = acct(cfg, p, Role::HedgeCost).or_else(|_| acct(cfg, p, if b < Decimal::ZERO { Role::Gain } else { Role::Loss }))?;
    d.lines.push(line(cfg, &reserve, &lc, -b, date, &f.deal.id, text)?);
    d.lines.push(line(cfg, &pl, &lc, b, date, &f.deal.id, text)?);
    Ok(())
}
