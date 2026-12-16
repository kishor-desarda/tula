//! Settlement documents between the company and third parties, country-neutral and off unless
//! configured (`Config.commerce`):
//!
//! * `freight`: shipment cost documents. Freight of an inbound or outbound shipment is accrued
//!   when the goods move (to stock by coverage, to a consumption or cost-of-sales account),
//!   settled with the carrier through its invoice or by evaluated receipt (self-billing), one
//!   bill distributed over the shipment's items, the difference posted to the items' targets
//!   (price difference).
//! * `agency`: agency business. The company arranges a supply between a supplier and a
//!   customer without owning the goods: settlement documents with central payment (the
//!   customer pays the company, the company pays the supplier) or commission only, commission
//!   and del credere commission as a percentage of the settled volume, deducted or billed to the
//!   supplier by a remuneration list; posting lists of the settlements.
//! * `profit`: periodic transfer of the variance categories of settled production orders to
//!   profitability (account-based): each category to its own account with the product (and,
//!   by setting, the plant and the category) as characteristics.
//!
//! Every fact is a record on its document (`Document.commerce`); the registers are derived
//! from the documents that are neither reversed nor reversals, and `audit` re-checks the
//! records against their lines.

pub mod agency;
pub mod freight;
pub mod profit;

use crate::engine::{decimals, rt_for, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

pub(crate) fn invalid<T>(text: impl Into<String>) -> R<T> {
    Err(Rejection::CommerceInvalid(text.into()))
}

/// Settings of the settlement documents; each part is off while it is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommerceConfig {
    pub freight: Option<freight::FreightConfig>,
    pub agency: Option<agency::AgencyConfig>,
    pub profit: Option<profit::ProfitConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommerceRequest {
    /// Freight of a shipment accrued at the goods movement (shipment cost document).
    Shipment(freight::ShipmentCost),
    /// The carrier's invoice (or evaluated receipt) settling a shipment's accrual.
    CarrierSettlement(freight::CarrierSettlement),
    /// Agency business: settlement of a supply arranged between a supplier and a customer.
    AgencySettlement(agency::AgencySettlement),
    /// Agency business: commissions of a supplier billed by a remuneration list.
    RemunerationList(agency::RemunerationList),
    /// Variance categories of settled production orders transferred to profitability.
    VarianceTransfer(profit::VarianceTransfer),
}

impl CommerceRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Shipment(_) => "ShipmentCost",
            Self::CarrierSettlement(_) => "CarrierSettlement",
            Self::AgencySettlement(_) => "AgencySettlement",
            Self::RemunerationList(_) => "RemunerationList",
            Self::VarianceTransfer(_) => "VarianceTransfer",
        }
    }
}

/// What a settlement document recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommerceRecord {
    Shipment(freight::ShipmentRecord),
    CarrierSettlement(freight::SettlementRecord),
    AgencySettlement(agency::AgencyRecord),
    RemunerationList(agency::ListRecord),
    VarianceTransfer(profit::TransferRecord),
}

pub(crate) fn config(cfg: &Config) -> R<&CommerceConfig> {
    match cfg.commerce.as_deref() {
        Some(c) => Ok(c),
        None => invalid("settlement documents are not configured (setting commerce)"),
    }
}

pub(crate) fn post(cfg: &Config, st: &State, r: &CommerceRequest) -> R<Draft> {
    let c = config(cfg)?;
    match r {
        CommerceRequest::Shipment(x) => freight::shipment(cfg, c, st, x),
        CommerceRequest::CarrierSettlement(x) => freight::carrier_settlement(cfg, c, st, x),
        CommerceRequest::AgencySettlement(x) => agency::settlement(cfg, c, st, x),
        CommerceRequest::RemunerationList(x) => agency::remuneration_list(cfg, c, st, x),
        CommerceRequest::VarianceTransfer(x) => profit::transfer(cfg, c, st, x),
    }
}

/// Documents that count: neither reversed nor reversals, in posting order.
pub(crate) fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// A settlement document is reversed only while nothing builds on it: a shipment whose
/// accrual the carrier's invoice settled, an agency settlement billed by a remuneration list,
/// a production-order settlement whose variances were transferred to profitability.
pub(crate) fn check_reversal(st: &State, orig: &Document) -> R<()> {
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason });
    match orig.commerce.as_deref() {
        Some(CommerceRecord::Shipment(s)) if freight::register(st).settlements.contains_key(&s.shipment) => {
            blocked("the carrier's invoice settled this shipment; reverse the settlement first")
        }
        Some(CommerceRecord::AgencySettlement(a)) if agency::register(st).listed.contains_key(&a.settlement) => {
            blocked("a remuneration list billed this settlement; reverse the list first")
        }
        _ if profit::transferred(st).iter().any(|(doc, _, _)| *doc == orig.number) => {
            blocked("the variances of this settlement were transferred to profitability; reverse the transfer first")
        }
        _ => Ok(()),
    }
}

/// Re-checks every settlement document against its lines and the registers.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let _ = cfg;
    freight::audit(st)?;
    agency::audit(st)?;
    profit::audit(st)?;
    Ok(())
}

// ---------------------------------------------------------------- helpers

/// A line in document currency `cur` with its company and group amounts.
pub(crate) fn line_with(role: LineRole, account: &str, doc: Decimal, local: Decimal, group: Decimal) -> Line {
    let mut l = crate::engine::new_line(role, account.to_string());
    l.doc = doc;
    l.local = local;
    l.group = group;
    l
}

/// Company and group amounts of a document-currency amount at a date.
pub(crate) fn amounts(cfg: &Config, doc_type: &str, cur: &str, date: Date, doc: Decimal) -> R<(Decimal, Decimal)> {
    let rt = rt_for(cfg, doc_type);
    let local = translate_rt(cfg, rt, doc, cur, &cfg.local_currency, date)?;
    let group = to_group(cfg, rt, doc, local, cur, date)?;
    Ok((local, group))
}

/// A line translated at a date.
pub(crate) fn line(cfg: &Config, doc_type: &str, cur: &str, date: Date, role: LineRole, account: &str, doc: Decimal) -> R<Line> {
    let (local, group) = amounts(cfg, doc_type, cur, date, doc)?;
    Ok(line_with(role, account, doc, local, group))
}

pub(crate) fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

pub(crate) fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

pub(crate) fn sum(v: impl IntoIterator<Item = Decimal>) -> R<Decimal> {
    v.into_iter().try_fold(Decimal::ZERO, add)
}

/// `part / whole` of `total`, rounded to `dp` (whole not zero).
pub(crate) fn share(total: Decimal, part: Decimal, whole: Decimal, dp: u32) -> R<Decimal> {
    crate::engine::share(total, part, whole, dp)
}

/// Split `total` in proportion to `weights` (rounded to `dp`); the rounding difference goes to
/// the largest share, so the parts add up to the total exactly.
pub(crate) fn distribute(total: Decimal, weights: &[Decimal], dp: u32) -> R<Vec<Decimal>> {
    let whole = sum(weights.iter().copied())?;
    if whole.is_zero() {
        return invalid("nothing to distribute over");
    }
    let mut parts = weights.iter().map(|w| share(total, *w, whole, dp)).collect::<R<Vec<_>>>()?;
    let rest = sub(total, sum(parts.iter().copied())?)?;
    if !rest.is_zero() {
        let largest = (0..parts.len()).max_by_key(|i| weights.get(*i).map(|w| w.abs()).unwrap_or_default()).unwrap_or(0);
        if let Some(p) = parts.get_mut(largest) {
            *p = add(*p, rest)?;
        }
    }
    Ok(parts)
}

/// Amounts beyond the largest line amount are refused before anything is computed.
pub(crate) fn bounded(v: &[Decimal]) -> R<()> {
    if v.iter().any(|x| x.abs() > crate::engine::MAX_AMOUNT) {
        return Err(Rejection::Overflow);
    }
    Ok(())
}

/// Document-currency decimals, checked scale of the amounts given.
pub(crate) fn scale(cfg: &Config, cur: &str, v: &[Decimal]) -> R<u32> {
    let dd = decimals(cfg, cur)?;
    for x in v {
        crate::engine::check_scale(cfg, cur, *x)?;
    }
    Ok(dd)
}

/// Reconciliation account of a partner of the given kind: the one given, else the partner's.
pub(crate) fn partner_account(cfg: &Config, partner: &str, given: Option<&str>, kind: AccountKind) -> R<String> {
    let p = cfg.partners.get(partner).ok_or_else(|| Rejection::CommerceInvalid(format!("partner {partner} not found")))?;
    if p.kind != kind {
        return invalid(format!("partner {partner} is not a {}", if kind == AccountKind::Vendor { "vendor" } else { "customer" }));
    }
    let account = given.map(str::to_string).or_else(|| p.account.clone()).ok_or(Rejection::PartnerRequired(partner.to_string()))?;
    if crate::engine::account(cfg, &account)?.kind != kind {
        return invalid(format!("account {account} is not a reconciliation account of partner {partner}"));
    }
    Ok(account)
}
