//! Fixed deposits and call deposits (TRY-037 to TRY-043): placement, interest accrual (simple,
//! or compounded every N months as Indian banks do quarterly), maturity or premature closure
//! at a reduced rate, withholding tax deducted by the bank, renewal into a new deposit, lien
//! for margin. Commercial paper and treasury bills bought at a discount (TRY-044) are deposits
//! with a face value: the price paid is the principal and the discount is accreted to maturity
//! at the effective rate (monthly grid of `math`, days inside a month pro rata).
//!
//! Interest is paid at maturity, or every N months (`payout_months`, simple-interest deposits):
//! each payout on its due date (`DepositInterest`) settles the interest of its period.
//! Tax deducted at source (Income-tax Act 1961 s.194A(1) and its Explanation, carried into the
//! Income-tax Act 2025) is due when the interest is credited or paid, whichever is earlier, and
//! a bank credits the interest of a deposit that runs over 31 March at that date. So the tax is
//! booked on each payout, on the interest of each financial year at its 31 March (with the
//! first posting dated on or after it), and on the rest at closure. Month-end accruals inside a
//! financial year carry the gross interest and no tax.

use super::*;
use crate::engine::{div, mul};
use crate::treasury::math;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositContract {
    pub id: String,
    pub product: String,
    pub currency: String,
    /// Account the money comes from (and returns to).
    pub bank: String,
    pub principal: Decimal,
    /// % per year.
    pub rate: Decimal,
    pub start: Date,
    /// None: deposit at call / notice (closed by request).
    #[serde(default)]
    pub maturity: Option<Date>,
    /// 0 = simple interest (actual/365); else compounding every N months.
    #[serde(default)]
    pub compounding_months: u32,
    /// Withholding tax the bank deducts from the interest (%).
    #[serde(default)]
    pub withholding_pct: Option<Decimal>,
    /// Held as margin / under lien for this LC or guarantee.
    #[serde(default)]
    pub lien: Option<String>,
    /// Discount instrument (commercial paper, treasury bill): amount repaid at maturity;
    /// `principal` is the price paid and `rate` is not used (the yield is solved).
    #[serde(default)]
    pub face: Option<Decimal>,
    /// Interest paid out every N months from the start (0 = at maturity or closure). Simple
    /// interest only.
    #[serde(default)]
    pub payout_months: u32,
}

/// Periodic interest payout of a deposit on its due date (TRY-039).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositPayout {
    pub id: String,
    /// Posting date: the due date or later; the interest runs to the due date.
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renewal {
    pub id: String,
    pub rate: Decimal,
    #[serde(default)]
    pub maturity: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositClose {
    pub id: String,
    pub date: Date,
    pub bank: String,
    /// Premature closure: rate applied for the whole period instead of the contract rate.
    #[serde(default)]
    pub premature_rate: Option<Decimal>,
    /// Reinvest principal and interest (net of withholding) into a new deposit.
    #[serde(default)]
    pub renew: Option<Renewal>,
    /// Discount instrument sold before maturity: the price received (difference to the
    /// amortised cost is a gain or loss).
    #[serde(default)]
    pub sale_price: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositState {
    pub contract: DepositContract,
    pub accrued_to: Date,
    /// Cumulative interest posted.
    pub posted: Decimal,
    /// Interest paid out up to this date (start: nothing paid).
    pub paid_to: Date,
    /// Cumulative interest paid out (gross of tax).
    pub paid: Decimal,
    /// Interest taxed at source up to this date (payout or 31 March).
    pub taxed_to: Date,
    /// Cumulative interest on which tax was deducted.
    pub taxed: Decimal,
    /// Tax booked at 31 March against accrued interest not yet paid out.
    pub withheld: Decimal,
}

pub(crate) fn fold(s: &mut Option<DepositState>, e: &TrEvent) {
    match e {
        TrEvent::DepositCreated(c) => {
            *s = Some(DepositState {
                contract: (**c).clone(),
                accrued_to: c.start,
                posted: Decimal::ZERO,
                paid_to: c.start,
                paid: Decimal::ZERO,
                taxed_to: c.start,
                taxed: Decimal::ZERO,
                withheld: Decimal::ZERO,
            });
        }
        TrEvent::DepositAccrued { to, interest } => {
            if let Some(d) = s {
                d.accrued_to = *to;
                d.posted = *interest;
            }
        }
        TrEvent::DepositInterestPaid { to, interest } => {
            if let Some(d) = s {
                d.paid_to = *to;
                d.paid = *interest;
            }
        }
        TrEvent::DepositTaxed { to, interest, withheld } => {
            if let Some(d) = s {
                d.taxed_to = *to;
                d.taxed = *interest;
                d.withheld = *withheld;
            }
        }
        _ => {}
    }
}

/// Interest earned from the start to `to` (capped at maturity) at `rate`, unrounded.
pub fn interest_to(c: &DepositContract, rate: Decimal, to: Date) -> R<Decimal> {
    let to = c.maturity.map_or(to, |m| to.min(m));
    if to <= c.start {
        return Ok(Decimal::ZERO);
    }
    if let (Some(face), Some(m)) = (c.face, c.maturity) {
        if to >= m {
            return Ok(face - c.principal);
        }
        let e = math::solve_rate(c.start, c.start, 1, c.principal, &[(m, face)])?;
        return math::accrued(c.start, c.start, 1, e, c.principal, &[], to);
    }
    if c.compounding_months == 0 {
        return mul(mul(c.principal, div(rate, Decimal::ONE_HUNDRED)?)?, math::year_fraction_365(c.start, to)?);
    }
    let e = math::per_months(rate, c.compounding_months)?;
    math::accrued(c.start, c.start, c.compounding_months, e, c.principal, &[], to)
}

pub(crate) fn create(cfg: &Config, st: &State, c: &DepositContract) -> R<Draft> {
    new_id(st, &c.id)?;
    product(cfg, &c.product, Kind::Deposit)?;
    positive(c.principal, "deposit principal")?;
    account(cfg, &c.bank)?;
    if c.rate < Decimal::ZERO || c.maturity.is_some_and(|m| m <= c.start) {
        return Err(invalid(format!("deposit {}: rate or maturity invalid", c.id)));
    }
    rates(&[c.rate, c.withholding_pct.unwrap_or_default()])?;
    term(c.compounding_months, "compounding months")?;
    term(c.payout_months, "payout months")?;
    bounded(&[c.principal, c.face.unwrap_or_default()])?;
    if let Some(face) = c.face {
        if face <= c.principal || c.maturity.is_none() || c.compounding_months != 0 {
            return Err(invalid(format!(
                "deposit {}: a discount instrument needs a face value above the price, a maturity and no compounding",
                c.id
            )));
        }
    }
    if c.payout_months > 0 && (c.face.is_some() || c.compounding_months != 0) {
        return Err(invalid(format!("deposit {}: periodic interest payouts need simple interest", c.id)));
    }
    let mut d = base(cfg, c.start, &c.currency, format!("Fixed deposit {} placed", c.id));
    let text = format!("Deposit {}", c.id);
    d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Principal)?, &c.currency, c.principal, c.start, &c.id, &text)?);
    d.lines.push(line(cfg, &c.bank, &c.currency, -c.principal, c.start, &c.id, &text)?);
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::DepositCreated(Box::new(c.clone())) });
    Ok(d)
}

fn state<'a>(st: &'a State, id: &str) -> R<&'a DepositState> {
    st.treasury.open(id, Kind::Deposit)?.deposit.as_ref().ok_or_else(|| invalid(format!("deposit {id} has no contract")))
}

/// Tax deducted at source on the interest of one flow (rounded).
fn tds_on(cfg: &Config, c: &DepositContract, interest: Decimal) -> R<Decimal> {
    match c.withholding_pct {
        Some(p) if !p.is_zero() => Ok(round_to(mul(interest, div(p, Decimal::ONE_HUNDRED)?)?, decimals(cfg, &c.currency)?)),
        _ => Ok(Decimal::ZERO),
    }
}

/// Accrual lines bringing the gross interest to `cum` (no tax: it goes with the flows).
fn accrual_lines(cfg: &Config, s: &DepositState, cum: Decimal, to: Date, date: Date, d: &mut Draft) -> R<()> {
    let c = &s.contract;
    let diff = cum - s.posted;
    if !diff.is_zero() {
        let text = format!("Deposit {} interest to {to}", c.id);
        let accrued = acct(cfg, &c.product, Role::Accrued)?;
        d.lines.push(line(cfg, &accrued, &c.currency, diff, date, &c.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Interest)?, &c.currency, -diff, date, &c.id, &text)?);
    }
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::DepositAccrued { to, interest: cum } });
    Ok(())
}

pub(crate) fn accrue_only(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let s = state(st, id)?;
    if date <= s.accrued_to {
        return Err(invalid(format!("deposit {id} is accrued up to {} already", s.accrued_to)));
    }
    let c = &s.contract;
    if let Some(due) = next_payout(s).filter(|due| *due < date && c.maturity.is_none_or(|m| *due < m)) {
        return Err(invalid(format!("deposit {id}: post the interest due on {due} first")));
    }
    let cum = round_to(interest_to(c, c.rate, date)?, decimals(cfg, &c.currency)?);
    let mut d = base(cfg, date, &c.currency, format!("Deposit {id} accrual"));
    accrual_lines(cfg, s, cum, date, date, &mut d)?;
    let t = year_end_tax(cfg, s, c.rate, date, date, &mut d)?;
    record_tax(s, t, &mut d);
    Ok(d)
}

/// Tax at source on the interest credited at each 31 March after the last date taxed, up to
/// `upto` and before maturity (a deposit closed at maturity is taxed with the closure): Dr tax
/// receivable / Cr accrued interest, dated `date`. Returns the new (taxed to, interest taxed,
/// tax withheld from accrued interest).
fn year_end_tax(cfg: &Config, s: &DepositState, rate: Decimal, upto: Date, date: Date, d: &mut Draft) -> R<(Date, Decimal, Decimal)> {
    let c = &s.contract;
    let mut out = (s.taxed_to, s.taxed, s.withheld);
    if c.withholding_pct.is_none_or(|p| p.is_zero()) {
        return Ok(out);
    }
    let dp = decimals(cfg, &c.currency)?;
    let march = |y: i32| Date::new(y, 3, 31);
    let mut e = if s.taxed_to < march(s.taxed_to.y) { march(s.taxed_to.y) } else { march(s.taxed_to.y.saturating_add(1)) };
    let mut n = 0;
    while e <= upto && c.maturity.is_none_or(|m| e < m) && n < 1000 {
        let cum = round_to(interest_to(c, rate, e)?, dp);
        let tds = tds_on(cfg, c, cum - out.1)?;
        if !tds.is_zero() {
            let t = format!("Tax deducted at source on interest credited to {e}");
            d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Withholding)?, &c.currency, tds, date, &c.id, &t)?);
            d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Accrued)?, &c.currency, -tds, date, &c.id, &t)?);
        }
        out = (e, cum, out.2 + tds);
        e = march(e.y.saturating_add(1));
        n += 1;
    }
    Ok(out)
}

fn record_tax(s: &DepositState, t: (Date, Decimal, Decimal), d: &mut Draft) {
    if t != (s.taxed_to, s.taxed, s.withheld) {
        d.treasury.push(TrRecord { id: s.contract.id.clone(), event: TrEvent::DepositTaxed { to: t.0, interest: t.1, withheld: t.2 } });
    }
}

/// Next payout due date after the last one, capped at maturity (None: no periodic payouts).
pub fn next_payout(s: &DepositState) -> Option<Date> {
    let c = &s.contract;
    if c.payout_months == 0 {
        return None;
    }
    let mut k: i64 = 1;
    let mut p = math::point(c.start, k, c.payout_months);
    while p <= s.paid_to && k < 100_000 {
        k += 1;
        p = math::point(c.start, k, c.payout_months);
    }
    Some(c.maturity.map_or(p, |m| p.min(m)))
}

/// Interest payout on its due date (TRY-039): the accrual is caught up to the due date, the
/// interest of the period leaves accrued interest, the bank deducts tax at source on it and
/// pays the rest. The last period is paid with the closure.
pub(crate) fn payout(cfg: &Config, st: &State, x: &DepositPayout) -> R<Draft> {
    let s = state(st, &x.id)?;
    let c = &s.contract;
    let due = next_payout(s).ok_or_else(|| invalid(format!("deposit {} pays interest at maturity", c.id)))?;
    if c.maturity.is_some_and(|m| due >= m) {
        return Err(invalid(format!("deposit {}: the last interest is paid with the closure", c.id)));
    }
    if x.date < due {
        return Err(invalid(format!("deposit {}: the next interest is due on {due}", c.id)));
    }
    if s.taxed_to > due {
        return Err(invalid(format!("deposit {}: taxed up to {} already; post the interest due on {due} before later runs", c.id, s.taxed_to)));
    }
    let dp = decimals(cfg, &c.currency)?;
    let cum = round_to(interest_to(c, c.rate, due)?, dp);
    let mut d = base(cfg, x.date, &c.currency, format!("Deposit {} interest to {due}", c.id));
    if s.accrued_to < due {
        accrual_lines(cfg, s, cum, due, x.date, &mut d)?;
    }
    // A 31 March inside the period: the interest credited then was taxed at that date.
    let (_, taxed, withheld) = year_end_tax(cfg, s, c.rate, due, x.date, &mut d)?;
    let period = cum - s.paid;
    let tds = tds_on(cfg, c, cum - taxed)?;
    let cur = c.currency.clone();
    let text = format!("Deposit {} interest paid to {due}", c.id);
    if !(period - withheld).is_zero() {
        let a = relieve(cfg, st, &d.lines, &acct(cfg, &c.product, Role::Accrued)?, &c.id, &cur, -(period - withheld), x.date, &text)?;
        d.lines.push(a);
    }
    if !tds.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Withholding)?, &cur, tds, x.date, &c.id, "Tax deducted at source on interest")?);
    }
    let net = period - withheld - tds;
    if !net.is_zero() {
        d.lines.push(line(cfg, &c.bank, &cur, net, x.date, &c.id, &text)?);
    }
    realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::DepositInterestPaid { to: due, interest: cum } });
    record_tax(s, (due, cum, Decimal::ZERO), &mut d);
    Ok(d)
}

pub(crate) fn close(cfg: &Config, st: &State, x: &DepositClose) -> R<Draft> {
    let s = state(st, &x.id)?;
    let c = &s.contract;
    account(cfg, &x.bank)?;
    if x.date < s.accrued_to {
        return Err(invalid(format!("deposit {} is accrued up to {}", c.id, s.accrued_to)));
    }
    bounded(&[x.sale_price.unwrap_or_default()])?;
    rates(&[x.premature_rate.unwrap_or_default()])?;
    if let Some(r) = &x.renew {
        rates(&[r.rate])?;
    }
    let premature = c.maturity.is_some_and(|m| x.date < m);
    if x.premature_rate.is_some() && !premature {
        return Err(invalid(format!("deposit {} is not closed before maturity", c.id)));
    }
    if c.face.is_some() && (x.premature_rate.is_some() || x.renew.is_some()) {
        return Err(invalid(format!("{} is a discount instrument: sell it (sale price) or hold it to maturity", c.id)));
    }
    match (c.face.is_some(), x.sale_price) {
        (false, Some(_)) => return Err(invalid(format!("deposit {} has no sale price", c.id))),
        (true, None) if premature => return Err(invalid(format!("{} before maturity needs the sale price", c.id))),
        (true, Some(_)) if !premature => return Err(invalid(format!("{} has matured; it is repaid at face value", c.id))),
        (_, Some(p)) if p <= Decimal::ZERO => return Err(invalid("sale price must be positive".into())),
        _ => {}
    }
    let dp = decimals(cfg, &c.currency)?;
    let rate = x.premature_rate.unwrap_or(c.rate);
    let total = round_to(interest_to(c, rate, x.date)?, dp);
    let mut d = base(cfg, x.date, &c.currency, format!("Deposit {} closed", c.id));
    // Final interest: more or (premature closure) less than accrued so far.
    accrual_lines(cfg, s, total, x.date, x.date, &mut d)?;
    // Any 31 March since the last tax date: the interest credited then is taxed at that date.
    let (_, taxed, withheld) = year_end_tax(cfg, s, rate, x.date, x.date, &mut d)?;
    // Interest not yet paid out is paid now; the bank deducts tax at source on the interest
    // not taxed yet. A premature closure at a reduced rate can leave less than was paid or
    // taxed: the excess interest is recovered and the excess tax given back.
    let unpaid = total - s.paid;
    let tds = tds_on(cfg, c, total - taxed)?;
    let cur = c.currency.clone();
    let text = format!("Deposit {} maturity proceeds", c.id);
    let p = relieve(cfg, st, &d.lines, &acct(cfg, &c.product, Role::Principal)?, &c.id, &cur, -c.principal, x.date, &text)?;
    d.lines.push(p);
    if !(unpaid - withheld).is_zero() {
        let a = relieve(cfg, st, &d.lines, &acct(cfg, &c.product, Role::Accrued)?, &c.id, &cur, -(unpaid - withheld), x.date, &text)?;
        d.lines.push(a);
    }
    if !tds.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Withholding)?, &cur, tds, x.date, &c.id, "Tax deducted at source on interest")?);
    }
    let mut proceeds = c.principal + unpaid - withheld - tds;
    if let Some(price) = x.sale_price {
        let result = round_to(price, dp) - proceeds;
        if !result.is_zero() {
            let role = if result > Decimal::ZERO { Role::Gain } else { Role::Loss };
            d.lines.push(line(cfg, &acct(cfg, &c.product, role)?, &cur, -result, x.date, &c.id, "Gain or loss on sale")?);
        }
        proceeds = round_to(price, dp);
    }
    match &x.renew {
        None => d.lines.push(line(cfg, &x.bank, &cur, proceeds, x.date, &c.id, &text)?),
        Some(r) => {
            new_id(st, &r.id)?;
            let n = DepositContract {
                id: r.id.clone(),
                principal: proceeds,
                rate: r.rate,
                start: x.date,
                maturity: r.maturity,
                bank: x.bank.clone(),
                ..c.clone()
            };
            if n.maturity.is_some_and(|m| m <= n.start) {
                return Err(invalid(format!("deposit {}: maturity invalid", n.id)));
            }
            d.lines.push(line(
                cfg,
                &acct(cfg, &n.product, Role::Principal)?,
                &cur,
                proceeds,
                x.date,
                &n.id,
                &format!("Deposit {} renewed from {}", n.id, c.id),
            )?);
            d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::DepositClosed { date: x.date } });
            d.treasury.push(TrRecord { id: n.id.clone(), event: TrEvent::DepositCreated(Box::new(n)) });
            realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
            return Ok(d);
        }
    }
    realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::DepositClosed { date: x.date } });
    Ok(d)
}
