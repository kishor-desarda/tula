//! Term loans and other borrowings, and loans given, at amortised cost under Ind AS 109
//! (TRY-012 to TRY-029).
//!
//! A loan's life is a list of segments. A segment starts at the first drawdown and again at
//! every event that changes the contractual cash flows (another tranche, a prepayment, a rate
//! reset); it holds the outstanding principal, the contractual interest accrued but not yet
//! paid, the carrying amount (amortised cost: principal less unamortised fees plus accrued
//! interest), the remaining instalments and the effective rate per month that discounts them to
//! the carrying amount. Accruals post the effective interest; the contractual part goes to
//! accrued interest and the rest amortises the fee. Tranches and rate resets solve a new
//! effective rate (Ind AS 109 B5.4.5); a part prepayment keeps the original rate and posts the
//! catch-up adjustment (B5.4.6).

use super::*;
use crate::treasury::math;
use crate::treasury::state::Instrument;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    /// We borrow: the loan is a liability, interest an expense.
    #[default]
    Borrow,
    /// We lend (inter-corporate deposit, staff loan): an asset, interest income.
    Lend,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repayment {
    /// Equal instalments of principal and interest (recomputed after a tranche, a prepayment or a
    /// rate reset, keeping the remaining number of instalments).
    Emi,
    EqualPrincipal,
    Bullet,
    /// Principal per repaying instalment (the last takes whatever is left).
    Custom(Vec<Decimal>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    /// Rate / 12 per month (whole months; days inside a month pro rata).
    #[default]
    Monthly,
    /// Rate x actual days / 365 (Indian bank practice for daily-product interest).
    Actual365,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanContract {
    pub id: String,
    pub product: String,
    #[serde(default)]
    pub direction: Direction,
    #[serde(default)]
    pub partner: Option<String>,
    pub currency: String,
    /// Sanctioned amount (drawdowns may not exceed it).
    pub amount: Decimal,
    /// Contractual rate, % per year.
    pub rate: Decimal,
    #[serde(default)]
    pub basis: Basis,
    /// Schedule anchor: instalments fall on this day every `frequency_months` months.
    pub start: Date,
    pub frequency_months: u32,
    /// Number of instalment dates, moratorium included.
    pub instalments: u32,
    /// First instalment dates that pay interest only (or capitalise it).
    #[serde(default)]
    pub moratorium: u32,
    #[serde(default)]
    pub capitalise_moratorium: bool,
    pub repayment: Repayment,
    /// Withholding tax on interest (% of the interest of each instalment).
    #[serde(default)]
    pub withholding_pct: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanDraw {
    pub id: String,
    pub date: Date,
    pub amount: Decimal,
    /// Bank (or other offset) account receiving / paying the money.
    pub bank: String,
    /// Upfront / processing fee kept in the amortised cost (deducted from the proceeds).
    #[serde(default)]
    pub fee: Decimal,
    /// Charges expensed at once.
    #[serde(default)]
    pub charges: Vec<Charge>,
    /// Fair value of the amount drawn at inception (interest-free or below-market loan,
    /// TRY-026): the difference to the amount goes to the product's inception account and is
    /// unwound through the effective rate.
    #[serde(default)]
    pub fair_value: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PayKind {
    /// The next instalment of the schedule (on or after its date).
    Instalment,
    /// Part prepayment of principal with an optional penalty.
    Prepayment {
        amount: Decimal,
        #[serde(default)]
        penalty: Decimal,
    },
    /// Everything outstanding (principal and accrued interest); the unamortised fee is expensed.
    Full {
        #[serde(default)]
        penalty: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanPay {
    pub id: String,
    pub date: Date,
    pub bank: String,
    pub kind: PayKind,
    /// Penal interest, % per year, on an instalment paid after its due date (TRY-027):
    /// instalment x rate x days late / 365, to the product's penalty account.
    #[serde(default)]
    pub penal_rate: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanRate {
    pub id: String,
    pub date: Date,
    /// New contractual rate, % per year.
    pub rate: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanReclass {
    pub date: Date,
    /// Loans to split (one currency); empty = every open loan in company currency.
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub date: Date,
    pub interest: Decimal,
    pub principal: Decimal,
    /// Moratorium instalment whose interest is added to the principal (no payment).
    #[serde(default)]
    pub capitalised: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start: Date,
    pub rate: Decimal,
    pub principal: Decimal,
    /// Contractual interest accrued and unpaid at the start (part of the first row's interest).
    pub accrued: Decimal,
    /// Amortised cost at the start (principal - unamortised fee + accrued interest).
    pub carrying: Decimal,
    /// Effective rate per month.
    pub eir: Decimal,
    pub rows: Vec<Row>,
}

impl Segment {
    fn flows(&self) -> Vec<(Date, Decimal)> {
        self.rows.iter().map(|r| (r.date, if r.capitalised { Decimal::ZERO } else { r.interest + r.principal })).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoanState {
    pub contract: LoanContract,
    pub segment: Option<Segment>,
    pub accrued_to: Date,
    /// Cumulative effective and contractual interest posted in the current segment.
    pub posted_e: Decimal,
    pub posted_k: Decimal,
    /// Rows of the current segment paid.
    pub paid: usize,
    pub drawn: Decimal,
}

impl LoanState {
    /// Principal outstanding (schedule view).
    pub fn outstanding(&self) -> Decimal {
        let Some(s) = &self.segment else { return Decimal::ZERO };
        let mut p = s.principal;
        for r in s.rows.iter().take(self.paid) {
            if r.capitalised {
                p += r.interest;
            } else {
                p -= r.principal;
            }
        }
        p
    }

    /// Contractual interest accrued and not paid (ledger view of the accrued account).
    pub fn accrued_unpaid(&self) -> Decimal {
        let Some(s) = &self.segment else { return Decimal::ZERO };
        s.accrued + self.posted_k - s.rows.iter().take(self.paid).map(|r| r.interest).sum::<Decimal>()
    }

    /// Unpaid rows of the current segment.
    pub fn remaining(&self) -> &[Row] {
        self.segment.as_ref().map_or(&[], |s| s.rows.get(self.paid..).unwrap_or(&[]))
    }
}

pub(crate) fn fold(s: &mut Option<LoanState>, e: &TrEvent) {
    match e {
        TrEvent::LoanCreated(c) => {
            *s = Some(LoanState {
                contract: (**c).clone(),
                segment: None,
                accrued_to: c.start,
                posted_e: Decimal::ZERO,
                posted_k: Decimal::ZERO,
                paid: 0,
                drawn: Decimal::ZERO,
            });
        }
        TrEvent::LoanSegment(seg) => {
            if let Some(l) = s {
                l.segment = Some((**seg).clone());
                l.accrued_to = seg.start;
                l.posted_e = Decimal::ZERO;
                l.posted_k = Decimal::ZERO;
                l.paid = 0;
            }
        }
        TrEvent::LoanAccrued { to, eir, contractual } => {
            if let Some(l) = s {
                l.accrued_to = *to;
                l.posted_e = *eir;
                l.posted_k = *contractual;
            }
        }
        TrEvent::LoanDrawn { amount } => {
            if let Some(l) = s {
                l.drawn += *amount;
            }
        }
        TrEvent::LoanPaid { row } => {
            if let Some(l) = s {
                l.paid = row + 1;
            }
        }
        _ => {}
    }
}

fn sign(c: &LoanContract) -> Decimal {
    match c.direction {
        Direction::Borrow => -Decimal::ONE,
        Direction::Lend => Decimal::ONE,
    }
}

// ---------------------------------------------------------------- schedule

/// Interest on `p` for (from, to] at `rate` % per year.
fn period_interest(c: &LoanContract, p: Decimal, rate: Decimal, from: Date, to: Date) -> R<Decimal> {
    let f = match c.basis {
        Basis::Monthly => mul(math::per_months(rate, 1)?, math::intervals(c.start, from, to, 1)?)?,
        Basis::Actual365 => mul(div(rate, Decimal::ONE_HUNDRED)?, math::year_fraction_365(from, to)?)?,
    };
    mul(p, f)
}

/// Instalment dates of the contract.
pub fn dates(c: &LoanContract) -> Vec<Date> {
    (1..=i64::from(c.instalments)).map(|j| math::point(c.start, j, c.frequency_months)).collect()
}

/// Remaining rows from `start` for principal `p` with `accrued` interest unpaid at `start`.
pub fn rows(c: &LoanContract, start: Date, p: Decimal, accrued: Decimal, rate: Decimal, dp: u32) -> R<Vec<Row>> {
    let all = dates(c);
    let first_idx = all.iter().position(|d| *d > start).ok_or_else(|| invalid(format!("loan {} has no instalment after {start}", c.id)))?;
    let mut out = Vec::new();
    let mut p = p;
    let mut level: Option<Decimal> = None;
    let i_period = math::per_months(rate, c.frequency_months)?;
    for (idx, d) in all.iter().enumerate().skip(first_idx) {
        let j = u32::try_from(idx + 1).map_err(|_| Rejection::Overflow)?;
        let prev = if idx == first_idx { start } else { all.get(idx - 1).copied().unwrap_or(start) };
        let mut interest = round_to(period_interest(c, p, rate, prev, *d)?, dp);
        if idx == first_idx {
            interest += accrued;
        }
        let last = idx + 1 == all.len();
        if j <= c.moratorium && !last {
            if c.capitalise_moratorium {
                out.push(Row { date: *d, interest, principal: Decimal::ZERO, capitalised: true });
                p += interest;
            } else {
                out.push(Row { date: *d, interest, principal: Decimal::ZERO, capitalised: false });
            }
            continue;
        }
        let left = u32::try_from(all.len() - idx).map_err(|_| Rejection::Overflow)?;
        let principal = if last {
            p
        } else {
            match &c.repayment {
                Repayment::Bullet => Decimal::ZERO,
                Repayment::Emi => {
                    let emi = match level {
                        Some(x) => x,
                        None => {
                            let x = round_to(math::annuity(p, i_period, left)?, dp);
                            level = Some(x);
                            x
                        }
                    };
                    (emi - interest).max(Decimal::ZERO).min(p)
                }
                Repayment::EqualPrincipal => {
                    let per = match level {
                        Some(x) => x,
                        None => {
                            let x = round_to(div(p, Decimal::from(left))?, dp);
                            level = Some(x);
                            x
                        }
                    };
                    per.min(p)
                }
                Repayment::Custom(list) => {
                    let k = j.saturating_sub(c.moratorium + 1) as usize;
                    list.get(k).copied().unwrap_or(Decimal::ZERO).min(p)
                }
            }
        };
        out.push(Row { date: *d, interest, principal, capitalised: false });
        p -= principal;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn new_segment(
    c: &LoanContract,
    start: Date,
    p: Decimal,
    accrued: Decimal,
    carrying: Decimal,
    rate: Decimal,
    eir: Option<Decimal>,
    dp: u32,
) -> R<Segment> {
    let rows = rows(c, start, p, accrued, rate, dp)?;
    let mut s = Segment { start, rate, principal: p, accrued, carrying, eir: Decimal::ZERO, rows };
    s.eir = match eir {
        Some(e) => e,
        None => math::solve_rate(c.start, start, 1, carrying, &s.flows())?,
    };
    Ok(s)
}

/// Cumulative (effective, contractual) interest of the segment up to `to`, rounded.
fn cumulative(c: &LoanContract, s: &Segment, to: Date, dp: u32) -> R<(Decimal, Decimal)> {
    let last = s.rows.last().map_or(s.start, |r| r.date);
    if to >= last {
        let flows: Decimal = s.flows().iter().map(|f| f.1).sum();
        let k: Decimal = s.rows.iter().map(|r| r.interest).sum::<Decimal>() - s.accrued;
        return Ok((flows - s.carrying, k));
    }
    let e = math::accrued(c.start, s.start, 1, s.eir, s.carrying, &s.flows(), to)?;
    let mut k = Decimal::ZERO;
    let mut prev = s.start;
    for (j, r) in s.rows.iter().enumerate() {
        let base = if j == 0 { r.interest - s.accrued } else { r.interest };
        if r.date <= to {
            k += base;
            prev = r.date;
            continue;
        }
        let f = div(Decimal::from(prev.days_until(to)), Decimal::from(prev.days_until(r.date)))?;
        k += mul(base, f)?;
        break;
    }
    Ok((round_to(e, dp), round_to(k, dp)))
}

// ---------------------------------------------------------------- requests

pub(crate) fn create(cfg: &Config, st: &State, c: &LoanContract) -> R<Draft> {
    new_id(st, &c.id)?;
    product(cfg, &c.product, Kind::Loan)?;
    decimals(cfg, &c.currency)?;
    positive(c.amount, "loan amount")?;
    bounded(&[c.amount])?;
    rates(&[c.rate])?;
    term(c.instalments, "instalments")?;
    term(c.frequency_months, "frequency in months")?;
    if c.frequency_months == 0 || c.instalments == 0 || c.moratorium >= c.instalments || !c.start.valid() {
        return Err(invalid(format!("loan {}: frequency, instalments, moratorium or start invalid", c.id)));
    }
    if let Repayment::Custom(list) = &c.repayment {
        bounded(list)?;
        term(u32::try_from(list.len()).unwrap_or(u32::MAX), "custom principal amounts")?;
        if list.iter().any(|x| *x < Decimal::ZERO) {
            return Err(invalid("custom principal amounts must not be negative".into()));
        }
    }
    let text = format!("Loan {} contract", c.id);
    Ok(record_only(cfg, c.start, &c.currency, text, TrRecord { id: c.id.clone(), event: TrEvent::LoanCreated(Box::new(c.clone())) }))
}

fn state<'a>(st: &'a State, id: &str) -> R<(&'a Instrument, &'a LoanState)> {
    let i = st.treasury.open(id, Kind::Loan)?;
    let l = i.loan.as_ref().ok_or_else(|| invalid(format!("loan {id} has no contract")))?;
    Ok((i, l))
}

/// Accounts whose balances make up the carrying amount.
fn carrying_accounts(cfg: &Config, product_name: &str) -> R<Vec<String>> {
    let mut v = vec![acct(cfg, product_name, Role::Principal)?, acct(cfg, product_name, Role::FeeContra)?, acct(cfg, product_name, Role::Accrued)?];
    if let Ok(cur) = acct(cfg, product_name, Role::Current) {
        v.push(cur);
    }
    v.sort();
    v.dedup();
    Ok(v)
}

fn carrying(cfg: &Config, st: &State, lines: &[Line], c: &LoanContract) -> R<Decimal> {
    let mut total = Decimal::ZERO;
    for a in carrying_accounts(cfg, &c.product)? {
        total += balance_with(st, lines, &a, &c.id).0;
    }
    Ok(total * sign(c))
}

/// Accrual lines up to `date` and the record (nothing when already accrued to the date).
fn catch_up(cfg: &Config, l: &LoanState, date: Date, d: &mut Draft) -> R<()> {
    let c = &l.contract;
    let Some(seg) = &l.segment else { return Ok(()) };
    if date < l.accrued_to {
        return Err(invalid(format!("loan {} is accrued up to {}; {date} is earlier", c.id, l.accrued_to)));
    }
    if date == l.accrued_to {
        return Ok(());
    }
    let dp = decimals(cfg, &c.currency)?;
    let (e, k) = cumulative(c, seg, date, dp)?;
    let (de, dk) = (e - l.posted_e, k - l.posted_k);
    let s = sign(c);
    let text = format!("Loan {} interest to {date}", c.id);
    if !de.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Interest)?, &c.currency, -s * de, date, &c.id, &text)?);
    }
    if !dk.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Accrued)?, &c.currency, s * dk, date, &c.id, &text)?);
    }
    if !(de - dk).is_zero() {
        d.lines.push(line(
            cfg,
            &acct(cfg, &c.product, Role::FeeContra)?,
            &c.currency,
            s * (de - dk),
            date,
            &c.id,
            "Amortisation of transaction costs",
        )?);
    }
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanAccrued { to: date, eir: e, contractual: k } });
    Ok(())
}

pub(crate) fn accrue_only(cfg: &Config, st: &State, id: &str, date: Date) -> R<Draft> {
    let (_, l) = state(st, id)?;
    if l.segment.is_none() {
        return Err(invalid(format!("loan {id} is not drawn")));
    }
    if date <= l.accrued_to {
        return Err(invalid(format!("loan {id} is accrued up to {} already", l.accrued_to)));
    }
    let mut d = base(cfg, date, &l.contract.currency, format!("Loan {id} accrual"));
    catch_up(cfg, l, date, &mut d)?;
    Ok(d)
}

pub(crate) fn draw(cfg: &Config, st: &State, x: &LoanDraw) -> R<Draft> {
    let (_, l) = state(st, &x.id)?;
    let c = &l.contract;
    positive(x.amount, "drawdown")?;
    if x.fee < Decimal::ZERO || x.fee >= x.amount {
        return Err(invalid("fee must be between zero and the drawdown".into()));
    }
    bounded(&[x.amount, x.fair_value.unwrap_or_default()])?;
    if x.fair_value.is_some_and(|f| f <= x.fee || f > x.amount) {
        return Err(invalid("fair value at inception must exceed the fee and not exceed the drawdown".into()));
    }
    account(cfg, &x.bank)?;
    if x.date < c.start {
        return Err(invalid(format!("loan {} starts on {}", c.id, c.start)));
    }
    if l.drawn + x.amount > c.amount {
        return Err(invalid(format!("loan {}: drawdowns {} exceed the sanctioned {}", c.id, l.drawn + x.amount, c.amount)));
    }
    let dp = decimals(cfg, &c.currency)?;
    let mut d = base(cfg, x.date, &c.currency, format!("Loan {} drawdown", c.id));
    catch_up(cfg, l, x.date, &mut d)?;
    let s = sign(c);
    let text = format!("Loan {} drawdown", c.id);
    d.lines.push(line(cfg, &x.bank, &c.currency, -s * (x.amount - x.fee), x.date, &c.id, &text)?);
    d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Principal)?, &c.currency, s * x.amount, x.date, &c.id, &text)?);
    if !x.fee.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::FeeContra)?, &c.currency, -s * x.fee, x.date, &c.id, "Transaction costs")?);
    }
    let below = x.fair_value.map_or(Decimal::ZERO, |f| x.amount - f);
    if !below.is_zero() {
        let t = "Difference to fair value at inception";
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::FeeContra)?, &c.currency, -s * below, x.date, &c.id, t)?);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Inception)?, &c.currency, s * below, x.date, &c.id, t)?);
    }
    let cl = charge_lines(cfg, &c.product, &x.charges, &x.bank, &c.currency, x.date, &c.id)?;
    let p = l.outstanding() + x.amount;
    let accrued = accrued_after(l, &d);
    let carrying = carrying(cfg, st, &d.lines, c)?;
    let seg = new_segment(c, x.date, p, accrued, carrying, l.segment.as_ref().map_or(c.rate, |s| s.rate), None, dp)?;
    d.lines.extend(cl);
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanSegment(Box::new(seg)) });
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanDrawn { amount: x.amount } });
    Ok(d)
}

pub(crate) fn pay(cfg: &Config, st: &State, x: &LoanPay) -> R<Draft> {
    let (_, l) = state(st, &x.id)?;
    let c = &l.contract;
    let seg = l.segment.as_ref().ok_or_else(|| invalid(format!("loan {} is not drawn", c.id)))?;
    account(cfg, &x.bank)?;
    let dp = decimals(cfg, &c.currency)?;
    let s = sign(c);
    let mut d = base(cfg, x.date, &c.currency, format!("Loan {} payment", c.id));
    catch_up(cfg, l, x.date, &mut d)?;
    let principal_acc = acct(cfg, &c.product, Role::Principal)?;
    let accrued_acc = acct(cfg, &c.product, Role::Accrued)?;
    let tds_of = |interest: Decimal| -> R<Decimal> {
        match c.withholding_pct {
            Some(p) if !p.is_zero() => Ok(round_to(mul(interest, div(p, Decimal::ONE_HUNDRED)?)?, dp)),
            _ => Ok(Decimal::ZERO),
        }
    };
    let cur = c.currency.clone();
    match &x.kind {
        PayKind::Instalment => {
            let r = l.remaining().first().ok_or_else(|| invalid(format!("loan {} has no instalment left", c.id)))?;
            if x.date < r.date {
                return Err(invalid(format!("loan {}: next instalment is due on {}", c.id, r.date)));
            }
            let text = format!("Loan {} instalment {}", c.id, r.date);
            let a = relieve(cfg, st, &d.lines, &accrued_acc, &c.id, &cur, -s * r.interest, x.date, &text)?;
            d.lines.push(a);
            if r.capitalised {
                d.lines.push(line(cfg, &principal_acc, &cur, s * r.interest, x.date, &c.id, "Interest capitalised")?);
            } else {
                let p = relieve(cfg, st, &d.lines, &principal_acc, &c.id, &cur, -s * r.principal, x.date, &text)?;
                d.lines.push(p);
                let tds = tds_of(r.interest)?;
                if !tds.is_zero() {
                    d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Withholding)?, &cur, s * tds, x.date, &c.id, "Withholding tax on interest")?);
                }
                d.lines.push(line(cfg, &x.bank, &cur, s * (r.interest + r.principal - tds), x.date, &c.id, &text)?);
                if let Some(rate) = x.penal_rate {
                    rates(&[rate])?;
                    let late = mul(mul(r.interest + r.principal, div(rate, Decimal::ONE_HUNDRED)?)?, math::year_fraction_365(r.date, x.date)?)?;
                    charge_penalty(cfg, c, round_to(late, dp), &x.bank, x.date, "Penal interest on overdue instalment", &mut d)?;
                }
            }
            realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
            d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanPaid { row: l.paid } });
            let _ = seg;
        }
        PayKind::Prepayment { amount, penalty } => {
            positive(*amount, "prepayment")?;
            let out = l.outstanding();
            if *amount >= out {
                return Err(invalid(format!("loan {}: prepayment {amount} is not less than the outstanding {out}; pay in full", c.id)));
            }
            let text = format!("Loan {} prepayment", c.id);
            let p = relieve(cfg, st, &d.lines, &principal_acc, &c.id, &cur, -s * *amount, x.date, &text)?;
            d.lines.push(p);
            d.lines.push(line(cfg, &x.bank, &cur, s * *amount, x.date, &c.id, &text)?);
            penalty_lines(cfg, c, *penalty, &x.bank, x.date, &mut d)?;
            realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
            // Catch-up at the original effective rate (B5.4.6).
            let accrued = accrued_after(l, &d);
            let mut next = new_segment(c, x.date, out - *amount, accrued, Decimal::ZERO, seg.rate, Some(seg.eir), dp)?;
            let pv = round_to(math::present_value(c.start, x.date, 1, seg.eir, &next.flows())?, dp);
            next.carrying = pv;
            let book = carrying(cfg, st, &d.lines, c)?;
            let adj = pv - book;
            if !adj.is_zero() {
                d.lines.push(line(
                    cfg,
                    &acct(cfg, &c.product, Role::FeeContra)?,
                    &cur,
                    s * adj,
                    x.date,
                    &c.id,
                    "Catch-up adjustment (revised cash flows)",
                )?);
                d.lines.push(line(
                    cfg,
                    &acct(cfg, &c.product, Role::Interest)?,
                    &cur,
                    -s * adj,
                    x.date,
                    &c.id,
                    "Catch-up adjustment (revised cash flows)",
                )?);
            }
            d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanSegment(Box::new(next)) });
        }
        PayKind::Full { penalty } => {
            let out = l.outstanding();
            let accrued = accrued_after(l, &d);
            let text = format!("Loan {} repaid in full", c.id);
            if !accrued.is_zero() {
                let a = relieve(cfg, st, &d.lines, &accrued_acc, &c.id, &cur, -s * accrued, x.date, &text)?;
                d.lines.push(a);
            }
            let p = relieve(cfg, st, &d.lines, &principal_acc, &c.id, &cur, -s * out, x.date, &text)?;
            d.lines.push(p);
            let tds = tds_of(accrued)?;
            if !tds.is_zero() {
                d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Withholding)?, &cur, s * tds, x.date, &c.id, "Withholding tax on interest")?);
            }
            d.lines.push(line(cfg, &x.bank, &cur, s * (out + accrued - tds), x.date, &c.id, &text)?);
            penalty_lines(cfg, c, *penalty, &x.bank, x.date, &mut d)?;
            // Unamortised transaction costs left on the fee account go to interest expense.
            let fee_acc = acct(cfg, &c.product, Role::FeeContra)?;
            let (rd, rl, rg) = balance_with(st, &d.lines, &fee_acc, &c.id);
            if !rd.is_zero() {
                let mut a = line(cfg, &fee_acc, &cur, -rd, x.date, &c.id, "Unamortised transaction costs written off")?;
                (a.local, a.group) = if cur == cfg.local_currency { (a.local, a.group) } else { (-rl, -rg) };
                d.lines.push(a);
                d.lines.push(line(
                    cfg,
                    &acct(cfg, &c.product, Role::Interest)?,
                    &cur,
                    rd,
                    x.date,
                    &c.id,
                    "Unamortised transaction costs written off",
                )?);
            }
            realise(cfg, &c.product, &mut d.lines, &cur, x.date, &c.id)?;
            d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanClosed { date: x.date } });
        }
    }
    Ok(d)
}

fn penalty_lines(cfg: &Config, c: &LoanContract, penalty: Decimal, bank: &str, date: Date, d: &mut Draft) -> R<()> {
    charge_penalty(cfg, c, penalty, bank, date, "Prepayment charge", d)
}

#[allow(clippy::too_many_arguments)]
fn charge_penalty(cfg: &Config, c: &LoanContract, penalty: Decimal, bank: &str, date: Date, text: &str, d: &mut Draft) -> R<()> {
    if penalty < Decimal::ZERO {
        return Err(invalid("penalty must not be negative".into()));
    }
    bounded(&[penalty])?;
    if penalty.is_zero() {
        return Ok(());
    }
    let s = sign(c);
    d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Penalty)?, &c.currency, -s * penalty, date, &c.id, text)?);
    d.lines.push(line(cfg, bank, &c.currency, s * penalty, date, &c.id, text)?);
    Ok(())
}

pub(crate) fn rate(cfg: &Config, st: &State, x: &LoanRate) -> R<Draft> {
    let (_, l) = state(st, &x.id)?;
    let c = &l.contract;
    let seg = l.segment.as_ref().ok_or_else(|| invalid(format!("loan {} is not drawn", c.id)))?;
    rates(&[x.rate])?;
    let dp = decimals(cfg, &c.currency)?;
    let mut d = base(cfg, x.date, &c.currency, format!("Loan {} rate reset to {}%", c.id, x.rate));
    catch_up(cfg, l, x.date, &mut d)?;
    let accrued = accrued_after(l, &d);
    let carrying = carrying(cfg, st, &d.lines, c)?;
    let _ = seg;
    let next = new_segment(c, x.date, l.outstanding(), accrued, carrying, x.rate, None, dp)?;
    d.treasury.push(TrRecord { id: c.id.clone(), event: TrEvent::LoanSegment(Box::new(next)) });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

/// Principal due within twelve months after the key date (unpaid rows; overdue rows included).
pub fn current_portion(l: &LoanState, key: Date) -> Decimal {
    let until = key.add_months(12, None);
    l.remaining().iter().filter(|r| r.date <= until && !r.capitalised).map(|r| r.principal).sum()
}

/// Contractual interest accrued and unpaid after the catch-up accrual of the draft.
fn accrued_after(l: &LoanState, d: &Draft) -> Decimal {
    let Some(seg) = &l.segment else { return Decimal::ZERO };
    let posted_k = d
        .treasury
        .iter()
        .find_map(|r| if let TrEvent::LoanAccrued { contractual, .. } = r.event { Some(contractual) } else { None })
        .unwrap_or(l.posted_k);
    seg.accrued + posted_k - seg.rows.iter().take(l.paid).map(|r| r.interest).sum::<Decimal>()
}

pub(crate) fn reclass(cfg: &Config, st: &State, x: &LoanReclass) -> R<Draft> {
    let ids: Vec<String> = if x.ids.is_empty() {
        st.treasury
            .instruments
            .iter()
            .filter(|(_, i)| {
                i.kind == Kind::Loan && i.closed.is_none() && i.currency == cfg.local_currency && i.loan.as_ref().is_some_and(|l| l.segment.is_some())
            })
            .map(|(id, _)| id.clone())
            .collect()
    } else {
        x.ids.clone()
    };
    let mut cur: Option<String> = None;
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Current maturities of loans at {}", x.date));
    for id in &ids {
        let (_, l) = state(st, id)?;
        let c = &l.contract;
        if cur.as_ref().is_some_and(|k| *k != c.currency) {
            return Err(invalid("loans of one split must share a currency".into()));
        }
        cur = Some(c.currency.clone());
        let cp = current_portion(l, x.date);
        if cp.is_zero() {
            continue;
        }
        let s = sign(c);
        let text = format!("Loan {} due within 12 months", c.id);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Principal)?, &c.currency, -s * cp, x.date, &c.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, &c.product, Role::Current)?, &c.currency, s * cp, x.date, &c.id, &text)?);
    }
    if d.lines.is_empty() {
        return Err(invalid("no loan has principal due within twelve months".into()));
    }
    d.currency = cur.unwrap_or_else(|| cfg.local_currency.clone());
    d.reverse_on = Some(x.date.add_days(1));
    Ok(d)
}

/// Repayment schedule of a loan: (date, interest, principal, capitalised) for the current
/// segment, with the effective rate per month (TRY-018).
pub fn loan_schedule(st: &State, id: &str) -> R<(Decimal, Vec<Row>)> {
    let (_, l) = state(st, id)?;
    let s = l.segment.as_ref().ok_or_else(|| invalid(format!("loan {id} is not drawn")))?;
    Ok((s.eir, s.rows.clone()))
}

use crate::engine::{div, mul};
