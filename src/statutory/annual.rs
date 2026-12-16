//! Annual GST return and the reconciliation of the turnover in the books with the turnover
//! in the returns (STA-018).

use super::gst::{summary, Period, Summary};
use super::*;
use crate::tax::{ItemKind, TaxKind};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnnualReturn {
    /// The year in the summary-return layout (outward supplies by kind, input credit by
    /// origin, reversals), from the tax items of the year.
    pub year: Summary,
    /// Turnover in the returns: taxable, zero-rated, nil-rated / exempt and non-GST supplies.
    pub return_turnover: Decimal,
    /// Turnover in the books: credits less debits on the turnover accounts in the year.
    pub books_turnover: Decimal,
    /// Books less returns.
    pub difference: Decimal,
    /// Documents whose turnover in the books differs from the taxable value they report
    /// (document, books, returns): revenue without a tax code, supplies on other accounts.
    pub unreconciled: Vec<(String, Decimal, Decimal)>,
}

/// Annual return of the fiscal year starting `fy` for a registration (none = all) with the
/// reconciliation of the turnover accounts (STA-018).
pub fn annual_return(cfg: &Config, st: &State, registration: Option<&str>, fy: Date, turnover_accounts: &BTreeSet<String>) -> AnnualReturn {
    let end = fy.add_months(12, None).add_days(-1);
    let p = Period { registration: registration.map(str::to_string), from: fy, to: end };
    let year = summary(cfg, st, &p);
    let return_turnover = [year.outward_zero.taxable, year.outward_nil.taxable, year.non_gst.taxable]
        .iter()
        .fold(year.outward_taxable.taxable, |s, x| s.saturating_add(*x));
    let mut books_turnover = Decimal::ZERO;
    let mut unreconciled = Vec::new();
    for d in live(st).filter(|d| d.date >= fy && d.date <= end) {
        let books: Decimal = -d.lines.iter().filter(|l| turnover_accounts.contains(&l.account)).fold(Decimal::ZERO, |s, l| s.saturating_add(l.local));
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut reported = Decimal::ZERO;
        for t in d.tax_items.iter().filter(|t| {
            t.kind == TaxKind::Output
                && t.item == ItemKind::Normal
                && t.deferred.is_none()
                && t.tax_date >= fy
                && t.tax_date <= end
                && registration.is_none_or(|g| t.registration.as_deref() == Some(g))
        }) {
            let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
            let negative_leg = cfg.tax.codes.get(&t.code).and_then(|c| c.components.iter().find(|x| x.key == t.key)).is_some_and(|x| x.negative);
            if first && !negative_leg && seen.insert(t.code.as_str()) {
                reported = reported.saturating_sub(t.base_local);
            }
        }
        books_turnover = books_turnover.saturating_add(books);
        if books != reported {
            unreconciled.push((d.number.clone(), books, reported));
        }
    }
    AnnualReturn { year, return_turnover, books_turnover, difference: books_turnover.saturating_sub(return_turnover), unreconciled }
}
