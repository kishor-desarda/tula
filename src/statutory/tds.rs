//! TDS / TCS dates, interest, fees, disallowance and the tax credit statement (STA-042..048).

use super::*;
use crate::engine::{div, mul, round_to};
use crate::tax::{TaxEvent, TaxRef};
use crate::withholding::{Recipient, WhtItem};

/// A deposit due-date rule (STA-042): tax deducted or collected in a month is due a number of
/// days after the month end (7 = the 7th of the next month). Rules are data per section and
/// recipient type; the first that matches an item wins, and the law's rules apply where none
/// does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DepositRule {
    /// Section (e.g. "194-IA"; case, spaces and hyphens ignored); none = every section.
    pub section: Option<String>,
    /// Recipient type of the partner's assignment to the withholding type; none = any.
    pub recipient: Option<Recipient>,
    /// Tax collected at source (true) or deducted (false); none = both.
    pub collected: Option<bool>,
    /// Only the last month of the fiscal year (true) or only the other months (false); none =
    /// every month.
    pub last_month: Option<bool>,
    /// Tax deducted or collected from / up to this date; none = no limit.
    pub from: Option<Date>,
    pub to: Option<Date>,
    pub days_after_month_end: u32,
}

/// What decides the deposit due date of one deduction or collection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DueKey<'a> {
    pub section: &'a str,
    pub recipient: Option<Recipient>,
    pub collected: bool,
}

fn norm_section(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

fn month_end(date: Date) -> Date {
    Date::new(date.y, date.m, Date::days_in_month(date.y, date.m))
}

fn last_month_of_year(cfg: &Config, date: Date) -> bool {
    let last = if cfg.fiscal_year_start_month <= 1 { 12 } else { cfg.fiscal_year_start_month - 1 };
    date.m == last
}

/// Due date by the law (non-government deductor): tax collected at source by the 7th of the
/// next month, March included; tax deducted under sections 194-IA, 194-IB and 194M (and
/// 194S by a specified person) within 30 days from the month end; other tax deducted by the
/// 7th of the next month, and that of the last month of the fiscal year by the end of the
/// next month (30 April).
fn law_due(cfg: &Config, date: Date, key: &DueKey) -> Date {
    if key.collected {
        return month_end(date).add_days(7);
    }
    let thirty = match norm_section(key.section).as_str() {
        "194IA" | "194IB" | "194M" => true,
        "194S" => cfg.statutory.deductor_vda_specified_person,
        _ => false,
    };
    if thirty {
        return month_end(date).add_days(30);
    }
    if last_month_of_year(cfg, date) {
        return month_end(date.add_months(1, Some(1)));
    }
    date.add_months(1, Some(7))
}

/// Moves a due date that falls on a configured holiday to the next working day.
fn next_working_day(cfg: &Config, mut due: Date) -> Date {
    for _ in 0..366 {
        if !cfg.statutory.holidays.contains(&due) {
            break;
        }
        due = due.add_days(1);
    }
    due
}

/// Deposit due date of tax deducted or collected on `date` for a section, recipient type and
/// kind (STA-042): the first configured rule that matches, else the law; then moved past
/// configured holidays.
pub fn deposit_due_for(cfg: &Config, date: Date, key: &DueKey) -> Date {
    let last = last_month_of_year(cfg, date);
    let section = norm_section(key.section);
    let rule = cfg.statutory.deposit_rules.iter().find(|r| {
        r.section.as_deref().is_none_or(|s| norm_section(s) == section)
            && r.recipient.is_none_or(|x| Some(x) == key.recipient)
            && r.collected.is_none_or(|c| c == key.collected)
            && r.last_month.is_none_or(|l| l == last)
            && r.from.is_none_or(|f| date >= f)
            && r.to.is_none_or(|t| date <= t)
    });
    let due = match rule {
        Some(r) => month_end(date).add_days(i64::from(r.days_after_month_end)),
        None => law_due(cfg, date, key),
    };
    next_working_day(cfg, due)
}

/// Deposit due date of tax deducted on `date` under the general rule: the 7th of the next
/// month; for the last month of the fiscal year, the end of the next month (30 April)
/// (STA-042). Configured rules without a section and holidays apply.
pub fn deposit_due(cfg: &Config, date: Date) -> Date {
    deposit_due_for(cfg, date, &DueKey::default())
}

/// Recipient type of a withholding item: from the partner's assignment to its type.
fn recipient_of(cfg: &Config, w: &WhtItem) -> Option<Recipient> {
    cfg.tax.partners.get(&w.partner).and_then(|p| p.wht.iter().find(|x| x.wtype == w.wtype)).map(|x| x.recipient)
}

/// Deposit due date of a withholding item of a document. A credit memo that gives back tax
/// takes the due date of the invoice it refers to (the month the tax was deducted or
/// collected in), not its own.
pub fn item_deposit_due(cfg: &Config, st: &State, doc: &Document, w: &WhtItem) -> Date {
    let mut date = w.date;
    if !w.receivable && w.amount_local > Decimal::ZERO {
        let invoice = doc.lines.iter().find_map(|l| l.invoice_ref.as_ref()).and_then(|it| st.documents.get(&it.document));
        if let Some(inv) = invoice {
            date = inv.wht_items.iter().find(|x| x.wtype == w.wtype).map_or(inv.date, |x| x.date);
        }
    }
    deposit_due_for(cfg, date, &DueKey { section: &w.section, recipient: recipient_of(cfg, w), collected: w.collected })
}

/// First fiscal year whose quarterly statements fall under the Income-tax Rules, 2026: the
/// collection statement is due on the last day of the month after the quarter (the fourth
/// quarter: 31 May) like the deduction statements.
const RULES_2026_YEAR: i32 = 2026;

/// Return due date of a quarter (1..4) of the fiscal year starting in `fy` of the deduction
/// statements: 31 Jul, 31 Oct, 31 Jan, 31 May (STA-044).
pub fn return_due(fy: i32, quarter: u32) -> Date {
    return_due_of(fy, quarter, false)
}

/// Return due date of a quarter of the deduction (`collected` false) or collection statement
/// (STA-044). The collection statement of fiscal years up to 2025-26 (Form 27EQ) was due
/// 15 Jul, 15 Oct, 15 Jan and 15 May; from 2026-27 (Form 143 under the Rules of 2026) it
/// follows the deduction statements: 31 Jul, 31 Oct, 31 Jan, 31 May.
pub fn return_due_of(fy: i32, quarter: u32, collected: bool) -> Date {
    let day = if collected && fy < RULES_2026_YEAR { 15 } else { 31 };
    match quarter {
        1 => Date::new(fy, 7, day),
        2 => Date::new(fy, 10, day),
        3 => Date::new(fy.saturating_add(1), 1, day),
        _ => Date::new(fy.saturating_add(1), 5, day),
    }
}

/// Certificate due date: 15 days after the return due date (STA-045).
pub fn certificate_due(fy: i32, quarter: u32) -> Date {
    return_due(fy, quarter).add_days(15)
}

/// Certificate due date of the deduction or collection statement: 15 days after its return
/// due date (STA-045); collection certificates up to 2025-26 (Form 27D) 30 Jul, 30 Oct,
/// 30 Jan and 30 May.
pub fn certificate_due_of(fy: i32, quarter: u32, collected: bool) -> Date {
    return_due_of(fy, quarter, collected).add_days(15)
}

/// Late-filing fee: 200 a day from the day after the due date to the filing date, at most
/// the tax of the return (STA-044).
pub fn late_fee(tax: Decimal, due: Date, filed: Date) -> Decimal {
    let days = due.days_until(filed);
    if days <= 0 {
        return Decimal::ZERO;
    }
    (Decimal::from(days) * Decimal::new(200, 0)).min(tax.max(Decimal::ZERO))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterestRow {
    pub item: TaxRef,
    pub partner: String,
    pub section: String,
    pub amount: Decimal,
    /// Date tax became deductible (credit of the invoice) and the date it was deducted.
    pub deductible: Date,
    pub deducted: Date,
    pub due: Date,
    /// Challan date, none = not deposited by the key date.
    pub deposited: Option<Date>,
    pub late_deduction_months: i64,
    pub late_deposit_months: i64,
    pub interest: Decimal,
}

/// Challan date per withholding item.
fn challan_dates(st: &State) -> BTreeMap<TaxRef, Date> {
    let mut out = BTreeMap::new();
    for d in live(st) {
        for e in &d.tax_events {
            if let TaxEvent::Challan { item, date, .. } = e {
                out.insert(item.clone(), *date);
            }
        }
    }
    out
}

/// First day on which tax collected at source and paid late bears 1.5 % a month instead of
/// 1 % (section 206C(7) as amended by the Finance (No. 2) Act, 2024).
const TCS_HIGHER_FROM: Date = Date::new(2025, 4, 1);

/// Months of a delay from `from` to `to` that fall before `switch` and from it on: a calendar
/// month from the switch month on counts after; counted date to date, a month that runs into
/// the switch date or past it counts after.
fn split_months(date_to_date: bool, from: Date, to: Date, switch: Date) -> (i64, i64) {
    if date_to_date {
        let n = started_months(from, to);
        let mut after: i64 = 0;
        for k in 0..n {
            if from.add_months(u32::try_from(k.saturating_add(1)).unwrap_or(u32::MAX), None) > switch {
                after += 1;
            }
        }
        (n - after, after)
    } else {
        let n = calendar_months(from, to);
        let after = if to < switch { 0 } else { calendar_months(from.max(switch), to) };
        (n - after, after)
    }
}

/// Interest for late deduction or collection (1 % a month) and late deposit (1.5 % a month)
/// per deduction (STA-043). Tax collected at source and paid late bears 1 % a month up to
/// March 2025 and 1.5 % from April 2025 (each month at the rate of its time). Months counted
/// as calendar months touched (the department's practice) or date to date (setting).
pub fn interest(cfg: &Config, st: &State, key_date: Date) -> Vec<InterestRow> {
    let challans = challan_dates(st);
    let months = |a: Date, b: Date| if cfg.statutory.tds_interest_date_to_date { started_months(a, b) } else { calendar_months(a, b) };
    let mut out = Vec::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            if w.receivable || w.amount_local >= Decimal::ZERO || w.date > key_date {
                continue;
            }
            let item = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            let amount = -w.amount_local;
            let deductible = w.invoice.as_ref().and_then(|it| st.documents.get(&it.document)).map_or(w.date, |x| x.date.min(w.date));
            let due = item_deposit_due(cfg, st, d, w);
            let deposited = challans.get(&item).copied().filter(|c| *c <= key_date);
            let late_deduction_months = if deductible < w.date { months(deductible, w.date) } else { 0 };
            let paid = deposited.unwrap_or(key_date);
            let late_deposit_months = if paid > due { months(w.date, paid) } else { 0 };
            let higher = Decimal::new(15, 1);
            let deposit_pct = if !w.collected || late_deposit_months == 0 {
                Decimal::from(late_deposit_months) * higher
            } else {
                let (before, after) = split_months(cfg.statutory.tds_interest_date_to_date, w.date, paid, TCS_HIGHER_FROM);
                Decimal::from(before) + Decimal::from(after) * higher
            };
            let raw = Decimal::from(late_deduction_months) + deposit_pct;
            let interest = round_to(mul(amount, raw).and_then(|x| div(x, Decimal::ONE_HUNDRED)).unwrap_or_default(), 0);
            out.push(InterestRow {
                item,
                partner: w.partner.clone(),
                section: w.section.clone(),
                amount,
                deductible,
                deducted: w.date,
                due,
                deposited,
                late_deduction_months,
                late_deposit_months,
                interest,
            });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefectRow {
    pub item: TaxRef,
    pub partner: String,
    pub defects: Vec<&'static str>,
}

fn pan_valid(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() == 10
        && b.iter().take(5).all(u8::is_ascii_uppercase)
        && b.iter().skip(5).take(4).all(u8::is_ascii_digit)
        && b.get(9).is_some_and(u8::is_ascii_uppercase)
}

/// Return defects per deduction of a fiscal year (STA-046): PAN missing or malformed, the
/// higher rate not applied without PAN, no challan, no section.
pub fn defects(cfg: &Config, st: &State, fy: Date) -> Vec<DefectRow> {
    let challans = challan_dates(st);
    let mut out = Vec::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            if w.receivable || fy_start(cfg, w.date) != fy {
                continue;
            }
            let item = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            let mut defects = Vec::new();
            match w.pan.as_deref().or_else(|| cfg.tax.partners.get(&w.partner).and_then(|p| p.pan.as_deref())) {
                None => {
                    defects.push("PAN missing");
                    // Section 206AA: without PAN the higher rate applies.
                    let higher = cfg.tax.withholding.types.get(&w.wtype).and_then(|t| t.no_pan_rate);
                    if higher.is_some_and(|h| w.rate < h) {
                        defects.push("higher rate without PAN not applied");
                    }
                }
                Some(p) if !pan_valid(p) => defects.push("PAN malformed"),
                Some(_) => {}
            }
            if !challans.contains_key(&item) {
                defects.push("no challan");
            }
            if w.section.trim().is_empty() {
                defects.push("no section");
            }
            if !defects.is_empty() {
                out.push(DefectRow { item, partner: w.partner.clone(), defects });
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisallowanceRow {
    pub item: TaxRef,
    pub partner: String,
    pub section: String,
    pub base: Decimal,
    pub tax: Decimal,
    pub resident: bool,
    pub disallowed: Decimal,
}

/// Expense disallowed because the tax deducted in the fiscal year was not deposited by the
/// income-tax return due date: 30 % of the expense for residents, all of it for
/// non-residents (STA-048).
pub fn disallowance(cfg: &Config, st: &State, fy: Date, return_due: Date) -> Vec<DisallowanceRow> {
    let challans = challan_dates(st);
    let mut out = Vec::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            if w.receivable || w.collected || w.amount_local >= Decimal::ZERO || fy_start(cfg, w.date) != fy {
                continue;
            }
            let item = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            if challans.get(&item).is_some_and(|c| *c <= return_due) {
                continue;
            }
            let resident = crate::withholding::form_of(cfg, w) != "27Q";
            let base = w.base_local.abs();
            let disallowed = if resident { round_to(mul(base, Decimal::new(30, 2)).unwrap_or_default(), 2) } else { base };
            out.push(DisallowanceRow {
                item,
                partner: w.partner.clone(),
                section: w.section.clone(),
                base,
                tax: -w.amount_local,
                resident,
                disallowed,
            });
        }
    }
    out
}

/// A line of the tax credit statement: tax deducted by a customer (the deductor mapped to its
/// partner by the caller) in a quarter (1..4) of the fiscal year.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreditLine {
    pub partner: String,
    pub section: String,
    pub quarter: u32,
    pub amount: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CreditMatch {
    Matched,
    /// Both sides have it with different amounts.
    Differs,
    /// Booked, not (yet) in the statement: no credit until the customer files.
    OnlyBooks,
    /// In the statement, not booked.
    OnlyStatement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreditRow {
    pub partner: String,
    pub section: String,
    pub quarter: u32,
    pub books: Decimal,
    pub statement: Decimal,
    pub status: CreditMatch,
}

/// Quarter (1..4) of a date in the fiscal year.
fn quarter_of(cfg: &Config, date: Date) -> u32 {
    let start = fy_start(cfg, date);
    u32::try_from(calendar_months(start, date).clamp(1, 12) - 1).unwrap_or(0) / 3 + 1
}

/// Tax deducted by customers in the fiscal year starting `fy` (receivable withholding items)
/// matched against the tax credit statement per customer, section and quarter (STA-047).
pub fn credit_matching(cfg: &Config, st: &State, fy: Date, lines: &[CreditLine]) -> Vec<CreditRow> {
    let mut sums: BTreeMap<(String, String, u32), (Decimal, Decimal)> = BTreeMap::new();
    for d in live(st) {
        for w in d.wht_items.iter().filter(|w| w.receivable && fy_start(cfg, w.date) == fy) {
            sums.entry((w.partner.clone(), w.section.clone(), quarter_of(cfg, w.date))).or_default().0 += w.amount_local.abs();
        }
    }
    for l in lines {
        sums.entry((l.partner.clone(), l.section.clone(), l.quarter)).or_default().1 += l.amount;
    }
    sums.into_iter()
        .map(|((partner, section, quarter), (books, statement))| {
            let status = match (books.is_zero(), statement.is_zero()) {
                (false, true) => CreditMatch::OnlyBooks,
                (true, false) => CreditMatch::OnlyStatement,
                _ if books == statement => CreditMatch::Matched,
                _ => CreditMatch::Differs,
            };
            CreditRow { partner, section, quarter, books, statement, status }
        })
        .collect()
}
