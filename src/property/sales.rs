//! Sales-based rent from the sales tenants report (the property spec part I). A letting with
//! `SalesRent` carries tiers (a rate in % on the sales above each breakpoint up to the next), an
//! optional minimum and maximum per settlement period and an advance billed with each rent.
//! Tenants report their sales by period (`ReportSales`, a record without value); a settlement
//! of a period (`SettleSalesRent`) adds up the reports in it, works out the rent, clears the
//! advances billed in the period at their book values and invoices the balance (or credits it)
//! with the letting's output tax code.
//!
//! The breakpoints, minimum and maximum are for the agreement's settlement period (default the
//! calendar year). Several settlements within one period are cumulative by default: each works
//! out the rent on the sales from the start of the period with the period's terms and charges
//! it less the rent settled before in the period; the minimum applies at the settlement that
//! closes the period. A period the letting covers only in part has its breakpoints, minimum
//! and maximum prorated (full months by default, or days). The rent is income at the
//! settlement by default; as an option it is income as the sales occur (IFRS 16.81, variable
//! payments that depend on sales): each report accrues the rent the sales reported so far in
//! the period earn, less what is recognised already, and the settlement clears the accruals at
//! their book values.

use super::*;
use crate::treasury::math;

const MAX_TIERS: usize = 100;

pub(super) fn validate(sr: &SalesRent, id: &str) -> R<()> {
    let bad = |what: &str| Err(invalid(format!("letting {id}: sales-based rent {what}")));
    if sr.tiers.is_empty() || sr.tiers.len() > MAX_TIERS {
        return bad("needs 1 to 100 tiers");
    }
    for t in &sr.tiers {
        if t.breakpoint < Decimal::ZERO
            || big(t.breakpoint)
            || t.rate < Decimal::ZERO
            || t.rate > Decimal::ONE_HUNDRED
            || t.minimum.is_some_and(|m| m < Decimal::ZERO || big(m))
        {
            return bad("breakpoints must not be negative and rates must be 0 to 100 %");
        }
    }
    if sr.tiers.windows(2).any(|w| matches!(w, [a, b] if a.breakpoint >= b.breakpoint)) {
        return bad("breakpoints must ascend");
    }
    for m in [sr.minimum, sr.maximum].into_iter().flatten() {
        if m < Decimal::ZERO || big(m) {
            return bad("minimum and maximum must not be negative");
        }
    }
    if let (Some(lo), Some(hi)) = (sr.minimum, sr.maximum) {
        if lo > hi {
            return bad("minimum is above the maximum");
        }
    }
    if sr.advance < Decimal::ZERO || big(sr.advance) {
        return bad("advance must not be negative");
    }
    if let Some(p) = &sr.period {
        if ![1, 2, 3, 4, 6, 12].contains(&p.months) || p.first_month.is_some_and(|m| !(1..=12).contains(&m)) {
            return bad("period must be 1, 2, 3, 4, 6 or 12 months from a month 1 to 12");
        }
    }
    Ok(())
}

/// The settlement period of `sr` containing `date` (first and last day).
pub fn sales_period(sr: &SalesRent, date: Date) -> (Date, Date) {
    let (months, first) = match &sr.period {
        Some(p) => (i64::from(p.months.max(1)), i64::from(p.first_month.unwrap_or(1).clamp(1, 12))),
        None => (12, 1),
    };
    let idx = i64::from(date.y) * 12 + i64::from(date.m) - 1 - (first - 1);
    let start_idx = idx - idx.rem_euclid(months) + (first - 1);
    let start = Date::new(start_idx.div_euclid(12) as i32, (start_idx.rem_euclid(12) + 1) as u32, 1);
    let end = start.add_months(months as u32, Some(1)).add_days(-1);
    (start, end)
}

/// Full calendar months from `a` to `b` (both included).
fn full_months(a: Date, b: Date) -> i64 {
    let mut c = if a.d == 1 { a } else { Date::new(a.y, a.m, 1).add_months(1, Some(1)) };
    let mut n = 0;
    while n < 1200 && c.add_months(1, Some(1)).add_days(-1) <= b {
        n += 1;
        c = c.add_months(1, Some(1));
    }
    n
}

/// Share of the period `projects` to `pe` the letting covers, as the proration rule counts it.
fn fraction(sr: &SalesRent, li: &LettingItem, ps: Date, pe: Date) -> R<Decimal> {
    let last = li.terminated.unwrap_or(li.end).add_days(-1);
    let (at_start, at_end) = match sr.proration {
        SalesProration::Always => (true, true),
        SalesProration::Never => (false, false),
        SalesProration::AtStart => (true, false),
        SalesProration::AtEnd => (false, true),
    };
    let a = if at_start { ps.max(li.terms.start) } else { ps };
    let b = if at_end { pe.min(last) } else { pe };
    if a == ps && b == pe {
        return Ok(Decimal::ONE);
    }
    if b < a {
        return Ok(Decimal::ZERO);
    }
    let days = || -> R<Decimal> { crate::engine::div(Decimal::from(a.days_until(b) + 1), Decimal::from(ps.days_until(pe) + 1)) };
    match sr.proration_basis {
        ProrationBasis::Days => days(),
        ProrationBasis::Months => {
            let (n, all) = (full_months(a, b), full_months(ps, pe));
            // A letting shorter than a full month in the period counts its days.
            if n == 0 || all == 0 {
                days()
            } else {
                crate::engine::div(Decimal::from(n), Decimal::from(all))
            }
        }
    }
}

/// The terms with breakpoints, tier minimums, minimum and maximum times `f` (rounded to `dp`).
pub fn prorated(sr: &SalesRent, f: Decimal, dp: u32) -> R<SalesRent> {
    let mut t = sr.clone();
    if f == Decimal::ONE {
        return Ok(t);
    }
    let p = |x: Decimal| -> R<Decimal> { Ok(round_to(crate::engine::mul(x, f)?, dp)) };
    for tier in &mut t.tiers {
        tier.breakpoint = p(tier.breakpoint)?;
        tier.minimum = tier.minimum.map(&p).transpose()?;
    }
    t.minimum = t.minimum.map(&p).transpose()?;
    t.maximum = t.maximum.map(&p).transpose()?;
    Ok(t)
}

/// Rent of `sales` under `terms`; without the period's minimum unless `with_minimum`.
fn rent_of(terms: &SalesRent, sales: Decimal, dp: u32, with_minimum: bool) -> R<Decimal> {
    if with_minimum {
        return sales_rent(terms, sales, dp);
    }
    let t = SalesRent { minimum: None, ..terms.clone() };
    sales_rent(&t, sales, dp)
}

fn within(r: (Date, Date), ps: Date, pe: Date) -> bool {
    r.0 >= ps && r.1 <= pe
}

/// Report `k` is not covered by a settlement.
fn unsettled(s: &SalesItem, k: usize) -> bool {
    let Some((f, t, _)) = s.reports.get(k) else { return false };
    !s.settled.iter().any(|(a, b, _, _)| overlaps((*a, *b), (*f, *t)))
}

/// The period's terms, prorated for the part of it the letting covers.
fn period_terms(sr: &SalesRent, li: &LettingItem, ps: Date, pe: Date, dp: u32) -> R<SalesRent> {
    prorated(sr, fraction(sr, li, ps, pe)?, dp)
}

/// Rent to accrue on a new report of `sales` from `from`: the rent the sales reported so far
/// earn (without the minimum) less what is recognised already.
fn accrual(sr: &SalesRent, li: &LettingItem, s: &SalesItem, from: Date, sales: Decimal, dp: u32) -> R<Decimal> {
    let mut total = sales;
    let mut recognised = Decimal::ZERO;
    let terms = match sr.settlement {
        SalesSettlementMode::Cumulative => {
            let (ps, pe) = sales_period(sr, from);
            for (k, (f, t, v)) in s.reports.iter().enumerate() {
                if within((*f, *t), ps, pe) {
                    total = math::add(total, *v)?;
                    if unsettled(s, k) {
                        recognised = math::add(recognised, s.accrued.get(k).copied().unwrap_or_default())?;
                    }
                }
            }
            for (f, t, _, rent) in &s.settled {
                if within((*f, *t), ps, pe) {
                    recognised = math::add(recognised, *rent)?;
                }
            }
            period_terms(sr, li, ps, pe, dp)?
        }
        SalesSettlementMode::PerSettlement => {
            for (k, (_, _, v)) in s.reports.iter().enumerate() {
                if unsettled(s, k) {
                    total = math::add(total, *v)?;
                    recognised = math::add(recognised, s.accrued.get(k).copied().unwrap_or_default())?;
                }
            }
            sr.clone()
        }
    };
    math::sub(rent_of(&terms, total, dp, false)?, recognised)
}

fn income_acct(cfg: &Config, c: &LeaseContract) -> R<String> {
    acct(cfg, PRole::SalesRent).or_else(|_| lease_acct(cfg, c, LRole::LeaseIncome))
}

fn accrued_acct(cfg: &Config, c: &LeaseContract) -> R<String> {
    acct(cfg, PRole::SalesRentAccrued).or_else(|_| lease_acct(cfg, c, LRole::Accrued))
}

/// The accrued sales-based rent of a letting on its own account is the rent accrued on the
/// reports not yet settled.
pub(super) fn audit(cfg: &Config, st: &State, id: &str, bal: &dyn Fn(PRole, &str) -> Decimal) -> Result<(), String> {
    if acct(cfg, PRole::SalesRentAccrued).is_err() {
        return Ok(());
    }
    let s = sales_item(st, id);
    let open: Decimal = (0..s.reports.len()).filter(|k| unsettled(&s, *k)).map(|k| s.accrued.get(k).copied().unwrap_or_default()).sum();
    if bal(PRole::SalesRentAccrued, id) != open {
        return Err(format!("letting {id}: accrued sales-based rent {} on the ledger, {open} by the reports", bal(PRole::SalesRentAccrued, id)));
    }
    Ok(())
}

/// Sales-based rent of `sales` for one settlement period: each tier reached (sales at or above
/// its breakpoint) earns its rate on the sales above its breakpoint up to the next, rounded to
/// `dp`, at least the tier's minimum; the sum is then at least the minimum and at most the
/// maximum of the period.
pub fn sales_rent(sr: &SalesRent, sales: Decimal, dp: u32) -> Result<Decimal, Rejection> {
    let mut rent = Decimal::ZERO;
    for (k, t) in sr.tiers.iter().enumerate() {
        if sales < t.breakpoint {
            continue;
        }
        let top = match sr.tiers.get(k + 1) {
            Some(next) => sales.min(next.breakpoint),
            None => sales,
        };
        let band = math::sub(top, t.breakpoint)?.max(Decimal::ZERO);
        let mut part = round_to(crate::engine::div(crate::engine::mul(band, t.rate)?, Decimal::ONE_HUNDRED)?, dp);
        if let Some(m) = t.minimum {
            part = part.max(m);
        }
        rent = math::add(rent, part)?;
    }
    if let Some(lo) = sr.minimum {
        rent = rent.max(lo);
    }
    if let Some(hi) = sr.maximum {
        rent = rent.min(hi);
    }
    Ok(rent)
}

fn overlaps(a: (Date, Date), b: (Date, Date)) -> bool {
    a.0 <= b.1 && b.0 <= a.1
}

/// The letting and its sales-based rent terms.
fn terms(st: &State, id: &str) -> R<(LettingItem, SalesRent)> {
    let li = letting(st, id).ok_or_else(|| invalid(format!("unknown letting {id}")))?;
    let sr = li.terms.sales_rent.clone().ok_or_else(|| invalid(format!("letting {id} has no sales-based rent")))?;
    Ok((li, sr))
}

fn period(from: Date, to: Date) -> R<()> {
    if !from.valid() || !to.valid() || to < from {
        return Err(invalid("sales period invalid".to_string()));
    }
    Ok(())
}

pub(super) fn report(cfg: &Config, st: &State, x: &SalesReport) -> R<Draft> {
    let (li, sr) = terms(st, &x.id)?;
    period(x.from, x.to)?;
    let end = li.terminated.unwrap_or(li.end);
    if x.from < li.terms.start || x.to >= end {
        return Err(invalid(format!("letting {}: sales must fall from {} to before {end}", x.id, li.terms.start)));
    }
    if x.sales < Decimal::ZERO || big(x.sales) {
        return Err(invalid(format!("letting {}: reported sales must not be negative", x.id)));
    }
    let s = sales_item(st, &x.id);
    if let Some((f, t, _)) = s.reports.iter().find(|(f, t, _)| overlaps((*f, *t), (x.from, x.to))) {
        return Err(invalid(format!("letting {}: sales from {f} to {t} are reported already", x.id)));
    }
    if let Some((f, t, _, _)) = s.settled.iter().find(|(f, t, _, _)| overlaps((*f, *t), (x.from, x.to))) {
        return Err(invalid(format!("letting {}: sales-based rent from {f} to {t} is settled", x.id)));
    }
    if sr.settlement == SalesSettlementMode::Cumulative {
        let (ps, pe) = sales_period(&sr, x.from);
        if x.to > pe {
            return Err(invalid(format!("letting {}: a sales report lies within one settlement period ({ps} to {pe})", x.id)));
        }
    }
    let cur = li.terms.currency.clone();
    let mut d = base(cfg, x.to, &cur, format!("Letting {} sales {} to {}", x.id, x.from, x.to))?;
    let mut accrued = Decimal::ZERO;
    if sr.recognition == SalesRecognition::OnReport {
        let dp = decimals(cfg, &cur)?;
        accrued = accrual(&sr, &li, &s, x.from, x.sales, dp)?;
        if !accrued.is_zero() {
            let c = &st.lease.items.get(&x.id).ok_or_else(|| invalid(format!("letting {} has no lease contract", x.id)))?.contract;
            let text = format!("Sales-based rent accrued {} to {}", x.from, x.to);
            d.lines.push(line(cfg, &accrued_acct(cfg, c)?, &cur, accrued, x.to, &x.id, &text)?);
            d.lines.push(line(cfg, &income_acct(cfg, c)?, &cur, -accrued, x.to, &x.id, &text)?);
        }
    }
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::SalesReported { from: x.from, to: x.to, sales: x.sales, accrued } });
    d.event = d.lines.is_empty();
    Ok(d)
}

/// Documents that settle sales-based rent of `id`, and their reversals: their advance lines
/// are not advances.
fn settlement_docs(st: &State, id: &str) -> BTreeSet<String> {
    let is_settlement = |d: &Document| d.property.iter().any(|r| r.id == id && matches!(r.event, PropertyEvent::SalesSettled { .. }));
    let mut out: BTreeSet<String> = st.documents.values().filter(|d| is_settlement(d)).map(|d| d.number.clone()).collect();
    let rev: Vec<String> = st.documents.values().filter(|d| d.reverses.as_ref().is_some_and(|o| out.contains(o))).map(|d| d.number.clone()).collect();
    out.extend(rev);
    out
}

pub(super) fn settle(cfg: &Config, st: &State, x: &SalesSettlement) -> R<Draft> {
    let (li, sr) = terms(st, &x.id)?;
    period(x.from, x.to)?;
    let c = &st.lease.items.get(&x.id).ok_or_else(|| invalid(format!("letting {} has no lease contract", x.id)))?.contract;
    let s = sales_item(st, &x.id);
    if let Some((f, t, _, _)) = s.settled.iter().find(|(f, t, _, _)| overlaps((*f, *t), (x.from, x.to))) {
        return Err(invalid(format!("letting {}: sales-based rent from {f} to {t} is settled", x.id)));
    }
    let mut reported = Vec::new();
    let mut in_range = Vec::new();
    for (k, (f, t, v)) in s.reports.iter().enumerate() {
        if !overlaps((*f, *t), (x.from, x.to)) {
            continue;
        }
        if *f < x.from || *t > x.to {
            return Err(invalid(format!("letting {}: the sales report from {f} to {t} crosses the settlement period", x.id)));
        }
        reported.push(*v);
        in_range.push(k);
    }
    if reported.is_empty() {
        return Err(invalid(format!("letting {}: no sales reported from {} to {}", x.id, x.from, x.to)));
    }
    let sales = math::sum(reported)?;
    let cur = li.terms.currency.clone();
    let dp = decimals(cfg, &cur)?;
    let rent = match sr.settlement {
        SalesSettlementMode::PerSettlement => sales_rent(&sr, sales, dp)?,
        SalesSettlementMode::Cumulative => {
            let (ps, pe) = sales_period(&sr, x.from);
            if x.to > pe {
                return Err(invalid(format!("letting {}: a settlement lies within one settlement period ({ps} to {pe})", x.id)));
            }
            let earlier: Vec<&(Date, Date, Decimal, Decimal)> = s.settled.iter().filter(|(f, t, _, _)| within((*f, *t), ps, pe)).collect();
            let expect = earlier.iter().map(|(_, t, _, _)| *t).max().map_or(ps.max(li.terms.start), |t| t.add_days(1));
            if x.from != expect {
                return Err(invalid(format!("letting {}: the settlement starts on {expect}, after the earlier settlements of the period", x.id)));
            }
            let mut total = Decimal::ZERO;
            for (f, t, v) in &s.reports {
                if within((*f, *t), ps, x.to) {
                    total = math::add(total, *v)?;
                }
            }
            let settled = math::sum(earlier.iter().map(|(_, _, _, r)| *r))?;
            let last = pe.min(li.terminated.unwrap_or(li.end).add_days(-1));
            let cumulative = rent_of(&period_terms(&sr, &li, ps, pe, dp)?, total, dp, x.to >= last)?;
            math::sub(cumulative, settled)?
        }
    };
    let mut d = base(cfg, x.date, &cur, format!("Letting {} sales-based rent {} to {}", x.id, x.from, x.to))?;
    let text = format!("Sales-based rent {} to {}", x.from, x.to);
    // Rent accrued on the reports settled, cleared at its book values.
    let mut accrued = Decimal::ZERO;
    let (mut cl, mut cg) = (Decimal::ZERO, Decimal::ZERO);
    let acc = accrued_acct(cfg, c).ok();
    for k in &in_range {
        let a = s.accrued.get(*k).copied().unwrap_or_default();
        if a.is_zero() {
            continue;
        }
        accrued = math::add(accrued, a)?;
        let Some(acc) = &acc else { return Err(invalid(format!("letting {}: no account for accrued sales-based rent", x.id))) };
        let Some(doc) = s.report_docs.get(*k).and_then(|n| st.documents.get(n)) else { continue };
        for l in doc.lines.iter().filter(|l| l.account == *acc && l.assignment.as_deref() == Some(x.id.as_str())) {
            cl = math::add(cl, l.local)?;
            cg = math::add(cg, l.group)?;
        }
    }
    if let (false, Some(acc)) = (accrued.is_zero(), &acc) {
        let mut l = line(cfg, acc, &cur, -accrued, x.date, &x.id, &text)?;
        (l.local, l.group) = (-cl, -cg);
        d.lines.push(l);
    }
    // Advances billed in the period, at their book values.
    let (mut ad, mut al, mut ag) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    if let Ok(adv_acct) = acct(cfg, PRole::SalesRentAdvance) {
        let skip = settlement_docs(st, &x.id);
        for l in st
            .documents
            .values()
            .filter(|d| d.date >= x.from && d.date <= x.to && !skip.contains(&d.number))
            .flat_map(|d| d.lines.iter())
            .filter(|l| l.account == adv_acct && l.assignment.as_deref() == Some(x.id.as_str()))
        {
            ad = math::add(ad, l.doc)?;
            al = math::add(al, l.local)?;
            ag = math::add(ag, l.group)?;
        }
        if !(ad.is_zero() && al.is_zero() && ag.is_zero()) {
            let mut l = line(cfg, &adv_acct, &cur, -ad, x.date, &x.id, &text)?;
            (l.local, l.group) = (-al, -ag);
            d.lines.push(l);
        }
    }
    let advances = -ad;
    let income = math::sub(rent, accrued)?;
    if !income.is_zero() {
        d.lines.push(line(cfg, &income_acct(cfg, c)?, &cur, -income, x.date, &x.id, &text)?);
    }
    let balance = math::sub(rent, advances)?;
    if !balance.is_zero() {
        d.lines.push(partner_line(cfg, &li.terms.partner_account, Some(&li.terms.partner), &cur, balance, x.date, &x.id, &text)?);
        let pi = d.lines.len() - 1;
        if let Some(code) = c.payment_tax.as_ref().and_then(|p| p.tax_code.clone()) {
            output_tax(cfg, &code, &cur, x.date, &mut d, pi)?;
        }
    }
    settle_fx(cfg, &cur, x.date, &x.id, &mut d)?;
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::SalesSettled { from: x.from, to: x.to, sales, rent } });
    d.event = d.lines.is_empty();
    Ok(d)
}
