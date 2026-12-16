//! Securities held as investments (TRY-083): bonds, debentures and other debt securities at
//! amortised cost, at fair value through other comprehensive income (FVOCI, recycled to profit
//! or loss on sale) or at fair value through profit or loss (FVTPL); equity investments at
//! FVOCI (not recycled: the reserve moves to retained earnings on sale) or at FVTPL.
//!
//! A holding is an instrument of a product of kind `Security`, in any currency. Debt securities
//! are held per lot (one purchase, one effective rate); equity holdings may be topped up (moving
//! average cost). Account roles: `Principal` holds the clean amortised cost (debt at amortised
//! cost or FVOCI) or the cost (FVTPL debt, equity); `Accrued` the coupon accrued and coupons due;
//! `Asset` the fair-value adjustment; `Allowance` the expected-credit-loss allowance (a
//! contra-asset account for amortised cost, an account in other comprehensive income for
//! FVOCI); `Reserve` the fair-value reserve (OCI); `Interest` the interest income; `Dividend`
//! the dividend income (fallback `Interest`); `Impairment` the impairment loss; `Gain` / `Loss`
//! fair-value and disposal results; `Reclass` the reserve recycled on sale (fallback gain or
//! loss); `Retained` retained earnings (equity at FVOCI); `Exchange` exchange differences
//! (fallback realised, then gain or loss); `Withholding` tax deducted from coupons and
//! dividends; `Charges` transaction costs expensed.
//!
//! Effective interest (debt at amortised cost and FVOCI): one monthly rate on the treasury grid
//! (`math`, anchored on the coupon anchor) discounts the coupons and the redemption to the price
//! paid including accrued interest and transaction costs. At any date the amortised cost is the
//! present value of the flows still to come at that rate plus the coupons due and not yet
//! received; the coupon accrued since the last coupon date (days of the coupon period, pro
//! rata) is kept on the accrued account and the rest is the clean amortised cost. Every event
//! first brings both to its date; the change is interest income at the effective rate (premium
//! or discount amortised). FVTPL debt accrues the coupon only; its premium or discount is part
//! of the fair-value change.
//!
//! Foreign currency: debt securities are monetary items; a valuation or a sale
//! brings their amortised cost, accrued interest and (amortised cost) allowance to the day's
//! rate with the difference in profit or loss, and the fair-value adjustment is measured at the
//! day's rate against the reserve or profit or loss. Equity securities are non-monetary: the
//! cost stays at the purchase rate and the whole change of the fair value in company currency
//! (price and rate) goes to the reserve (FVOCI) or profit or loss (FVTPL). Valuations are not
//! reversed (the carrying amount is the fair value).
//!
//! Credit risk (TRY-085): a valuation sets the loss allowance of a debt security at amortised
//! cost or FVOCI either as an amount or calculated from exposure at default x probability of
//! default x loss given default, with the 12-month probability in stage 1 and the lifetime
//! probability in stages 2 and 3; it may transfer the holding between the stages. While a
//! holding is credit-impaired (stage 3) interest income is the effective rate on the net
//! carrying amount: the gross carrying amount keeps accruing at the effective rate and the
//! part of that interest which falls on the loss allowance is not recognised (it is added to
//! the allowance).

use super::*;
use crate::engine::{div, mul};
use crate::treasury::math;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityClass {
    Debt,
    Equity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Measurement {
    AmortisedCost,
    /// Fair value through other comprehensive income: debt recycled on sale; equity (designated
    /// at purchase) never recycled.
    Fvoci,
    Fvtpl,
}

/// Coupon terms of a debt security.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebtTerms {
    /// Coupon, % per year of the face value (0: zero-coupon or deep-discount security).
    #[serde(default)]
    pub coupon_pct: Decimal,
    /// Months between coupon dates.
    pub coupon_months: u32,
    /// A coupon date on or before the purchase (issue date or an earlier coupon date); coupons
    /// fall every `coupon_months` months from it (same day, clamped to the month end).
    pub coupon_anchor: Date,
    /// Redemption at the face value, on a coupon date.
    pub maturity: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityBuy {
    /// Holding (instrument id): one per lot for debt, per security for equity.
    pub id: String,
    pub product: String,
    pub currency: String,
    pub class: SecurityClass,
    pub measurement: Measurement,
    #[serde(default)]
    pub debt: Option<DebtTerms>,
    pub date: Date,
    /// Face value bought (debt) or number of units (equity).
    pub quantity: Decimal,
    /// Price in the security's currency: per 100 of face value, clean (debt), per unit (equity).
    pub price: Decimal,
    /// Accrued interest paid to the seller (debt); default: the coupon accrued since the last
    /// coupon date.
    #[serde(default)]
    pub accrued: Option<Decimal>,
    /// Account paid from (in the security's currency or company currency).
    pub bank: String,
    /// Transaction costs in the security's currency: part of the carrying amount, expensed at
    /// FVTPL.
    #[serde(default)]
    pub costs: Decimal,
}

/// Credit-risk stage of a debt security for expected credit losses (TRY-085).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreditStage {
    /// Stage 1: no significant increase in credit risk since purchase; 12-month expected
    /// credit losses.
    #[default]
    TwelveMonth,
    /// Stage 2: significant increase in credit risk; lifetime expected credit losses.
    Lifetime,
    /// Stage 3: credit-impaired; lifetime expected credit losses and interest on the net
    /// carrying amount.
    CreditImpaired,
}

/// Inputs of the calculated loss allowance: exposure at default x probability of default x
/// loss given default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditRisk {
    /// Probability of default in the next 12 months, %.
    pub pd_12m_pct: Decimal,
    /// Probability of default over the remaining life, % (stages 2 and 3).
    #[serde(default)]
    pub pd_lifetime_pct: Option<Decimal>,
    /// Loss given default, % of the exposure.
    pub lgd_pct: Decimal,
    /// Exposure at default, security currency; default: the gross carrying amount (amortised
    /// cost and accrued interest) at the date.
    #[serde(default)]
    pub ead: Option<Decimal>,
}

/// Key-date valuation: interest to the date, exchange rate, expected credit loss, fair value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityValue {
    pub id: String,
    pub date: Date,
    /// Clean price of the day (per 100 of face value for debt, per unit for equity); needed for
    /// FVOCI and FVTPL.
    #[serde(default)]
    pub price: Option<Decimal>,
    /// Loss allowance for expected credit losses at the date (12-month or lifetime, measured
    /// outside), security currency; debt at amortised cost or FVOCI.
    #[serde(default)]
    pub allowance: Option<Decimal>,
    /// Transfer to this credit-risk stage at the date (debt at amortised cost or FVOCI); the
    /// interest up to the date follows the stage before.
    #[serde(default)]
    pub stage: Option<CreditStage>,
    /// Loss allowance calculated from these inputs for the stage (instead of `allowance`).
    #[serde(default)]
    pub credit: Option<CreditRisk>,
}

/// The coupon due on the earliest unpaid coupon date up to `date`, received on `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCoupon {
    pub id: String,
    pub date: Date,
    pub bank: String,
    /// Tax deducted at source by the issuer (security currency), booked as receivable.
    #[serde(default)]
    pub withheld: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDividend {
    pub id: String,
    pub date: Date,
    /// Gross dividend, security currency.
    pub amount: Decimal,
    pub bank: String,
    #[serde(default)]
    pub withheld: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecuritySell {
    pub id: String,
    pub date: Date,
    /// Face value (debt) or units (equity) sold; at maturity the whole face value is redeemed
    /// at a price of 100.
    pub quantity: Decimal,
    /// Clean price, as for the purchase.
    pub price: Decimal,
    /// Accrued interest received (debt); default: the share of the accrued interest held.
    #[serde(default)]
    pub accrued: Option<Decimal>,
    pub bank: String,
    /// Brokerage and other costs of the sale, security currency, expensed.
    #[serde(default)]
    pub charges: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityState {
    /// The first purchase: class, measurement and terms of the holding.
    pub buy: SecurityBuy,
    /// Face value or units held.
    pub held: Decimal,
    /// Effective rate per month (debt at amortised cost or FVOCI).
    pub eir: Option<Decimal>,
    /// Coupon dates whose coupon was received.
    pub received: Vec<Date>,
    /// Date of the latest event (later events may not be dated before it).
    pub last: Date,
    pub closed_on: Option<Date>,
    /// Credit-risk stage (TRY-085).
    pub stage: CreditStage,
}

impl SecurityState {
    fn debt(&self) -> Option<&DebtTerms> {
        self.buy.debt.as_ref()
    }
}

pub(crate) fn fold(s: &mut Option<SecurityState>, e: &TrEvent) {
    match e {
        TrEvent::SecurityBought { buy, eir } => match s {
            Some(x) => {
                x.held += buy.quantity;
                x.last = buy.date;
            }
            None => {
                *s = Some(SecurityState {
                    buy: (**buy).clone(),
                    held: buy.quantity,
                    eir: *eir,
                    received: Vec::new(),
                    last: buy.date,
                    closed_on: None,
                    stage: CreditStage::TwelveMonth,
                })
            }
        },
        TrEvent::SecurityCouponReceived { coupon, date } => {
            if let Some(x) = s {
                x.received.push(*coupon);
                x.last = *date;
            }
        }
        TrEvent::SecurityMeasured { date } => {
            if let Some(x) = s {
                x.last = *date;
            }
        }
        TrEvent::SecurityStaged { date, stage } => {
            if let Some(x) = s {
                x.stage = *stage;
                x.last = *date;
            }
        }
        TrEvent::SecuritySold { date, quantity } => {
            if let Some(x) = s {
                x.held -= *quantity;
                x.last = *date;
                if x.held.is_zero() {
                    x.closed_on = Some(*date);
                }
            }
        }
        _ => {}
    }
}

fn state<'a>(st: &'a State, id: &str) -> R<&'a SecurityState> {
    st.treasury.open(id, Kind::Security)?.security.as_ref().ok_or_else(|| invalid(format!("holding {id} holds nothing")))
}

fn not_before(s: &SecurityState, date: Date) -> R<()> {
    if date < s.last {
        return Err(invalid(format!("holding {} has an event on {} already", s.buy.id, s.last)));
    }
    Ok(())
}

// ---------------------------------------------------------------- coupon schedule

/// Coupon of one period on `face` (rounded to the currency).
fn coupon(t: &DebtTerms, face: Decimal, dd: u32) -> R<Decimal> {
    Ok(round_to(div(mul(mul(face, t.coupon_pct)?, Decimal::from(t.coupon_months))?, Decimal::from(1200))?, dd))
}

/// Coupon dates after the anchor up to the maturity.
fn coupon_dates(t: &DebtTerms) -> Vec<Date> {
    let mut out = Vec::new();
    let mut k = 1i64;
    loop {
        let p = math::point(t.coupon_anchor, k, t.coupon_months);
        if p > t.maturity || k > i64::from(math::MAX_PERIODS) {
            break;
        }
        out.push(p);
        k += 1;
    }
    out
}

/// Coupons and redemption on `face` after `t`.
fn flows_after(terms: &DebtTerms, face: Decimal, t: Date, dd: u32) -> R<Vec<(Date, Decimal)>> {
    let c = coupon(terms, face, dd)?;
    let mut out = Vec::new();
    for d in coupon_dates(terms).into_iter().filter(|d| *d > t) {
        let mut cf = c;
        if d == terms.maturity {
            cf = math::add(cf, face)?;
        }
        out.push((d, cf));
    }
    Ok(out)
}

/// Coupon accrued in the current coupon period at `t` (none at or after the maturity).
fn accrued_now(terms: &DebtTerms, face: Decimal, t: Date, dd: u32) -> R<Decimal> {
    if t >= terms.maturity || t < terms.coupon_anchor {
        return Ok(Decimal::ZERO);
    }
    let (_, f) = math::position(terms.coupon_anchor, t, terms.coupon_months)?;
    Ok(round_to(mul(coupon(terms, face, dd)?, f)?, dd))
}

/// Coupon dates in (bought, t] not yet received.
fn due_dates(s: &SecurityState, terms: &DebtTerms, t: Date) -> Vec<Date> {
    coupon_dates(terms).into_iter().filter(|d| *d > s.buy.date && *d <= t && !s.received.contains(d)).collect()
}

/// Targets at `t`: (clean amortised cost or cost, accrued interest and coupons due).
fn targets(cfg: &Config, st: &State, s: &SecurityState, terms: &DebtTerms, t: Date, d: &Draft) -> R<(Decimal, Decimal)> {
    let dd = decimals(cfg, &s.buy.currency)?;
    let now = accrued_now(terms, s.held, t, dd)?;
    let due = math::sum(due_dates(s, terms, t).iter().map(|_| coupon(terms, s.held, dd)).collect::<R<Vec<_>>>()?)?;
    let accrued = math::add(now, due)?;
    let principal = match s.eir {
        Some(e) => {
            let pv = round_to(math::present_value(terms.coupon_anchor, t, 1, e, &flows_after(terms, s.held, t, dd)?)?, dd);
            let redemption = if t >= terms.maturity { s.held } else { Decimal::ZERO };
            math::add(math::sub(pv, now)?, redemption)?
        }
        // FVTPL: the cost stays; the coupon accrues.
        None => balance_with(st, &d.lines, &acct(cfg, &s.buy.product, Role::Principal)?, &s.buy.id).0,
    };
    Ok((principal, accrued))
}

// ---------------------------------------------------------------- line helpers

/// A line whose amounts in all three currencies balance the lines from `from` on.
#[allow(clippy::too_many_arguments)]
fn balancing(cfg: &Config, d: &Draft, from: usize, account: &str, cur: &str, date: Date, id: &str, text: &str) -> R<Line> {
    let rest = d.lines.get(from..).unwrap_or_default();
    let (sd, sl, sg) = rest.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let mut l = line(cfg, account, cur, -sd, date, id, text)?;
    (l.local, l.group) = (-sl, -sg);
    Ok(l)
}

/// A line with given amounts in all three currencies.
#[allow(clippy::too_many_arguments)]
fn line3(cfg: &Config, account: &str, cur: &str, amounts: (Decimal, Decimal, Decimal), date: Date, id: &str, text: &str) -> R<Line> {
    let mut l = line(cfg, account, cur, amounts.0, date, id, text)?;
    (l.local, l.group) = (amounts.1, amounts.2);
    Ok(l)
}

/// Gain role for a credit (negative) amount, loss role for a debit.
fn pl_role(amount: Decimal) -> Role {
    if amount <= Decimal::ZERO {
        Role::Gain
    } else {
        Role::Loss
    }
}

fn exchange_account(cfg: &Config, product_name: &str, amount: Decimal) -> R<String> {
    acct(cfg, product_name, Role::Exchange).or_else(|_| acct(cfg, product_name, Role::Realised)).or_else(|_| acct(cfg, product_name, pl_role(amount)))
}

/// In a foreign-currency document the company- and group-currency rest of lines at book
/// values is an exchange difference.
fn settle_exchange(cfg: &Config, s: &SecurityState, d: &mut Draft, date: Date) -> R<()> {
    if s.buy.currency == cfg.local_currency {
        return Ok(());
    }
    let sl: Decimal = d.lines.iter().map(|l| l.local).sum();
    let sg: Decimal = d.lines.iter().map(|l| l.group).sum();
    if sl.is_zero() && sg.is_zero() {
        return Ok(());
    }
    let acc = exchange_account(cfg, &s.buy.product, -sl)?;
    d.lines.push(line3(cfg, &acc, &s.buy.currency, (Decimal::ZERO, -sl, -sg), date, &s.buy.id, "Exchange difference")?);
    Ok(())
}

/// Share `f` of an account's balance for the holding (all of it when `f` is one), negated.
#[allow(clippy::too_many_arguments)]
fn share_off(cfg: &Config, st: &State, d: &Draft, account: &str, s: &SecurityState, f: Decimal, date: Date, text: &str) -> R<Option<Line>> {
    let (bd, bl, bg) = balance_with(st, &d.lines, account, &s.buy.id);
    if bd.is_zero() && bl.is_zero() && bg.is_zero() {
        return Ok(None);
    }
    let amounts = if f == Decimal::ONE {
        (-bd, -bl, -bg)
    } else {
        let dd = decimals(cfg, &s.buy.currency)?;
        let dl = decimals(cfg, &cfg.local_currency)?;
        let dg = decimals(cfg, &cfg.group_currency)?;
        (-round_to(mul(bd, f)?, dd), -round_to(mul(bl, f)?, dl), -round_to(mul(bg, f)?, dg))
    };
    if s.buy.currency == cfg.local_currency {
        // Company currency: the group amount at the day's rate, like every other line of the
        // document.
        let mut l = line(cfg, account, &s.buy.currency, amounts.0, date, &s.buy.id, text)?;
        l.local = amounts.1;
        l.group = to_group(cfg, &cfg.rate_type, l.doc, l.local, &s.buy.currency, date)?;
        return Ok(Some(l));
    }
    Ok(Some(line3(cfg, account, &s.buy.currency, amounts, date, &s.buy.id, text)?))
}

// ---------------------------------------------------------------- steps

/// Interest to `date` (debt): clean amortised cost (or cost) and accrued interest brought to
/// their targets, the change to interest income.
fn measure(cfg: &Config, st: &State, s: &SecurityState, date: Date, d: &mut Draft) -> R<()> {
    let Some(terms) = s.debt() else { return Ok(()) };
    let (p, a) = targets(cfg, st, s, terms, date, d)?;
    let cur = s.buy.currency.clone();
    let id = s.buy.id.clone();
    let principal = acct(cfg, &s.buy.product, Role::Principal)?;
    let accrued = acct(cfg, &s.buy.product, Role::Accrued)?;
    let dp = p - balance_with(st, &d.lines, &principal, &id).0;
    let da = a - balance_with(st, &d.lines, &accrued, &id).0;
    if dp.is_zero() && da.is_zero() {
        return Ok(());
    }
    let from = d.lines.len();
    if !dp.is_zero() {
        d.lines.push(line(cfg, &principal, &cur, dp, date, &id, "Premium or discount amortised (effective interest)")?);
    }
    if !da.is_zero() {
        d.lines.push(line(cfg, &accrued, &cur, da, date, &id, "Coupon accrued")?);
    }
    let interest = acct(cfg, &s.buy.product, Role::Interest)?;
    let income = balancing(cfg, d, from, &interest, &cur, date, &id, "Interest income (effective interest)")?;
    d.lines.push(income);
    // Credit-impaired: the interest on the loss allowance is not recognised (TRY-085).
    if s.stage == CreditStage::CreditImpaired {
        if let Ok(allowance) = acct(cfg, &s.buy.product, Role::Allowance) {
            let held = -balance_with(st, d.lines.get(..from).unwrap_or_default(), &allowance, &id).0;
            let gross = math::add(
                balance_with(st, d.lines.get(..from).unwrap_or_default(), &principal, &id).0,
                balance_with(st, d.lines.get(..from).unwrap_or_default(), &accrued, &id).0,
            )?;
            if held > Decimal::ZERO && gross > Decimal::ZERO {
                let dd = decimals(cfg, &cur)?;
                let suspended = round_to(div(mul(math::add(dp, da)?, held)?, gross)?, dd);
                if !suspended.is_zero() {
                    let text = "Interest on the loss allowance not recognised (credit-impaired)";
                    let from = d.lines.len();
                    d.lines.push(line(cfg, &allowance, &cur, -suspended, date, &id, text)?);
                    let l = balancing(cfg, d, from, &interest, &cur, date, &id, text)?;
                    d.lines.push(l);
                }
            }
        }
    }
    Ok(())
}

/// Monetary balances of a foreign-currency debt security at the day's rate.
fn revalue_monetary(cfg: &Config, st: &State, s: &SecurityState, date: Date, d: &mut Draft) -> R<()> {
    if s.debt().is_none() || s.buy.currency == cfg.local_currency {
        return Ok(());
    }
    let product_name = s.buy.product.clone();
    let mut accounts = vec![acct(cfg, &product_name, Role::Principal)?, acct(cfg, &product_name, Role::Accrued)?];
    if s.buy.measurement == Measurement::AmortisedCost {
        if let Ok(a) = acct(cfg, &product_name, Role::Allowance) {
            accounts.push(a);
        }
    }
    accounts.sort();
    accounts.dedup();
    let cur = s.buy.currency.clone();
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    let from = d.lines.len();
    for a in &accounts {
        let (bd, bl, bg) = balance_with(st, &d.lines, a, &s.buy.id);
        let tl = round_to(translate(cfg, bd, &cur, &cfg.local_currency, date)?, dl);
        let tg = round_to(to_group(cfg, &cfg.rate_type, bd, tl, &cur, date)?, dg);
        if tl == bl && tg == bg {
            continue;
        }
        d.lines.push(line3(cfg, a, &cur, (Decimal::ZERO, tl - bl, tg - bg), date, &s.buy.id, "Valuation at the day's rate")?);
    }
    if d.lines.len() > from {
        let sl: Decimal = d.lines.get(from..).unwrap_or_default().iter().map(|l| l.local).sum();
        let acc = exchange_account(cfg, &product_name, -sl)?;
        let l = balancing(cfg, d, from, &acc, &cur, date, &s.buy.id, "Unrealised exchange difference")?;
        d.lines.push(l);
    }
    Ok(())
}

/// Expected-credit-loss allowance brought to `allowance` (positive) against the impairment loss.
fn impair(cfg: &Config, st: &State, s: &SecurityState, allowance: Decimal, date: Date, d: &mut Draft) -> R<()> {
    if s.debt().is_none() || s.buy.measurement == Measurement::Fvtpl {
        return Err(invalid(format!("holding {}: a loss allowance is for debt at amortised cost or FVOCI", s.buy.id)));
    }
    if allowance < Decimal::ZERO {
        return Err(invalid("a loss allowance must not be negative".into()));
    }
    bounded(&[allowance])?;
    let acc = acct(cfg, &s.buy.product, Role::Allowance)?;
    let delta = -allowance - balance_with(st, &d.lines, &acc, &s.buy.id).0;
    if delta.is_zero() {
        return Ok(());
    }
    let from = d.lines.len();
    let text = "Expected credit loss";
    d.lines.push(line(cfg, &acc, &s.buy.currency, delta, date, &s.buy.id, text)?);
    let l = balancing(cfg, d, from, &acct(cfg, &s.buy.product, Role::Impairment)?, &s.buy.currency, date, &s.buy.id, text)?;
    d.lines.push(l);
    Ok(())
}

/// Loss allowance calculated from the credit-risk inputs for `stage` (security currency).
fn calculated_allowance(cfg: &Config, st: &State, s: &SecurityState, stage: CreditStage, c: &CreditRisk, d: &Draft) -> R<Decimal> {
    for x in [Some(c.pd_12m_pct), c.pd_lifetime_pct, Some(c.lgd_pct)].into_iter().flatten() {
        if x < Decimal::ZERO || x > Decimal::ONE_HUNDRED {
            return Err(invalid("probabilities and loss given default are 0 to 100 %".into()));
        }
    }
    let pd = match stage {
        CreditStage::TwelveMonth => c.pd_12m_pct,
        _ => c.pd_lifetime_pct.ok_or_else(|| invalid(format!("holding {}: stages 2 and 3 need the lifetime probability of default", s.buy.id)))?,
    };
    let ead = match c.ead {
        Some(e) => {
            bounded(&[e])?;
            if e < Decimal::ZERO {
                return Err(invalid("exposure at default must not be negative".into()));
            }
            e
        }
        None => {
            let p = balance_with(st, &d.lines, &acct(cfg, &s.buy.product, Role::Principal)?, &s.buy.id).0;
            let a = balance_with(st, &d.lines, &acct(cfg, &s.buy.product, Role::Accrued)?, &s.buy.id).0;
            math::add(p, a)?.max(Decimal::ZERO)
        }
    };
    let v = div(mul(mul(ead, pd)?, c.lgd_pct)?, Decimal::from(10_000))?;
    Ok(round_to(v, decimals(cfg, &s.buy.currency)?))
}

/// Fair value of the holding at a price (rounded, security currency).
fn fair_value(cfg: &Config, s: &SecurityState, quantity: Decimal, price: Decimal) -> R<Decimal> {
    let dd = decimals(cfg, &s.buy.currency)?;
    let v = mul(quantity, price)?;
    Ok(round_to(if s.debt().is_some() { div(v, Decimal::ONE_HUNDRED)? } else { v }, dd))
}

/// Fair-value adjustment brought to fair value less the amortised cost or cost (all three
/// currencies at the day's rate), against the reserve (FVOCI) or profit or loss (FVTPL).
fn to_fair_value(cfg: &Config, st: &State, s: &SecurityState, price: Decimal, date: Date, d: &mut Draft) -> R<()> {
    if s.buy.measurement == Measurement::AmortisedCost {
        return Ok(());
    }
    let cur = s.buy.currency.clone();
    let id = s.buy.id.clone();
    let fv = fair_value(cfg, s, s.held, price)?;
    let fl = round_to(translate(cfg, fv, &cur, &cfg.local_currency, date)?, decimals(cfg, &cfg.local_currency)?);
    let fg = round_to(to_group(cfg, &cfg.rate_type, fv, fl, &cur, date)?, decimals(cfg, &cfg.group_currency)?);
    let (pd, pl, pg) = balance_with(st, &d.lines, &acct(cfg, &s.buy.product, Role::Principal)?, &id);
    let asset = acct(cfg, &s.buy.product, Role::Asset)?;
    let (ad, al, ag) = balance_with(st, &d.lines, &asset, &id);
    let delta = (fv - pd - ad, fl - pl - al, fg - pg - ag);
    if delta.0.is_zero() && delta.1.is_zero() && delta.2.is_zero() {
        return Ok(());
    }
    let text = format!("Fair value of {id} at {price}");
    d.lines.push(line3(cfg, &asset, &cur, delta, date, &id, &text)?);
    let offset = match s.buy.measurement {
        Measurement::Fvoci => acct(cfg, &s.buy.product, Role::Reserve)?,
        _ => acct(cfg, &s.buy.product, pl_role(-delta.1))?,
    };
    d.lines.push(line3(cfg, &offset, &cur, (-delta.0, -delta.1, -delta.2), date, &id, &text)?);
    Ok(())
}

// ---------------------------------------------------------------- requests

fn check_accounts(cfg: &Config, b: &SecurityBuy) -> R<()> {
    let principal = acct(cfg, &b.product, Role::Principal)?;
    if b.class == SecurityClass::Debt {
        acct(cfg, &b.product, Role::Accrued)?;
        acct(cfg, &b.product, Role::Interest)?;
    }
    if b.measurement != Measurement::AmortisedCost {
        let asset = acct(cfg, &b.product, Role::Asset)?;
        if asset == principal {
            return Err(invalid(format!("product {}: the fair-value adjustment needs its own account", b.product)));
        }
    }
    if b.measurement == Measurement::Fvoci {
        acct(cfg, &b.product, Role::Reserve)?;
    }
    if let Ok(a) = acct(cfg, &b.product, Role::Allowance) {
        if a == principal {
            return Err(invalid(format!("product {}: the loss allowance needs its own account", b.product)));
        }
    }
    Ok(())
}

pub(crate) fn buy(cfg: &Config, st: &State, b: &SecurityBuy) -> R<Draft> {
    product(cfg, &b.product, Kind::Security)?;
    let dd = decimals(cfg, &b.currency)?;
    account(cfg, &b.bank)?;
    bounded(&[b.quantity, b.price, b.costs, b.accrued.unwrap_or_default()])?;
    positive(b.quantity, "quantity")?;
    positive(b.price, "price")?;
    if b.costs < Decimal::ZERO || b.accrued.is_some_and(|a| a < Decimal::ZERO) {
        return Err(invalid("costs and accrued interest must not be negative".into()));
    }
    match (b.class, &b.debt) {
        (SecurityClass::Equity, None) if b.measurement != Measurement::AmortisedCost => {}
        (SecurityClass::Equity, _) => return Err(invalid("equity is measured at fair value and has no coupon terms".into())),
        (SecurityClass::Debt, None) => return Err(invalid("a debt security needs its coupon terms".into())),
        (SecurityClass::Debt, Some(t)) => {
            rates(&[t.coupon_pct])?;
            if t.coupon_months == 0 || t.coupon_months > 12 || !t.coupon_anchor.valid() || !t.maturity.valid() {
                return Err(invalid("coupon period must be 1 to 12 months".into()));
            }
            if b.date < t.coupon_anchor || b.date >= t.maturity {
                return Err(invalid(format!("holding {}: bought outside its coupon anchor and maturity", b.id)));
            }
            let months = (i64::from(t.maturity.y) - i64::from(t.coupon_anchor.y)) * 12 + i64::from(t.maturity.m) - i64::from(t.coupon_anchor.m);
            if months > i64::from(math::MAX_PERIODS) {
                return Err(invalid(format!("holding {}: term above {} months", b.id, math::MAX_PERIODS)));
            }
            if !math::position(t.coupon_anchor, t.maturity, t.coupon_months)?.1.is_zero() {
                return Err(invalid(format!("holding {}: the maturity is not a coupon date", b.id)));
            }
            if b.accrued.is_some() && t.coupon_pct.is_zero() {
                return Err(invalid("a zero-coupon security has no accrued interest".into()));
            }
        }
    }
    if b.class == SecurityClass::Equity && b.accrued.is_some() {
        return Err(invalid("equity has no accrued interest".into()));
    }
    check_accounts(cfg, b)?;
    if st.treasury.instruments.contains_key(&b.id) {
        // Equity holdings are topped up at moving average cost; debt is held per lot.
        let s = state(st, &b.id)?;
        let i = st.treasury.get(&b.id)?;
        if s.buy.class != SecurityClass::Equity || b.class != SecurityClass::Equity {
            return Err(invalid(format!("holding {} exists; a further debt lot needs its own id", b.id)));
        }
        if i.product != b.product || s.buy.currency != b.currency || s.buy.measurement != b.measurement {
            return Err(invalid(format!("holding {} is held under another product, currency or measurement", b.id)));
        }
        not_before(s, b.date)?;
    } else {
        new_id(st, &b.id)?;
    }
    let price_total =
        round_to(if b.class == SecurityClass::Debt { div(mul(b.quantity, b.price)?, Decimal::ONE_HUNDRED)? } else { mul(b.quantity, b.price)? }, dd);
    let accrued = match (&b.debt, b.accrued) {
        (Some(_), Some(a)) => round_to(a, dd),
        (Some(t), None) => accrued_now(t, b.quantity, b.date, dd)?,
        (None, _) => Decimal::ZERO,
    };
    let capitalised = if b.measurement == Measurement::Fvtpl { Decimal::ZERO } else { round_to(b.costs, dd) };
    let eir = match (&b.debt, b.measurement) {
        (Some(t), Measurement::AmortisedCost | Measurement::Fvoci) => {
            let value = math::sum([price_total, capitalised, accrued])?;
            Some(math::solve_rate(t.coupon_anchor, b.date, 1, value, &flows_after(t, b.quantity, b.date, dd)?)?)
        }
        _ => None,
    };
    let cur = b.currency.clone();
    let mut d = base(cfg, b.date, &cur, format!("Purchase of {} {}", b.quantity, b.id));
    let text = format!("Security bought {}", b.id);
    d.lines.push(line(cfg, &acct(cfg, &b.product, Role::Principal)?, &cur, price_total + capitalised, b.date, &b.id, &text)?);
    if !accrued.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &b.product, Role::Accrued)?, &cur, accrued, b.date, &b.id, "Accrued interest bought")?);
    }
    let expensed = round_to(b.costs, dd) - capitalised;
    if !expensed.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &b.product, Role::Charges)?, &cur, expensed, b.date, &b.id, "Transaction costs expensed")?);
    }
    let l = balancing(cfg, &d, 0, &b.bank, &cur, b.date, &b.id, &text)?;
    d.lines.push(l);
    d.treasury.push(TrRecord { id: b.id.clone(), event: TrEvent::SecurityBought { buy: Box::new(b.clone()), eir } });
    Ok(d)
}

pub(crate) fn accrue_only(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let s = state(st, id)?;
    if s.debt().is_none() {
        return Err(invalid(format!("{id} is equity: nothing to accrue")));
    }
    not_before(s, date)?;
    let mut d = base(cfg, date, &s.buy.currency, format!("Interest on {id} to {date}"));
    measure(cfg, st, s, date, &mut d)?;
    if d.lines.is_empty() {
        d.event = true;
    }
    d.treasury.push(TrRecord { id: id.to_string(), event: TrEvent::SecurityMeasured { date } });
    Ok(d)
}

pub(crate) fn value(cfg: &Config, st: &State, x: &SecurityValue) -> R<Draft> {
    let s = state(st, &x.id)?;
    not_before(s, x.date)?;
    if let Some(p) = x.price {
        positive(p, "price")?;
        bounded(&[p])?;
    }
    if s.buy.measurement != Measurement::AmortisedCost && x.price.is_none() {
        return Err(invalid(format!("holding {} is measured at fair value: the valuation needs the price", x.id)));
    }
    let mut d = base(cfg, x.date, &s.buy.currency, format!("Valuation of {} at {}", x.id, x.date));
    measure(cfg, st, s, x.date, &mut d)?;
    revalue_monetary(cfg, st, s, x.date, &mut d)?;
    if (x.stage.is_some() || x.credit.is_some()) && (s.debt().is_none() || s.buy.measurement == Measurement::Fvtpl) {
        return Err(invalid(format!("holding {}: credit-risk stages are for debt at amortised cost or FVOCI", x.id)));
    }
    let stage = x.stage.unwrap_or(s.stage);
    let allowance = match (x.allowance, &x.credit) {
        (Some(_), Some(_)) => return Err(invalid("give the loss allowance or its credit-risk inputs, not both".into())),
        (Some(a), None) => Some(a),
        (None, Some(c)) => Some(calculated_allowance(cfg, st, s, stage, c, &d)?),
        (None, None) => None,
    };
    if let Some(a) = allowance {
        impair(cfg, st, s, a, x.date, &mut d)?;
    }
    if let Some(p) = x.price {
        to_fair_value(cfg, st, s, p, x.date, &mut d)?;
    }
    if d.lines.is_empty() {
        d.event = true;
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::SecurityMeasured { date: x.date } });
    if stage != s.stage {
        d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::SecurityStaged { date: x.date, stage } });
    }
    Ok(d)
}

pub(crate) fn receive_coupon(cfg: &Config, st: &State, x: &SecurityCoupon) -> R<Draft> {
    let s = state(st, &x.id)?;
    not_before(s, x.date)?;
    account(cfg, &x.bank)?;
    let terms = s.debt().ok_or_else(|| invalid(format!("{} is equity: no coupon", x.id)))?;
    let due = *due_dates(s, terms, x.date).first().ok_or_else(|| invalid(format!("holding {}: no coupon due by {}", x.id, x.date)))?;
    let cur = s.buy.currency.clone();
    let dd = decimals(cfg, &cur)?;
    let amount = coupon(terms, s.held, dd)?;
    bounded(&[x.withheld])?;
    if x.withheld < Decimal::ZERO || x.withheld > amount {
        return Err(invalid("tax withheld must be between zero and the coupon".into()));
    }
    let mut d = base(cfg, x.date, &cur, format!("Coupon of {} due {due}", x.id));
    measure(cfg, st, s, x.date, &mut d)?;
    let text = format!("Coupon due {due}");
    let accrued = acct(cfg, &s.buy.product, Role::Accrued)?;
    let off = relieve(cfg, st, &d.lines, &accrued, &x.id, &cur, -amount, x.date, &text)?;
    let withheld = round_to(x.withheld, dd);
    if !withheld.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &s.buy.product, Role::Withholding)?, &cur, withheld, x.date, &x.id, "Tax deducted at source")?);
    }
    d.lines.push(line(cfg, &x.bank, &cur, amount - withheld, x.date, &x.id, &text)?);
    d.lines.push(off);
    settle_exchange(cfg, s, &mut d, x.date)?;
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::SecurityCouponReceived { coupon: due, date: x.date } });
    Ok(d)
}

pub(crate) fn dividend(cfg: &Config, st: &State, x: &SecurityDividend) -> R<Draft> {
    let s = state(st, &x.id)?;
    not_before(s, x.date)?;
    account(cfg, &x.bank)?;
    if s.debt().is_some() {
        return Err(invalid(format!("{} is a debt security: coupons, not dividends", x.id)));
    }
    bounded(&[x.amount, x.withheld])?;
    positive(x.amount, "dividend")?;
    if x.withheld < Decimal::ZERO || x.withheld > x.amount {
        return Err(invalid("tax withheld must be between zero and the dividend".into()));
    }
    let cur = s.buy.currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Dividend on {}", x.id));
    if !x.withheld.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &s.buy.product, Role::Withholding)?, &cur, x.withheld, x.date, &x.id, "Tax deducted at source")?);
    }
    d.lines.push(line(cfg, &x.bank, &cur, x.amount - x.withheld, x.date, &x.id, "Dividend received")?);
    let income = acct(cfg, &s.buy.product, Role::Dividend).or_else(|_| acct(cfg, &s.buy.product, Role::Interest))?;
    let l = balancing(cfg, &d, 0, &income, &cur, x.date, &x.id, "Dividend income")?;
    d.lines.push(l);
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::SecurityMeasured { date: x.date } });
    Ok(d)
}

pub(crate) fn sell(cfg: &Config, st: &State, x: &SecuritySell) -> R<Draft> {
    let s = state(st, &x.id)?;
    not_before(s, x.date)?;
    account(cfg, &x.bank)?;
    bounded(&[x.quantity, x.price, x.charges, x.accrued.unwrap_or_default()])?;
    positive(x.quantity, "quantity")?;
    positive(x.price, "price")?;
    if x.quantity > s.held {
        return Err(invalid(format!("holding {} holds {} only", x.id, s.held)));
    }
    if x.charges < Decimal::ZERO || x.accrued.is_some_and(|a| a < Decimal::ZERO) {
        return Err(invalid("charges and accrued interest must not be negative".into()));
    }
    if s.debt().is_none() && x.accrued.is_some() {
        return Err(invalid("equity has no accrued interest".into()));
    }
    let cur = s.buy.currency.clone();
    let dd = decimals(cfg, &cur)?;
    let id = x.id.clone();
    let product_name = s.buy.product.clone();
    let mut d = base(cfg, x.date, &cur, format!("Sale of {} {}", x.quantity, x.id));
    // Interest, exchange rate and fair value up to the sale.
    measure(cfg, st, s, x.date, &mut d)?;
    revalue_monetary(cfg, st, s, x.date, &mut d)?;
    to_fair_value(cfg, st, s, x.price, x.date, &mut d)?;
    let f = if x.quantity == s.held { Decimal::ONE } else { div(x.quantity, s.held)? };
    // Carrying amount sold.
    let mut carrying = vec![acct(cfg, &product_name, Role::Principal)?];
    if s.debt().is_some() {
        carrying.push(acct(cfg, &product_name, Role::Accrued)?);
    }
    if s.buy.measurement != Measurement::AmortisedCost {
        carrying.push(acct(cfg, &product_name, Role::Asset)?);
    } else if let Ok(a) = acct(cfg, &product_name, Role::Allowance) {
        carrying.push(a);
    }
    carrying.dedup();
    let from = d.lines.len();
    let mut accrued_out = Decimal::ZERO;
    for a in &carrying {
        if let Some(l) = share_off(cfg, st, &d, a, s, f, x.date, "Carrying amount sold")? {
            if s.debt().is_some() && *a == acct(cfg, &product_name, Role::Accrued)? {
                accrued_out = -l.doc;
            }
            d.lines.push(l);
        }
    }
    let relieved: Decimal = d.lines.get(from..).unwrap_or_default().iter().map(|l| l.doc).sum();
    let clean = fair_value(cfg, s, x.quantity, x.price)?;
    let accrued_in = x.accrued.map_or(accrued_out, |a| round_to(a, dd));
    let proceeds = math::add(clean, accrued_in)?;
    d.lines.push(line(cfg, &x.bank, &cur, proceeds, x.date, &id, "Sale proceeds")?);
    let result = -(proceeds + relieved);
    if !result.is_zero() {
        let acc = match s.buy.measurement {
            Measurement::Fvoci if s.debt().is_none() => acct(cfg, &product_name, Role::Reserve)?,
            _ => acct(cfg, &product_name, pl_role(result))?,
        };
        d.lines.push(line(cfg, &acc, &cur, result, x.date, &id, "Result on sale")?);
    }
    settle_exchange(cfg, s, &mut d, x.date)?;
    // Other comprehensive income of the part sold: recycled (debt) or moved to retained
    // earnings (equity).
    if s.buy.measurement == Measurement::Fvoci {
        let mut oci = vec![acct(cfg, &product_name, Role::Reserve)?];
        if s.debt().is_some() {
            if let Ok(a) = acct(cfg, &product_name, Role::Allowance) {
                oci.push(a);
            }
        }
        oci.sort();
        oci.dedup();
        for a in &oci {
            let from = d.lines.len();
            let Some(l) = share_off(cfg, st, &d, a, s, f, x.date, "Other comprehensive income of the part sold")? else { continue };
            let amount = l.local;
            d.lines.push(l);
            let (target, text) = if s.debt().is_some() {
                let t = acct(cfg, &product_name, Role::Reclass).or_else(|_| acct(cfg, &product_name, pl_role(-amount)))?;
                (t, "Reserve recycled to profit or loss")
            } else {
                (acct(cfg, &product_name, Role::Retained)?, "Reserve transferred to retained earnings")
            };
            let l = balancing(cfg, &d, from, &target, &cur, x.date, &id, text)?;
            d.lines.push(l);
        }
    }
    let charges = round_to(x.charges, dd);
    if !charges.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &product_name, Role::Charges)?, &cur, charges, x.date, &id, "Costs of sale")?);
        d.lines.push(line(cfg, &x.bank, &cur, -charges, x.date, &id, "Costs of sale")?);
    }
    d.lines.retain(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()));
    d.treasury.push(TrRecord { id: id.clone(), event: TrEvent::SecuritySold { date: x.date, quantity: x.quantity } });
    Ok(d)
}

/// Holdings at a date for the register: (id, class, measurement, quantity, carrying amount in
/// the security's currency).
pub fn holdings(cfg: &Config, st: &State) -> Vec<(String, SecurityClass, Measurement, Decimal, Decimal)> {
    let mut out = Vec::new();
    for (id, i) in &st.treasury.instruments {
        let Some(s) = &i.security else { continue };
        if i.closed.is_some() {
            continue;
        }
        let mut carrying = Decimal::ZERO;
        for role in [Role::Principal, Role::Accrued, Role::Asset] {
            if let Ok(a) = acct(cfg, &i.product, role) {
                carrying += balance(st, &a, id).0;
            }
        }
        if s.buy.measurement == Measurement::AmortisedCost {
            if let Ok(a) = acct(cfg, &i.product, Role::Allowance) {
                carrying += balance(st, &a, id).0;
            }
        }
        out.push((id.clone(), s.buy.class, s.buy.measurement, s.held, carrying));
    }
    out
}
