//! Parallel ledgers (GL-115, GL-117 to GL-121, GL-147, GL-161): a main ledger and
//! further ledgers (standard or extension), postings to ledger sets, per-ledger periods,
//! calendar, valuation, reports and carry forward.
//!
//! The state and every existing report are the main ledger. A document outside it is
//! numbered like any other but kept apart (`DimState::ledger_docs`); the view of any ledger
//! is rebuilt from the documents that belong to it.

use super::{err, DocDims};
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub text: String,
    /// Extension ledger: holds only its own postings on top of this underlying ledger.
    #[serde(default)]
    pub extension_of: Option<String>,
    /// First month of the ledger's fiscal year (default: the company's, GL-119).
    #[serde(default)]
    pub fiscal_year_start_month: Option<u32>,
    /// Period control of the ledger (default: the company's, GL-115).
    #[serde(default)]
    pub periods: Option<Vec<PeriodRule>>,
}

/// Ledgers of the company (`Config.dims.ledgers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledgers {
    /// Name of the main ledger (the company's statutory books).
    pub leading: String,
    /// The other ledgers.
    #[serde(default)]
    pub ledgers: BTreeMap<String, Ledger>,
    /// Ledger sets a document can be posted to.
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
}

/// A request posted to a ledger set only (G/L lines: journals, accruals, valuations).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerPosting {
    pub group: String,
    pub request: Box<Request>,
}

fn group_of(d: &Document) -> Option<&str> {
    d.dims.as_deref().and_then(|x| x.ledger_group.as_deref())
}

/// The ledger and its underlying ledgers (an extension ledger sees its base's postings).
fn chain<'a>(ls: &'a Ledgers, ledger: &'a str) -> Vec<&'a str> {
    let mut out = vec![ledger];
    let mut cur = ledger;
    while let Some(next) = ls.ledgers.get(cur).and_then(|l| l.extension_of.as_deref()) {
        if out.contains(&next) {
            break;
        }
        out.push(next);
        cur = next;
    }
    out
}

/// The document belongs to the ledger.
pub fn in_ledger(cfg: &Config, d: &Document, ledger: &str) -> bool {
    let Some(g) = group_of(d) else { return true };
    let Some(ls) = &cfg.dims.ledgers else { return false };
    let Some(members) = ls.groups.get(g) else { return false };
    chain(ls, ledger).iter().any(|l| members.iter().any(|m| m == l))
}

/// The document is kept outside the main ledger's state.
pub fn is_ledger_doc(st: &State, number: &str) -> bool {
    !st.documents.contains_key(number) && st.dims.ledger_docs.contains_key(number)
}

/// The documents of a ledger in posting order (leading and ledger-only documents merged).
fn docs_of<'a>(cfg: &Config, st: &'a State, ledger: &str) -> Vec<&'a Document> {
    let mut out = all_docs(st);
    out.retain(|d| in_ledger(cfg, d, ledger));
    out
}

/// Every posted document in posting order: leading-ledger documents and documents kept for
/// other ledgers only, merged.
pub fn all_docs(st: &State) -> Vec<&Document> {
    let mut out = Vec::new();
    let mut extra = st.dims.ledger_order.iter().peekable();
    for (i, n) in st.order.iter().enumerate() {
        while let Some((pos, m)) = extra.peek() {
            if *pos > i {
                break;
            }
            if let Some(d) = st.dims.ledger_docs.get(m) {
                out.push(d);
            }
            extra.next();
        }
        if let Some(d) = st.documents.get(n) {
            out.push(d);
        }
    }
    for (_, m) in extra {
        if let Some(d) = st.dims.ledger_docs.get(m) {
            out.push(d);
        }
    }
    out
}

/// Documents in posting order that are not reversed and whose planned reversal date is on or
/// before `upto`, ledger-group documents included (issue 206). A leading-ledger document is
/// reversed when the state records it; a ledger-only document when another ledger-only
/// document reverses it (those reversals do not enter the leading state).
pub fn due_for_reversal(st: &State, upto: Date) -> Vec<(&Document, Date)> {
    let reversed_in_ledgers: BTreeSet<&str> = st.dims.ledger_docs.values().filter_map(|d| d.reverses.as_deref()).collect();
    all_docs(st)
        .into_iter()
        .filter(|d| !st.reversed.contains(&d.number) && !reversed_in_ledgers.contains(d.number.as_str()))
        .filter_map(|d| d.reverse_on.filter(|on| *on <= upto).map(|on| (d, on)))
        .collect()
}

/// The state of a ledger: its documents applied as if it were the main ledger.
pub fn view(cfg: &Config, st: &State, ledger: &str) -> State {
    let mut v = State::default();
    for d in docs_of(cfg, st, ledger) {
        let mut c = d.clone();
        c.dims = None;
        v.apply_document(c);
    }
    v
}

/// The company settings as seen by a ledger: its calendar and period control.
pub fn ledger_config(cfg: &Config, ledger: &str) -> Config {
    let mut c = cfg.clone();
    if let Some(l) = cfg.dims.ledgers.as_ref().and_then(|ls| ls.ledgers.get(ledger)) {
        if let Some(m) = l.fiscal_year_start_month {
            c.fiscal_year_start_month = m;
        }
        if let Some(p) = &l.periods {
            c.periods = p.clone();
        }
    }
    c
}

/// Fiscal year and period of a date in a ledger's calendar (GL-119).
pub fn period_of(cfg: &Config, ledger: &str, date: Date) -> R<(i32, u32)> {
    crate::engine::fiscal(&ledger_config(cfg, ledger), date)
}

/// Trial balance of a ledger in its own calendar (GL-120).
pub fn trial_balance(cfg: &Config, st: &State, ledger: &str, year: i32, to: Date) -> Result<Vec<crate::closing::TrialRow>, Vec<String>> {
    let c = ledger_config(cfg, ledger);
    crate::closing::trial_balance(&c, &view(cfg, st, ledger), year, to)
}

/// Opening balances of a ledger's fiscal year (GL-161).
pub fn carry_forward(cfg: &Config, st: &State, ledger: &str, year: i32) -> Result<crate::closing::Opening, Vec<String>> {
    let c = ledger_config(cfg, ledger);
    crate::closing::carry_forward(&c, &view(cfg, st, ledger), year, None)
}

/// Balance of an account in a ledger.
pub fn balance(cfg: &Config, st: &State, ledger: &str, account: &str) -> crate::state::Balance {
    view(cfg, st, ledger).balance(account)
}

/// Ledgers of a group (refused when unknown).
fn members<'a>(cfg: &'a Config, group: &str) -> R<(&'a Ledgers, &'a Vec<String>)> {
    let ls = cfg.dims.ledgers.as_ref().ok_or_else(|| err("no parallel ledgers are configured".into()))?;
    let m = ls.groups.get(group).ok_or_else(|| err(format!("unknown ledger set {group}")))?;
    if m.is_empty() {
        return Err(err(format!("ledger set {group} has no ledgers")));
    }
    for l in m {
        if *l != ls.leading && !ls.ledgers.contains_key(l) {
            return Err(err(format!("ledger set {group}: unknown ledger {l}")));
        }
    }
    Ok((ls, m))
}

/// Draft of a posting to a ledger set (GL-118). It is built on the state of the group's
/// ledger, so valuations see that ledger's own history (GL-147).
pub(crate) fn draft(cfg: &Config, st: &State, r: &LedgerPosting, ctx: &Context) -> R<Draft> {
    let (ls, m) = members(cfg, &r.group)?;
    match r.request.as_ref() {
        Request::Journal(_) | Request::FxValuation(_) | Request::Gl(crate::gl::model::GlRequest::Entry(_)) => {}
        Request::Reversal(_) => return Err(err("a reversal keeps the original's ledger set; post it without a group".into())),
        _ => return Err(err("only G/L entries and valuations can be posted to a ledger set".into())),
    }
    let leading = m.contains(&ls.leading);
    let own;
    let base = if leading {
        st
    } else {
        let first = m.first().cloned().unwrap_or_default();
        own = view(cfg, st, &first);
        &own
    };
    let mut d = crate::engine::build(cfg, base, &r.request, ctx)?;
    d.dims = Some(Box::new(DocDims { ledger_group: Some(r.group.clone()), not_leading: !leading }));
    Ok(d)
}

/// Reversal of a document kept outside the main ledger: built on its ledger's state, posted
/// in the same group (GL-121).
pub(crate) fn reversal(cfg: &Config, st: &State, r: &Reversal) -> R<Draft> {
    let orig = st.dims.ledger_docs.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    let group = group_of(orig).unwrap_or_default().to_string();
    let (_, m) = members(cfg, &group)?;
    let first = m.first().cloned().unwrap_or_default();
    let v = view(cfg, st, &first);
    let mut d = crate::engine::reversal(cfg, &v, r)?;
    d.dims = orig.dims.clone();
    Ok(d)
}

/// A copy of a posted document as a new entry in the same ledger set (GL-121).
pub fn copy_request(cfg: &Config, st: &State, number: &str, o: &crate::gl::templates::CopyOptions) -> R<Request> {
    let orig = st.documents.get(number).or_else(|| st.dims.ledger_docs.get(number)).ok_or_else(|| Rejection::DocumentNotFound(number.to_string()))?;
    let Some(group) = group_of(orig) else {
        return Ok(Request::Gl(crate::gl::model::GlRequest::Entry(crate::gl::templates::copy_document(cfg, st, number, o)?)));
    };
    let (_, m) = members(cfg, group)?;
    let first = m.first().cloned().unwrap_or_default();
    let v = view(cfg, st, &first);
    let entry = crate::gl::templates::copy_document(cfg, &v, number, o)?;
    Ok(Request::Ledger(LedgerPosting { group: group.to_string(), request: Box::new(Request::Gl(crate::gl::model::GlRequest::Entry(entry))) }))
}

/// Checks of a ledger-group document after its lines are final: G/L lines only, no open
/// items, stock, tax or sub-ledger effects.
pub(crate) fn check(cfg: &Config, d: &Draft) -> R<()> {
    let Some(group) = d.dims.as_deref().and_then(|x| x.ledger_group.as_deref()) else { return Ok(()) };
    members(cfg, group)?;
    for l in &d.lines {
        let kind = cfg.accounts.get(&l.account).map(|a| a.kind);
        if kind != Some(AccountKind::Gl) || l.open_item || cfg.tax.accounts.contains_key(&l.account) {
            return Err(err(format!(
                "line {} (account {}): a ledger-group posting has G/L lines only (no open items, partners or tax)",
                l.no, l.account
            )));
        }
    }
    if !d.stock.is_empty() || !d.grir.is_empty() || !d.tax_items.is_empty() || !d.wht_items.is_empty() || d.sales.is_some() {
        return Err(err("a ledger-group posting changes no stock, tax or sub-ledger".into()));
    }
    Ok(())
}

/// Period control of a document: the main ledger's for documents in it, and each other
/// member ledger's own (in its calendar) where it differs (GL-115, GL-119).
pub(crate) fn check_periods(cfg: &Config, ctx: &Context, fy: i32, period: u32, d: &Draft) -> R<()> {
    let x = d.dims.as_deref();
    let group = x.and_then(|x| x.ledger_group.as_deref());
    let not_leading = x.is_some_and(|x| x.not_leading);
    if !not_leading {
        crate::periods::check(cfg, ctx, fy, period, &d.lines, d.material_movement)?;
    }
    let Some(ls) = &cfg.dims.ledgers else { return Ok(()) };
    let names: Vec<&String> = match group {
        Some(g) => ls.groups.get(g).map(|m| m.iter().collect()).unwrap_or_default(),
        None => ls.ledgers.keys().collect(),
    };
    for name in names.into_iter().filter(|n| **n != ls.leading) {
        let c = ledger_config(cfg, name);
        if !not_leading && c.periods == cfg.periods && c.fiscal_year_start_month == cfg.fiscal_year_start_month {
            continue;
        }
        let (lfy, lp) = crate::engine::fiscal(&c, d.date)?;
        let lp = if d.special_period.is_some() { period } else { lp };
        crate::periods::check(&c, ctx, lfy, lp, &d.lines, d.material_movement)?;
    }
    Ok(())
}
