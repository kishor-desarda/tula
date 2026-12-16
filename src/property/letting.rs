//! Letting of rental units (the property spec part A). The rental contract is the lease module's
//! lessor operating lease; this module adds the unit, the deposit received, incentives,
//! service-charge advances, modification and termination.

use super::*;
use crate::lease::{LeaseDate, LeaseEvent, LeaseItem, LeaseRecord, LeaseRequest, LeaseRole, Segment};
use crate::treasury::math;

fn item(st: &State, id: &str) -> R<LettingItem> {
    let li = letting(st, id).ok_or_else(|| invalid(format!("unknown letting {id}")))?;
    if let Some(t) = li.terminated {
        return Err(invalid(format!("letting {id} ended on {t}")));
    }
    Ok(li)
}

fn lease_item<'a>(st: &'a State, id: &str) -> R<&'a LeaseItem> {
    st.lease.items.get(id).ok_or_else(|| invalid(format!("letting {id} has no lease contract")))
}

/// Deposit at amortised cost: (interest unwound, deferred rent released), cumulative to `to`.
fn deposit_cum(t: &LettingTerms, to: Date, dp: u32) -> R<(Decimal, Decimal)> {
    let (Some(dep), Some(refund)) = (&t.deposit, t.deposit_refund) else { return Ok((Decimal::ZERO, Decimal::ZERO)) };
    let Some(rate) = dep.rate else { return Ok((Decimal::ZERO, Decimal::ZERO)) };
    let extra = math::sub(dep.amount, t.deposit_initial)?;
    let interest = if to >= refund {
        extra
    } else if to <= t.start {
        Decimal::ZERO
    } else {
        round_to(math::accrued(t.start, t.start, 1, math::per_months(rate, 1)?, t.deposit_initial, &[], to)?, dp).min(extra)
    };
    let deferred = straight(extra, t.start, t.end, to, dp)?;
    Ok((interest, deferred))
}

/// The landlord's own run lines (incentive, deposit interest, deferred rent) up to `date`;
/// nothing if run that far already.
fn own_run(cfg: &Config, st: &State, id: &str, li: &LettingItem, date: Date, d: &mut Draft) -> R<()> {
    if date <= li.ran_to {
        return Ok(());
    }
    let c = &lease_item(st, id)?.contract;
    let t = &li.terms;
    let cur = t.currency.clone();
    let dp = decimals(cfg, &cur)?;
    let text = format!("Letting {id} to {date}");
    let inc = straight(li.incentive_amount, li.incentive_from, li.end, date, dp)?;
    let di = math::sub(inc, li.posted_incentive)?;
    if !di.is_zero() {
        d.lines.push(line(cfg, &lease_acct(cfg, c, LRole::LeaseIncome)?, &cur, di, date, id, "Lease incentive spread")?);
        d.lines.push(line(cfg, &acct(cfg, PRole::Incentive)?, &cur, -di, date, id, "Lease incentive spread")?);
    }
    let (mut interest, deferred) = deposit_cum(t, date, dp)?;
    if li.deposit_refunded {
        interest = li.posted_interest;
    }
    let dint = math::sub(interest, li.posted_interest)?;
    if !dint.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, PRole::DepositInterest)?, &cur, dint, date, id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, PRole::DepositReceived)?, &cur, -dint, date, id, &text)?);
    }
    let ddef = math::sub(deferred, li.posted_deferred)?;
    if !ddef.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, PRole::DeferredRent)?, &cur, ddef, date, id, "Deferred rent released")?);
        d.lines.push(line(cfg, &lease_acct(cfg, c, LRole::LeaseIncome)?, &cur, -ddef, date, id, "Deferred rent released")?);
    }
    d.property.push(PropertyRecord { id: id.to_string(), event: PropertyEvent::Ran { to: date, incentive: inc, interest, deferred } });
    Ok(())
}

/// The lease run up to `date` if the lease is open and has not run that far.
fn lease_run(cfg: &Config, st: &State, id: &str, date: Date, d: &mut Draft) -> R<bool> {
    let Some(i) = st.lease.items.get(id) else { return Ok(false) };
    if i.closed.is_some() || date <= i.ran_to {
        return Ok(false);
    }
    let x = crate::lease::post(cfg, st, &LeaseRequest::Run(LeaseDate { id: id.to_string(), date }))?;
    merge(d, x);
    Ok(true)
}

pub(super) fn let_unit(cfg: &Config, st: &State, x: &Letting) -> R<Draft> {
    let p = pcfg(cfg)?;
    let c = &x.lease;
    if c.role != LeaseRole::LessorOperating {
        return Err(invalid(format!("letting {}: a rental contract is an operating lease of the lessor", c.id)));
    }
    let unit = p.units.get(&x.unit).ok_or_else(|| invalid(format!("unknown rental unit {}", x.unit)))?;
    if !p.properties.contains_key(&unit.property) {
        return Err(invalid(format!("rental unit {}: unknown property {}", x.unit, unit.property)));
    }
    if letting(st, &c.id).is_some() {
        return Err(invalid(format!("letting id {} is taken", c.id)));
    }
    let end = c.end();
    for (other, l) in lettings(st) {
        let l_end = l.terminated.unwrap_or(l.end);
        if l.terms.unit == x.unit && l.terms.start < end && c.start < l_end {
            return Err(invalid(format!("rental unit {} is let under {other} until {l_end}", x.unit)));
        }
    }
    let mut d = crate::lease::post(cfg, st, &LeaseRequest::Create(Box::new(c.clone())))?;
    d.doc_type = p.doc_type.clone();
    let cur = c.currency.clone();
    let dp = decimals(cfg, &cur)?;
    let id = c.id.clone();
    let date = c.start;
    let (mut initial, mut refund) = (Decimal::ZERO, None);
    if let Some(dep) = &x.deposit {
        let r = dep.refund.unwrap_or(end);
        if dep.amount <= Decimal::ZERO || big(dep.amount) || r <= c.start || dep.rate.is_some_and(|x| x < Decimal::ZERO || x > math::MAX_RATE_PCT) {
            return Err(invalid(format!("letting {id}: deposit amount, rate or refund date invalid")));
        }
        let fv = match dep.rate {
            None => dep.amount,
            Some(rate) => round_to(math::present_value(c.start, c.start, 1, math::per_months(rate, 1)?, &[(r, dep.amount)])?, dp),
        };
        d.lines.push(partner_line(cfg, &c.partner_account, Some(&c.partner), &cur, dep.amount, date, &id, "Security deposit received")?);
        d.lines.push(line(cfg, &acct(cfg, PRole::DepositReceived)?, &cur, -fv, date, &id, "Security deposit received")?);
        let extra = math::sub(dep.amount, fv)?;
        if !extra.is_zero() {
            d.lines.push(line(
                cfg,
                &acct(cfg, PRole::DeferredRent)?,
                &cur,
                -extra,
                date,
                &id,
                "Deposit above its fair value: rent received in advance",
            )?);
        }
        (initial, refund) = (fv, Some(r));
    }
    let mut incentive = Decimal::ZERO;
    if let Some(inc) = &x.incentive {
        if inc.amount <= Decimal::ZERO || big(inc.amount) {
            return Err(invalid(format!("letting {id}: incentive must be positive")));
        }
        let off = inc.offset_account.clone().unwrap_or_else(|| c.partner_account.clone());
        let partner = inc.partner.clone().unwrap_or_else(|| c.partner.clone());
        d.lines.push(line(cfg, &acct(cfg, PRole::Incentive)?, &cur, inc.amount, date, &id, "Lease incentive granted")?);
        d.lines.push(partner_line(cfg, &off, Some(&partner), &cur, -inc.amount, date, &id, "Lease incentive granted")?);
        incentive = inc.amount;
    }
    if let Some(sc) = &x.service_charge {
        if sc.advance < Decimal::ZERO || big(sc.advance) {
            return Err(invalid(format!("letting {id}: service-charge advance must not be negative")));
        }
        if cur != cfg.local_currency {
            return Err(invalid(format!("letting {id}: service charges are settled in company currency")));
        }
        if let Some(code) = &sc.tax_code {
            if crate::tax::tax_code(cfg, code)?.kind != crate::tax::TaxKind::Output {
                return Err(invalid(format!("tax code {code} is not an output tax code")));
            }
        }
    }
    if let Some(sr) = &x.sales_rent {
        super::sales::validate(sr, &id)?;
    }
    settle_fx(cfg, &cur, date, &id, &mut d)?;
    let terms = LettingTerms {
        unit: x.unit.clone(),
        partner: c.partner.clone(),
        partner_account: c.partner_account.clone(),
        currency: cur,
        start: c.start,
        end,
        deposit: x.deposit.clone(),
        deposit_initial: initial,
        deposit_refund: refund,
        incentive,
        service_charge: x.service_charge.clone(),
        sales_rent: x.sales_rent.clone(),
    };
    d.property.push(PropertyRecord { id, event: PropertyEvent::Let(Box::new(terms)) });
    d.event = d.lines.is_empty();
    Ok(d)
}

pub(super) fn run(cfg: &Config, st: &State, x: &PropertyDate) -> R<Draft> {
    let li = item(st, &x.id)?;
    let mut d = base(cfg, x.date, &li.terms.currency, format!("Letting {} run", x.id))?;
    let leased = lease_run(cfg, st, &x.id, x.date, &mut d)?;
    if !leased && x.date <= li.ran_to {
        return Err(invalid(format!("letting {} has run to {} already", x.id, li.ran_to)));
    }
    own_run(cfg, st, &x.id, &li, x.date, &mut d)?;
    settle_fx(cfg, &li.terms.currency, x.date, &x.id, &mut d)?;
    d.event = d.lines.is_empty();
    Ok(d)
}

pub(super) fn bill(cfg: &Config, st: &State, x: &PropertyDate) -> R<Draft> {
    let li = item(st, &x.id)?;
    let t = &li.terms;
    let cur = t.currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Letting {} rent", x.id))?;
    // The lease module's invoice: runs the lease to the date, bills the rent with its tax.
    let rent = crate::lease::post(cfg, st, &LeaseRequest::Pay(LeaseDate { id: x.id.clone(), date: x.date }))?;
    merge(&mut d, rent);
    own_run(cfg, st, &x.id, &li, x.date, &mut d)?;
    if let Some(sc) = &t.service_charge {
        if !sc.advance.is_zero() {
            let text = "Service-charge advance";
            d.lines.push(partner_line(cfg, &t.partner_account, Some(&t.partner), &cur, sc.advance, x.date, &x.id, text)?);
            let pi = d.lines.len() - 1;
            d.lines.push(line(cfg, &acct(cfg, PRole::ServiceAdvance)?, &cur, -sc.advance, x.date, &x.id, text)?);
            if let Some(code) = &sc.tax_code {
                output_tax(cfg, code, &cur, x.date, &mut d, pi)?;
            }
        }
    }
    if let Some(sr) = &t.sales_rent {
        if !sr.advance.is_zero() {
            let text = "Sales-based rent advance";
            d.lines.push(partner_line(cfg, &t.partner_account, Some(&t.partner), &cur, sr.advance, x.date, &x.id, text)?);
            let pi = d.lines.len() - 1;
            d.lines.push(line(cfg, &acct(cfg, PRole::SalesRentAdvance)?, &cur, -sr.advance, x.date, &x.id, text)?);
            let code = lease_item(st, &x.id)?.contract.payment_tax.as_ref().and_then(|p| p.tax_code.clone());
            if let Some(code) = code {
                output_tax(cfg, &code, &cur, x.date, &mut d, pi)?;
            }
        }
    }
    settle_fx(cfg, &cur, x.date, &x.id, &mut d)?;
    Ok(d)
}

pub(super) fn variable(cfg: &Config, st: &State, x: &VariableRent) -> R<Draft> {
    let li = item(st, &x.id)?;
    if x.amount <= Decimal::ZERO || big(x.amount) {
        return Err(invalid(format!("letting {}: variable rent must be positive", x.id)));
    }
    let c = &lease_item(st, &x.id)?.contract;
    let t = &li.terms;
    let cur = t.currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Letting {} variable rent", x.id))?;
    let text = "Variable rent";
    d.lines.push(partner_line(cfg, &t.partner_account, Some(&t.partner), &cur, x.amount, x.date, &x.id, text)?);
    let pi = d.lines.len() - 1;
    d.lines.push(line(cfg, &lease_acct(cfg, c, LRole::LeaseIncome)?, &cur, -x.amount, x.date, &x.id, text)?);
    if let Some(code) = c.payment_tax.as_ref().and_then(|p| p.tax_code.as_ref()) {
        output_tax(cfg, code, &cur, x.date, &mut d, pi)?;
    }
    settle_fx(cfg, &cur, x.date, &x.id, &mut d)?;
    Ok(d)
}

/// Common start of a modification or termination: every rent due by the date billed, the
/// lease and the landlord's items run to the date.
fn begin(cfg: &Config, st: &State, id: &str, date: Date, what: &str) -> R<(LettingItem, LeaseContract, Draft)> {
    let li = item(st, id)?;
    let i = lease_item(st, id)?;
    if i.closed.is_some() {
        return Err(invalid(format!("letting {id}: the lease term has ended")));
    }
    if i.next_payment().is_some_and(|(due, _)| due <= date) {
        return Err(invalid(format!("letting {id}: rent due on or before {date} is not billed yet")));
    }
    if date < i.ran_to || date < li.ran_to {
        return Err(invalid(format!("letting {id} has run beyond {date}")));
    }
    let mut d = base(cfg, date, &li.terms.currency, format!("Letting {id} {what}"))?;
    lease_run(cfg, st, id, date, &mut d)?;
    own_run(cfg, st, id, &li, date, &mut d)?;
    Ok((li, i.contract.clone(), d))
}

/// Ind AS 116.87 / IFRS 16.87: a modified operating lease is a new lease from the date; the
/// accrued rent (income recognised, not yet billed) and the incentive left are part of it.
pub(super) fn modify(cfg: &Config, st: &State, x: &Modify) -> R<Draft> {
    let (li, c, mut d) = begin(cfg, st, &x.id, x.date, "modification")?;
    if x.end <= x.date || x.payments.len() > math::MAX_PERIODS as usize {
        return Err(invalid(format!("letting {}: new end must be after {}", x.id, x.date)));
    }
    if x.payments.iter().any(|(p, a)| *p <= x.date || *p > x.end || *a < Decimal::ZERO || big(*a))
        || x.payments.windows(2).any(|w| matches!(w, [a, b] if a.0 > b.0))
    {
        return Err(invalid(format!("letting {}: payments must fall after {} and by the new end, in order, not negative", x.id, x.date)));
    }
    let accrued_acct = lease_acct(cfg, &c, LRole::Accrued)?;
    let accrued = balance3(st, &d.lines, &accrued_acct, &x.id).0;
    let total = math::sub(math::sum(x.payments.iter().map(|p| p.1))?, accrued)?;
    if total < Decimal::ZERO {
        return Err(invalid(format!("letting {}: the new payments are below the accrued rent {accrued}", x.id)));
    }
    let seg = Segment {
        start: x.date,
        rate: c.rate,
        liability: Decimal::ZERO,
        rou: Decimal::ZERO,
        dep_end: x.end,
        flows: x.payments.clone(),
        straight_line: Some(total),
    };
    d.lease.push(LeaseRecord { id: x.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    let left = balance3(st, &d.lines, &acct(cfg, PRole::Incentive)?, &x.id).0;
    let _ = li;
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::Modified { date: x.date, end: x.end, incentive: left } });
    settle_fx(cfg, &c.currency, x.date, &x.id, &mut d)?;
    d.event = d.lines.is_empty();
    Ok(d)
}

/// Deposit refund lines: the liability cleared at book value, early-refund interest, the
/// tenant credited with the amount less the part retained.
fn refund_lines(cfg: &Config, st: &State, id: &str, li: &LettingItem, date: Date, retained: Decimal, d: &mut Draft) -> R<()> {
    let t = &li.terms;
    let Some(dep) = &t.deposit else { return Err(invalid(format!("letting {id} has no deposit"))) };
    if li.deposit_refunded {
        return Err(invalid(format!("letting {id}: deposit refunded already")));
    }
    if retained < Decimal::ZERO || retained > dep.amount {
        return Err(invalid(format!("letting {id}: retained part must be between 0 and the deposit")));
    }
    let cur = t.currency.clone();
    let dacc = acct(cfg, PRole::DepositReceived)?;
    let (bd, bl, bg) = balance3(st, &d.lines, &dacc, id);
    let text = "Security deposit refunded";
    let mut l = line(cfg, &dacc, &cur, -bd, date, id, text)?;
    (l.local, l.group) = (-bl, -bg);
    d.lines.push(l);
    let catch_up = math::add(dep.amount, bd)?;
    if !catch_up.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, PRole::DepositInterest)?, &cur, catch_up, date, id, "Deposit interest on early refund")?);
    }
    d.lines.push(partner_line(cfg, &t.partner_account, Some(&t.partner), &cur, -(dep.amount - retained), date, id, text)?);
    if !retained.is_zero() {
        let other = acct(cfg, PRole::OtherIncome).or_else(|_| lease_acct(cfg, &lease_item(st, id)?.contract, LRole::LeaseIncome))?;
        d.lines.push(line(cfg, &other, &cur, -retained, date, id, "Deposit retained")?);
    }
    d.property.push(PropertyRecord { id: id.to_string(), event: PropertyEvent::DepositRefunded { date } });
    Ok(())
}

pub(super) fn refund(cfg: &Config, st: &State, x: &DepositRefund) -> R<Draft> {
    let li = letting(st, &x.id).ok_or_else(|| invalid(format!("unknown letting {}", x.id)))?;
    let mut d = base(cfg, x.date, &li.terms.currency, format!("Letting {} deposit refund", x.id))?;
    if li.terminated.is_none() {
        own_run(cfg, st, &x.id, &li, x.date, &mut d)?;
    }
    refund_lines(cfg, st, &x.id, &li, x.date, x.retained, &mut d)?;
    settle_fx(cfg, &li.terms.currency, x.date, &x.id, &mut d)?;
    Ok(d)
}

/// Early termination: accrued rent, incentive and deferred rent left go to lease income; the
/// termination fee is billed; the deposit is refunded (less the part retained).
pub(super) fn terminate(cfg: &Config, st: &State, x: &EndLetting) -> R<Draft> {
    let (li, c, mut d) = begin(cfg, st, &x.id, x.date, "termination")?;
    if x.penalty < Decimal::ZERO || big(x.penalty) {
        return Err(invalid("termination fee must not be negative".to_string()));
    }
    let cur = c.currency.clone();
    let income = lease_acct(cfg, &c, LRole::LeaseIncome)?;
    let text = "Letting terminated";
    clear_against(cfg, st, &mut d, &lease_acct(cfg, &c, LRole::Accrued)?, &income, &cur, x.date, &x.id, text)?;
    if li.incentive_amount > Decimal::ZERO || li.terms.incentive > Decimal::ZERO {
        clear_against(cfg, st, &mut d, &acct(cfg, PRole::Incentive)?, &income, &cur, x.date, &x.id, text)?;
    }
    if li.terms.deposit.as_ref().is_some_and(|dep| dep.rate.is_some()) {
        clear_against(cfg, st, &mut d, &acct(cfg, PRole::DeferredRent)?, &income, &cur, x.date, &x.id, text)?;
    }
    if !x.penalty.is_zero() {
        let other = acct(cfg, PRole::OtherIncome).unwrap_or_else(|_| income.clone());
        d.lines.push(partner_line(cfg, &c.partner_account, Some(&c.partner), &cur, x.penalty, x.date, &x.id, "Termination fee")?);
        d.lines.push(line(cfg, &other, &cur, -x.penalty, x.date, &x.id, "Termination fee")?);
    }
    if li.terms.deposit.is_some() && !li.deposit_refunded {
        refund_lines(cfg, st, &x.id, &li, x.date, x.retained, &mut d)?;
    } else if !x.retained.is_zero() {
        return Err(invalid(format!("letting {}: no deposit to retain", x.id)));
    }
    settle_fx(cfg, &cur, x.date, &x.id, &mut d)?;
    d.lease.push(LeaseRecord { id: x.id.clone(), event: LeaseEvent::Terminated { date: x.date } });
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::Terminated { date: x.date } });
    Ok(d)
}
