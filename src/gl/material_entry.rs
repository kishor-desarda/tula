//! Material lines inside a G/L document (GL-007): finance corrects a material's stock value
//! in an ordinary journal; each assigned line is posted through the material-value logic
//! (stock by coverage, the rest to price differences) so stock value and G/L stay identical.

use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// Which journal line (1-based) is a material line, and for what.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialAssign {
    pub line: u32,
    pub material: String,
    pub plant: String,
    /// Quantity the value change refers to (stock coverage).
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialEntry {
    pub journal: Journal,
    pub materials: Vec<MaterialAssign>,
}

pub(crate) fn material_entry(cfg: &Config, st: &State, r: &MaterialEntry) -> R<Draft> {
    if r.materials.is_empty() {
        return Err(Rejection::GlInvalid("a material entry needs at least one material line".into()));
    }
    if r.journal.currency != cfg.local_currency {
        return Err(Rejection::GlInvalid("material lines need a company-currency document".into()));
    }
    let n = r.journal.lines.len();
    for (i, m) in r.materials.iter().enumerate() {
        let no = usize::try_from(m.line).map_err(|_| Rejection::Overflow)?;
        if no == 0 || no > n || r.materials.iter().skip(i + 1).any(|x| x.line == m.line) {
            return Err(Rejection::GlInvalid(format!("material line {} is not a single line of the journal", m.line)));
        }
    }
    // The account of a material line comes from the material's valuation category (stock and
    // price-difference accounts are posted automatically only); the typed account is ignored.
    // The plain journal checks run with a G/L account of the entry in its place.
    let is_material = |i: usize| r.materials.iter().any(|m| usize::try_from(m.line).ok() == Some(i + 1));
    let stand_in = r
        .journal
        .lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !is_material(*i))
        .map(|(_, l)| &l.account)
        .find(|a| cfg.accounts.get(*a).is_some_and(|x| x.kind == AccountKind::Gl && !x.automatic_only))
        .ok_or_else(|| Rejection::GlInvalid("a material entry needs a G/L line besides its material lines".into()))?
        .clone();
    let mut j = r.journal.clone();
    for (i, l) in j.lines.iter_mut().enumerate() {
        if is_material(i) {
            if l.partner.as_deref().is_some_and(|p| !p.is_empty()) {
                return Err(Rejection::GlInvalid(format!("material line {} cannot carry a partner", i + 1)));
            }
            l.account = stand_in.clone();
        }
    }
    let mut d = crate::engine::journal_draft(cfg, &j)?;
    let mut out: Vec<Line> = Vec::with_capacity(d.lines.len() + r.materials.len());
    for (i, l) in std::mem::take(&mut d.lines).into_iter().enumerate() {
        let assign = if i < n { r.materials.iter().find(|m| usize::try_from(m.line).ok() == Some(i + 1)) } else { None };
        let Some(m) = assign else {
            out.push(l);
            continue;
        };
        let (lines, stock) = crate::materials::material_line(cfg, st, &d.doc_type, d.date, &l, &m.material, &m.plant, m.quantity)?;
        out.extend(lines);
        d.stock.extend(stock);
        d.material_movement = true;
    }
    d.lines = out;
    Ok(d)
}
