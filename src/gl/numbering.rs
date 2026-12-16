//! Buffered number ranges (GL-105): numbers the storage layer lost with an unused block.
//!
//! A buffered range hands out numbers from blocks reserved by the storage layer. A block lost
//! unused (a restart) leaves a gap, which the caller reports on the next posting
//! (`Context.numbers_lost`) and the document records. The audit accepts exactly the
//! reported gaps; this report lists them.

use crate::model::*;
use crate::state::State;

/// Numbers lost before one document of a buffered range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LostNumbers {
    pub range: String,
    pub year: i32,
    /// First and last lost number.
    pub first: String,
    pub last: String,
    pub count: u64,
    /// The document numbered right after the gap.
    pub before: String,
}

/// Every reported gap of the buffered ranges, by range, year and number.
pub fn lost_numbers(cfg: &Config, st: &State) -> Vec<LostNumbers> {
    let mut out = Vec::new();
    for d in st.documents.values().chain(st.dims.ledger_docs.values()) {
        let (Some(count), Some((range, year))) = (d.numbers_skipped, d.counter_key()) else { continue };
        let Some(r) = cfg.series.get(&range) else { continue };
        if count == 0 || r.digits > crate::engine::MAX_NUMBER_DIGITS {
            continue;
        }
        let head = format!("{}{}", r.prefix, if r.continuous { String::new() } else { format!("{:02}", year.rem_euclid(100)) });
        let Some(seq) = d.number.strip_prefix(&head).and_then(|x| x.parse::<u64>().ok()) else { continue };
        if seq <= count {
            continue;
        }
        let number = |i: u64| format!("{head}{i:0width$}", width = r.digits as usize);
        out.push(LostNumbers { range, year, first: number(seq - count), last: number(seq - 1), count, before: d.number.clone() });
    }
    out.sort_by(|a, b| (&a.range, a.year, &a.before).cmp(&(&b.range, b.year, &b.before)));
    out
}
