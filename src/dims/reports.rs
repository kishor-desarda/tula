//! Balance sheet and P&L per profit centre or segment (GL-131), with the opening balances
//! carried forward per characteristic (GL-160).

use super::{gl_view, Characteristic, Dims, Part};
use crate::closing::{carry_forward_problems, year_start};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

/// One row: a characteristic value (none = unassigned) and an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimRow {
    pub value: Option<String>,
    pub account: String,
    pub opening: Decimal,
    pub debit: Decimal,
    pub credit: Decimal,
    pub closing: Decimal,
}

fn pick(by: Characteristic, k: &Dims) -> Option<String> {
    match by {
        Characteristic::ProfitCenter => k.0.clone(),
        Characteristic::Segment => k.1.clone(),
    }
}

/// Opening balances of `year` per account and characteristic in company currency, from the
/// documents dated before it that `keep` selects: balance-sheet accounts keep their
/// characteristic, P&L accounts go to retained earnings with theirs (GL-160).
pub fn opening_where(
    cfg: &Config,
    st: &State,
    start: Date,
    keep: &dyn Fn(&Document) -> bool,
) -> Result<BTreeMap<(String, Dims), Decimal>, Vec<String>> {
    let problems = carry_forward_problems(cfg);
    if !problems.is_empty() {
        return Err(problems);
    }
    let re_accounts: BTreeSet<&String> = cfg.retained_earnings.values().collect();
    let mut out: BTreeMap<(String, Dims), Decimal> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date < start && keep(d)) {
        for l in &d.lines {
            let a = cfg.accounts.get(&l.account).ok_or_else(|| vec![format!("account {} has postings but no master data", l.account)])?;
            let to_re = a.pl_type.as_ref().and_then(|t| cfg.retained_earnings.get(t)).or_else(|| re_accounts.get(&l.account).copied());
            let account = to_re.cloned().unwrap_or_else(|| l.account.clone());
            for p in gl_view(l) {
                *out.entry((account.clone(), p.dims())).or_default() += p.local;
            }
        }
    }
    out.retain(|_, v| !v.is_zero());
    Ok(out)
}

/// Opening balances of `year` per account and characteristic (main ledger).
pub fn opening(cfg: &Config, st: &State, year: i32) -> Result<BTreeMap<(String, Dims), Decimal>, Vec<String>> {
    opening_where(cfg, st, year_start(cfg, year), &super::in_leading)
}

/// Debit and credit of a part (a negative posting reduces its own side).
fn sides(l: &Line, p: &Part) -> (Decimal, Decimal) {
    let debit_side = (p.local > Decimal::ZERO || (p.local.is_zero() && p.doc > Decimal::ZERO)) != l.negative;
    match (debit_side, l.negative) {
        (true, false) => (p.local, Decimal::ZERO),
        (true, true) => (-p.local.abs(), Decimal::ZERO),
        (false, false) => (Decimal::ZERO, -p.local),
        (false, true) => (Decimal::ZERO, -p.local.abs()),
    }
}

/// Trial balance per characteristic value and account for the documents `keep` selects,
/// from `start` to `to`.
pub fn balances_where(
    cfg: &Config,
    st: &State,
    by: Characteristic,
    start: Date,
    to: Date,
    keep: &dyn Fn(&Document) -> bool,
) -> Result<Vec<DimRow>, Vec<String>> {
    let open = opening_where(cfg, st, start, keep)?;
    let mut acc: BTreeMap<(Option<String>, String), (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for ((a, k), v) in &open {
        acc.entry((pick(by, k), a.clone())).or_default().0 += *v;
    }
    for d in st.documents.values().filter(|d| d.date >= start && d.date <= to && keep(d)) {
        for l in &d.lines {
            for p in gl_view(l) {
                let (dr, cr) = sides(l, &p);
                let e = acc.entry((pick(by, &p.dims()), l.account.clone())).or_default();
                e.1 += dr;
                e.2 += cr;
            }
        }
    }
    Ok(acc
        .into_iter()
        .map(|((value, account), (opening, debit, credit))| DimRow { value, account, opening, debit, credit, closing: opening + debit - credit })
        .collect())
}

/// Balance sheet and P&L per profit centre or segment for `year` up to `to` (main ledger).
pub fn balances(cfg: &Config, st: &State, by: Characteristic, year: i32, to: Date) -> Result<Vec<DimRow>, Vec<String>> {
    balances_where(cfg, st, by, year_start(cfg, year), to, &super::in_leading)
}

/// Closing balance per characteristic value of the rows (the sum of a value's balance sheet
/// and P&L; zero for every value when documents zero-balance per characteristic).
pub fn totals(rows: &[DimRow]) -> BTreeMap<Option<String>, Decimal> {
    let mut out: BTreeMap<Option<String>, Decimal> = BTreeMap::new();
    for r in rows {
        *out.entry(r.value.clone()).or_default() += r.closing;
    }
    out
}

/// One row of the cost-of-sales P&L: a functional area (none = unassigned) and an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionRow {
    pub functional_area: Option<String>,
    pub account: String,
    /// Company-currency balance of the period (debit positive).
    pub amount: Decimal,
}

/// P&L by functional area from `from` to `to` (main ledger, GL-189): P&L accounts only,
/// company currency, rows with a zero balance left out.
pub fn by_functional_area(cfg: &Config, st: &State, from: Date, to: Date) -> Vec<FunctionRow> {
    let mut acc: BTreeMap<(Option<String>, String), Decimal> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date >= from && d.date <= to && super::in_leading(d)) {
        for l in &d.lines {
            if cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some()) {
                *acc.entry((l.functional_area.clone(), l.account.clone())).or_default() += l.local;
            }
        }
    }
    acc.into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((functional_area, account), amount)| FunctionRow { functional_area, account, amount })
        .collect()
}
