//! Micro and small suppliers: section 43B(h) of the Income-tax Act, the MSMED Act disclosure
//! with its compound interest, and the half-yearly MSME return (STA-080..085).

use super::*;
use crate::engine::{div, mul, round_to};

/// MSME data of a supplier: the statutory master, else the payment-program flag (a micro
/// enterprise without written agreement).
pub fn msme_of(cfg: &Config, partner: &str) -> Option<MsmeData> {
    if let Some(m) = cfg.statutory.msme.get(partner) {
        return Some(m.clone());
    }
    cfg.banking.partner(partner).filter(|p| p.msme).map(|_| MsmeData::default())
}

/// A supplier the payment rules cover: micro or small and not a trader.
pub fn covered(cfg: &Config, partner: &str) -> Option<MsmeData> {
    msme_of(cfg, partner).filter(|m| m.category != MsmeCategory::Medium && !m.trader)
}

/// Days allowed: those agreed in writing, at most 45; without agreement 15.
pub fn allowed_days(m: &MsmeData) -> i64 {
    m.agreed_days.map_or(15, |d| d.clamp(0, 45))
}

fn fy_end(fy: Date) -> Date {
    fy.add_months(12, None).add_days(-1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status43Bh {
    /// Paid within the allowed days: deductible in the year.
    PaidInTime,
    /// Paid late but within the same year: deductible in the year.
    PaidLateSameYear,
    /// Unpaid (or paid after the year) with the allowed days run out by year end:
    /// disallowed, deductible in the year of payment.
    Disallowed,
    /// Unpaid at year end, allowed days running past it: depends on payment in time.
    Pending,
    /// Disallowed in an earlier year and paid in this one: deductible now.
    AllowedFromEarlier,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row43Bh {
    pub item: ItemRef,
    pub partner: String,
    pub accepted: Date,
    /// The part of the invoice this row covers (the whole invoice unless paid in parts),
    /// credit positive.
    pub amount: Decimal,
    pub limit: Date,
    pub paid_on: Option<Date>,
    pub status: Status43Bh,
}

fn invoices(cfg: &Config, st: &State) -> Vec<(ItemRef, String, Date, Decimal, Date, MsmeData)> {
    let mut out = Vec::new();
    for d in live(st) {
        for l in &d.lines {
            if !l.open_item || l.special.is_some() || l.noted.is_some() || l.local >= Decimal::ZERO {
                continue;
            }
            if cfg.accounts.get(&l.account).is_none_or(|a| a.kind != AccountKind::Vendor) {
                continue;
            }
            let Some(p) = l.partner.as_deref() else { continue };
            let Some(m) = covered(cfg, p) else { continue };
            let it = ItemRef { document: d.number.clone(), line: l.no };
            let accepted = st.baselines.get(&it).copied().or(l.baseline).unwrap_or(d.date);
            let limit = accepted.add_days(allowed_days(&m));
            out.push((it, p.to_string(), accepted, -l.local, limit, m));
        }
    }
    out
}

/// Items that settle a covered invoice: the invoice, the residual items that carry its rest
/// forward (credit, referring to it or to an earlier residual) and the partial payments and
/// credit memos referring to any of them (debit).
struct Family {
    credits: Vec<(ItemRef, Date, Decimal)>,
    debits: Vec<(ItemRef, Date, Decimal)>,
}

/// Vendor lines that refer to an invoice item: credits (residual items) and debits (partial
/// payments, credit memos), keyed by the item they refer to.
fn referring(cfg: &Config, st: &State) -> BTreeMap<ItemRef, Vec<(ItemRef, Date, Decimal)>> {
    let mut out: BTreeMap<ItemRef, Vec<(ItemRef, Date, Decimal)>> = BTreeMap::new();
    for d in live(st) {
        for l in &d.lines {
            if !l.open_item || l.special.is_some() || l.noted.is_some() {
                continue;
            }
            if cfg.accounts.get(&l.account).is_none_or(|a| a.kind != AccountKind::Vendor) {
                continue;
            }
            if let Some(to) = &l.invoice_ref {
                out.entry(to.clone()).or_default().push((ItemRef { document: d.number.clone(), line: l.no }, d.date, l.local));
            }
        }
    }
    out
}

fn family(refs: &BTreeMap<ItemRef, Vec<(ItemRef, Date, Decimal)>>, root: &ItemRef) -> Family {
    let mut f = Family { credits: Vec::new(), debits: Vec::new() };
    let mut queue = vec![root.clone()];
    let mut seen: BTreeSet<ItemRef> = BTreeSet::new();
    while let Some(it) = queue.pop() {
        if !seen.insert(it.clone()) || seen.len() > 10_000 {
            continue;
        }
        for (child, date, local) in refs.get(&it).map(Vec::as_slice).unwrap_or_default() {
            if *local < Decimal::ZERO {
                f.credits.push((child.clone(), *date, -*local));
                queue.push(child.clone());
            } else {
                f.debits.push((child.clone(), *date, *local));
            }
        }
    }
    f
}

/// Part of an invoice of `amount` paid by `at`: the amount less what is still owed then, i.e.
/// the invoice and its residual items not yet cleared less the partial payments and credit
/// memos not yet cleared against them.
fn paid_by(st: &State, root: &ItemRef, amount: Decimal, f: &Family, at: Date) -> Decimal {
    let open = |it: &ItemRef| paid_on(st, it).is_none_or(|p| p > at);
    let mut owed = if open(root) { amount } else { Decimal::ZERO };
    for (it, posted, rest) in &f.credits {
        if *posted <= at && open(it) {
            owed = owed.checked_add(*rest).unwrap_or(owed);
        }
    }
    for (it, posted, local) in &f.debits {
        if *posted <= at && open(it) {
            owed = owed.checked_sub(*local).unwrap_or(owed);
        }
    }
    let owed = owed.max(Decimal::ZERO).min(amount);
    (amount - owed).max(Decimal::ZERO)
}

/// Section 43B(h) at the end of the fiscal year starting `fy`, with payments known up to
/// `as_of` (STA-082). The section allows the sum actually paid within the limit, so an
/// invoice paid in parts gives one row per status with the part it covers: paid in time,
/// paid late in the year, and the rest disallowed (or pending while the limit runs past the
/// year end). A part counts as paid when a partial payment or credit memo referring to the
/// invoice is posted, or when the invoice or its residual item is cleared. `paid_on` is the
/// date the invoice was settled in full (none while anything is owed at `as_of`).
pub fn section_43bh(cfg: &Config, st: &State, fy: Date, as_of: Date) -> Vec<Row43Bh> {
    let end = fy_end(fy);
    let refs = referring(cfg, st);
    // Residual items carry an invoice's rest: they belong to that invoice, not on their own.
    let residual: BTreeSet<ItemRef> = refs.values().flatten().filter(|(_, _, l)| *l < Decimal::ZERO).map(|(i, _, _)| i.clone()).collect();
    let mut out = Vec::new();
    for (it, partner, accepted, amount, limit, _) in invoices(cfg, st) {
        if residual.contains(&it) {
            continue;
        }
        let f = family(&refs, &it);
        let paid = |at: Date| paid_by(st, &it, amount, &f, at.min(as_of));
        let settled = paid(as_of) == amount;
        let paid_on = if settled { settled_on(st, &it, amount, &f, as_of) } else { None };
        let mut push = |status: Status43Bh, part: Decimal| {
            if part > Decimal::ZERO {
                out.push(Row43Bh { item: it.clone(), partner: partner.clone(), accepted, amount: part, limit, paid_on, status });
            }
        };
        if accepted < fy {
            // An earlier year's invoice: only the part disallowed then (limit inside that year,
            // unpaid at its end) and paid in this year is of interest.
            let prev_end = fy.add_days(-1);
            if limit > prev_end {
                continue;
            }
            let before = paid(prev_end);
            push(Status43Bh::AllowedFromEarlier, paid(end) - before);
        } else if accepted <= end {
            let in_time = paid(limit);
            let by_end = paid(end).max(in_time);
            push(Status43Bh::PaidInTime, in_time);
            push(Status43Bh::PaidLateSameYear, by_end - in_time);
            push(if limit <= end { Status43Bh::Disallowed } else { Status43Bh::Pending }, amount - by_end);
        }
    }
    out
}

/// Date the invoice became paid in full: the first posting or clearing date by `as_of` at
/// which nothing was owed any more.
fn settled_on(st: &State, root: &ItemRef, amount: Decimal, f: &Family, as_of: Date) -> Option<Date> {
    let mut dates: BTreeSet<Date> = BTreeSet::new();
    let items = std::iter::once(root).chain(f.credits.iter().map(|(i, _, _)| i)).chain(f.debits.iter().map(|(i, _, _)| i));
    for it in items {
        if let Some(p) = paid_on(st, it) {
            dates.insert(p);
        }
    }
    dates.extend(f.debits.iter().map(|(_, d, _)| *d));
    dates.into_iter().filter(|d| *d <= as_of).find(|d| paid_by(st, root, amount, f, *d) == amount)
}

/// Amount disallowed for the year and amount allowed from earlier years.
pub fn totals_43bh(rows: &[Row43Bh]) -> (Decimal, Decimal) {
    let dis = rows.iter().filter(|r| r.status == Status43Bh::Disallowed).map(|r| r.amount).sum();
    let earlier = rows.iter().filter(|r| r.status == Status43Bh::AllowedFromEarlier).map(|r| r.amount).sum();
    (dis, earlier)
}

/// MSMED interest: three times the bank rate, compounded with monthly rests, from the day
/// after the allowed days to the payment (STA-083). Whole months compound; the remaining
/// days earn simple interest on the compounded amount (365-day year). Amounts or rates that
/// take the interest beyond the decimal range are refused with `Overflow`.
pub fn msmed_interest(principal: Decimal, limit: Date, to: Date, bank_rate: Decimal) -> Result<Decimal, Rejection> {
    if to <= limit || principal <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    let annual = mul(bank_rate, Decimal::new(3, 0))?;
    let monthly = div(annual, Decimal::new(1200, 0))?;
    let mut amount = principal;
    let mut months: u32 = 0;
    while limit.add_months(months + 1, None) <= to && months < 1200 {
        amount = amount.checked_add(mul(amount, monthly)?).ok_or(Rejection::Overflow)?;
        months += 1;
    }
    let rest = limit.add_months(months, None).days_until(to);
    let simple = div(mul(mul(amount, annual)?, Decimal::from(rest))?, Decimal::new(36500, 0))?;
    let total = amount.checked_add(simple).and_then(|x| x.checked_sub(principal)).ok_or(Rejection::Overflow)?;
    Ok(round_to(total, 2))
}

/// Disclosure under section 22 of the MSMED Act for a fiscal year (STA-084).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MsmedDisclosure {
    /// (i) principal and interest due and unpaid at year end.
    pub principal_unpaid: Decimal,
    pub interest_unpaid: Decimal,
    /// (ii) principal paid after the allowed days during the year and the interest on it.
    pub paid_late: Decimal,
    pub interest_paid_late: Decimal,
    /// (iii)/(iv) interest due and payable for the late payments and accrued and remaining
    /// unpaid at year end (the kernel posts no MSMED interest payment, so all of it).
    pub interest_accrued: Decimal,
}

/// Refused with `Overflow` when an interest or a total leaves the decimal range.
pub fn msmed_disclosure(cfg: &Config, st: &State, fy: Date) -> Result<MsmedDisclosure, Rejection> {
    let end = fy_end(fy);
    let rate = cfg.statutory.msme_bank_rate.unwrap_or_default();
    let mut out = MsmedDisclosure::default();
    let mut carried = Decimal::ZERO;
    for (it, _, accepted, amount, limit, _) in invoices(cfg, st) {
        if accepted > end {
            continue;
        }
        match paid_on(st, &it) {
            Some(p) if p <= end => {
                let i = msmed_interest(amount, limit, p, rate)?;
                if p >= fy && p > limit {
                    out.paid_late = add(out.paid_late, amount)?;
                    out.interest_paid_late = add(out.interest_paid_late, i)?;
                } else if p < fy {
                    carried = add(carried, i)?;
                }
            }
            _ => {
                out.principal_unpaid = add(out.principal_unpaid, amount)?;
                out.interest_unpaid = add(out.interest_unpaid, msmed_interest(amount, limit, end, rate)?)?;
            }
        }
    }
    out.interest_accrued = add(add(out.interest_unpaid, out.interest_paid_late)?, carried)?;
    Ok(out)
}

fn add(a: Decimal, b: Decimal) -> Result<Decimal, Rejection> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msme1Row {
    pub partner: String,
    pub registration: Option<String>,
    pub item: ItemRef,
    pub accepted: Date,
    pub amount: Decimal,
    pub days: i64,
}

/// Half-yearly MSME return at the end of a half year (30 September or 31 March) (STA-085):
/// amounts owed to covered suppliers outstanding more than 45 days from acceptance.
pub fn msme1(cfg: &Config, st: &State, half_end: Date) -> Vec<Msme1Row> {
    let mut out = Vec::new();
    for (it, partner, accepted, amount, _, m) in invoices(cfg, st) {
        if accepted > half_end || paid_on(st, &it).is_some_and(|p| p <= half_end) {
            continue;
        }
        let days = accepted.days_until(half_end);
        if days > 45 {
            out.push(Msme1Row { partner, registration: m.registration, item: it, accepted, amount, days });
        }
    }
    out
}
