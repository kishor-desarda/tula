//! Field status of the dimension fields of a line: profit centre, segment and functional area
//! (GL-034). The same three sources as the other line fields (account's field rule set,
//! line role, posting-key side) combine the same way. Hidden: a typed value is dropped before
//! derivation (derived values still come in). Required: checked after derivation and
//! balance splitting, on every part of the line's general-ledger view.

use crate::model::*;
use crate::rules::combine;

type R<T> = Result<T, Rejection>;

const FIELDS: [LineField; 3] = [LineField::ProfitCenter, LineField::Segment, LineField::FunctionalArea];

/// Some field status mentions a dimension field.
fn configured(cfg: &Config) -> bool {
    let has = |m: &std::collections::BTreeMap<LineField, FieldStatus>| FIELDS.iter().any(|f| m.contains_key(f));
    cfg.field_status_groups.values().any(has) || cfg.role_field_status.values().any(has) || cfg.gl.key_field_status.iter().any(|k| has(&k.fields))
}

fn status(cfg: &Config, l: &Line, f: LineField) -> R<FieldStatus> {
    let Some(acc) = cfg.accounts.get(&l.account) else {
        return Ok(FieldStatus::Optional);
    };
    let group = acc.field_status_group.as_ref().and_then(|g| cfg.field_status_groups.get(g));
    let a = group.and_then(|g| g.get(&f)).copied().unwrap_or(FieldStatus::Optional);
    let b = cfg.role_field_status.get(&l.role).and_then(|r| r.get(&f)).copied().unwrap_or(FieldStatus::Optional);
    let mut s = combine(a, b).ok_or(Rejection::FieldStatusConflict { line: l.no, field: f })?;
    for k in crate::gl::controls::key_status(cfg, l, acc.kind) {
        let c = k.fields.get(&f).copied().unwrap_or(FieldStatus::Optional);
        s = combine(s, c).ok_or(Rejection::FieldStatusConflict { line: l.no, field: f })?;
    }
    Ok(s)
}

/// Before derivation: drop typed values of hidden fields; refuse conflicting statuses.
pub(crate) fn hide(cfg: &Config, lines: &mut [Line]) -> R<()> {
    if !configured(cfg) {
        return Ok(());
    }
    for l in lines {
        for f in FIELDS {
            if status(cfg, l, f)? == FieldStatus::Hidden {
                match f {
                    LineField::ProfitCenter => l.profit_center = None,
                    LineField::Segment => l.segment = None,
                    _ => l.functional_area = None,
                }
            }
        }
    }
    Ok(())
}

/// After derivation and splitting: a required field has a value on every part of the line.
pub(crate) fn require(cfg: &Config, lines: &[Line]) -> R<()> {
    if !configured(cfg) {
        return Ok(());
    }
    for l in lines {
        for f in FIELDS {
            if status(cfg, l, f)? != FieldStatus::Required {
                continue;
            }
            let blank = |v: &Option<String>| v.as_deref().is_none_or(|x| x.trim().is_empty());
            let missing = match f {
                LineField::ProfitCenter => super::gl_view(l).iter().any(|p| blank(&p.profit_center)),
                LineField::Segment => super::gl_view(l).iter().any(|p| blank(&p.segment)),
                _ => blank(&l.functional_area),
            };
            if missing {
                return Err(Rejection::FieldRequired { line: l.no, field: f });
            }
        }
    }
    Ok(())
}
