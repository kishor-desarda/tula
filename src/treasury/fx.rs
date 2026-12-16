//! Foreign-exchange forwards and currency options (TRY-046 to TRY-061) with cash-flow hedge
//! accounting basics under Ind AS 109.
//!
//! Valuation uses the reset method of the reference system's derivative valuation: a key-date
//! document posts the full fair value and is reversed the next day; the next event of the deal
//! waits until that reversal. The effective part of a designated cash-flow hedge goes to the
//! hedge reserve (OCI), the rest to P&L (lower of the cumulative changes of the derivative and
//! of the hedged item). Realised results at settlement or cancellation go to the reserve while
//! the hedge is active, to P&L otherwise; the reserve is reclassified to P&L when the hedged
//! sale or purchase hits P&L, or at once when the forecast is no longer expected.
//!
//! A fair-value hedge of a firm commitment (TRY-058, Ind AS 109 6.5.8) takes the derivative's
//! whole change to P&L and books the hedged item's change attributable to the hedged risk on
//! the product's hedged-item account against P&L (by default the mirror of the derivative:
//! a hypothetical derivative with the same critical terms). At settlement the realised result
//! is mirrored the same way; the hedged-item balance then adjusts the carrying amount of the
//! asset or liability recognised when the commitment is met (6.5.9) via `HedgeReclass`.

use super::*;
use crate::engine::mul;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DealKind {
    Forward,
    /// Option to buy the foreign currency at the strike.
    Call,
    /// Option to sell the foreign currency at the strike.
    Put,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    /// We buy the foreign currency (imports).
    Buy,
    /// We sell the foreign currency (exports).
    Sell,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HedgeCategory {
    #[default]
    CashFlow,
    /// Fair-value hedge of a firm commitment or recognised item (TRY-058).
    FairValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hedge {
    #[serde(default)]
    pub category: HedgeCategory,
    /// The hedged item (forecast export sales of a month, a firm order ...).
    pub item: String,
    /// Hedge ratio, % (documentation only).
    #[serde(default)]
    pub ratio_pct: Option<Decimal>,
    /// Cost of hedging (TRY-084, TRY-086): the forward element or currency basis of a forward,
    /// or the time value of an option, is excluded from the designation; its changes go to the
    /// cost-of-hedging reserve and its value at designation is amortised to profit or loss
    /// (cash-flow and fair-value hedges; none: the whole forward is designated). An option is
    /// designated only with its time value excluded.
    #[serde(default)]
    pub excluded: Option<super::hedge_cost::ExcludedElement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardDeal {
    pub id: String,
    pub product: String,
    pub kind: DealKind,
    pub side: Side,
    /// The foreign currency bought or sold.
    pub currency: String,
    pub notional: Decimal,
    /// Contracted forward rate or strike (company currency per unit).
    pub rate: Decimal,
    pub deal_date: Date,
    pub maturity: Date,
    /// Option premium paid (company currency).
    #[serde(default)]
    pub premium: Decimal,
    #[serde(default)]
    pub bank: Option<String>,
    #[serde(default)]
    pub partner: Option<String>,
    #[serde(default)]
    pub hedge: Option<Hedge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardValue {
    pub id: String,
    pub date: Date,
    /// Market forward rate for the remaining term (forwards).
    #[serde(default)]
    pub market_rate: Option<Decimal>,
    /// Fair value in company currency (options; or a discounted forward value).
    #[serde(default)]
    pub fair_value: Option<Decimal>,
    /// Cumulative change in the hedged item's value since designation (company currency,
    /// opposite sign to the derivative when the hedge works).
    #[serde(default)]
    pub hedged_change: Option<Decimal>,
    /// Spot rate of the day: splits the fair value of a forward whose forward element is
    /// excluded from the hedge (TRY-084).
    #[serde(default)]
    pub spot_rate: Option<Decimal>,
    /// Fair value of the excluded element at the date (company currency, gain positive);
    /// default: the fair value less the spot element at `spot_rate`.
    #[serde(default)]
    pub excluded_value: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardSettle {
    pub id: String,
    pub date: Date,
    /// Spot rate of the day (company currency per unit).
    pub spot: Decimal,
    /// Foreign amount delivered (default: all that is open).
    #[serde(default)]
    pub amount: Option<Decimal>,
    /// Company-currency bank account.
    pub local_account: String,
    /// Foreign-currency account (EEFC account, foreign bank).
    pub foreign_account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardClose {
    pub id: String,
    pub date: Date,
    /// Market rate for the cash settlement of a cancelled forward or an option's intrinsic
    /// value; none for an option that lapses.
    #[serde(default)]
    pub market_rate: Option<Decimal>,
    pub bank: String,
    #[serde(default)]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub charges: Vec<Charge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HedgeReclass {
    pub id: String,
    pub date: Date,
    /// Company-currency amount (gain positive); default: the whole reserve of the deal.
    #[serde(default)]
    pub amount: Option<Decimal>,
    /// P&L account (revenue or cost of the hedged item); default the product's reclass account.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dedesignate {
    pub id: String,
    pub date: Date,
    /// The forecast transaction is still expected (the reserve stays until it happens).
    pub expected: bool,
    /// Cumulative effective result at de-designation kept in the reserve (gain positive);
    /// default: the reserve part of the pending valuation, else zero.
    #[serde(default)]
    pub reserve: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HedgeStatus {
    None,
    Active,
    /// De-designated; the forecast is still expected: the reserve is frozen at this amount.
    Frozen(Decimal),
    /// Ended (forecast no longer expected): everything goes to P&L.
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardState {
    pub deal: ForwardDeal,
    pub settled: Decimal,
    /// Valuations not yet reversed: (document, date, fair value, reserve part).
    pub pending: Vec<(String, Date, Decimal, Decimal)>,
    pub hedge: HedgeStatus,
    /// Realised results taken into the reserve, and reserve reclassified (gain positive).
    pub reserve_in: Decimal,
    pub reserve_out: Decimal,
    pub closed_on: Option<Date>,
    /// Cost of hedging amortised to profit or loss (gain positive) and the date it runs to.
    pub amortised: Decimal,
    pub amortised_to: Date,
}

impl ForwardState {
    pub fn open_amount(&self) -> Decimal {
        self.deal.notional - self.settled
    }
    /// Reserve held for the deal from realised results (gain positive).
    pub fn reserve(&self) -> Decimal {
        self.reserve_in - self.reserve_out
    }
}

pub(crate) fn fold(s: &mut Option<ForwardState>, doc: &str, e: &TrEvent) {
    match e {
        TrEvent::ForwardCreated(c) => {
            *s = Some(ForwardState {
                deal: (**c).clone(),
                settled: Decimal::ZERO,
                pending: Vec::new(),
                hedge: if c.hedge.is_some() { HedgeStatus::Active } else { HedgeStatus::None },
                reserve_in: Decimal::ZERO,
                reserve_out: Decimal::ZERO,
                closed_on: None,
                amortised: Decimal::ZERO,
                amortised_to: c.deal_date,
            })
        }
        TrEvent::ForwardValued { date, fair_value, reserve } => {
            if let Some(f) = s {
                f.pending.push((doc.to_string(), *date, *fair_value, *reserve));
            }
        }
        TrEvent::ForwardSettled { date, amount } => {
            if let Some(f) = s {
                f.settled += *amount;
                if f.open_amount().is_zero() {
                    f.closed_on = Some(*date);
                }
            }
        }
        TrEvent::HedgeReclassified { amount, .. } => {
            if let Some(f) = s {
                f.reserve_out += *amount;
            }
        }
        TrEvent::HedgeRealised { amount } => {
            if let Some(f) = s {
                f.reserve_in += *amount;
            }
        }
        TrEvent::HedgeCostAmortised { to, amount } => {
            if let Some(f) = s {
                f.amortised += *amount;
                f.amortised_to = f.amortised_to.max(*to);
            }
        }
        TrEvent::HedgeDedesignated { expected, frozen, .. } => {
            if let Some(f) = s {
                f.hedge = if *expected { HedgeStatus::Frozen(*frozen) } else { HedgeStatus::Ended };
            }
        }
        _ => {}
    }
}

fn state<'a>(st: &'a State, id: &str) -> R<&'a ForwardState> {
    let f = st.treasury.open(id, Kind::Forward)?.forward.as_ref().ok_or_else(|| invalid(format!("deal {id} has no contract")))?;
    Ok(f)
}

pub(crate) fn no_pending(f: &ForwardState) -> R<()> {
    if let Some((doc, date, _, _)) = f.pending.first() {
        return Err(invalid(format!("valuation {doc} of {} on {date} must be reversed first", f.deal.id)));
    }
    Ok(())
}

pub(crate) fn create(cfg: &Config, st: &State, x: &ForwardDeal) -> R<Draft> {
    new_id(st, &x.id)?;
    product(cfg, &x.product, Kind::Forward)?;
    decimals(cfg, &x.currency)?;
    positive(x.notional, "notional")?;
    positive(x.rate, "rate")?;
    if x.currency == cfg.local_currency || x.maturity < x.deal_date {
        return Err(invalid(format!("deal {}: currency or maturity invalid", x.id)));
    }
    // An option is designated only with its time value excluded (TRY-086).
    super::hedge_cost::check_deal(x)?;
    match (x.kind == DealKind::Forward, x.kind) {
        (false, DealKind::Call) if x.side != Side::Buy => return Err(invalid("a call buys the foreign currency".into())),
        (false, DealKind::Put) if x.side != Side::Sell => return Err(invalid("a put sells the foreign currency".into())),
        _ => {}
    }
    let lc = cfg.local_currency.clone();
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::ForwardCreated(Box::new(x.clone())) };
    if x.kind == DealKind::Forward {
        if !x.premium.is_zero() {
            return Err(invalid("a forward has no premium".into()));
        }
        return Ok(record_only(cfg, x.deal_date, &lc, format!("Forward {} {:?} {} {} at {}", x.id, x.side, x.notional, x.currency, x.rate), rec));
    }
    positive(x.premium, "option premium")?;
    let bank = x.bank.as_deref().ok_or_else(|| invalid("an option premium needs a bank account".into()))?;
    account(cfg, bank)?;
    let mut d = base(cfg, x.deal_date, &lc, format!("Option {} premium", x.id));
    d.lines.push(line(cfg, &acct(cfg, &x.product, Role::Asset)?, &lc, x.premium, x.deal_date, &x.id, "Option premium")?);
    d.lines.push(line(cfg, bank, &lc, -x.premium, x.deal_date, &x.id, "Option premium")?);
    d.treasury.push(rec);
    Ok(d)
}

/// Result (company currency, gain positive) of exchanging `amount` at `market` instead of the
/// contracted rate.
pub(crate) fn result(deal: &ForwardDeal, amount: Decimal, market: Decimal) -> R<Decimal> {
    match deal.side {
        Side::Sell => mul(amount, deal.rate - market),
        Side::Buy => mul(amount, market - deal.rate),
    }
}

/// Lines taking `amount` (gain positive) to P&L.
fn pl_lines(cfg: &Config, f: &ForwardState, amount: Decimal, date: Date, text: &str, d: &mut Draft) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    let role = if amount > Decimal::ZERO { Role::Gain } else { Role::Loss };
    d.lines.push(line(cfg, &acct(cfg, &f.deal.product, role)?, &lc, -amount, date, &f.deal.id, text)?);
    Ok(())
}

fn is_fair_value_hedge(f: &ForwardState) -> bool {
    f.deal.hedge.as_ref().is_some_and(|h| h.category == HedgeCategory::FairValue)
}

/// Hedged-item adjustment of a fair-value hedge: `amount` (gain positive) on the hedged-item
/// account against P&L.
fn hedged_item_lines(cfg: &Config, f: &ForwardState, amount: Decimal, date: Date, d: &mut Draft) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    let text = "Hedged item: change attributable to the hedged risk";
    d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::HedgedItem)?, &lc, amount, date, &f.deal.id, text)?);
    pl_lines(cfg, f, amount, date, text, d)
}

fn reserve_line(cfg: &Config, f: &ForwardState, amount: Decimal, date: Date, text: &str, d: &mut Draft) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Reserve)?, &lc, -amount, date, &f.deal.id, text)?);
    Ok(())
}

/// Split a realised result between the reserve and P&L by hedge status.
fn realised_lines(cfg: &Config, f: &ForwardState, r: Decimal, amount: Decimal, date: Date, d: &mut Draft) -> R<()> {
    // Cost of hedging: the excluded element goes to its reserve, the hedging part on.
    let r = super::hedge_cost::realised(cfg, f, r, amount, date, d)?;
    if is_fair_value_hedge(f) {
        pl_lines(cfg, f, r, date, "Realised forward result", d)?;
        if f.hedge == HedgeStatus::Active {
            hedged_item_lines(cfg, f, -r, date, d)?;
        }
        return Ok(());
    }
    let to_reserve = match &f.hedge {
        HedgeStatus::Active => r,
        HedgeStatus::Frozen(frozen) => (*frozen - f.reserve_in).max(r.min(Decimal::ZERO)).min(r.max(Decimal::ZERO)),
        HedgeStatus::None | HedgeStatus::Ended => Decimal::ZERO,
    };
    reserve_line(cfg, f, to_reserve, date, "Realised result to hedge reserve", d)?;
    pl_lines(cfg, f, r - to_reserve, date, "Realised forward result", d)?;
    if !to_reserve.is_zero() {
        d.treasury.push(TrRecord { id: f.deal.id.clone(), event: TrEvent::HedgeRealised { amount: to_reserve } });
    }
    Ok(())
}

pub(crate) fn value(cfg: &Config, st: &State, x: &ForwardValue) -> R<Draft> {
    let f = state(st, &x.id)?;
    no_pending(f)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let lc = cfg.local_currency.clone();
    let deal = &f.deal;
    let open = f.open_amount();
    let fv = match (x.fair_value, x.market_rate) {
        (Some(v), _) => round_to(v, dl),
        (None, Some(m)) if deal.kind == DealKind::Forward => round_to(result(deal, open, m)?, dl),
        _ => return Err(invalid(format!("deal {}: valuation needs a market rate (forward) or a fair value", deal.id))),
    };
    let mut d = base(cfg, x.date, &lc, format!("Valuation of {} at {}", deal.id, x.date));
    let mut reserve = Decimal::ZERO;
    let (change, text) = if deal.kind == DealKind::Forward {
        // Derivative at fair value.
        let role = if fv >= Decimal::ZERO { Role::Asset } else { Role::Liability };
        if !fv.is_zero() {
            d.lines.push(line(cfg, &acct(cfg, &deal.product, role)?, &lc, fv, x.date, &deal.id, "Fair value of forward")?);
        }
        (fv, "Fair value change of forward")
    } else {
        if fv < Decimal::ZERO {
            return Err(invalid("an option bought has no negative fair value".into()));
        }
        let mtm = fv - deal.premium;
        if !mtm.is_zero() {
            d.lines.push(line(cfg, &acct(cfg, &deal.product, Role::Asset)?, &lc, mtm, x.date, &deal.id, "Fair value change of option")?);
        }
        (mtm, "Fair value change of option")
    };
    // Cost of hedging: the excluded element's change to its reserve; the rest is designated.
    let excluded = super::hedge_cost::excluded_change(cfg, f, x, fv)?;
    let sp = change - excluded.unwrap_or_default();
    if let Some(ex) = excluded {
        super::hedge_cost::reserve_line(cfg, f, ex, x.date, &mut d)?;
    }
    if f.hedge == HedgeStatus::Active && is_fair_value_hedge(f) {
        pl_lines(cfg, f, sp, x.date, text, &mut d)?;
        hedged_item_lines(cfg, f, x.hedged_change.map_or(-sp, |h| round_to(h, dl)), x.date, &mut d)?;
    } else {
        if f.hedge == HedgeStatus::Active {
            reserve = match x.hedged_change {
                None => sp,
                Some(h) => {
                    let lower = sp.abs().min(h.abs());
                    if sp < Decimal::ZERO {
                        -lower
                    } else {
                        lower
                    }
                }
            };
        }
        reserve_line(cfg, f, reserve, x.date, "Effective part of the hedge", &mut d)?;
        pl_lines(cfg, f, sp - reserve, x.date, text, &mut d)?;
    }
    d.reverse_on = Some(x.date.add_days(1));
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::ForwardValued { date: x.date, fair_value: fv, reserve } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

fn amount_of(f: &ForwardState, amount: Option<Decimal>) -> R<Decimal> {
    let open = f.open_amount();
    let a = amount.unwrap_or(open);
    positive(a, "amount")?;
    if a > open {
        return Err(invalid(format!("deal {}: {a} exceeds the open {open}", f.deal.id)));
    }
    if f.deal.kind != DealKind::Forward && a != open {
        return Err(invalid("an option is exercised or closed in full".into()));
    }
    Ok(a)
}

/// Premium of an option written off at exercise, close or lapse.
fn premium_off(cfg: &Config, f: &ForwardState, date: Date, d: &mut Draft) -> R<()> {
    if f.deal.kind == DealKind::Forward || f.deal.premium.is_zero() {
        return Ok(());
    }
    let lc = cfg.local_currency.clone();
    if super::hedge_cost::premium_in_hedge(f) {
        // Part of the hedge's realised change (TRY-086).
        d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Asset)?, &lc, -f.deal.premium, date, &f.deal.id, "Option premium derecognised")?);
        return Ok(());
    }
    d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Asset)?, &lc, -f.deal.premium, date, &f.deal.id, "Option premium expensed")?);
    pl_lines(cfg, f, -f.deal.premium, date, "Option premium expensed", d)
}

pub(crate) fn settle(cfg: &Config, st: &State, x: &ForwardSettle) -> R<Draft> {
    let f = state(st, &x.id)?;
    no_pending(f)?;
    let deal = &f.deal;
    positive(x.spot, "spot rate")?;
    account(cfg, &x.local_account)?;
    account(cfg, &x.foreign_account)?;
    let amt = amount_of(f, x.amount)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let lc = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &lc, format!("Settlement of {} ({} {})", deal.id, amt, deal.currency));
    let at_contract = round_to(mul(amt, deal.rate)?, dl);
    let at_spot = round_to(mul(amt, x.spot)?, dl);
    let df = decimals(cfg, &deal.currency)?;
    let mut foreign = line(cfg, &x.foreign_account, &lc, Decimal::ZERO, x.date, &deal.id, "Foreign currency delivered")?;
    foreign.currency = Some(deal.currency.clone());
    let (fdoc, flocal, ldoc) = match deal.side {
        Side::Sell => (-amt, -at_spot, at_contract),
        Side::Buy => (amt, at_spot, -at_contract),
    };
    foreign.doc = round_to(fdoc, df);
    foreign.local = flocal;
    foreign.group = crate::engine::translate(cfg, flocal, &lc, &cfg.group_currency, x.date)?;
    d.lines.push(foreign);
    d.lines.push(line(cfg, &x.local_account, &lc, ldoc, x.date, &deal.id, "Settlement at the contracted rate")?);
    let r = match deal.side {
        Side::Sell => at_contract - at_spot,
        Side::Buy => at_spot - at_contract,
    };
    // An option is exercised only in the money; the premium is expensed either way.
    if deal.kind != DealKind::Forward && r < Decimal::ZERO {
        return Err(invalid(format!("option {} is out of the money; let it lapse", deal.id)));
    }
    realised_lines(cfg, f, r, amt, x.date, &mut d)?;
    premium_off(cfg, f, x.date, &mut d)?;
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::ForwardSettled { date: x.date, amount: amt } });
    Ok(d)
}

pub(crate) fn close(cfg: &Config, st: &State, x: &ForwardClose) -> R<Draft> {
    let f = state(st, &x.id)?;
    no_pending(f)?;
    let deal = &f.deal;
    account(cfg, &x.bank)?;
    let amt = amount_of(f, x.amount)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let lc = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &lc, format!("Cancellation of {}", deal.id));
    let r = match (deal.kind, x.market_rate) {
        (DealKind::Forward, Some(m)) => round_to(result(deal, amt, m)?, dl),
        (DealKind::Forward, None) => return Err(invalid("cancelling a forward needs the market rate".into())),
        (_, Some(m)) => round_to(result(deal, amt, m)?.max(Decimal::ZERO), dl),
        (_, None) => Decimal::ZERO,
    };
    if !r.is_zero() {
        d.lines.push(line(cfg, &x.bank, &lc, r, x.date, &deal.id, "Cash settlement of the rate difference")?);
    }
    realised_lines(cfg, f, r, amt, x.date, &mut d)?;
    premium_off(cfg, f, x.date, &mut d)?;
    d.lines.extend(charge_lines(cfg, &deal.product, &x.charges, &x.bank, &lc, x.date, &deal.id)?);
    d.treasury.push(TrRecord { id: deal.id.clone(), event: TrEvent::ForwardSettled { date: x.date, amount: amt } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

pub(crate) fn reclass(cfg: &Config, st: &State, x: &HedgeReclass) -> R<Draft> {
    let i = st.treasury.get(&x.id)?;
    let f = i.forward.as_ref().ok_or_else(|| invalid(format!("{} is not a forward", x.id)))?;
    no_pending(f)?;
    if f.deal.hedge.is_none() {
        return Err(invalid(format!("{} is not a hedge", x.id)));
    }
    if is_fair_value_hedge(f) {
        // Basis adjustment: the hedged-item balance moves into the recognised asset or
        // liability (or revenue / cost when the commitment is met through P&L).
        let item = acct(cfg, &f.deal.product, Role::HedgedItem)?;
        let amount = x.amount.unwrap_or_else(|| balance(st, &item, &x.id).1);
        if amount.is_zero() {
            return Err(invalid(format!("{}: nothing to transfer", x.id)));
        }
        let target = x.account.as_deref().ok_or_else(|| invalid("the hedged-item adjustment needs the account of the recognised item".into()))?;
        account(cfg, target)?;
        let lc = cfg.local_currency.clone();
        let text = "Hedged-item adjustment into the recognised item";
        let mut d = base(cfg, x.date, &lc, format!("Fair-value hedge adjustment of {} transferred", x.id));
        d.lines.push(line(cfg, &item, &lc, -amount, x.date, &x.id, text)?);
        d.lines.push(line(cfg, target, &lc, amount, x.date, &x.id, text)?);
        d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::HedgeReclassified { date: x.date, amount } });
        return Ok(d);
    }
    let amount = x.amount.unwrap_or_else(|| f.reserve());
    if amount.is_zero() {
        return Err(invalid(format!("{}: nothing to reclassify", x.id)));
    }
    let lc = cfg.local_currency.clone();
    let target = match &x.account {
        Some(a) => {
            account(cfg, a)?;
            a.clone()
        }
        None => acct(cfg, &f.deal.product, Role::Reclass)?,
    };
    let mut d = base(cfg, x.date, &lc, format!("Hedge reserve of {} reclassified", x.id));
    d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Reserve)?, &lc, amount, x.date, &x.id, "Hedge reserve reclassified")?);
    d.lines.push(line(cfg, &target, &lc, -amount, x.date, &x.id, "Hedge reserve reclassified")?);
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::HedgeReclassified { date: x.date, amount } });
    Ok(d)
}

pub(crate) fn dedesignate(cfg: &Config, st: &State, x: &Dedesignate) -> R<Draft> {
    let i = st.treasury.get(&x.id)?;
    let f = i.forward.as_ref().ok_or_else(|| invalid(format!("{} is not a forward", x.id)))?;
    if f.hedge != HedgeStatus::Active {
        return Err(invalid(format!("{} is not an active hedge", x.id)));
    }
    let lc = cfg.local_currency.clone();
    let frozen = x.reserve.or_else(|| f.pending.last().map(|p| p.3)).unwrap_or(Decimal::ZERO) + f.reserve_in;
    let rec = TrRecord { id: x.id.clone(), event: TrEvent::HedgeDedesignated { date: x.date, expected: x.expected, frozen } };
    // Cost of hedging: the reserve goes to profit or loss when the hedge ends (TRY-084).
    let mut cost = base(cfg, x.date, &lc, format!("Hedge {} de-designated", x.id));
    if super::hedge_cost::applies(f) {
        no_pending(f)?;
        super::hedge_cost::clear(cfg, st, f, x.date, &mut cost)?;
    }
    if !cost.lines.is_empty() && (x.expected || is_fair_value_hedge(f)) {
        cost.treasury.push(rec);
        return Ok(cost);
    }
    if x.expected || is_fair_value_hedge(f) {
        return Ok(record_only(cfg, x.date, &lc, format!("Hedge {} de-designated", x.id), rec));
    }
    no_pending(f)?;
    let mut d = base(cfg, x.date, &lc, format!("Hedge {} discontinued: forecast no longer expected", x.id));
    d.lines.append(&mut cost.lines);
    let amount = f.reserve();
    if !amount.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Reserve)?, &lc, amount, x.date, &x.id, "Hedge reserve reclassified")?);
        d.lines.push(line(cfg, &acct(cfg, &f.deal.product, Role::Reclass)?, &lc, -amount, x.date, &x.id, "Hedge reserve reclassified")?);
        d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::HedgeReclassified { date: x.date, amount } });
    } else if d.lines.is_empty() {
        d.event = true;
    }
    d.treasury.push(rec);
    Ok(d)
}

/// Foreign-currency exposure per currency at a date (TRY-060): open receivables and payables
/// (document currency), forwards sold and bought still open, and the net open position.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposureRow {
    pub currency: String,
    pub receivables: Decimal,
    pub payables: Decimal,
    pub sold_forward: Decimal,
    pub bought_forward: Decimal,
    /// Receivables - payables - sold + bought (positive: long the currency).
    pub net_open: Decimal,
}

pub fn fx_exposure(cfg: &Config, st: &State, date: Date) -> Vec<ExposureRow> {
    let mut rows: BTreeMap<String, ExposureRow> = BTreeMap::new();
    for it in &st.open {
        let Some(d) = st.documents.get(&it.document) else { continue };
        if d.date > date {
            continue;
        }
        let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
        let cur = d.line_currency(l).to_string();
        if cur == cfg.local_currency {
            continue;
        }
        let kind = cfg.accounts.get(&l.account).map(|a| a.kind);
        let r = rows.entry(cur.clone()).or_insert_with(|| ExposureRow { currency: cur.clone(), ..Default::default() });
        match kind {
            Some(AccountKind::Customer) => r.receivables += l.doc,
            Some(AccountKind::Vendor) => r.payables -= l.doc,
            _ => {}
        }
    }
    for i in st.treasury.instruments.values() {
        let Some(f) = &i.forward else { continue };
        if f.deal.deal_date > date || f.closed_on.is_some_and(|c| c <= date) {
            continue;
        }
        let cur = f.deal.currency.clone();
        let r = rows.entry(cur.clone()).or_insert_with(|| ExposureRow { currency: cur.clone(), ..Default::default() });
        match f.deal.side {
            Side::Sell => r.sold_forward += f.open_amount(),
            Side::Buy => r.bought_forward += f.open_amount(),
        }
    }
    let mut out: Vec<ExposureRow> = rows.into_values().collect();
    for r in &mut out {
        r.net_open = r.receivables - r.payables - r.sold_forward + r.bought_forward;
    }
    out
}
