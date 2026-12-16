//! Control totals of an entry session (GL-021): a clerk who enters a batch of paper
//! documents states the expected total (an adding-machine total of the vouchers) and, if
//! wanted, the expected net amount per account; the session's posted documents are added up
//! in company currency and every difference is shown. Pure: the shell keeps the list of
//! documents it posted in the session.

use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What the clerk expects from the session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntrySession {
    /// The user who entered the session; documents entered by someone else are reported.
    #[serde(default)]
    pub user: Option<String>,
    /// Document numbers posted in the session.
    pub documents: Vec<String>,
    /// Expected sum of the documents' debit totals (company currency).
    pub expected_total: Decimal,
    /// Expected net amount (debit positive) per account.
    #[serde(default)]
    pub expected_by_account: Vec<(String, Decimal)>,
}

/// Expected and posted amount of one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountTotal {
    pub account: String,
    pub expected: Decimal,
    pub posted: Decimal,
    pub difference: Decimal,
}

/// Result of the comparison; `balanced` when every difference is zero and nothing is wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SessionTotals {
    pub documents: usize,
    pub debits: Decimal,
    pub credits: Decimal,
    /// Posted debit total minus the expected total.
    pub difference: Decimal,
    pub accounts: Vec<AccountTotal>,
    pub problems: Vec<String>,
    pub balanced: bool,
}

/// Add up the session's documents and compare them with the expected totals.
pub fn control_totals(st: &State, s: &EntrySession) -> SessionTotals {
    let (mut debits, mut credits) = (Decimal::ZERO, Decimal::ZERO);
    let mut per_account: BTreeMap<&str, Decimal> = BTreeMap::new();
    let mut problems = Vec::new();
    let mut counted = 0;
    let mut seen = std::collections::BTreeSet::new();
    for n in &s.documents {
        if !seen.insert(n.as_str()) {
            problems.push(format!("document {n} listed twice"));
            continue;
        }
        let Some(d) = st.documents.get(n) else {
            problems.push(format!("document {n} not posted"));
            continue;
        };
        if let (Some(u), Some(by)) = (&s.user, d.gl().and_then(|x| x.entered_by.as_ref())) {
            if u != by {
                problems.push(format!("document {n} entered by {by}"));
            }
        }
        counted += 1;
        for l in &d.lines {
            if l.local > Decimal::ZERO {
                debits += l.local;
            } else {
                credits -= l.local;
            }
            *per_account.entry(l.account.as_str()).or_default() += l.local;
        }
    }
    let accounts: Vec<AccountTotal> = s
        .expected_by_account
        .iter()
        .map(|(a, expected)| {
            let posted = per_account.get(a.as_str()).copied().unwrap_or_default();
            AccountTotal { account: a.clone(), expected: *expected, posted, difference: posted - *expected }
        })
        .collect();
    let difference = debits - s.expected_total;
    let balanced = difference.is_zero() && problems.is_empty() && accounts.iter().all(|a| a.difference.is_zero());
    SessionTotals { documents: counted, debits, credits, difference, accounts, problems, balanced }
}
