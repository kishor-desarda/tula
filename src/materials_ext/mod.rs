//! Materials extensions (the materials spec sections H, I, J and M): valuation in the previous
//! material period (MAT-083, MAT-106), reversal of order invoices by today's coverage (MAT-137),
//! LIFO layers and the LIFO reserve (MAT-094), multiple and unknown account assignment of order
//! lines (MAT-158, MAT-159), the invoice payment block on a project budget (MAT-160) and the
//! purchasing side of third-party items (MAT-161, SAL-106); actual costing with the actual-cost ledger
//! (MAT-100, AST-B47), parallel valuation and its posting to ledgers (MAT-099) and company-level
//! valuation (MAT-097).
//!
//! Design:
//! * Every option is off by default (`Config::materials`); a company that sets none of them
//!   posts exactly as before.
//! * New requests come in through `Request::Materials`; changes to the drafts of existing
//!   requests are made by `hook`, after the other modules' hooks.
//! * Nothing here keeps state of its own: what a document decided is stored on it
//!   (`Document::materials`) and read back from the documents that are not reversed.

pub mod actual;
pub mod area;
pub mod assign;
pub mod industry;
pub mod invrev;
pub mod layers;
pub mod lifo;
pub mod parallel;
pub mod prevper;
pub mod wavg;

use crate::engine::Draft;
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Company options of this module (off by default, except previous-period valuation, which
/// follows the reference by default: owner rule 2026-12-14).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialsOptions {
    /// Back-postings into the previous material period are valued at the previous period's
    /// price, the difference to the current price goes to revaluation; a price change dated in
    /// the previous period revalues that period's closing stock and the current period's
    /// movements are carried forward by a second document (MAT-083, MAT-106). Default (absent):
    /// on, the reference behaviour (owner rule 2026-12-14); `Some(false)`: back-postings at
    /// today's price, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_period_valuation: Option<bool>,
    /// LIFO pools, layers and the LIFO reserve (MAT-094).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifo: Option<lifo::LifoSettings>,
    /// Clearing account of order lines with an unknown account assignment: their receipts and
    /// invoices post there until the real object is entered (MAT-159).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_assignment_account: Option<String>,
    /// An order invoice that would exceed a project budget is posted with a payment block
    /// instead of being refused (MAT-160).
    #[serde(default)]
    pub budget_payment_block: bool,
    /// Sales item types of third-party items whose supplied quantity is the supplier's
    /// receipt (statistical goods receipt) instead of its invoice (MAT-161, SAL-106).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub third_party_by_receipt: BTreeSet<String>,
    /// Actual costing: periodic settlement of price and exchange differences of standard-price
    /// materials to consumption and closing stock, single- and multi-level (MAT-100, AST-B47).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_costing: Option<actual::ActualCosting>,
    /// Group and profit-centre values kept next to the legal value of every movement (MAT-099).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_valuation: Option<parallel::ParallelSettings>,
    /// Stock valued per company instead of per plant (MAT-097).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_valuation: Option<area::CompanyValuation>,
    /// Purchase-account management: purchases also shown on a purchase account (MAT-009).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_account: Option<industry::PurchaseAccounts>,
    /// Sales-price valuation (retail method) of the listed materials (MAT-009).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_price_valuation: Option<industry::SalesPriceValuation>,
    /// Live cost-flow methods per valuation category or material: FIFO and LIFO cost layers
    /// (MAT-093, MAT-094, MAT-166 to MAT-180). Absent: moving average and standard price only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_flow: Option<layers::CostFlowSettings>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaterialsRequest {
    /// Distribution of an order line over several account-assignment objects, or the real
    /// object of a line with an unknown account assignment (MAT-158, MAT-159).
    Assign(Box<assign::LineAssignment>),
    /// LIFO valuation of a pool at the end of a LIFO period (MAT-094).
    Lifo(lifo::LifoRun),
    /// Second document of a price change dated in the previous period: the current period's
    /// stock brought to the new price (MAT-083).
    CarryForward(prevper::CarryForward),
    /// Actual-costing settlement of a period, single- or multi-level (MAT-100, AST-B47).
    Actual(actual::ActualRun),
    /// Posting of the group and profit-centre views of parallel valuation (MAT-099).
    Views(parallel::ViewRun),
    /// Second document of purchase-account management (MAT-009).
    PurchaseAccount(industry::PurchaseAccountPosting),
    /// Period-close settlement of the periodic weighted average (MAT-181).
    PeriodicAverage(wavg::AverageRun),
}

impl MaterialsRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Assign(_) => "LineAssignment",
            Self::Lifo(_) => "LifoValuation",
            Self::CarryForward(_) => "PriceCarryForward",
            Self::Actual(_) => "ActualCostingSettlement",
            Self::Views(_) => "ParallelValuationPosting",
            Self::PurchaseAccount(_) => "PurchaseAccountDocument",
            Self::PeriodicAverage(_) => "PeriodicAverageSettlement",
        }
    }
}

/// What a document of this module decided.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialsRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<assign::LineAssignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifo: Option<lifo::LifoRecord>,
    /// A price change dated in the previous period whose current-period part is still to be
    /// carried forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carry_forward: Option<prevper::Pending>,
    /// The previous-period price change this document carried forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried: Option<String>,
    /// Actual-costing settlement of a period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<actual::ActualRecord>,
    /// Group and profit-centre values of the document's stock movements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parallel: Vec<parallel::ParallelValue>,
    /// Posted group and profit-centre views.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<parallel::ViewRecord>,
    /// Purchase-account lines waiting for their second document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_pending: Option<industry::PendingPurchase>,
    /// The purchase document whose purchase-account lines this document posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_account_of: Option<String>,
    /// Changes of the cost layers of FIFO and LIFO materials made by this document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<layers::LayerEvent>,
    /// Periodic weighted average settled by this document, per valuation record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub average: Vec<wavg::AverageRecord>,
    /// Receipts of periodic-average materials valued by reference to an issue (customer
    /// returns): a return in the period of its issue nets against it (MAT-200).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returned_from: Vec<wavg::ReturnRef>,
}

pub(crate) fn build(cfg: &Config, st: &State, r: &MaterialsRequest) -> R<Draft> {
    match r {
        MaterialsRequest::Assign(x) => assign::assign(cfg, st, x),
        MaterialsRequest::Lifo(x) => lifo::run(cfg, st, x),
        MaterialsRequest::CarryForward(x) => prevper::carry_forward(cfg, st, x),
        MaterialsRequest::Actual(x) => actual::run(cfg, st, x),
        MaterialsRequest::Views(x) => parallel::post_views(cfg, st, x),
        MaterialsRequest::PurchaseAccount(x) => industry::second_document(cfg, st, x),
        MaterialsRequest::PeriodicAverage(x) => wavg::run(cfg, st, x),
    }
}

/// Changes to the drafts of other requests (after the other modules' hooks).
pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    if let Some(orig) = crate::engine::reversed_document(req).and_then(|n| st.documents.get(n)) {
        reversal_allowed(cfg, st, orig)?;
        actual::reversal_allowed(st, orig)?;
        actual::reversal(orig, d);
        layers::reversal(cfg, st, orig, d)?;
        wavg::reversal(cfg, st, orig, d)?;
        area::hook(cfg, st, d)?;
        parallel::reversal(cfg, orig, d);
        return Ok(());
    }
    assign::hook(cfg, st, req, d)?;
    prevper::hook(cfg, st, req, d)?;
    area::price_change(cfg, st, req, d)?;
    industry::purchase_account(cfg, d)?;
    industry::sales_price(cfg, st, d)?;
    layers::hook(cfg, st, req, d)?;
    wavg::check(cfg, st, d)?;
    area::hook(cfg, st, d)?;
    parallel::hook(cfg, st, d)
}

/// Checks of this module for `check::audit`.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    layers::audit(cfg, st)?;
    wavg::audit(st)?;
    parallel::audit(cfg, st)
}

/// Documents of this module are reversed only while nothing relies on them.
fn reversal_allowed(cfg: &Config, st: &State, orig: &Document) -> R<()> {
    let Some(rec) = orig.materials.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason });
    if rec.carry_forward.is_some() && prevper::carried_by(st, &orig.number).is_some() {
        return blocked("the carry-forward document of this price change is posted: reverse it first");
    }
    // A standard price's carry-forward is part of a price change, which is not reversed (#326):
    // reversing it alone would put today's stock back at the old value while the new standard
    // price stands. (A moving price's carry-forward only revalues stock and may be reversed.)
    if rec.carried.is_some() {
        let standard = orig.stock.iter().any(|s| crate::engine::standard_price(cfg, st, &s.material, &s.plant).ok().flatten().is_some());
        if standard {
            return blocked("a standard price's carry-forward is not reversed; post a new price change");
        }
    }
    if rec.purchase_pending.is_some() && industry::posted_by(st, &orig.number).is_some() {
        return blocked("the purchase-account document of this purchase is posted: reverse it first");
    }
    if let Some(a) = &rec.assignment {
        if assign::used_after(st, &orig.number, &a.key()) {
            return blocked("the order line was received or invoiced after this assignment: reverse those first");
        }
    }
    Ok(())
}

/// Standard-price valuation records whose value differs from quantity x standard price by
/// design (for the quantity proofs of the audit): closing stock revalued by an actual-costing
/// settlement since the record's last price change (MAT-100), and a price change dated in the
/// previous period whose current-period part is not carried forward yet (MAT-083).
pub fn off_standard(st: &State) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for d in standing(st) {
        for p in &d.price_changes {
            out.remove(&(p.material.clone(), p.plant.clone()));
        }
        let Some(rec) = d.materials.as_deref() else { continue };
        if let Some(p) = rec.carry_forward.as_ref().filter(|_| prevper::carried_by(st, &d.number).is_none()) {
            out.insert((p.material.clone(), p.plant.clone()));
        }
        if let Some(a) = &rec.actual {
            for x in a.records.iter().filter(|x| !(x.posted_stock.0.is_zero() && x.posted_stock.1.is_zero())) {
                out.insert((x.material.clone(), x.plant.clone()));
            }
        }
    }
    out
}

/// Documents in posting order that are neither reversed nor reversals.
pub(crate) fn standing(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}
