//! Statutory dues for the auditor's report and section 43B, related-party and struck-off
//! company registers (STA-090, 097, 098).

use super::*;

/// Due date of an amount booked on a dues account.
fn due_date(a: &DuesAccount, booked: Date) -> Date {
    match a.due_day {
        Some(day) => booked.add_months(1, Some(day.clamp(1, 31))),
        None => booked,
    }
}

/// Amounts booked (credits) on a dues account up to a date, oldest first, with the payments
/// (debits) up to `paid_by` taken first-in first-out: what is left of each booking.
fn unpaid(st: &State, account: &str, booked_to: Date, paid_by: Date) -> Vec<(Date, Decimal)> {
    let mut credits: Vec<(Date, Decimal)> = Vec::new();
    let mut paid = Decimal::ZERO;
    for d in live(st) {
        for l in d.lines.iter().filter(|l| l.account == account) {
            if l.local < Decimal::ZERO && d.date <= booked_to {
                credits.push((d.date, -l.local));
            } else if l.local > Decimal::ZERO && d.date <= paid_by {
                paid += l.local;
            }
        }
    }
    credits.sort_by_key(|c| c.0);
    let mut out = Vec::new();
    for (date, amount) in credits {
        let take = paid.min(amount);
        paid -= take;
        if amount > take {
            out.push((date, amount - take));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueRow {
    pub account: String,
    pub name: String,
    pub booked: Date,
    pub due: Date,
    pub amount: Decimal,
}

/// Undisputed statutory dues outstanding at the key date for more than six months from the
/// date they became payable (STA-090).
pub fn dues_overdue(cfg: &Config, st: &State, key_date: Date) -> Vec<DueRow> {
    let mut out = Vec::new();
    for a in &cfg.statutory.dues {
        for (booked, amount) in unpaid(st, &a.account, key_date, key_date) {
            let due = due_date(a, booked);
            if due.add_months(6, None) < key_date {
                out.push(DueRow { account: a.account.clone(), name: a.name.clone(), booked, due, amount });
            }
        }
    }
    out
}

/// Section 43B: dues of the fiscal year starting `fy` on accounts marked so that are still
/// unpaid at the income-tax return due date; disallowed for the year (STA-098).
pub fn dues_43b(cfg: &Config, st: &State, fy: Date, return_due: Date) -> Vec<DueRow> {
    let end = fy.add_months(12, None).add_days(-1);
    let mut out = Vec::new();
    for a in cfg.statutory.dues.iter().filter(|a| a.section_43b) {
        for (booked, amount) in unpaid(st, &a.account, end, return_due) {
            if booked >= fy {
                out.push(DueRow { account: a.account.clone(), name: a.name.clone(), booked, due: due_date(a, booked), amount });
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartyRow {
    pub partner: String,
    pub related: bool,
    pub struck_off: bool,
    /// Customer invoices (debits on customer accounts) and vendor invoices (credits on
    /// vendor accounts) in the period; payments and receipts.
    pub sales: Decimal,
    pub purchases: Decimal,
    pub received: Decimal,
    pub paid: Decimal,
    /// Balance at the end of the period, debit positive.
    pub balance: Decimal,
}

/// Transactions and balances with related parties and with companies struck off the
/// register in a period (STA-097, STA-069); company currency.
pub fn party_register(cfg: &Config, st: &State, from: Date, to: Date) -> Vec<PartyRow> {
    let watched: BTreeSet<&String> = cfg.statutory.related_parties.iter().chain(cfg.statutory.struck_off.iter()).collect();
    let mut rows: BTreeMap<String, PartyRow> = BTreeMap::new();
    for d in live(st).filter(|d| d.date <= to) {
        for l in &d.lines {
            let Some(p) = l.partner.as_ref().filter(|p| watched.contains(p)) else { continue };
            let Some(kind) = cfg.accounts.get(&l.account).map(|a| a.kind) else { continue };
            if kind == AccountKind::Gl {
                continue;
            }
            let r = rows.entry(p.clone()).or_insert_with(|| PartyRow {
                partner: p.clone(),
                related: cfg.statutory.related_parties.contains(p),
                struck_off: cfg.statutory.struck_off.contains(p),
                ..PartyRow::default()
            });
            r.balance += l.local;
            if d.date < from {
                continue;
            }
            let payment = l.role == LineRole::Clearing || d.lines.iter().any(|x| x.role == LineRole::Payment);
            match (kind, payment) {
                (AccountKind::Customer, true) => r.received -= l.local,
                (AccountKind::Customer, false) => r.sales += l.local,
                (AccountKind::Vendor, true) => r.paid += l.local,
                (AccountKind::Vendor, false) => r.purchases -= l.local,
                _ => {}
            }
        }
    }
    rows.into_values().collect()
}
