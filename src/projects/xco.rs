//! Cross-company projects and object currency (PROJ-010, PROJ-011).
//!
//! Cross-company: an element of a project may belong to another company of the group than the
//! project definition (`ElementData.company`). Each company keeps its own ledger, so values on
//! such an element are posted only in that company's books; a cost one company pays for another
//! company's element is a cross-company posting of the group (inter-company clearing lines in
//! both companies). `group_values` adds the element values of every company for the project.
//!
//! Object currency: a project may be controlled in a currency of its own (an export contract
//! in EUR). Every value on its elements is kept in company, group and object currency: a value
//! from a ledger line in the object currency keeps the line's document amount; any other value
//! is translated from company currency at the posting date (`object_values`).

use super::*;
use crate::state::Kernel;

/// Company of an element: its own, else none (the company of the configuration it is posted in).
pub fn company_of(cfg: &Config, element: &str) -> Option<String> {
    if let Some(c) = master::data(cfg, element).and_then(|d| d.company.clone()) {
        return Some(c);
    }
    controlling::ancestors(cfg, element).into_iter().find_map(|a| master::data(cfg, &a).and_then(|d| d.company.clone()))
}

/// Values on an element of another company are refused here (PROJ-010).
pub(crate) fn check_company(cfg: &Config, element: &str) -> R<()> {
    match company_of(cfg, element) {
        Some(c) if c != cfg.company => Err(err(ProjectsRejection::OtherCompany { element: element.to_string(), company: c })),
        _ => Ok(()),
    }
}

/// Values of every element of a project summed over the companies of a group: (company,
/// element) -> company-currency value (PROJ-010).
pub fn group_values<'a>(companies: impl IntoIterator<Item = (&'a String, &'a Kernel)>, top: &str) -> BTreeMap<(String, String), Decimal> {
    let mut out = BTreeMap::new();
    for (c, k) in companies {
        for w in controlling::subtree(&k.config, top) {
            let v = k.state.controlling.balance(&Obj::Wbs(w.clone()), None).local;
            if !v.is_zero() {
                out.insert((c.clone(), w), v);
            }
        }
    }
    out
}

/// Values of an element in the three currencies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CurrencyValues {
    pub local: Decimal,
    pub group: Decimal,
    pub object: Decimal,
}

/// Object currency of the project an element belongs to (PROJ-011); none: company currency.
pub fn object_currency(cfg: &Config, element: &str) -> String {
    project_of(cfg, element).and_then(|(top, _)| cfg.projects.object_currency.get(top).cloned()).unwrap_or_else(|| cfg.local_currency.clone())
}

/// Values per element of a project in company, group and object currency (PROJ-011).
pub fn object_values(cfg: &Config, st: &State, top: &str) -> R<BTreeMap<String, CurrencyValues>> {
    let cur = object_currency(cfg, top);
    let dp = crate::engine::decimals(cfg, &cur)?;
    let sub: BTreeSet<String> = controlling::subtree(cfg, top).into_iter().collect();
    let mut out: BTreeMap<String, CurrencyValues> = BTreeMap::new();
    for n in &st.order {
        let Some(doc) = st.documents.get(n) else { continue };
        // A reversal takes its original's values with the opposite sign.
        let mut parts: Vec<(&Document, Decimal)> = Vec::new();
        if let Some(o) = doc.reverses.as_ref().and_then(|o| st.documents.get(o)) {
            parts.push((o, Decimal::NEGATIVE_ONE));
        }
        parts.push((doc, Decimal::ONE));
        for (d, sign) in parts {
            let Some(rec) = d.controlling.as_deref() else { continue };
            add(cfg, &cur, dp, &sub, d, rec, sign, &mut out)?;
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn add(
    cfg: &Config,
    cur: &str,
    dp: u32,
    sub: &BTreeSet<String>,
    d: &Document,
    rec: &ControllingRecord,
    sign: Decimal,
    out: &mut BTreeMap<String, CurrencyValues>,
) -> R<()> {
    for e in rec.entries.iter().filter(|e| !e.statistical) {
        let Obj::Wbs(w) = &e.object else { continue };
        if !sub.contains(w) {
            continue;
        }
        let from_line = e.line.and_then(|no| d.lines.iter().find(|l| l.no == no)).filter(|l| l.local == e.local);
        let object = match from_line {
            Some(l) if d.currency == cur => l.doc,
            _ if cur == cfg.local_currency => e.local,
            _ => crate::engine::round_to(crate::engine::translate(cfg, e.local, &cfg.local_currency, cur, d.date)?, dp),
        };
        let v = out.entry(w.clone()).or_default();
        v.local += e.local * sign;
        v.group += e.group * sign;
        v.object += object * sign;
    }
    Ok(())
}
