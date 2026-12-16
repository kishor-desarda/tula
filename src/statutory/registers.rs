//! Registers for the auditor's report and the MSME classification (STA-080, 091, 093..096):
//! supplier classification, disputed dues, inventory count discrepancies per class, quarterly
//! statements to banks against the books, loans and advances given, and defaults in the
//! repayment of borrowings. Pure reports over the ledger and the owner data in
//! `StatutoryConfig`.

use super::*;
use crate::engine::{div, mul, round_to};

/// Sum of the lines (company currency, debit positive) of documents dated up to `to` (and from
/// `from`, when given) that `take` selects; reversals are included so that they net out.
fn sum_lines(st: &State, from: Option<Date>, to: Date, take: impl Fn(&Line) -> bool) -> Decimal {
    st.order
        .iter()
        .filter_map(|n| st.documents.get(n))
        .filter(|d| d.date <= to && from.is_none_or(|f| d.date >= f))
        .flat_map(|d| d.lines.iter())
        .filter(|l| take(l))
        .fold(Decimal::ZERO, |s, l| s.saturating_add(l.local))
}

fn pct_of(part: Decimal, whole: Decimal) -> Decimal {
    if whole.is_zero() {
        return Decimal::ZERO;
    }
    div(mul(part, Decimal::ONE_HUNDRED).unwrap_or_default(), whole).map(|x| round_to(x, 2)).unwrap_or_default()
}

// ---------------------------------------------------------------- STA-080

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsmeRow {
    pub supplier: String,
    pub category: MsmeCategory,
    pub registration: Option<String>,
    pub trader: bool,
    /// Micro or small and not a trader: the payment rules (MSMED s. 15, s. 43B(h)) apply.
    pub covered: bool,
    pub allowed_days: i64,
    /// Micro or small enterprise without registration number on file.
    pub registration_missing: bool,
    /// Amount owed at the key date (credit positive).
    pub outstanding: Decimal,
}

/// Supplier MSME classification register at a key date (STA-080): every classified supplier
/// with its category, registration, whether the payment rules apply and what is owed.
pub fn msme_register(cfg: &Config, st: &State, key_date: Date) -> Vec<MsmeRow> {
    let vendor = |l: &Line| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor);
    cfg.statutory
        .msme
        .iter()
        .map(|(p, m)| MsmeRow {
            supplier: p.clone(),
            category: m.category,
            registration: m.registration.clone(),
            trader: m.trader,
            covered: m.category != MsmeCategory::Medium && !m.trader,
            allowed_days: msme::allowed_days(m),
            registration_missing: m.category != MsmeCategory::Medium && m.registration.as_deref().is_none_or(str::is_empty),
            outstanding: -sum_lines(st, None, key_date, |l| vendor(l) && l.partner.as_ref() == Some(p)),
        })
        .collect()
}

// ---------------------------------------------------------------- STA-091

/// A tax or other statutory demand under dispute (owner data, CARO 3(vii)(b)).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dispute {
    /// Name of the statute (e.g. Income-tax Act, CGST Act, Customs Act).
    pub statute: String,
    /// Nature of the dues (tax, interest, penalty).
    pub nature: String,
    /// Forum where the dispute is pending.
    pub forum: String,
    /// Period to which the amount relates (e.g. "2022-23").
    pub period: String,
    /// Amount demanded.
    pub amount: Decimal,
    /// Amount deposited (under protest or as pre-deposit for the appeal).
    pub deposited: Decimal,
    /// Account the deposits are booked on: when given, the deposits are its balance at the key
    /// date (deposits less refunds) instead of `deposited`, shared in list order by the open
    /// disputes that name the same account.
    pub deposit_account: Option<String>,
    /// Date the dispute was resolved; resolved disputes are left out after it.
    pub resolved: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisputeRow {
    pub statute: String,
    pub nature: String,
    pub forum: String,
    pub period: String,
    pub amount: Decimal,
    pub deposited: Decimal,
    /// Not deposited: what the report lists.
    pub not_deposited: Decimal,
}

/// Disputed dues not deposited at the key date, with forum and amount (STA-091). A deposit
/// account counts with its balance at the key date (deposits less refunds); an account shared
/// by several open disputes is allocated to them in the order they are listed, each taking at
/// most its amount, so no deposit is counted twice.
pub fn disputed_dues(cfg: &Config, st: &State, key_date: Date) -> Vec<DisputeRow> {
    let mut pool: BTreeMap<&str, Decimal> = BTreeMap::new();
    let mut rows = Vec::new();
    for x in cfg.statutory.disputes.iter().filter(|x| x.resolved.is_none_or(|r| r > key_date)) {
        let deposited = match &x.deposit_account {
            Some(a) => {
                let left = pool.entry(a.as_str()).or_insert_with(|| sum_lines(st, None, key_date, |l| l.account == *a).max(Decimal::ZERO));
                let take = (*left).min(x.amount.max(Decimal::ZERO));
                *left = left.saturating_sub(take);
                take
            }
            None => x.deposited,
        };
        let not_deposited = x.amount.saturating_sub(deposited).max(Decimal::ZERO);
        if not_deposited > Decimal::ZERO {
            rows.push(DisputeRow {
                statute: x.statute.clone(),
                nature: x.nature.clone(),
                forum: x.forum.clone(),
                period: x.period.clone(),
                amount: x.amount,
                deposited,
                not_deposited,
            });
        }
    }
    rows
}

// ---------------------------------------------------------------- STA-093

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CountClassRow {
    /// Class of inventory: the valuation category of the material.
    pub class: String,
    /// Book and counted value, valued at the current unit value of the stock.
    pub book: Decimal,
    pub counted: Decimal,
    /// Counted less book.
    pub difference: Decimal,
    /// Difference in % of the book value (absolute, two decimals).
    pub pct: Decimal,
    /// At or above the reporting threshold (default 10 %).
    pub material: bool,
}

/// Unit value of a material in a plant: stock value over quantity, else the price on file.
fn unit_value(st: &State, material: &str, plant: &str) -> Decimal {
    let key = (material.to_string(), plant.to_string());
    match st.stock.get(&key) {
        Some(b) if !b.quantity.is_zero() => div(b.local, b.quantity).unwrap_or_default(),
        _ => st.prices.get(&key).copied().unwrap_or_default(),
    }
}

/// Physical verification of inventory: count documents dated in [from, to], aggregated per
/// class of inventory, with the discrepancies at or above the threshold (STA-093, CARO
/// 3(ii)(a)). Items not counted (or skipped) are left out.
pub fn inventory_discrepancies(cfg: &Config, st: &State, from: Date, to: Date) -> Vec<CountClassRow> {
    let threshold = cfg.statutory.inventory_discrepancy_pct.unwrap_or(Decimal::TEN);
    let mut rows: BTreeMap<String, CountClassRow> = BTreeMap::new();
    for c in st.logistics.inventory.counts.values().filter(|c| c.date >= from && c.date <= to) {
        for i in c.items.iter().filter(|i| !i.skipped) {
            let Some(counted) = i.counted else { continue };
            let book = i.book.unwrap_or_else(|| crate::phys_inventory::book(st, &i.key));
            let class = cfg.materials.get(&i.key.material).map(|m| m.valuation_class.clone()).unwrap_or_default();
            let unit = unit_value(st, &i.key.material, &i.key.plant);
            let r = rows.entry(class.clone()).or_insert_with(|| CountClassRow { class, ..CountClassRow::default() });
            r.book = r.book.saturating_add(round_to(mul(book, unit).unwrap_or_default(), 2));
            r.counted = r.counted.saturating_add(round_to(mul(counted, unit).unwrap_or_default(), 2));
        }
    }
    rows.into_values()
        .map(|mut r| {
            r.difference = r.counted.saturating_sub(r.book);
            r.pct = pct_of(r.difference.abs(), r.book);
            r.material = r.pct >= threshold;
            r
        })
        .collect()
}

// ---------------------------------------------------------------- STA-094

/// A quarterly statement of stock and receivables filed with a bank for working-capital
/// limits (owner data, CARO 3(ii)(b)).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BankStatement {
    pub bank: String,
    pub quarter_end: Date,
    pub stock: Decimal,
    pub receivables: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankStatementRow {
    pub bank: String,
    pub quarter_end: Date,
    pub stock_stated: Decimal,
    pub stock_books: Decimal,
    pub receivables_stated: Decimal,
    pub receivables_books: Decimal,
    /// Stated less books.
    pub stock_difference: Decimal,
    pub receivables_difference: Decimal,
    pub agrees: bool,
}

/// Quarterly statements to banks against the books at each quarter end (STA-094): stock is
/// the balance of the stock accounts named in the settings, receivables the debit of the
/// customer accounts.
pub fn bank_statements(cfg: &Config, st: &State) -> Vec<BankStatementRow> {
    let stock_accounts = &cfg.statutory.stock_accounts;
    let customer = |l: &Line| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer);
    cfg.statutory
        .bank_statements
        .iter()
        .map(|b| {
            let stock_books = sum_lines(st, None, b.quarter_end, |l| stock_accounts.contains(&l.account));
            let receivables_books = sum_lines(st, None, b.quarter_end, customer);
            let stock_difference = b.stock.saturating_sub(stock_books);
            let receivables_difference = b.receivables.saturating_sub(receivables_books);
            BankStatementRow {
                bank: b.bank.clone(),
                quarter_end: b.quarter_end,
                stock_stated: b.stock,
                stock_books,
                receivables_stated: b.receivables,
                receivables_books,
                stock_difference,
                receivables_difference,
                agrees: stock_difference.is_zero() && receivables_difference.is_zero(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- STA-095

/// A guarantee given or security provided for a loan of another party (owner data).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuaranteeGiven {
    pub partner: String,
    pub given: Date,
    pub amount: Decimal,
    /// Released on this date.
    pub released: Option<Date>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoanGivenRow {
    pub partner: String,
    pub related: bool,
    /// Loans and advances granted in the year (debits) and repaid (credits).
    pub granted: Decimal,
    pub repaid: Decimal,
    /// Balance at the end of the year.
    pub balance: Decimal,
    /// Guarantees given in the year and outstanding at the end of the year.
    pub guarantees_given: Decimal,
    pub guarantees_outstanding: Decimal,
}

/// Loans and advances in the nature of loans and guarantees given, per party, for the
/// fiscal year starting `fy` (STA-095, CARO 3(iii)): from the loan-given accounts of the
/// settings (partner lines) and the guarantee data; related parties marked.
pub fn loans_given(cfg: &Config, st: &State, fy: Date) -> Vec<LoanGivenRow> {
    let end = fy.add_months(12, None).add_days(-1);
    let row = |p: &str| LoanGivenRow { partner: p.to_string(), related: cfg.statutory.related_parties.contains(p), ..LoanGivenRow::default() };
    let mut acc: BTreeMap<String, LoanGivenRow> = BTreeMap::new();
    for d in st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.date <= end) {
        for l in d.lines.iter().filter(|l| cfg.statutory.loan_accounts.contains(&l.account)) {
            let p = l.partner.clone().unwrap_or_default();
            let r = acc.entry(p.clone()).or_insert_with(|| row(&p));
            r.balance = r.balance.saturating_add(l.local);
            if d.date >= fy {
                if l.local > Decimal::ZERO {
                    r.granted = r.granted.saturating_add(l.local);
                } else {
                    r.repaid = r.repaid.saturating_sub(l.local);
                }
            }
        }
    }
    for g in &cfg.statutory.guarantees {
        let r = acc.entry(g.partner.clone()).or_insert_with(|| row(&g.partner));
        if g.given >= fy && g.given <= end {
            r.guarantees_given = r.guarantees_given.saturating_add(g.amount);
        }
        if g.given <= end && g.released.is_none_or(|x| x > end) {
            r.guarantees_outstanding = r.guarantees_outstanding.saturating_add(g.amount);
        }
    }
    acc.into_values()
        .filter(|r| {
            !(r.granted.is_zero() && r.repaid.is_zero() && r.balance.is_zero() && r.guarantees_given.is_zero() && r.guarantees_outstanding.is_zero())
        })
        .collect()
}

// ---------------------------------------------------------------- STA-096

/// A repayment instalment of a borrowing (principal on the loan account, or interest on the
/// interest-payable account) from the repayment schedule (owner data).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Instalment {
    pub lender: String,
    pub account: String,
    pub due: Date,
    pub amount: Decimal,
    /// Interest rather than principal.
    pub interest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultRow {
    pub lender: String,
    pub account: String,
    pub interest: bool,
    pub due: Date,
    /// Part of the instalment not paid by its due date.
    pub amount: Decimal,
    /// Date it was paid in full (none = unpaid at the key date) and days of delay to then
    /// (or to the key date).
    pub paid_on: Option<Date>,
    pub days: i64,
}

/// Defaults in repayment of borrowings and interest up to the key date (STA-096, CARO
/// 3(ix)(a)): payments (debits) on each account are applied first in first out to its
/// instalments in order of due date; every instalment not fully paid by its due date is
/// listed with the days of delay.
pub fn borrowing_defaults(cfg: &Config, st: &State, key_date: Date) -> Vec<DefaultRow> {
    let mut by_account: BTreeMap<&str, Vec<&Instalment>> = BTreeMap::new();
    for i in cfg.statutory.instalments.iter().filter(|i| i.due <= key_date) {
        by_account.entry(i.account.as_str()).or_default().push(i);
    }
    let mut out = Vec::new();
    for (account, mut list) in by_account {
        list.sort_by_key(|i| i.due);
        // Payments on the account, in date order.
        let mut pays: Vec<(Date, Decimal)> = st
            .order
            .iter()
            .filter_map(|n| st.documents.get(n))
            .filter(|d| d.date <= key_date)
            .flat_map(|d| d.lines.iter().filter(|l| l.account == account && l.local > Decimal::ZERO).map(move |l| (d.date, l.local)))
            .collect();
        pays.sort_by_key(|p| p.0);
        let mut pi = pays.into_iter();
        let mut cur: Option<(Date, Decimal)> = pi.next();
        for i in list {
            let mut left = i.amount;
            let mut paid_by_due = Decimal::ZERO;
            let mut last: Option<Date> = None;
            while left > Decimal::ZERO {
                let Some((date, avail)) = cur else { break };
                let take = avail.min(left);
                left = left.saturating_sub(take);
                if date <= i.due {
                    paid_by_due = paid_by_due.saturating_add(take);
                }
                last = Some(date);
                cur = if avail > take { Some((date, avail.saturating_sub(take))) } else { pi.next() };
            }
            let late = i.amount.saturating_sub(paid_by_due);
            if late > Decimal::ZERO {
                let paid_on = if left.is_zero() { last } else { None };
                out.push(DefaultRow {
                    lender: i.lender.clone(),
                    account: account.to_string(),
                    interest: i.interest,
                    due: i.due,
                    amount: late,
                    paid_on,
                    days: i.due.days_until(paid_on.unwrap_or(key_date)),
                });
            }
        }
    }
    out
}
