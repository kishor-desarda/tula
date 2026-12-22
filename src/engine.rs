//! The posting engine: a pure function from (configuration, state, request) to a posting or a
//! rejection. No I/O, no clock, no randomness: the same input always gives the same document.

use crate::model::*;
use crate::periods::{self, Context};
use crate::state::State;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeSet;

/// A successful posting, ready for `State::apply`. Only the engine creates postings; the
/// document carries a hash of its content, so `State::apply` refuses one changed afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Posting {
    pub document: Document,
    pub series_key: (String, i32),
    pub sequence: u64,
    /// Warnings and information messages from the company's validation rules.
    pub messages: Vec<crate::rules::Message>,
}

#[derive(Default)]
pub(crate) struct Draft {
    pub(crate) reference: Option<String>,
    pub(crate) special_period: Option<u32>,
    pub(crate) reversal_reason: Option<String>,
    pub(crate) number: Option<String>,
    pub(crate) messages: Vec<crate::rules::Message>,
    pub(crate) doc_type: String,
    pub(crate) date: Date,
    pub(crate) currency: String,
    pub(crate) text: String,
    pub(crate) reverses: Option<String>,
    pub(crate) lines: Vec<Line>,
    pub(crate) stock: Vec<StockDelta>,
    pub(crate) grir: Vec<GrirDelta>,
    pub(crate) material_movement: bool,
    pub(crate) import: bool,
    /// Items of earlier documents this document clears.
    pub(crate) clears: Vec<ItemRef>,
    /// Lines of this document that are born cleared (positions in `lines`).
    pub(crate) clears_own: Vec<usize>,
    pub(crate) reopens: Vec<ItemRef>,
    pub(crate) changes: Vec<ItemChange>,
    pub(crate) clearing_date: Option<Date>,
    pub(crate) price_changes: Vec<PriceSet>,
    pub(crate) fx_values: Vec<FxValue>,
    pub(crate) reverse_on: Option<Date>,
    /// Payment or clearing document: its partner items take no payment terms from the
    /// partner master (a payment on account earns no cash discount).
    pub(crate) payment: bool,
    pub(crate) cheques: Vec<crate::cheques::ChequeEvent>,
    pub(crate) records: Vec<crate::items::ItemRecord>,
    /// Statistical posting: its special lines carry an automatic offsetting line.
    pub(crate) statistical: bool,
    /// Tax items, statutory tax data, withholding items and tax events (tax module).
    pub(crate) tax_items: Vec<crate::tax::TaxItem>,
    pub(crate) tax_data: Option<crate::tax::TaxData>,
    pub(crate) wht_items: Vec<crate::withholding::WhtItem>,
    pub(crate) tax_events: Vec<crate::tax::TaxEvent>,
    /// Sales facts recorded on the document.
    pub(crate) sales: Option<crate::sales::SalesRecord>,
    /// General-ledger document data (general ledger); merged with the caller's context in `finish`.
    pub(crate) ext: crate::gl::model::DocExt,
    /// A record without value (parking, template, field change, clearing reset): needs no
    /// open period.
    pub(crate) event: bool,
    pub(crate) logistics: Option<Box<crate::logistics::LogisticsRecord>>,
    /// Revenue-contract facts recorded on the document.
    pub(crate) revenue: Option<crate::revenue::RevenueRecord>,
    /// Service and warranty facts recorded on the document.
    pub(crate) service: Option<crate::service::ServiceRecord>,
    /// Foreign-trade record of the document (trade module).
    pub(crate) trade: Option<crate::trade::TradeRecord>,
    /// Settlement-document record (`commerce`).
    pub(crate) commerce: Option<crate::commerce::CommerceRecord>,
    pub(crate) controls: Option<crate::controls::ControlsRecord>,
    /// Quality facts (inspection lots, decisions, notifications).
    pub(crate) quality: Option<Box<crate::quality::QualityRecord>>,
    /// Plant-maintenance facts.
    pub(crate) maint: Option<Box<crate::maint::MaintRecord>>,
    /// Asset register values of the document.
    pub(crate) assets: Option<crate::assets::AssetPosting>,
    pub(crate) payroll: Option<Box<crate::payroll::PayrollRecord>>,
    pub(crate) benefits: Vec<crate::benefits::BenefitRecord>,
    pub(crate) grants: Vec<crate::grants::GrantRecord>,
    pub(crate) planning: Option<Box<crate::planning::PlanningRecord>>,
    /// Controlling record (cost-object entries and events); completed in `finish`.
    pub(crate) controlling: Option<crate::controlling::ControllingRecord>,
    /// Project-system record; checked in `finish`.
    pub(crate) projects: Option<crate::projects::ProjectsRecord>,
    pub(crate) treasury: Vec<crate::treasury::TrRecord>,
    pub(crate) lease: Vec<crate::lease::LeaseRecord>,
    pub(crate) property: Vec<crate::property::PropertyRecord>,
    /// Ledger dimensions of the document (ledger set).
    pub(crate) dims: Option<Box<crate::dims::DocDims>>,
    /// Budget and encumbrance facts (`encumbrance`); completed by the funds check in `finish`.
    pub(crate) encumbrance: Option<crate::encumbrance::EncRecord>,
    /// Header attributes and the pack that checked the draft (localization hook).
    pub(crate) attrs: crate::locale::Attrs,
    pub(crate) localization: Option<crate::locale::PackStamp>,
    /// Materials record (`materials_ext`).
    pub(crate) materials: Option<Box<crate::materials_ext::MaterialsRecord>>,
    /// Employee-expense facts of the document.
    pub(crate) expenses: Option<crate::expenses::ExpenseRecord>,
}

type R<T> = Result<T, Rejection>;

pub fn post(cfg: &Config, st: &State, req: &Request) -> R<Posting> {
    post_with(cfg, st, req, &Context::default())
}

/// Post with a caller context (authorisation groups, import flag, today's date).
pub fn post_with(cfg: &Config, st: &State, req: &Request, ctx: &Context) -> R<Posting> {
    post_localized_with(cfg, st, req, ctx, &crate::locale::Neutral)
}

/// Post through a compliance pack's localization hook (`locale`): the pack may refuse the
/// request and add attributes to the document. With `locale::Neutral` this is `post`.
pub fn post_localized(cfg: &Config, st: &State, req: &Request, loc: &dyn crate::locale::Localization) -> R<Posting> {
    post_localized_with(cfg, st, req, &Context::default(), loc)
}

/// `post_localized` with a caller context.
pub fn post_localized_with(cfg: &Config, st: &State, req: &Request, ctx: &Context, loc: &dyn crate::locale::Localization) -> R<Posting> {
    crate::locale::check(loc, cfg, st, req)?;
    // The request and context as the caller gave them (replay stamp).
    let (given_req, given_ctx) = (req, ctx);
    // Controls: user, groups and tolerance profile from the user master (no-op without a policy).
    let effective = crate::controls::context(cfg, ctx)?;
    let ctx = &effective;
    // Receipts of inspection-relevant materials are routed into quality-inspection stock.
    let routed = crate::quality::route(cfg, st, req)?;
    let req = routed.as_ref().unwrap_or(req);
    // A part of an inter-company transaction is reversed only with all its parts (GL-054).
    match req {
        Request::Reversal(r) => crate::group::check_direct_reversal(st, &r.document, ctx)?,
        Request::Gl(crate::gl::model::GlRequest::ReverseInto(r)) => crate::group::check_direct_reversal(st, &r.reversal.document, ctx)?,
        Request::Gl(crate::gl::model::GlRequest::ResetClearing(r)) if r.reverse_reason.is_some() => {
            crate::group::check_direct_reversal(st, &r.document, ctx)?
        }
        _ => {}
    }
    let mut draft = build(cfg, st, req, ctx)?;
    let transaction = transaction_of(req);
    crate::controls::hook(cfg, st, req, &mut draft, transaction, ctx)?;
    crate::locale::derive(loc, cfg, st, req, &mut draft)?;
    let mut p = finish(cfg, st, draft, transaction, ctx)?;
    // Replay stamp when the company switched it on; otherwise the document is unchanged.
    crate::assurance::stamp(cfg, given_req, given_ctx, &mut p.document)?;
    Ok(p)
}

/// The draft of a request (before the common checks, numbering and hash of `finish`).
pub(crate) fn build(cfg: &Config, st: &State, req: &Request, ctx: &Context) -> R<Draft> {
    // An actual posting that relieves encumbrances: the wrapped request's draft (with its
    // module hooks) plus the relief.
    if let Request::Encumbrance(e) = req {
        if let crate::encumbrance::EncRequest::Settle(s) = e.as_ref() {
            return crate::encumbrance::settle(cfg, st, s, ctx);
        }
    }
    let controlled = if cfg.controls.is_some() { crate::controls::auth::with_tolerance(req, ctx)? } else { None };
    let req = controlled.as_ref().unwrap_or(req);
    let mut draft = match req {
        Request::Journal(j) if crate::tax::routes_journal(cfg, j) => crate::tax::journal(cfg, st, j, &crate::tax::TaxHeader::default())?,
        Request::Journal(j) => journal(cfg, j)?,
        Request::GoodsReceipt(r) => goods_receipt(cfg, st, r)?,
        Request::GoodsIssue(r) => goods_issue(cfg, st, r)?,
        Request::VendorInvoice(r) => vendor_invoice(cfg, st, r)?,
        // A document of a parallel ledger only is reversed in its own ledger (GL-121).
        Request::Reversal(r) if crate::dims::ledgers::is_ledger_doc(st, &r.document) => crate::dims::ledgers::reversal(cfg, st, r)?,
        Request::Reversal(r) => reversal(cfg, st, r)?,
        Request::Clearing(r) => {
            let mut d = crate::clearing::clearing(cfg, st, r)?;
            crate::tax::after_clearing(cfg, st, r, &mut d)?;
            d
        }
        Request::ChangeItem(r) => crate::clearing::change_item(cfg, st, r)?,
        Request::GoodsMovement(r) => crate::materials::movement(cfg, st, r)?,
        Request::ReturnToVendor(r) => crate::materials::return_to_vendor(cfg, st, r)?,
        Request::VendorCredit(r) => crate::materials::vendor_credit(cfg, st, r)?,
        Request::PriceChange(r) => crate::materials::price_change(cfg, st, r)?,
        Request::MaterialValue(r) => crate::materials::material_value(cfg, st, r)?,
        Request::GrirMaintenance(r) => crate::materials::grir_maintenance(cfg, st, r)?,
        Request::GrirRegroup(r) => crate::materials::grir_regroup(cfg, st, r.date)?,
        Request::FxValuation(r) => {
            crate::tax::check_valuation(cfg, &r.account)?;
            crate::closing::fx_valuation(cfg, st, r)?
        }
        Request::Cheque(r) => crate::cheques::post(cfg, st, r)?,
        Request::Items(r) => crate::items::build(cfg, st, r)?,
        Request::Tax(r) => crate::tax::post(cfg, st, r)?,
        Request::Sales(r) => crate::sales::post(cfg, st, r, ctx)?,
        Request::Gl(r) => crate::gl::draft(cfg, st, r, ctx)?,
        Request::Logistics(r) => crate::logistics::build(cfg, st, r)?,
        Request::Revenue(r) => crate::revenue::post(cfg, st, r)?,
        Request::Service(r) => crate::service::post(cfg, st, r)?,
        Request::Trade(r) => crate::trade::post(cfg, st, r)?,
        Request::Commerce(r) => crate::commerce::post(cfg, st, r)?,
        Request::Controls(r) => crate::controls::build(cfg, st, r, ctx)?,
        Request::Quality(r) => crate::quality::post(cfg, st, r)?,
        Request::Maint(r) => crate::maint::post(cfg, st, r)?,
        Request::Asset(r) => crate::assets::post(cfg, st, r)?,
        Request::Payroll(r) => crate::payroll::post(cfg, st, r)?,
        Request::Benefits(r) => crate::benefits::post(cfg, st, r)?,
        Request::Grants(r) => crate::grants::post(cfg, st, r)?,
        Request::Planning(r) => crate::planning::build(cfg, st, r)?,
        Request::Controlling(r) => crate::controlling::post(cfg, st, r)?,
        Request::Projects(r) => crate::projects::post(cfg, st, r)?,
        Request::Treasury(r) => crate::treasury::draft(cfg, st, r)?,
        Request::Lease(r) => crate::lease::post(cfg, st, r)?,
        Request::Property(r) => crate::property::post(cfg, st, r)?,
        Request::Ledger(r) => crate::dims::ledgers::draft(cfg, st, r, ctx)?,
        Request::Encumbrance(r) => crate::encumbrance::post(cfg, st, r, ctx)?,
        Request::Materials(r) => crate::materials_ext::build(cfg, st, r)?,
        Request::Expenses(r) => crate::expenses::post(cfg, st, r)?,
    };
    crate::logistics::hook(cfg, st, req, &mut draft)?;
    crate::quality::hook(cfg, st, req, &mut draft)?;
    crate::maint::hook(cfg, st, req, &mut draft)?;
    crate::materials_ext::hook(cfg, st, req, &mut draft)?;
    Ok(draft)
}

/// The document a request reverses: a reversal, a reversal into a special period (GL-060) or
/// a reset of a clearing with a reversal reason. All three build their draft with `reversal`,
/// so the module hooks mirror the original's records for each of them alike.
pub(crate) fn reversed_document(req: &Request) -> Option<&str> {
    match req {
        Request::Reversal(r) => Some(r.document.as_str()),
        Request::Gl(crate::gl::model::GlRequest::ReverseInto(r)) => Some(r.reversal.document.as_str()),
        Request::Gl(crate::gl::model::GlRequest::ResetClearing(r)) if r.reverse_reason.is_some() => Some(r.document.as_str()),
        _ => None,
    }
}

/// Transaction name of a request for the company rules.
pub(crate) fn transaction_of(req: &Request) -> &'static str {
    match req {
        Request::Journal(_) => "Journal",
        Request::GoodsReceipt(_) => "GoodsReceipt",
        Request::GoodsIssue(_) => "GoodsIssue",
        Request::VendorInvoice(_) => "VendorInvoice",
        Request::Reversal(_) => "Reversal",
        Request::Clearing(_) => "Clearing",
        Request::ChangeItem(_) => "ChangeItem",
        Request::GoodsMovement(_) => "GoodsMovement",
        Request::ReturnToVendor(_) => "ReturnToVendor",
        Request::VendorCredit(_) => "VendorCredit",
        Request::PriceChange(_) => "PriceChange",
        Request::MaterialValue(_) => "MaterialValue",
        Request::GrirMaintenance(_) => "GrirMaintenance",
        Request::GrirRegroup(_) => "GrirRegroup",
        Request::FxValuation(_) => "FxValuation",
        Request::Cheque(_) => "Cheque",
        Request::Items(r) => r.transaction(),
        Request::Tax(_) => "Tax",
        Request::Sales(r) => r.transaction(),
        Request::Gl(r) => r.transaction(),
        Request::Logistics(_) => "Logistics",
        Request::Revenue(r) => r.transaction(),
        Request::Service(r) => r.transaction(),
        Request::Trade(_) => "Trade",
        Request::Commerce(r) => r.transaction(),
        Request::Controls(_) => "Controls",
        Request::Quality(_) => "Quality",
        Request::Maint(r) => r.transaction(),
        Request::Asset(_) => "Asset",
        Request::Payroll(r) => r.transaction(),
        Request::Benefits(r) => r.transaction(),
        Request::Grants(r) => r.transaction(),
        Request::Planning(r) => r.transaction(),
        Request::Controlling(r) => r.transaction(),
        Request::Projects(r) => r.transaction(),
        Request::Treasury(r) => r.transaction(),
        Request::Lease(r) => r.transaction(),
        Request::Property(r) => r.transaction(),
        Request::Ledger(r) => transaction_of(&r.request),
        Request::Encumbrance(r) => r.transaction(),
        Request::Materials(r) => r.transaction(),
        Request::Expenses(r) => r.transaction(),
    }
}

// ---------------------------------------------------------------- helpers

/// Largest amount of a line in any of its three currencies (10^18): like the fixed-length
/// amount fields of a ledger. Sums of a document's lines and account balances stay far
/// below the decimal limit, so they cannot overflow.
pub const MAX_AMOUNT: Decimal = Decimal::from_parts(0xA764_0000, 0x0DE0_B6B3, 0, false, 0);

/// Largest number of digits of an internal number range.
pub const MAX_NUMBER_DIGITS: u32 = 64;

/// Round half away from zero (symmetric, so reversals mirror exactly) and fix the scale.
pub fn round_to(a: Decimal, dp: u32) -> Decimal {
    let mut r = a.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    r.rescale(dp);
    if r.is_zero() {
        r.set_sign_positive(true);
    }
    r
}

pub fn decimals(cfg: &Config, cur: &str) -> R<u32> {
    let dp = cfg.currency_decimals.get(cur).copied().ok_or_else(|| Rejection::UnknownCurrency(cur.to_string()))?;
    // A decimal number carries at most 28 decimals: a currency configured with more cannot be
    // rounded to, so it is refused rather than panicking.
    if dp > Decimal::MAX_SCALE {
        return Err(Rejection::Internal(format!("currency {cur} has {dp} decimals, more than {}", Decimal::MAX_SCALE)));
    }
    Ok(dp)
}

fn clean(v: Decimal) -> Decimal {
    let mut v = v;
    if v.is_zero() {
        v.set_sign_positive(true);
    }
    v
}

pub(crate) fn minor(dp: u32) -> Decimal {
    Decimal::new(1, dp)
}

pub(crate) fn mul(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_mul(b).ok_or(Rejection::Overflow)
}

pub(crate) fn div(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_div(b).ok_or(Rejection::Overflow)
}

pub(crate) fn share(total: Decimal, part: Decimal, whole: Decimal, dp: u32) -> R<Decimal> {
    Ok(round_to(div(mul(total, part)?, whole)?, dp))
}

pub(crate) fn check_scale(cfg: &Config, cur: &str, a: Decimal) -> R<()> {
    if a.normalize().scale() > decimals(cfg, cur)? {
        return Err(Rejection::TooManyDecimals { currency: cur.to_string(), amount: a });
    }
    Ok(())
}

fn row_factor(cfg: &Config, rt: &str, from: &str, to: &str, date: Date) -> R<Option<Decimal>> {
    let row = cfg
        .rates
        .iter()
        .filter(|r| r.rate_type == rt && r.from == from && r.to == to && r.valid_from <= date && !r.rate.is_zero())
        .max_by_key(|r| r.valid_from);
    let Some(r) = row else { return Ok(None) };
    if r.from_units.is_zero() || r.to_units.is_zero() {
        return Err(Rejection::Internal(format!("rate {from}->{to} has zero units")));
    }
    Ok(Some(match r.quotation {
        Quotation::Direct => div(mul(r.rate, r.to_units)?, r.from_units)?,
        Quotation::Indirect => div(r.to_units, mul(r.rate, r.from_units)?)?,
    }))
}

/// Direct rate, else (if the rate type allows) the inverse rate.
fn simple_factor(cfg: &Config, rt: &str, from: &str, to: &str, date: Date) -> R<Option<Decimal>> {
    if from == to {
        return Ok(Some(Decimal::ONE));
    }
    if let Some(f) = row_factor(cfg, rt, from, to, date)? {
        return Ok(Some(f));
    }
    let inverse = cfg.rate_types.get(rt).is_none_or(|t| t.allow_inverse);
    if inverse {
        if let Some(f) = row_factor(cfg, rt, to, from, date)? {
            return Ok(Some(div(Decimal::ONE, f)?));
        }
    }
    Ok(None)
}

/// Exchange factor from -> to: direct, inverse, else through the rate type's base currency.
pub fn factor(cfg: &Config, rt: &str, from: &str, to: &str, date: Date) -> R<Decimal> {
    // Alternative rate type for a currency pair from a date (GL-096).
    if let Some(alt) = crate::gl::currency::alternative_type(cfg, rt, from, to, date) {
        return factor(cfg, alt, from, to, date);
    }
    // A rate type derived from another by a spread (buying / selling rates, GL-095).
    if let Some(f) = crate::gl::currency::spread_factor(cfg, rt, from, to, date)? {
        return Ok(f);
    }
    if let Some(f) = simple_factor(cfg, rt, from, to, date)? {
        return Ok(f);
    }
    if let Some(base) = cfg.rate_types.get(rt).and_then(|t| t.base_currency.as_deref()) {
        if base != from && base != to {
            if let (Some(a), Some(b)) = (simple_factor(cfg, rt, from, base, date)?, simple_factor(cfg, rt, base, to, date)?) {
                return mul(a, b);
            }
        }
    }
    Err(Rejection::NoRate { from: from.to_string(), to: to.to_string(), date })
}

/// Translate with a given rate type, rounded once (half away from zero) to the target currency.
pub fn translate_rt(cfg: &Config, rt: &str, amount: Decimal, from: &str, to: &str, date: Date) -> R<Decimal> {
    let dp = decimals(cfg, to)?;
    if from == to {
        return Ok(round_to(amount, dp));
    }
    // Fixed euro conversion rates of legacy currencies (GL-094).
    if let Some(x) = crate::gl::currency::fixed_euro(cfg, amount, from, to, dp)? {
        return Ok(x);
    }
    Ok(round_to(mul(amount, factor(cfg, rt, from, to, date)?)?, dp))
}

/// Translate with the company rate type.
pub fn translate(cfg: &Config, amount: Decimal, from: &str, to: &str, date: Date) -> R<Decimal> {
    translate_rt(cfg, &cfg.rate_type, amount, from, to, date)
}

/// Group currency amount: from the document amount or from the local amount (company setting),
/// with the group rate type if set, else `rt`.
pub fn to_group(cfg: &Config, rt: &str, doc: Decimal, local: Decimal, cur: &str, date: Date) -> R<Decimal> {
    let rt = cfg.group_translation.rate_type.as_deref().unwrap_or(rt);
    match cfg.group_translation.source {
        GroupSource::Document => translate_rt(cfg, rt, doc, cur, &cfg.group_currency, date),
        GroupSource::Local => translate_rt(cfg, rt, local, &cfg.local_currency, &cfg.group_currency, date),
    }
}

pub fn fiscal(cfg: &Config, date: Date) -> R<(i32, u32)> {
    if !date.valid() {
        return Err(Rejection::BadDate(date));
    }
    // Configuration and years out of range refuse instead of overflowing:
    // a start month that does not exist, and years with no year before or after them.
    if !(1..=12).contains(&cfg.fiscal_year_start_month) {
        return Err(Rejection::Internal(format!("fiscal year start month {} is not 1 to 12", cfg.fiscal_year_start_month)));
    }
    if date.y.checked_sub(1).is_none() || date.y.checked_add(1).is_none() {
        return Err(Rejection::BadDate(date));
    }
    // Fiscal-year variant: shortened and week-based years (GL-109, GL-110, GL-111).
    if let Some(fp) = crate::gl::fiscal::resolve(cfg, date)? {
        return Ok(fp);
    }
    let s = cfg.fiscal_year_start_month;
    let fy = if date.m >= s { date.y } else { date.y - 1 };
    Ok((fy, (date.m + 12 - s) % 12 + 1))
}

pub(crate) fn account<'a>(cfg: &'a Config, no: &str) -> R<&'a Account> {
    cfg.accounts.get(no).ok_or_else(|| Rejection::UnknownAccount(no.to_string()))
}

pub(crate) fn material<'a>(cfg: &'a Config, id: &str) -> R<&'a Material> {
    cfg.materials.get(id).ok_or_else(|| Rejection::UnknownMaterial(id.to_string()))
}

fn key_settings(cfg: &Config, key: AutoKey) -> KeySettings {
    cfg.account_keys.get(&key).copied().unwrap_or(KeySettings {
        uses_valuation_class: cfg.account_determination.iter().any(|r| r.key == key && r.valuation_class.is_some()),
        uses_modifier: false,
    })
}

pub(crate) fn rule_for<'a>(cfg: &'a Config, key: AutoKey, class: Option<&str>, modifier: Option<&str>) -> R<&'a AccountRule> {
    let ks = key_settings(cfg, key);
    // Refinements the key does not use are blanked; the stock key never uses a modifier, so the
    // stock account depends on the valuation category only and reconciles with stock value.
    let class = if ks.uses_valuation_class { class } else { None };
    let modifier = if ks.uses_modifier && key != AutoKey::Stock { modifier } else { None };
    let find = |c: Option<&str>| {
        cfg.account_determination.iter().find(|r| r.key == key && r.valuation_class.as_deref() == c && r.modifier.as_deref() == modifier)
    };
    // A class refined by a plant grouping code falls back to the plain class (MAT-006).
    find(class)
        .or_else(|| class.and_then(|c| c.split_once(crate::valuation::GROUP_MARK)).and_then(|(plain, _)| find(Some(plain))))
        .ok_or_else(|| Rejection::NoAccountDetermination { key, valuation_class: class.map(str::to_string) })
}

/// Automatic account derivation, exact match on the refinements the key uses (no silent
/// fallback: a missing entry refuses the posting and names the key). Debit account.
pub fn determine(cfg: &Config, key: AutoKey, class: Option<&str>) -> R<String> {
    Ok(rule_for(cfg, key, class, None)?.account.clone())
}

/// Determination with the general modifier (movement types refine the offsetting key).
pub(crate) fn determine_mod(cfg: &Config, key: AutoKey, class: Option<&str>, modifier: Option<&str>) -> R<String> {
    Ok(rule_for(cfg, key, class, modifier)?.account.clone())
}

/// Current standard price of a standard-price material in a plant: the last price change,
/// else the material's initial standard price. None for moving-price materials.
pub(crate) fn standard_price(cfg: &Config, st: &State, mat: &str, plant: &str) -> R<Option<Decimal>> {
    let m = material(cfg, mat)?;
    if crate::valuation::price_control(cfg, st, m, mat, plant) != PriceControl::Standard {
        return Ok(None);
    }
    st.prices
        .get(&(mat.to_string(), plant.to_string()))
        .copied()
        .or_else(|| crate::valuation::inherited_price(cfg, st, mat, plant))
        .or(m.standard_price)
        .map(Some)
        .ok_or_else(|| Rejection::NoStandardPrice(mat.to_string()))
}

/// Credit lines use the entry's credit account when it has one. Only for profit-and-loss keys:
/// stock and GR/IR must stay one account each so they reconcile with stock and open receipts.
pub(crate) fn determine_side(cfg: &Config, key: AutoKey, class: Option<&str>, credit: bool) -> R<String> {
    let r = rule_for(cfg, key, class, None)?;
    let split = matches!(
        key,
        AutoKey::PriceDifference
            | AutoKey::ExchangeDifference
            | AutoKey::Consumption
            | AutoKey::PaymentDifference
            | AutoKey::RealisedExchange
            | AutoKey::Revaluation
    );
    Ok(match (&r.credit_account, credit && split) {
        (Some(c), true) => c.clone(),
        _ => r.account.clone(),
    })
}

/// Rate type of a document type, else the company's.
pub(crate) fn rt_for<'a>(cfg: &'a Config, doc_type: &str) -> &'a str {
    cfg.series.get(doc_type).and_then(|s| s.rate_type.as_deref()).unwrap_or(&cfg.rate_type)
}

pub(crate) fn engine_message(rule: &str, text: String) -> crate::rules::Message {
    crate::rules::Message { rule: rule.to_string(), step: 0, line: None, severity: crate::rules::Severity::Warning, text }
}

pub(crate) fn new_line(role: LineRole, account: String) -> Line {
    Line {
        no: 0,
        role,
        account,
        partner: None,
        material: None,
        plant: None,
        quantity: None,
        po: None,
        cost_center: None,
        payment_block: Vec::new(),
        assignment: None,
        text: None,
        negative: false,
        terms: None,
        baseline: None,
        invoice_ref: None,
        payment_method: None,
        reason: None,
        open_item: false,
        tax_code: None,
        doc: Decimal::ZERO,
        local: Decimal::ZERO,
        group: Decimal::ZERO,
        special: None,
        noted: None,
        ext: None,
        discount_base: None,
        currency: None,
        category: None,
        asset: None,
        trading_partner: None,
        controlling: None,
        profit_center: None,
        segment: None,
        split: Vec::new(),
        functional_area: None,
        extra: Vec::new(),
        attrs: Default::default(),
    }
}

fn negate(l: &Line) -> Line {
    let mut n = l.clone();
    n.doc = -l.doc;
    n.local = -l.local;
    n.group = -l.group;
    n.discount_base = l.discount_base.map(|b| -b);
    n.payment_block.clear();
    n.noted = l.noted.as_ref().map(crate::items::Noted::negated);
    n.split = l.split.iter().map(crate::dims::Part::negated).collect();
    n.extra = l.extra.iter().map(|x| -*x).collect();
    n
}

// ---------------------------------------------------------------- request builders

/// The draft of a plain journal, for requests that build on one (GL-007).
pub(crate) fn journal_draft(cfg: &Config, j: &Journal) -> R<Draft> {
    journal(cfg, j)
}

fn journal(cfg: &Config, j: &Journal) -> R<Draft> {
    if j.lines.len() < 2 {
        return Err(Rejection::TooFewLines);
    }
    let rt = rt_for(cfg, &j.doc_type);
    let tdate = j.translation_date.unwrap_or(j.date);
    let mut messages = Vec::new();
    // A typed rate replaces the table rate (document -> company currency); it is checked
    // against the table rate, as typing errors in rates are common and expensive.
    if let Some(typed) = j.rate {
        if typed <= Decimal::ZERO {
            return Err(Rejection::NotPositive("rate"));
        }
        if j.currency == cfg.local_currency {
            return Err(Rejection::Internal("a rate cannot be typed for a company-currency document".into()));
        }
        let table = factor(cfg, rt, &j.currency, &cfg.local_currency, tdate)?;
        if let Some(max) = cfg.max_rate_deviation_pct {
            let dev = div(mul((typed - table).abs(), Decimal::ONE_HUNDRED)?, table)?;
            if dev > max {
                if cfg.rate_deviation_is_error {
                    return Err(Rejection::RateDeviation { typed, table });
                }
                messages.push(engine_message("B4", format!("typed rate {typed} differs from table rate {} by more than {max}%", table.round_dp(6))));
            }
        }
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut lines = Vec::with_capacity(j.lines.len() + 1);
    let mut sum = Decimal::ZERO;
    for (i, l) in j.lines.iter().enumerate() {
        let acc = account(cfg, &l.account)?;
        if acc.automatic_only {
            return Err(Rejection::AutomaticOnly(l.account.clone()));
        }
        let needs_partner = matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer);
        if needs_partner && l.partner.as_deref().is_none_or(str::is_empty) {
            return Err(Rejection::PartnerRequired(l.account.clone()));
        }
        if l.amount.is_zero() {
            return Err(Rejection::ZeroAmount { line: i + 1 });
        }
        check_scale(cfg, &j.currency, l.amount)?;
        sum = sum.checked_add(l.amount).ok_or(Rejection::Overflow)?;
        let mut ln = new_line(LineRole::Entered, l.account.clone());
        ln.partner = l.partner.clone();
        ln.cost_center = l.cost_center.clone().filter(|x| !x.is_empty());
        ln.controlling = l.controlling.clone().filter(|a| !a.is_empty());
        ln.profit_center = l.profit_center.clone();
        ln.segment = l.segment.clone();
        ln.functional_area = l.functional_area.clone();
        ln.assignment = l.assignment.clone().filter(|x| !x.is_empty());
        ln.text = l.text.clone().filter(|x| !x.is_empty());
        ln.terms = l.terms.clone().filter(|x| !x.is_empty());
        ln.baseline = l.baseline;
        ln.invoice_ref = l.invoice_ref.clone();
        ln.payment_method = l.payment_method.clone().filter(|x| !x.is_empty());
        ln.special = l.special.clone().filter(|x| !x.is_empty());
        ln.ext = l.ext.clone();
        ln.doc = l.amount;
        ln.local = match j.rate {
            Some(r) => round_to(mul(l.amount, r)?, dl),
            None => translate_rt(cfg, rt, l.amount, &j.currency, &cfg.local_currency, tdate)?,
        };
        let gdate = crate::gl::currency::group_date(cfg, j.date, None, tdate);
        ln.group = to_group(cfg, rt, l.amount, ln.local, &j.currency, gdate)?;
        ln.category = l.category;
        ln.trading_partner = l.trading_partner.clone().filter(|x| !x.is_empty());
        ln.attrs = l.attrs.clone();
        lines.push(ln);
    }
    if !sum.is_zero() {
        return Err(Rejection::Unbalanced { currency: j.currency.clone(), difference: sum });
    }
    Ok(Draft {
        doc_type: j.doc_type.clone(),
        date: j.date,
        currency: j.currency.clone(),
        text: j.text.clone(),
        reverses: None,
        lines,
        stock: vec![],
        grir: vec![],
        material_movement: false,
        import: j.import,
        reference: j.reference.clone(),
        special_period: j.special_period,
        reversal_reason: None,
        number: j.number.clone(),
        messages,
        ..Draft::default()
    })
}

/// Goods receipt for a purchase order, moving-average valuation:
/// Dr stock / Cr GR/IR at order price, translated at the receipt date.
/// If more was already invoiced than received, the receipt is valued at the invoice price for
/// that quantity (it settles the GR/IR debit left by the invoice).
fn goods_receipt(cfg: &Config, st: &State, r: &GoodsReceipt) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.unit_price <= Decimal::ZERO {
        return Err(Rejection::NotPositive("unit price"));
    }
    material(cfg, &r.material)?;
    let open = st.open_receipts.get(&r.po);
    if let Some(open) = open {
        let mismatch = if open.currency != r.currency {
            Some("currency differs from earlier postings")
        } else if open.material != r.material {
            Some("material differs from earlier postings")
        } else if open.plant != r.plant {
            Some("plant differs from earlier postings")
        } else {
            None
        };
        if let Some(reason) = mismatch {
            return Err(Rejection::PurchaseOrderMismatch { po: r.po.clone(), reason });
        }
    }
    let (dd, dl, dg) = (decimals(cfg, &r.currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    // Part already invoiced (open quantity negative): take the invoice values.
    let (cq, cd, cl, cg) = match open {
        Some(o) if o.quantity < Decimal::ZERO => {
            let owed = -o.quantity;
            let c = r.quantity.min(owed);
            if c == owed {
                (c, -o.doc, -o.local, -o.group)
            } else {
                (c, share(-o.doc, c, owed, dd)?, share(-o.local, c, owed, dl)?, share(-o.group, c, owed, dg)?)
            }
        }
        _ => (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
    };
    let rest_doc = round_to(mul(r.quantity - cq, r.unit_price)?, dd);
    let value = cd + rest_doc;
    if value <= Decimal::ZERO {
        return Err(Rejection::NotPositive("value"));
    }
    let rt = rt_for(cfg, DOC_GOODS_RECEIPT);
    let rest_local = translate_rt(cfg, rt, rest_doc, &r.currency, &cfg.local_currency, r.date)?;
    let local = cl + rest_local;
    let group = cg + to_group(cfg, rt, rest_doc, rest_local, &r.currency, r.date)?;
    let class_s = crate::valuation::class_for(cfg, &r.material, Some(&r.plant))?;
    let class = Some(class_s.as_str());

    let mut s = new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?);
    s.material = Some(r.material.clone());
    s.plant = Some(r.plant.clone());
    s.quantity = Some(r.quantity);
    s.po = Some(r.po.clone());
    let mut g = s.clone();
    g.role = LineRole::GrIr;
    g.account = determine(cfg, AutoKey::GrIr, class)?;
    g.doc = -value;
    g.local = -local;
    g.group = -group;
    // Standard price: stock at standard x quantity, the difference to the order value is a
    // price difference (SP1). Moving price: stock at the order value.
    let mut lines = Vec::with_capacity(3);
    let (sl, sg) = match standard_price(cfg, st, &r.material, &r.plant)? {
        Some(p) => {
            let sl = round_to(mul(p, r.quantity)?, dl);
            let sg = translate_rt(cfg, rt, sl, &cfg.local_currency, &cfg.group_currency, r.date)?;
            let sd = translate_rt(cfg, rt, sl, &cfg.local_currency, &r.currency, r.date)?;
            (s.doc, s.local, s.group) = (sd, sl, sg);
            if value != sd || local != sl || group != sg {
                let mut pd = s.clone();
                pd.role = LineRole::PriceDifference;
                pd.account = determine(cfg, AutoKey::PriceDifference, class)?;
                pd.quantity = None;
                (pd.doc, pd.local, pd.group) = (value - sd, local - sl, group - sg);
                lines.push(pd);
            }
            (sl, sg)
        }
        None => {
            (s.doc, s.local, s.group) = (value, local, group);
            (local, group)
        }
    };
    lines.insert(0, g);
    lines.insert(0, s);

    Ok(Draft {
        doc_type: DOC_GOODS_RECEIPT.to_string(),
        date: r.date,
        currency: r.currency.clone(),
        text: format!("Goods receipt {} for {}", r.material, r.po),
        reverses: None,
        lines,
        stock: vec![StockDelta { material: r.material.clone(), plant: r.plant.clone(), quantity: r.quantity, local: sl, group: sg }],
        grir: vec![GrirDelta {
            receipt: true,
            po: r.po.clone(),
            currency: r.currency.clone(),
            material: r.material.clone(),
            plant: r.plant.clone(),
            quantity: r.quantity,
            doc: value,
            local,
            group,
        }],
        material_movement: true,
        import: false,
        reference: None,
        special_period: None,
        reversal_reason: None,
        number: None,
        messages: Vec::new(),
        ..Draft::default()
    })
}

/// Goods issue at moving average price: Dr consumption / Cr stock. Negative stock is refused.
/// Issuing the whole quantity takes the whole value, so no residue is left behind.
fn goods_issue(cfg: &Config, st: &State, r: &GoodsIssue) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.cost_center.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "cost center" });
    }
    material(cfg, &r.material)?;
    let have = st.stock_of(&r.material, &r.plant);
    if r.quantity > have.quantity {
        return Err(Rejection::InsufficientStock {
            material: r.material.clone(),
            plant: r.plant.clone(),
            available: have.quantity,
            requested: r.quantity,
        });
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let (local, group) = if r.quantity == have.quantity {
        (have.local, have.group)
    } else {
        (share(have.local, r.quantity, have.quantity, dl)?, share(have.group, r.quantity, have.quantity, dg)?)
    };
    let class_s = crate::valuation::class_for(cfg, &r.material, Some(&r.plant))?;
    let class = Some(class_s.as_str());

    let mut c = new_line(LineRole::Consumption, determine(cfg, AutoKey::Consumption, class)?);
    c.material = Some(r.material.clone());
    c.plant = Some(r.plant.clone());
    c.quantity = Some(r.quantity);
    let mut s = c.clone();
    s.role = LineRole::Stock;
    s.account = determine(cfg, AutoKey::Stock, class)?;
    c.cost_center = Some(r.cost_center.clone());
    c.doc = local;
    c.local = local;
    c.group = group;
    s.doc = -local;
    s.local = -local;
    s.group = -group;

    Ok(Draft {
        doc_type: DOC_GOODS_ISSUE.to_string(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Goods issue {} to {}", r.material, r.cost_center),
        reverses: None,
        lines: vec![c, s],
        stock: vec![StockDelta { material: r.material.clone(), plant: r.plant.clone(), quantity: -r.quantity, local: -local, group: -group }],
        grir: vec![],
        material_movement: true,
        import: false,
        reference: None,
        special_period: None,
        reversal_reason: None,
        number: None,
        messages: Vec::new(),
        ..Draft::default()
    })
}

/// True if a signed variance breaks any active limit. `pct: None` means "no base to compare
/// with" (e.g. nothing received), which breaks any active percentage limit.
fn exceeds(t: &Tolerance, abs: Decimal, pct: Option<Decimal>) -> bool {
    let abs_hit = t.upper_abs.is_some_and(|u| abs > u) || t.lower_abs.is_some_and(|l| abs < -l);
    let pct_hit = match pct {
        Some(p) => t.upper_pct.is_some_and(|u| p > u) || t.lower_pct.is_some_and(|l| p < -l),
        None => !abs.is_zero() && (t.upper_pct.is_some() || t.lower_pct.is_some()),
    };
    abs_hit || pct_hit
}

fn tolerance(cfg: &Config, key: ToleranceKey) -> Option<&Tolerance> {
    cfg.tolerances.iter().find(|t| t.key == key)
}

/// Vendor invoice against a purchase order (stock material, moving average price).
///
/// * The quantity up to what was received ("matched") clears GR/IR at receipt values; any
///   excess is posted to GR/IR at invoice price and blocks payment (refused if GR-based).
/// * The difference on the matched part goes to stock in proportion to the stock still on
///   hand (stock on hand / matched quantity, at most 1); the rest to price differences.
///   Stock value is never driven below zero; any excess goes to price differences.
/// * The exchange-rate part of that difference follows it, unless the company posts exchange
///   differences separately.
/// * Price and quantity tolerances set payment blocks on the vendor line.
pub(crate) fn vendor_invoice(cfg: &Config, st: &State, r: &VendorInvoice) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let open = st.open_receipts.get(&r.po).ok_or_else(|| Rejection::NoOpenGoodsReceipt(r.po.clone()))?;
    let received = open.quantity.max(Decimal::ZERO);
    if r.gr_based && r.quantity > received {
        return Err(Rejection::GrBasedQuantityExceeded { po: r.po.clone(), received, invoiced: r.quantity });
    }
    check_scale(cfg, &open.currency, r.amount)?;
    if account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if r.vendor.is_empty() {
        return Err(Rejection::PartnerRequired(r.vendor_account.clone()));
    }
    material(cfg, &open.material)?;
    let class_s = crate::valuation::class_for(cfg, &open.material, Some(&open.plant))?;
    let class = Some(class_s.as_str());
    let cur = open.currency.as_str();
    let (lc, gc) = (cfg.local_currency.as_str(), cfg.group_currency.as_str());
    let (dd, dl, dg) = (decimals(cfg, cur)?, decimals(cfg, lc)?, decimals(cfg, gc)?);
    let rt = rt_for(cfg, DOC_VENDOR_INVOICE);
    let tr = |a: Decimal, to: &str| -> R<Decimal> {
        if to == gc {
            to_group(cfg, rt, a, translate_rt(cfg, rt, a, cur, lc, r.date)?, cur, r.date)
        } else {
            translate_rt(cfg, rt, a, cur, to, r.date)
        }
    };

    // Matched part and excess.
    let matched = r.quantity.min(received);
    let excess = r.quantity - matched;
    let excess_doc = if excess.is_zero() { Decimal::ZERO } else { share(r.amount, excess, r.quantity, dd)? };
    let (ed, el, eg) = (excess_doc, tr(excess_doc, lc)?, tr(excess_doc, gc)?);
    let (vd, vl, vg) = (r.amount, tr(r.amount, lc)?, tr(r.amount, gc)?);
    // GR/IR cleared at receipt values for the matched part.
    let (cd, cl, cg) = if matched.is_zero() {
        (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
    } else if matched == open.quantity {
        (open.doc, open.local, open.group)
    } else {
        (share(open.doc, matched, open.quantity, dd)?, share(open.local, matched, open.quantity, dl)?, share(open.group, matched, open.quantity, dg)?)
    };
    // Difference on the matched part, per currency; its pure price part at the invoice rate.
    let (diff_d, diff_l, diff_g) = (vd - ed - cd, vl - el - cl, vg - eg - cg);
    let (price_l, price_g) = (tr(diff_d, lc)?, tr(diff_d, gc)?);
    let (split_l, split_g, fx_l, fx_g) = if cfg.exchange_difference_separate {
        (price_l, price_g, diff_l - price_l, diff_g - price_g)
    } else {
        (diff_l, diff_g, Decimal::ZERO, Decimal::ZERO)
    };

    // Stock coverage.
    let have = st.stock_of(&open.material, &open.plant);
    let standard = standard_price(cfg, st, &open.material, &open.plant)?.is_some();
    let ratio = if standard || matched.is_zero() || have.quantity <= Decimal::ZERO {
        Decimal::ZERO
    } else if have.quantity >= matched {
        Decimal::ONE
    } else {
        div(have.quantity, matched)?
    };
    let part = |v: Decimal, dp: u32| -> R<Decimal> { Ok(round_to(mul(v, ratio)?, dp)) };
    let s_d = part(diff_d, dd)?;
    let mut s_l = part(split_l, dl)?;
    let mut s_g = part(split_g, dg)?;
    // Limit only a share the stock takes (see `valuation::by_coverage`).
    if !ratio.is_zero() && have.local + s_l < Decimal::ZERO {
        s_l = -have.local;
    }
    if !ratio.is_zero() && have.group + s_g < Decimal::ZERO {
        s_g = -have.group;
    }
    let (p_d, p_l, p_g) = (diff_d - s_d, split_l - s_l, split_g - s_g);

    // Tolerances -> payment blocks.
    let mut blocks = Vec::new();
    if let Some(t) = tolerance(cfg, ToleranceKey::PriceVariance) {
        let pct = if cd.is_zero() { None } else { Some(div(mul(diff_d, Decimal::ONE_HUNDRED)?, cd)?) };
        if !matched.is_zero() && exceeds(t, price_l, pct) {
            blocks.push(BlockReason::Price);
        }
    }
    if let Some(t) = tolerance(cfg, ToleranceKey::QuantityVariance) {
        let pct = if received.is_zero() { None } else { Some(div(mul(excess, Decimal::ONE_HUNDRED)?, received)?) };
        if !excess.is_zero() && exceeds(t, el, pct) {
            blocks.push(BlockReason::Quantity);
        }
    }

    let tag = |mut l: Line| {
        l.po = Some(r.po.clone());
        l.material = Some(open.material.clone());
        l.plant = Some(open.plant.clone());
        l
    };
    let mut lines = Vec::with_capacity(5);
    // The GR/IR line is always written, even when zero, so the order history is complete.
    let mut g = tag(new_line(LineRole::GrIr, determine(cfg, AutoKey::GrIr, class)?));
    g.quantity = Some(r.quantity);
    (g.doc, g.local, g.group) = (cd + ed, cl + el, cg + eg);
    lines.push(g);
    let mut stock = Vec::new();
    if !s_d.is_zero() || !s_l.is_zero() || !s_g.is_zero() {
        let mut s = tag(new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?));
        (s.doc, s.local, s.group) = (s_d, s_l, s_g);
        lines.push(s);
        if !s_l.is_zero() || !s_g.is_zero() {
            stock.push(StockDelta { material: open.material.clone(), plant: open.plant.clone(), quantity: Decimal::ZERO, local: s_l, group: s_g });
        }
    }
    if !p_d.is_zero() || !p_l.is_zero() || !p_g.is_zero() {
        let mut p = tag(new_line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?));
        (p.doc, p.local, p.group) = (p_d, p_l, p_g);
        lines.push(p);
    }
    if !fx_l.is_zero() || !fx_g.is_zero() {
        let mut x = tag(new_line(LineRole::ExchangeDifference, determine(cfg, AutoKey::ExchangeDifference, class)?));
        (x.local, x.group) = (fx_l, fx_g);
        lines.push(x);
    }
    let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
    v.partner = Some(r.vendor.clone());
    v.po = Some(r.po.clone());
    (v.doc, v.local, v.group) = (-vd, -vl, -vg);
    v.payment_block = blocks;
    v.terms = r.terms.clone().filter(|x| !x.is_empty());
    lines.push(v);

    Ok(Draft {
        doc_type: DOC_VENDOR_INVOICE.to_string(),
        date: r.date,
        currency: open.currency.clone(),
        text: format!("Invoice {} for {}", r.vendor, r.po),
        reverses: None,
        lines,
        material_movement: !stock.is_empty(),
        import: false,
        reference: r.reference.clone(),
        special_period: None,
        reversal_reason: None,
        number: None,
        messages: Vec::new(),
        stock,
        grir: vec![GrirDelta {
            receipt: false,
            po: r.po.clone(),
            currency: open.currency.clone(),
            material: open.material.clone(),
            plant: open.plant.clone(),
            quantity: -r.quantity,
            doc: -(cd + ed),
            local: -(cl + el),
            group: -(cg + eg),
        }],
        ..Draft::default()
    })
}

/// Reversal: the only way to correct a document. Mirrors every line and effect.
/// If later movements make an exact mirror impossible for stock value, the residue goes to
/// price differences; if a receipt was already invoiced, the reversal is refused.
pub(crate) fn reversal(cfg: &Config, st: &State, r: &Reversal) -> R<Draft> {
    reversal_ext(cfg, st, r, None)
}

/// Reversal; `billing` is set for the cancellation of a billing document and says whether an
/// item already cleared by a payment may be cancelled (its credit then stays open, SAL-044).
pub(crate) fn reversal_ext(cfg: &Config, st: &State, r: &Reversal, billing: Option<bool>) -> R<Draft> {
    let orig = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    if billing.is_none() {
        crate::sales::reversal_allowed(st, orig)?;
    }
    crate::revenue::reversal_allowed(st, orig)?;
    crate::service::reversal_allowed(st, orig)?;
    crate::planning::reversal_allowed(st, orig)?;
    crate::controlling::reversal_allowed(st, orig)?;
    crate::maint::reversal_allowed(orig)?;
    crate::projects::reversal_allowed(st, orig)?;
    let mut messages = Vec::new();
    // A reversal is not reversed again, unless the company allows it (then with a warning,
    // GL-063).
    if orig.reverses.is_some() {
        if !cfg.gl.allow_reversal_of_reversal {
            return Err(Rejection::CannotReverseReversal(r.document.clone()));
        }
        messages.push(engine_message("GL-063", format!("{} is itself a reversal", orig.number)));
    }
    // Records without value (parking, templates, field changes, clearing resets) are not
    // reversed.
    if orig.gl().is_some_and(|x| x.event.is_some()) {
        return Err(Rejection::ReversalBlocked { document: r.document.clone(), reason: "a record without value is not reversed" });
    }
    if st.reversed.contains(&r.document) {
        return Err(Rejection::AlreadyReversed(r.document.clone()));
    }
    crate::tax::check_reversal(cfg, st, orig)?;
    crate::trade::check_reversal(st, orig)?;
    crate::commerce::check_reversal(st, orig)?;
    crate::treasury::check_reversal(st, orig)?;
    crate::lease::check_reversal(st, orig)?;
    crate::property::check_reversal(st, orig)?;
    crate::payroll::check_reversal(st, orig)?;
    crate::benefits::check_reversal(st, orig)?;
    crate::grants::check_reversal(st, orig)?;
    crate::expenses::check_reversal(orig)?;
    crate::encumbrance::check_reversal(st, orig)?;
    if !orig.changes.is_empty() {
        return Err(Rejection::ReversalBlocked { document: r.document.clone(), reason: "a change document is not reversed; post a new change" });
    }
    // A price change is not reversed (standard practice, #326): its mirror would leave the new
    // price set; a wrong price is corrected by a new price change.
    if !orig.price_changes.is_empty() {
        return Err(Rejection::ReversalBlocked { document: r.document.clone(), reason: "a price change is not reversed; post a new price change" });
    }
    // An item cleared by another document must be re-opened (that clearing reversed) first,
    // else the clearing would point at an item that no longer exists in value.
    // Exception (invoice reversal R5): a paid vendor invoice may be reversed; the payment
    // stays, and the reversal's vendor line becomes a new open debit (the vendor owes us).
    let mut own_items: Vec<(usize, ItemRef)> = Vec::new();
    for (i, l) in orig.lines.iter().enumerate().filter(|(_, l)| l.open_item) {
        let it = ItemRef { document: orig.number.clone(), line: l.no };
        match st.cleared.get(&it) {
            Some((by, _)) if *by != orig.number => {
                if orig.doc_type != DOC_VENDOR_INVOICE && billing != Some(true) {
                    return Err(Rejection::ItemCleared { item: it, by: by.clone() });
                }
            }
            _ => own_items.push((i, it)),
        }
    }
    let series = cfg.series.get(&orig.doc_type).ok_or_else(|| Rejection::UnknownDocType(orig.doc_type.clone()))?;
    let doc_type = series.reversal_doc_type.clone().unwrap_or_else(|| orig.doc_type.clone());
    // The reason is mandatory; it decides whether another date is allowed and whether the
    // reversal is a negative posting.
    let reason = cfg.reversal_reasons.get(&r.reason).ok_or_else(|| Rejection::ReversalReasonUnknown(r.reason.clone()))?;
    if r.date < orig.date {
        return Err(Rejection::ReversalBeforeOriginal { original: orig.date });
    }
    // A planned reversal date (accrual, valuation, regrouping) must be used (GL-062): no
    // other date, not even the original's own posting date.
    if let Some(planned) = orig.reverse_on {
        if r.date != planned {
            return Err(Rejection::PlannedReversalDate { planned });
        }
    }
    if !reason.alternative_date && r.date != orig.date {
        return Err(Rejection::ReversalDateNotAllowed { original: orig.date });
    }
    let rev_series = cfg.series.get(&doc_type).ok_or_else(|| Rejection::UnknownDocType(doc_type.clone()))?;
    // A reversal runs without anyone typing a number.
    if rev_series.external {
        return Err(Rejection::ExternalReversalType(doc_type));
    }
    let negative = reason.negative_posting && cfg.negative_postings_allowed && series.negative_postings && rev_series.negative_postings;

    let mut lines: Vec<Line> = orig
        .lines
        .iter()
        .map(|l| {
            let mut n = negate(l);
            // Negative posting: same side, negative amount; a line that was itself negative
            // becomes a normal line.
            n.negative = if negative { !l.negative } else { false };
            n
        })
        .collect();
    // A vendor invoice's stock share is split again by today's coverage (MAT-137).
    let resplit = crate::invoice_reversal::resplit(cfg, st, orig)?;
    let mut stock = Vec::new();
    // Records off quantity x standard by design keep the mirrored value (MAT-100, MAT-083).
    let off_standard = if orig.stock.is_empty() { Default::default() } else { crate::materials_ext::off_standard(st) };
    for d in &orig.stock {
        let have = st.stock_of(&d.material, &d.plant);
        let q = have.quantity - d.quantity;
        let l = have.local - d.local;
        let g = have.group - d.group;
        if q < Decimal::ZERO {
            return Err(Rejection::InsufficientStock {
                material: d.material.clone(),
                plant: d.plant.clone(),
                available: have.quantity,
                requested: d.quantity,
            });
        }
        stock.push(StockDelta { material: d.material.clone(), plant: d.plant.clone(), quantity: -d.quantity, local: -d.local, group: -d.group });
        if resplit.is_some() {
            continue;
        }
        let target = |v: Decimal| {
            if q.is_zero() || v < Decimal::ZERO {
                Decimal::ZERO
            } else {
                v
            }
        };
        let (mut al, mut ag) = (target(l) - l, target(g) - g);
        // Standard price: what stays must be worth quantity x the current standard; the
        // difference to the mirrored value goes to price differences.
        let off = off_standard.contains(&(d.material.clone(), d.plant.clone()));
        if let Some(std) = standard_price(cfg, st, &d.material, &d.plant)?.filter(|_| !off) {
            if q > Decimal::ZERO {
                let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
                let tl = round_to(mul(q, std)?, dl);
                let tg = if l.is_zero() { g } else { round_to(mul(g, tl)? / l, dg) };
                (al, ag) = (tl - l, tg - g);
            }
        }
        if !al.is_zero() || !ag.is_zero() {
            let class = Some(crate::valuation::class_for(cfg, &d.material, Some(&d.plant))?);
            let mut s = new_line(LineRole::Stock, determine(cfg, AutoKey::Stock, class.as_deref())?);
            s.material = Some(d.material.clone());
            s.plant = Some(d.plant.clone());
            s.local = al;
            s.group = ag;
            let mut p = s.clone();
            p.role = LineRole::PriceDifference;
            p.account = determine(cfg, AutoKey::PriceDifference, class.as_deref())?;
            p.local = -al;
            p.group = -ag;
            lines.push(s);
            lines.push(p);
            stock.push(StockDelta { material: d.material.clone(), plant: d.plant.clone(), quantity: Decimal::ZERO, local: al, group: ag });
        }
    }
    let mut grir = Vec::new();
    for d in &orig.grir {
        if let Some(o) = st.open_receipts.get(&d.po) {
            let (q, dd, l, g) = (o.quantity - d.quantity, o.doc - d.doc, o.local - d.local, o.group - d.group);
            let zero = Decimal::ZERO;
            let consistent = (q > zero && dd >= zero && l >= zero && g >= zero)
                || (q < zero && dd <= zero && l <= zero && g <= zero)
                || (q.is_zero() && dd.is_zero() && l.is_zero() && g.is_zero());
            // Taking back a receipt must not leave more invoiced than received.
            // A credit memo or maintenance reversal may restore an invoiced-ahead balance.
            let receipt_into_negative = d.receipt && d.quantity > zero && q < zero;
            if !consistent || receipt_into_negative {
                return Err(Rejection::ReversalBlocked { document: r.document.clone(), reason: "goods receipt already invoiced" });
            }
        }
        grir.push(GrirDelta {
            receipt: d.receipt,
            po: d.po.clone(),
            currency: d.currency.clone(),
            material: d.material.clone(),
            plant: d.plant.clone(),
            quantity: -d.quantity,
            doc: -d.doc,
            local: -d.local,
            group: -d.group,
        });
    }
    let mut draft = Draft {
        doc_type,
        date: r.date,
        currency: orig.currency.clone(),
        text: format!("Reversal of {}", orig.number),
        reverses: Some(orig.number.clone()),
        lines,
        stock,
        grir,
        material_movement: !orig.stock.is_empty(),
        import: false,
        reference: orig.reference.clone(),
        special_period: None,
        reversal_reason: Some(r.reason.clone()),
        // The reversal stays in the original's ledger set (GL-121).
        dims: orig.dims.clone(),
        number: None,
        messages,
        // Each original item is cleared against its mirror line; items the original cleared
        // (a clearing document) open again.
        clears: own_items.iter().map(|(_, it)| it.clone()).collect(),
        clears_own: own_items.iter().map(|(i, _)| *i).collect(),
        // (the original's own clearing lines re-open too, then clear against their mirrors).
        // Items whose clearing was reset already are open and stay so.
        reopens: orig.clears.iter().filter(|it| st.cleared.get(*it).is_some_and(|(by, _)| *by == orig.number)).cloned().collect(),
        clearing_date: Some(r.date),
        fx_values: orig.fx_values.iter().map(|v| FxValue { diff_local: -v.diff_local, diff_group: -v.diff_group, ..v.clone() }).collect(),
        tax_items: crate::tax::mirror_items(orig),
        tax_data: orig.tax_data.clone(),
        wht_items: crate::withholding::mirror_items(orig),
        tax_events: crate::tax::reversal_events(st, orig),
        assets: crate::assets::reverse(cfg, st, orig, r.date)?,
        ..Draft::default()
    };
    if let Some(fix) = resplit {
        crate::invoice_reversal::apply(&mut draft, fix);
        draft.material_movement = !draft.stock.is_empty();
    }
    Ok(draft)
}

// ---------------------------------------------------------------- common final checks

fn auto_key(role: LineRole) -> Option<AutoKey> {
    match role {
        LineRole::Stock => Some(AutoKey::Stock),
        LineRole::GrIr => Some(AutoKey::GrIr),
        LineRole::Consumption => Some(AutoKey::Consumption),
        LineRole::PriceDifference => Some(AutoKey::PriceDifference),
        LineRole::ExchangeDifference => Some(AutoKey::ExchangeDifference),
        // Clearing lines are determined when built (customer vs vendor discount, reason
        // accounts); finish must not re-determine them.
        LineRole::Entered
        | LineRole::Rounding
        | LineRole::Vendor
        | LineRole::Customer
        | LineRole::Payment
        | LineRole::Clearing
        | LineRole::Discount
        | LineRole::PaymentDifference
        | LineRole::ExchangeRealised
        | LineRole::Offsetting
        | LineRole::FxValuation
        | LineRole::Interest
        | LineRole::DunningCharge
        | LineRole::DownPaymentTax
        | LineRole::Tax
        | LineRole::Withholding
        | LineRole::Sales
        | LineRole::Asset => None,
        LineRole::Revaluation => Some(AutoKey::Revaluation),
        LineRole::AccountAssignment
        | LineRole::DeliveryCost
        | LineRole::SmallDifference
        | LineRole::InvoiceReduction
        | LineRole::DiscountClearing
        | LineRole::DiscountLost
        | LineRole::SpecialLiability
        | LineRole::WriteDownAllowance
        | LineRole::Prepayment
        | LineRole::UnplannedCost
        | LineRole::Controlling
        | LineRole::ZeroBalance => None,
    }
}

pub(crate) fn finish(cfg: &Config, st: &State, mut d: Draft, transaction: &'static str, ctx: &Context) -> R<Posting> {
    let series = cfg.series.get(&d.doc_type).ok_or_else(|| Rejection::UnknownDocType(d.doc_type.clone()))?;
    let import = d.import || ctx.import;
    if series.interface_only && !import {
        return Err(Rejection::InterfaceOnly(d.doc_type.clone()));
    }
    let (fy, derived) = fiscal(cfg, d.date)?;
    let period = periods::special_in(cfg, fy, derived, d.special_period)?;
    let max = cfg.max_lines.unwrap_or(999);
    if d.lines.len() > max as usize {
        return Err(Rejection::TooManyLines { max });
    }
    if series.require_text && d.text.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "text" });
    }
    if series.require_reference && d.reference.as_deref().is_none_or(|x| x.trim().is_empty()) {
        return Err(Rejection::HeaderFieldRequired { field: "reference" });
    }
    // Payables/receivables controls: special-ledger accounts, partner blocks and data,
    // duplicate invoices, credit check, open down payments (the payables and receivables spec).
    crate::items::finalise(cfg, st, &mut d)?;

    // Credit lines of profit-and-loss keys may have their own account (gains vs losses).
    // Reversals keep the original accounts (exact mirror).
    if d.reverses.is_none() {
        for l in &mut d.lines {
            if let Some(key) = auto_key(l.role) {
                let class = match &l.material {
                    Some(m) => Some(crate::valuation::class_for(cfg, m, l.plant.as_deref())?),
                    None => None,
                };
                let credit = l.local < Decimal::ZERO || (l.local.is_zero() && l.doc < Decimal::ZERO);
                l.account = determine_side(cfg, key, class.as_deref(), credit)?;
            }
        }
    }

    // Account checks on every line, generated lines included.
    let mut partners = BTreeSet::new();
    for l in &d.lines {
        let acc = account(cfg, &l.account)?;
        if acc.blocked {
            return Err(Rejection::AccountBlocked(l.account.clone()));
        }
        if acc.marked_for_deletion {
            d.messages.push(engine_message("P6", format!("account {} is marked for deletion", l.account)));
        }
        // An account kept in its own currency takes only documents in that currency; an account
        // kept in company currency takes any document currency (issue 123). A reversal mirrors
        // a document already accepted (possibly under the earlier rule) and is not refused.
        if let (Some(c), None) = (&acc.currency, &d.reverses) {
            // A line in its own currency is judged by that currency.
            let line_currency = l.currency.as_deref().unwrap_or(&d.currency);
            if c != line_currency && *c != cfg.local_currency {
                return Err(Rejection::AccountCurrency { account: l.account.clone(), currency: c.clone() });
            }
        }
        if !series.allowed_kinds.is_empty() && !series.allowed_kinds.contains(&acc.kind) {
            return Err(Rejection::KindNotAllowed { doc_type: d.doc_type.clone(), account: l.account.clone() });
        }
        let has_value = !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero());
        if matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer) && has_value {
            partners.insert((acc.kind, l.partner.clone()));
        }
    }
    for l in &mut d.lines {
        let acc = account(cfg, &l.account)?;
        let has_value = !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) || l.noted.is_some();
        l.open_item = has_value && (matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer) || acc.open_items);
        if !l.open_item {
            l.terms = None;
            l.baseline = None;
            continue;
        }
        // Payment terms of partner items: the line's, else the partner's; they may propose a
        // payment block. Reversal lines keep the original's data unchanged.
        let partner_kind = matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer);
        if d.reverses.is_none() && partner_kind && l.role != LineRole::Clearing && !(d.payment && l.terms.is_none()) {
            if l.terms.is_none() {
                l.terms = l.partner.as_ref().and_then(|p| cfg.partners.get(p)).and_then(|p| p.payment_terms.clone());
            }
            if let Some(t) = &l.terms {
                crate::terms::check_kind(cfg, t, acc.kind)?;
                if crate::terms::term(cfg, t)?.payment_block && !l.payment_block.contains(&BlockReason::Manual) {
                    l.payment_block.push(BlockReason::Manual);
                }
                if l.baseline.is_none() {
                    l.baseline = Some(d.date);
                }
                crate::banking::msme_check(cfg, acc.kind, l)?;
            }
        }
    }
    if series.single_partner && partners.len() > 1 {
        return Err(Rejection::MultiplePartners);
    }
    // Installment terms: one open item per installment (APAR-017).
    crate::installments::split(cfg, &mut d)?;
    // Net method for vendor cash discount (APAR-022).
    crate::net_discount::invoice(cfg, &mut d)?;
    crate::net_discount::clearing(cfg, st, &mut d)?;

    // A change document moves no value, so it needs no open period. A clearing without lines
    // (a pure grouping) still needs one: it sets a clearing date in that period (AC4).
    if d.changes.is_empty() && !d.event {
        crate::dims::ledgers::check_periods(cfg, ctx, fy, period, &d)?;
    }
    if let Some(today) = ctx.today {
        if let Ok((this_year, _)) = fiscal(cfg, today) {
            if fy < this_year {
                d.messages.push(engine_message("B5", format!("posting into earlier fiscal year {fy}")));
            }
        }
    }

    // Canonical scale, then balance in all three currencies.
    let dd = decimals(cfg, &d.currency)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    for l in &mut d.lines {
        // A line in its own currency (currency exchange) has that currency's decimals.
        let ld = match &l.currency {
            Some(c) => decimals(cfg, c)?,
            None => dd,
        };
        l.doc = round_to(l.doc, ld);
        l.local = round_to(l.local, dl);
        l.group = round_to(l.group, dg);
        if l.doc.abs() > MAX_AMOUNT || l.local.abs() > MAX_AMOUNT || l.group.abs() > MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
    }
    // Lines in their own currency exist only in company-currency documents: they count with
    // their company-currency amount.
    let sd: Decimal = d.lines.iter().map(|l| if l.currency.is_some() { l.local } else { l.doc }).sum();
    if !sd.is_zero() {
        return Err(Rejection::Unbalanced { currency: d.currency.clone(), difference: sd });
    }
    let sl: Decimal = d.lines.iter().map(|l| l.local).sum();
    let sg: Decimal = d.lines.iter().map(|l| l.group).sum();
    if !sl.is_zero() || !sg.is_zero() {
        // Translation rounding: at most one minor unit per line, else something is wrong.
        let n = Decimal::from(d.lines.len());
        if sl.abs() > n * minor(dl) {
            return Err(Rejection::RoundingTooLarge { currency: cfg.local_currency.clone(), difference: sl });
        }
        if sg.abs() > n * minor(dg) {
            return Err(Rejection::RoundingTooLarge { currency: cfg.group_currency.clone(), difference: sg });
        }
        account(cfg, &cfg.rounding_account)?;
        let mut r = new_line(LineRole::Rounding, cfg.rounding_account.clone());
        r.doc = round_to(Decimal::ZERO, dd);
        r.local = round_to(-sl, dl);
        r.group = round_to(-sg, dg);
        d.lines.push(r);
    }
    // Further company currencies (GL-090): translated and balanced like the group currency.
    crate::gl::extra_currency::translate(cfg, &mut d)?;
    for (i, l) in d.lines.iter_mut().enumerate() {
        l.no = u32::try_from(i + 1).map_err(|_| Rejection::Overflow)?;
    }
    // Trading partner from the partner master data (GL-056); reversals stay exact mirrors.
    if d.reverses.is_none() {
        crate::group::derive_trading_partner(cfg, &mut d.lines);
    }
    // General-ledger controls: authorisation groups, user amount limits, sort key and
    // supplement of generated lines (GL-031, GL-185, GL-037, GL-010).
    crate::gl::controls::before_rules(cfg, &mut d, ctx)?;
    // Ledger dimensions: profit centre and segment derived and checked on every line.
    let dims_first = crate::dims::before_rules(cfg, st, &mut d)?;

    // Company rules: substitutions may fill cost centers, manual accounts and the text; they
    // never touch amounts, so the balance checked above still holds. A line whose account a
    // substitution changed is checked again like a typed one.
    let accounts_before: Vec<String> = d.lines.iter().map(|l| l.account.clone()).collect();
    let rule_messages = crate::rules::run(
        cfg,
        crate::rules::Subject {
            transaction,
            doc_type: &d.doc_type,
            currency: &d.currency,
            fiscal_year: fy,
            period,
            date: d.date,
            reversal: d.reverses.is_some(),
            import,
            text: &mut d.text,
            lines: &mut d.lines,
        },
    )?;
    let changed: Vec<usize> = d.lines.iter().zip(&accounts_before).enumerate().filter(|(_, (l, a))| l.account != **a).map(|(i, _)| i).collect();
    if !changed.is_empty() {
        for &i in &changed {
            let Some(l) = d.lines.get(i) else { continue };
            let acc = account(cfg, &l.account)?;
            if acc.blocked {
                return Err(Rejection::AccountBlocked(l.account.clone()));
            }
            if let (Some(c), None) = (&acc.currency, &d.reverses) {
                let line_currency = l.currency.as_deref().unwrap_or(&d.currency);
                if c != line_currency && *c != cfg.local_currency {
                    return Err(Rejection::AccountCurrency { account: l.account.clone(), currency: c.clone() });
                }
            }
            if !series.allowed_kinds.is_empty() && !series.allowed_kinds.contains(&acc.kind) {
                return Err(Rejection::KindNotAllowed { doc_type: d.doc_type.clone(), account: l.account.clone() });
            }
            if acc.marked_for_deletion {
                d.messages.push(engine_message("P6", format!("account {} is marked for deletion", l.account)));
            }
            let open = matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer) || acc.open_items;
            if let Some(l) = d.lines.get_mut(i) {
                l.open_item = open && (!(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) || l.noted.is_some());
            }
        }
        if d.changes.is_empty() && !d.event {
            crate::dims::ledgers::check_periods(cfg, ctx, fy, period, &d)?;
        }
    }
    // Controlling: cost-object entries of the lines, statuses, budgets, period locks.
    crate::projects::before_controlling(cfg, st, &mut d)?;
    crate::maint::before_controlling(cfg, st, &mut d)?;
    crate::controlling::order_commit::before_controlling(cfg, &mut d);
    crate::controlling::finalise(cfg, st, &mut d, fy, period)?;
    crate::controlling::order_commit::availability(cfg, st, &mut d, fy)?;
    // Budgetary control on any ledger account (no-op unless configured).
    crate::encumbrance::funds_check(cfg, st, &mut d, fy, period)?;
    // Award budget check with open commitments (no-op unless grants and encumbrances are used).
    crate::grants::commit::check(cfg, st, &mut d)?;
    crate::projects::finalise(cfg, st, &mut d, fy, period)?;
    crate::projects::structure::authorise(cfg, &d, ctx)?;
    // Ledger dimensions: derivation after substitution, balance splitting, zero-balancing,
    // mandatory characteristics.
    crate::dims::after_rules(cfg, st, &mut d, &dims_first)?;
    // No "negative zero" anywhere: it would not survive a storage round trip unchanged.
    for s in &mut d.stock {
        for v in [&mut s.quantity, &mut s.local, &mut s.group] {
            *v = clean(*v);
        }
    }
    for g in &mut d.grir {
        for v in [&mut g.quantity, &mut g.doc, &mut g.local, &mut g.group] {
            *v = clean(*v);
        }
    }
    for f in &mut d.fx_values {
        for v in [&mut f.foreign, &mut f.booked_local, &mut f.booked_group, &mut f.diff_local, &mut f.diff_group] {
            *v = clean(*v);
        }
    }

    // Moving price change check (V7): a large jump of the average price usually means a unit
    // or decimal-point error that would distort the price for months.
    if let Some(tol) = cfg.moving_price_tolerance_pct {
        let mut net: std::collections::BTreeMap<(&str, &str), (Decimal, Decimal)> = Default::default();
        for s in &d.stock {
            let e = net.entry((s.material.as_str(), s.plant.as_str())).or_default();
            e.0 += s.quantity;
            e.1 += s.local;
        }
        for ((m, p), (dq, dv)) in net {
            if material(cfg, m)?.price_control != PriceControl::Moving || d.reverses.is_some() {
                continue;
            }
            let have = st.stock_of(m, p);
            let (q2, v2) = (have.quantity + dq, have.local + dv);
            if have.quantity <= Decimal::ZERO || q2 <= Decimal::ZERO {
                continue;
            }
            let (old, new) = (div(have.local, have.quantity)?, div(v2, q2)?);
            if !old.is_zero() && div(mul((new - old).abs(), Decimal::ONE_HUNDRED)?, old)? > tol {
                let (old, new) = (old.round_dp(4), new.round_dp(4));
                if cfg.moving_price_change_is_error {
                    return Err(Rejection::MovingPriceChange { material: m.to_string(), old, new });
                }
                d.messages.push(engine_message("V7", format!("moving price of {m} in {p} changes from {old} to {new}")));
            }
        }
    }

    // Number: drawn last, after every check, so a refusal never uses one up. Several types
    // may share one range; a continuous range ignores the year; an external range takes the
    // caller's number; a used-up range refuses (never wraps around).
    let range_type = series.number_range.clone().unwrap_or_else(|| d.doc_type.clone());
    let range = cfg.series.get(&range_type).ok_or_else(|| Rejection::UnknownDocType(range_type.clone()))?;
    let year_key = if range.continuous { 0 } else { fy };
    let series_key = (range_type.clone(), year_key);
    // Lost buffered numbers (GL-105) are possible only in a buffered internal range; legal
    // series never buffer.
    let lost = ctx.numbers_lost;
    if lost > 0 && (!range.buffered || range.legal || range.external) {
        return Err(Rejection::NumberNotAllowed);
    }
    let (number, sequence, external) = if range.external {
        let n = d.number.clone().filter(|n| !n.trim().is_empty()).ok_or(Rejection::NumberRequired)?;
        (n, 0, true)
    } else {
        if d.number.is_some() {
            return Err(Rejection::NumberNotAllowed);
        }
        let sequence =
            st.counters.get(&series_key).copied().unwrap_or(0).checked_add(lost).and_then(|n| n.checked_add(1)).ok_or(Rejection::Overflow)?;
        if let Some(last) = range.last_number {
            if sequence > last {
                return Err(Rejection::RangeExhausted { doc_type: range_type.clone() });
            }
            // The percentage is the share of the range still left when the warning starts
            // (issue 203): 10 on a range of 1,000 warns from number 900.
            if let Some(w) = range.warn_percent {
                let used = 100u64.saturating_sub(u64::from(w));
                if sequence.saturating_mul(100) >= last.saturating_mul(used) {
                    d.messages.push(engine_message("N6", format!("only {w}% of number range {range_type} left")));
                }
            }
        }
        let year = if range.continuous { String::new() } else { format!("{:02}", fy.rem_euclid(100)) };
        // A width beyond any document number is a configuration error, refused before it
        // reaches the formatter (which panics on very large widths).
        if range.digits > MAX_NUMBER_DIGITS {
            return Err(Rejection::Internal(format!("number range {range_type} has {} digits, more than {MAX_NUMBER_DIGITS}", range.digits)));
        }
        let n = format!("{}{}{:0width$}", range.prefix, year, sequence, width = range.digits as usize);
        (n, sequence, false)
    };
    if range.legal && number.len() > 16 {
        return Err(Rejection::NumberTooLong { number });
    }
    if st.documents.contains_key(&number) || st.dims.ledger_docs.contains_key(&number) {
        return Err(if external { Rejection::NumberTaken(number) } else { Rejection::Internal(format!("number {number} already used")) });
    }
    let mut messages = d.messages;
    messages.extend(rule_messages);
    let mut clears = d.clears;
    for i in &d.clears_own {
        let l = d.lines.get(*i).ok_or_else(|| Rejection::Internal("clearing line out of range".into()))?;
        if l.open_item {
            clears.push(ItemRef { document: number.clone(), line: l.no });
        }
    }
    // An item is cleared at most once by a document: a request listing it twice would clear
    // it twice and break the open-item ledger.
    let mut seen_clears = std::collections::BTreeSet::new();
    if let Some(it) = clears.iter().find(|it| !seen_clears.insert(*it)) {
        return Err(Rejection::ItemMismatch { item: it.clone(), reason: "listed twice" });
    }
    let range_field = if range_type != d.doc_type || range.continuous { Some(series_key.clone()) } else { None };
    let ext = d.ext;

    let mut document = Document {
        number,
        doc_type: d.doc_type,
        legal_numbering: range.legal,
        company: cfg.company.clone(),
        fiscal_year: fy,
        period,
        date: d.date,
        currency: d.currency,
        text: d.text,
        reverses: d.reverses,
        clears,
        clearing_date: d.clearing_date,
        reopens: d.reopens,
        changes: d.changes,
        price_changes: d.price_changes,
        fx_values: d.fx_values,
        reverse_on: d.reverse_on,
        reference: d.reference,
        reversal_reason: d.reversal_reason,
        range: range_field,
        external_number: external,
        numbers_skipped: (lost > 0).then_some(lost),
        records: d.records,
        tax_items: d.tax_items,
        tax_data: d.tax_data,
        wht_items: d.wht_items,
        tax_events: d.tax_events,
        lines: d.lines,
        stock: d.stock,
        grir: d.grir,
        hash: String::new(),
        cheques: d.cheques,
        sales: d.sales.map(Box::new),
        ext: None,
        logistics: d.logistics.filter(|r| !r.is_empty()),
        revenue: d.revenue.map(Box::new),
        service: d.service.map(Box::new),
        trade: d.trade.map(Box::new),
        commerce: d.commerce.map(Box::new),
        controls: d.controls.filter(|r| !r.is_empty()).map(Box::new),
        quality: d.quality.filter(|r| !r.events.is_empty()),
        maint: d.maint.filter(|r| !r.events.is_empty()),
        assets: d.assets,
        payroll: d.payroll,
        benefits: d.benefits,
        grants: d.grants,
        planning: d.planning,
        group: None,
        controlling: d.controlling.map(Box::new),
        projects: d.projects.map(Box::new),
        treasury: d.treasury,
        lease: d.lease,
        property: d.property,
        dims: d.dims,
        encumbrance: d.encumbrance.filter(|r| !r.events.is_empty()).map(Box::new),
        attrs: d.attrs,
        localization: d.localization,
        materials: d.materials,
        expenses: d.expenses.map(Box::new),
        replay: None,
    };
    crate::gl::controls::after_number(cfg, st, ext, ctx, &mut document);
    if document.sales.is_some()
        || document.commerce.is_some()
        || document.revenue.is_some()
        || document.service.is_some()
        || document.controlling.is_some()
        || document.projects.is_some()
        || !document.treasury.is_empty()
        || !document.lease.is_empty()
        || !document.property.is_empty()
        || document.payroll.is_some()
        || !document.benefits.is_empty()
        || !document.grants.is_empty()
        || document.maint.is_some()
        || document.materials.is_some()
        || document.expenses.is_some()
        || document.encumbrance.is_some()
    {
        // Sales records carry derived amounts (negated zeros among them); store the document as
        // it reads back, so its hash survives storage.
        let text = serde_json::to_vec(&document).map_err(|e| Rejection::Internal(e.to_string()))?;
        document = serde_json::from_slice(&text).map_err(|e| Rejection::Internal(e.to_string()))?;
    }
    document.hash = document.compute_hash()?;
    Ok(Posting { document, series_key, sequence, messages })
}
