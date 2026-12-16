//! Segment information by unit (the consolidation spec CON-079, Ind AS 108 where the
//! operating segments follow the legal entities): revenue from outside the segment and from
//! other segments, profit, assets and liabilities per segment, from the consolidated values
//! attributed to the units of each segment. Transactions between units of one segment are
//! eliminated inside the segment; those between segments are kept in both segments (revenue,
//! cost and balances alike) and eliminated in the reconciliation to the consolidated figures.

use super::*;
use serde::{Deserialize, Serialize};

/// Segment of units without one.
pub const UNALLOCATED: &str = "unallocated";

/// One segment (group currency; revenue, profit and liabilities credit positive). Amounts are
/// before the elimination of transactions and balances with other segments; those
/// eliminations reconcile the segments to the consolidated statements.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentRow {
    pub segment: String,
    pub units: Vec<String>,
    /// Revenue from customers outside the group.
    pub external_revenue: Decimal,
    /// Revenue from units of other segments (eliminated in the consolidated statements).
    pub inter_segment_revenue: Decimal,
    /// Profit before non-controlling interest, including inter-segment revenue and cost.
    pub profit: Decimal,
    pub assets: Decimal,
    pub liabilities: Decimal,
}

impl Work<'_> {
    pub(super) fn segments(&mut self) {
        if self.cfg.segments.is_empty() {
            return;
        }
        let seg_of = |w: &Self, unit: &str| w.cfg.segments.get(unit).cloned().unwrap_or_else(|| UNALLOCATED.to_string());
        let mut rows: BTreeMap<String, SegmentRow> = BTreeMap::new();
        for u in self.units.values().filter(|u| u.unit.method.line_by_line()) {
            let s = seg_of(self, &u.unit.company);
            let r = rows.entry(s.clone()).or_insert_with(|| SegmentRow {
                segment: s,
                units: Vec::new(),
                external_revenue: Decimal::ZERO,
                inter_segment_revenue: Decimal::ZERO,
                profit: Decimal::ZERO,
                assets: Decimal::ZERO,
                liabilities: Decimal::ZERO,
            });
            r.units.push(u.unit.company.clone());
        }
        for (k, v) in self.values.iter().filter(|(k, _)| self.in_statement(k)) {
            let Some(kind) = self.kind(&k.2) else { continue };
            let s = seg_of(self, &k.1);
            let Some(r) = rows.get_mut(&s) else { continue };
            // Eliminations between segments belong to the reconciliation, not to a segment: the
            // segment keeps its inter-segment revenue, cost, margin and balances.
            let other = k.3.as_ref().and_then(|tp| self.by_tp.get(tp)).map(|p| seg_of(self, p));
            if k.0 == Level::Elimination && other.is_some_and(|o| o != s) {
                if kind == ItemKind::Income {
                    r.inter_segment_revenue += *v;
                }
                continue;
            }
            match kind {
                ItemKind::Income => {
                    r.external_revenue -= *v;
                    r.profit -= *v;
                }
                ItemKind::Expense => r.profit -= *v,
                ItemKind::Asset => r.assets += *v,
                ItemKind::Liability => r.liabilities -= *v,
                ItemKind::Equity => {}
            }
        }
        for r in rows.values_mut() {
            r.external_revenue -= r.inter_segment_revenue;
        }
        self.segment_rows = rows.into_values().collect();
    }
}

impl ConsResult {
    pub fn segment(&self, name: &str) -> Option<&SegmentRow> {
        self.segments.iter().find(|s| s.segment == name)
    }
}
