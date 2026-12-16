//! Request builders for asset transactions. Each builds a draft document whose ledger lines
//! and register values come from the same figures; `engine::finish` then does the common
//! checks (periods, balance, numbering).

use super::calc::{self, Exclude};
use super::*;
use crate::engine::{self, decimals, new_line, round_to, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

// ---------------------------------------------------------------- builder

pub(crate) struct Build<'a> {
    pub cfg: &'a Config,
    pub date: Date,
    pub currency: String,
    pub rt: String,
    pub lines: Vec<Line>,
    pub values: Vec<AssetValue>,
    pub messages: Vec<crate::rules::Message>,
    pub grir: Vec<AssetGrir>,
}

impl<'a> Build<'a> {
    pub(crate) fn new(cfg: &'a Config, date: Date, currency: &str, doc_type: &str) -> R<Self> {
        decimals(cfg, currency)?;
        Ok(Self {
            cfg,
            date,
            currency: currency.to_string(),
            rt: engine::rt_for(cfg, doc_type).to_string(),
            lines: Vec::new(),
            values: Vec::new(),
            messages: Vec::new(),
            grir: Vec::new(),
        })
    }

    /// Line with a company-currency amount (document amount too if the document is in company
    /// currency).
    pub(crate) fn loc(&self, role: LineRole, account: String, local: Decimal, asset: Option<&str>) -> Line {
        let mut l = new_line(role, account);
        l.local = local;
        l.doc = if self.currency == self.cfg.local_currency { local } else { Decimal::ZERO };
        l.asset = asset.map(str::to_string);
        l
    }

    /// Line with a document-currency amount, translated.
    pub(crate) fn docl(&self, role: LineRole, account: String, doc: Decimal, asset: Option<&str>) -> R<Line> {
        let mut l = new_line(role, account);
        l.doc = doc;
        l.local = translate_rt(self.cfg, &self.rt, doc, &self.currency, &self.cfg.local_currency, self.date)?;
        l.asset = asset.map(str::to_string);
        Ok(l)
    }

    pub(crate) fn add(&mut self, mut l: Line) -> R<()> {
        if l.doc.is_zero() && l.local.is_zero() {
            return Ok(());
        }
        l.group = to_group(self.cfg, &self.rt, l.doc, l.local, &self.currency, self.date)?;
        self.lines.push(l);
        Ok(())
    }

    /// Net lines with the same role, account, partner and cost centre (transfers between assets
    /// on the same account post nothing).
    pub(crate) fn net(&mut self) {
        let mut out: Vec<Line> = Vec::new();
        for l in self.lines.drain(..) {
            if let Some(o) = out.iter_mut().find(|o| {
                o.role == l.role && o.account == l.account && o.partner == l.partner && o.cost_center == l.cost_center && o.role == LineRole::Asset
            }) {
                o.doc += l.doc;
                o.local += l.local;
                o.group += l.group;
                if o.asset != l.asset {
                    o.asset = None;
                }
            } else {
                out.push(l);
            }
        }
        out.retain(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()));
        self.lines = out;
    }

    pub(crate) fn draft(self, doc_type: &str, text: String, reference: Option<String>, run: Option<RunRecord>) -> Draft {
        Draft {
            doc_type: doc_type.to_string(),
            date: self.date,
            currency: self.currency,
            text,
            lines: self.lines,
            reference,
            messages: self.messages,
            assets: Some(AssetPosting { values: self.values, run, grir: self.grir }),
            ..Draft::default()
        }
    }
}

// ---------------------------------------------------------------- common checks

/// Transaction type for a request: the given one, else the default of `cat`; it must belong to
/// one of `allowed` categories (AST-017).
pub(crate) fn ttype<'a>(cfg: &'a Config, given: Option<&String>, cat: Category, allowed: &[Category]) -> R<(String, &'a TransactionType)> {
    let id = match given {
        Some(g) => g.clone(),
        None => cfg.assets.default_types.get(&cat).cloned().ok_or_else(|| Rejection::Asset(AssetError::UnknownType(format!("{cat:?}"))))?,
    };
    let t = cfg.assets.transaction_types.get(&id).ok_or_else(|| Rejection::Asset(AssetError::UnknownType(id.clone())))?;
    if t.locked {
        return fail(AssetError::TypeNotAllowed { ttype: id, reason: "locked" });
    }
    if let Some(c) = t.category {
        if !allowed.contains(&c) {
            return fail(AssetError::TypeNotAllowed { ttype: id, reason: "type is for another transaction" });
        }
    }
    Ok((id, t))
}

/// Year rule of a type: current-year or prior-year acquisitions only (AST-030, 052).
pub(crate) fn year_rule(id: &str, t: &TransactionType, value_fy: i32, doc_fy: i32) -> R<()> {
    match t.year {
        YearRule::CurrentYear if value_fy != doc_fy => {
            fail(AssetError::TypeNotAllowed { ttype: id.to_string(), reason: "type is for current-year acquisitions" })
        }
        YearRule::PriorYear if value_fy >= doc_fy => {
            fail(AssetError::TypeNotAllowed { ttype: id.to_string(), reason: "type is for prior-year acquisitions" })
        }
        _ => Ok(()),
    }
}

/// Statutory reason code (AST-019).
pub(crate) fn reason_check(cfg: &Config, t: &TransactionType, reason: &Option<String>) -> R<()> {
    match reason {
        None if t.reason_required => fail(AssetError::ReasonRequired),
        Some(r) if !cfg.assets.reasons.contains_key(r) => fail(AssetError::UnknownReason(r.clone())),
        _ => Ok(()),
    }
}

/// Type allows the area (AST-018).
pub(crate) fn type_area(t: &TransactionType, aid: &str) -> bool {
    t.areas.is_empty() || t.areas.iter().any(|a| a == aid)
}

/// Fully retired: had acquisition value in the leading area, has none left (AST-006).
pub fn deactivated(cfg: &Config, st: &State, asset: &str) -> bool {
    let lead = &cfg.assets.leading_area;
    let es = entries(st, asset);
    let had = es.iter().any(|e| &e.value.area == lead && e.value.kind == Kind::Cost && e.value.amount > Decimal::ZERO);
    let apc: Decimal = es.iter().filter(|e| &e.value.area == lead && e.value.kind.is_apc()).map(|e| e.value.amount).sum();
    had && apc.is_zero()
}

/// The asset may be posted to: class not locked, asset not blocked (for acquisitions), not
/// marked for deletion, not deactivated.
pub(crate) fn usable(cfg: &Config, st: &State, id: &str, m: &AssetMaster, acquisition: bool) -> R<()> {
    let c = class_of(cfg, m)?;
    if c.locked {
        return fail(AssetError::ClassLocked(m.class.clone()));
    }
    if m.marked_for_deletion {
        return fail(AssetError::MarkedForDeletion(id.to_string()));
    }
    if acquisition && m.blocked {
        return fail(AssetError::Blocked(id.to_string()));
    }
    if !acquisition && deactivated(cfg, st, id) {
        return fail(AssetError::Deactivated(id.to_string()));
    }
    Ok(())
}

/// Register totals of an asset in an area (signed register values).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tot {
    pub cost: Decimal,
    pub grant: Decimal,
    pub reval: Decimal,
    pub down_payment: Decimal,
    pub ordinary: Decimal,
    pub special: Decimal,
    pub unplanned: Decimal,
    pub quantity: Decimal,
    pub reserve: Decimal,
    pub reval_pl: Decimal,
    pub deferred: Decimal,
    pub lease: Decimal,
    /// Posted calculated depreciation (negative).
    pub posted_o: Decimal,
    pub posted_s: Decimal,
}

impl Tot {
    pub fn apc(&self) -> Decimal {
        self.cost + self.grant + self.reval
    }
    pub fn nbv(&self) -> Decimal {
        self.apc() + self.ordinary + self.special + self.unplanned
    }
}

pub fn totals_of<'a>(vals: impl Iterator<Item = &'a AssetValue>) -> Tot {
    let mut t = Tot::default();
    for v in vals {
        match v.kind {
            Kind::Cost => {
                t.cost += v.amount;
                t.quantity += v.quantity;
            }
            Kind::Grant => t.grant += v.amount,
            Kind::Revaluation => t.reval += v.amount,
            Kind::DownPayment => t.down_payment += v.amount,
            Kind::Ordinary => {
                t.ordinary += v.amount;
                if v.expense {
                    t.posted_o += v.amount;
                }
            }
            Kind::Special => {
                t.special += v.amount;
                if v.expense {
                    t.posted_s += v.amount;
                }
            }
            Kind::Unplanned | Kind::WriteUp => t.unplanned += v.amount,
            Kind::RevaluationReserve => t.reserve += v.amount,
            Kind::RevaluationPl => t.reval_pl += v.amount,
            Kind::GrantDeferred => t.deferred += v.amount,
            Kind::LeaseLiability => t.lease += v.amount,
            Kind::Manual | Kind::Proceeds | Kind::GainLoss => {}
        }
    }
    t
}

pub fn totals(st: &State, asset: &str, aid: &str, extra: &[AssetValue]) -> Tot {
    totals_of(entries(st, asset).iter().map(|e| &e.value).chain(extra.iter()).filter(|v| v.area == aid && v.asset == asset))
}

/// Sign rules of the areas after the new values (AST-009, 089).
pub(crate) fn check_signs(cfg: &Config, st: &State, new: &[AssetValue]) -> R<()> {
    let mut touched: Vec<(String, String)> = new.iter().map(|v| (v.asset.clone(), v.area.clone())).collect();
    touched.sort();
    touched.dedup();
    for (asset, aid) in touched {
        let ar = area(cfg, &aid)?;
        if !ar.derived.is_empty() {
            // A derived area that posts holds only its posted depreciation (AST-118): its
            // values follow the source areas, which are checked themselves.
            continue;
        }
        let t = totals(st, &asset, &aid, new);
        let bad =
            |value: &'static str, amount: Decimal| Rejection::Asset(AssetError::Sign { asset: asset.clone(), area: aid.clone(), value, amount });
        if !ar.signs.apc.allows(t.apc()) {
            return Err(bad("acquisition value", t.apc()));
        }
        if !ar.signs.revaluation.allows(t.reval) {
            return Err(bad("revaluation", t.reval));
        }
        if t.quantity < Decimal::ZERO {
            return Err(bad("quantity", t.quantity));
        }
        if t.down_payment < Decimal::ZERO {
            return Err(bad("down payment", t.down_payment));
        }
        // Depreciation of areas that do not post it is planned, not stored: only the
        // acquisition value is checked there.
        if ar.posting.depreciation() {
            if !ar.signs.depreciation.allows(t.ordinary + t.special) {
                return Err(bad("accumulated depreciation", t.ordinary + t.special));
            }
            if !ar.signs.unplanned.allows(t.unplanned) {
                return Err(bad("unplanned depreciation", t.unplanned));
            }
            if !ar.below_zero && !ar.signs.nbv.allows(t.nbv()) {
                return Err(bad("net book value", t.nbv()));
            }
        }
    }
    Ok(())
}

pub(crate) fn dp_of(cfg: &Config, ar: &Area) -> R<u32> {
    decimals(cfg, ar.currency.as_deref().unwrap_or(&cfg.local_currency))
}

/// A company-currency amount in the currency of an area (value-date rate), rounded.
fn in_area(cfg: &Config, ar: &Area, local: Decimal, date: Date) -> R<Decimal> {
    let cur = ar.currency.as_deref().unwrap_or(&cfg.local_currency);
    Ok(round_to(translate_rt(cfg, &cfg.rate_type, local, &cfg.local_currency, cur, date)?, dp_of(cfg, ar)?))
}

/// Account of a value kind.
fn kind_account(cfg: &Config, m: &AssetMaster, aid: &str, k: Kind) -> R<String> {
    let key = k.key().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("{k:?} has no account"))))?;
    account(cfg, m, aid, key)
}

/// Area amounts of an acquisition: identical take-over, entered amounts, else the company
/// currency amount translated into the area currency at the value date (AST-010, 013, 037).
pub(crate) fn area_amounts(
    cfg: &Config,
    m: &AssetMaster,
    tid: &str,
    t: &TransactionType,
    local: Decimal,
    vd: Date,
    overrides: &BTreeMap<String, Decimal>,
) -> R<Vec<(String, Decimal)>> {
    for a in overrides.keys() {
        let ar = area(cfg, a)?;
        if !type_area(t, a) || (ar.values_from.is_some() && ar.values_identical) {
            return fail(AssetError::TypeNotAllowed { ttype: tid.to_string(), reason: "amount entered for an area that takes values over" });
        }
    }
    let wanted: Vec<(&String, &Area)> = real_areas(cfg).into_iter().filter(|(id, _)| type_area(t, id) && active(cfg, m, id)).collect();
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for _ in 0..8 {
        for (id, ar) in &wanted {
            if out.contains_key(*id) {
                continue;
            }
            let own = |out: &BTreeMap<String, Decimal>| -> R<Option<Decimal>> {
                if let Some(o) = overrides.get(*id) {
                    return Ok(Some(*o));
                }
                if let Some(src) = &ar.values_from {
                    if wanted.iter().any(|(w, _)| *w == src) {
                        return Ok(out.get(src).copied());
                    }
                }
                let cur = ar.currency.as_deref().unwrap_or(&cfg.local_currency);
                Ok(Some(translate_rt(cfg, &cfg.rate_type, local, &cfg.local_currency, cur, vd)?))
            };
            if let Some(v) = own(&out)? {
                out.insert((*id).clone(), v);
            }
        }
    }
    Ok(out.into_iter().collect())
}

fn offset_account(cfg: &Config, m: &AssetMaster, o: &Offset) -> R<(String, Option<String>, LineRole)> {
    let lead = &cfg.assets.leading_area;
    Ok(match o {
        Offset::Vendor { account: a, partner } => {
            if engine::account(cfg, a)?.kind != AccountKind::Vendor {
                return Err(Rejection::WrongAccountKind { account: a.clone(), expected: AccountKind::Vendor });
            }
            if partner.is_empty() {
                return Err(Rejection::PartnerRequired(a.clone()));
            }
            (a.clone(), Some(partner.clone()), LineRole::Vendor)
        }
        Offset::Clearing => (account(cfg, m, lead, AssetKey::AcquisitionClearing)?, None, LineRole::Asset),
        Offset::InHouse => (account(cfg, m, lead, AssetKey::OwnWork)?, None, LineRole::Asset),
        Offset::BorrowingCost => (account(cfg, m, lead, AssetKey::BorrowingCost)?, None, LineRole::Asset),
        Offset::Affiliated { company } => (account(cfg, m, lead, AssetKey::Intercompany)?, Some(company.clone()), LineRole::Asset),
        Offset::Account(a) => {
            let acc = engine::account(cfg, a)?;
            if acc.automatic_only {
                return Err(Rejection::AutomaticOnly(a.clone()));
            }
            (a.clone(), None, LineRole::Entered)
        }
    })
}

/// Low-value asset limit (AST-015, 035).
fn lva_check(b: &mut Build, cfg: &Config, st: &State, asset: &str, m: &AssetMaster) -> R<()> {
    if class_of(cfg, m)?.kind != ClassKind::LowValue {
        return Ok(());
    }
    for (aid, ar) in real_areas(cfg) {
        let Some(limit) = ar.lva_limit else { continue };
        let t = totals(st, asset, aid, &b.values);
        let amount = match ar.lva_check {
            LvaCheck::None => continue,
            LvaCheck::Value => t.apc(),
            LvaCheck::ValuePerUnit => {
                if t.quantity > Decimal::ZERO {
                    t.apc() / t.quantity
                } else {
                    t.apc()
                }
            }
        };
        if amount > limit {
            if ar.lva_is_error {
                return fail(AssetError::LowValueLimit { asset: asset.to_string(), area: aid.clone(), amount, limit });
            }
            b.messages.push(engine::engine_message("AA-LVA", format!("asset {asset} is above the low-value limit {limit} in area {aid}")));
        }
    }
    Ok(())
}

/// Default type for an acquisition by sign and year.
fn acquisition_category(credit: bool, prior: bool) -> Category {
    match (credit, prior) {
        (false, false) => Category::Acquisition,
        (true, false) => Category::CreditMemo,
        (_, true) => Category::PostCapitalisation,
    }
}

const ACQ: [Category; 3] = [Category::Acquisition, Category::PostCapitalisation, Category::CreditMemo];

/// Original capitalisation date of an asset (for transfers keeping the age).
pub fn orig_date(st: &State, asset: &str, m: &AssetMaster) -> Option<Date> {
    m.capitalised.or_else(|| {
        entries(st, asset)
            .iter()
            .filter(|e| e.value.kind == Kind::Cost && e.value.amount > Decimal::ZERO)
            .map(|e| e.value.orig_date.unwrap_or(e.value.value_date))
            .min()
    })
}

// ---------------------------------------------------------------- acquisition

pub(crate) fn acquisition(cfg: &Config, st: &State, a: &Acquisition) -> R<Draft> {
    let m = master(cfg, &a.asset)?;
    usable(cfg, st, &a.asset, m, true)?;
    let doc_fy = year_open(cfg, a.date, false)?;
    let vd = a.value_date.unwrap_or(a.date);
    let (vfy, _) = fiscal(cfg, vd)?;
    if a.amount.is_zero() {
        return Err(Rejection::NotPositive("amount"));
    }
    engine::check_scale(cfg, &a.currency, a.amount)?;
    let cat = acquisition_category(a.amount < Decimal::ZERO, vfy < doc_fy);
    let (tid, t) = ttype(cfg, a.ttype.as_ref(), cat, &ACQ)?;
    year_rule(&tid, t, vfy, doc_fy)?;
    reason_check(cfg, t, &a.reason)?;
    let mut b = Build::new(cfg, a.date, &a.currency, &cfg.assets.doc_type)?;
    let lead = cfg.assets.leading_area.clone();
    let nd: Decimal = a.tax.iter().filter(|x| !x.deductible).map(|x| x.amount).sum();
    let asset_doc = a.amount + nd;
    let asset_local = translate_rt(cfg, &b.rt, asset_doc, &a.currency, &cfg.local_currency, a.date)?;
    let amounts = area_amounts(cfg, m, &tid, t, asset_local, vd, &a.area_amounts)?;
    let acc = a.accumulated.unwrap_or_default();
    if acc < Decimal::ZERO {
        return Err(Rejection::NotPositive("accumulated depreciation"));
    }
    let mut lead_posted = false;
    for (aid, amt) in &amounts {
        let ar = area(cfg, aid)?;
        let dp = dp_of(cfg, ar)?;
        let amt = round_to(*amt, dp);
        let mut v = AssetValue::new(&a.asset, aid, &tid, Kind::Cost, t.column, vd, amt);
        v.quantity = a.quantity.unwrap_or_default();
        v.orig_date = a.orig_date;
        v.reason = a.reason.clone();
        if let Offset::Vendor { partner, .. } | Offset::Affiliated { company: partner } = &a.offset {
            v.partner = Some(partner.clone());
        }
        // Accumulated depreciation taken over: same share of the area value as in the leading
        // area (gross method).
        let area_acc = if acc.is_zero() || asset_local.is_zero() { Decimal::ZERO } else { round_to(acc * amt / asset_local, dp) };
        let mut va = AssetValue::new(&a.asset, aid, &tid, Kind::Ordinary, t.column, vd, -area_acc);
        va.orig_date = a.orig_date;
        if ar.posting.values_now() {
            v.ledger = amt;
            va.ledger = -area_acc;
            let cost_acc = account(cfg, m, aid, AssetKey::Cost)?;
            if *aid == lead {
                lead_posted = true;
                let mut l = b.docl(LineRole::Asset, cost_acc, asset_doc, Some(&a.asset))?;
                l.local = asset_local;
                b.add(l)?;
                if !area_acc.is_zero() {
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AccOrdinary)?, -area_acc, Some(&a.asset));
                    b.add(l)?;
                }
            } else {
                let l = b.loc(LineRole::Asset, cost_acc, amt, Some(&a.asset));
                b.add(l)?;
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AccOrdinary)?, -area_acc, Some(&a.asset));
                b.add(l)?;
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AreaOffset)?, area_acc - amt, Some(&a.asset));
                b.add(l)?;
            }
        }
        b.values.push(v);
        if !area_acc.is_zero() {
            b.values.push(va);
        }
    }
    if lead_posted {
        let (acc_no, partner, role) = offset_account(cfg, m, &a.offset)?;
        let tax_total: Decimal = a.tax.iter().map(|x| x.amount).sum();
        for x in a.tax.iter().filter(|x| x.deductible) {
            // The asset on the input-tax line traces the credit taken (AST-058).
            let l = b.docl(LineRole::Entered, x.account.clone(), x.amount, Some(&a.asset))?;
            b.add(l)?;
        }
        let acc_doc = if acc.is_zero() { Decimal::ZERO } else { translate_rt(cfg, &b.rt, acc, &cfg.local_currency, &a.currency, a.date)? };
        let mut l = b.docl(role, acc_no, -(a.amount + tax_total - acc_doc), None)?;
        if !acc.is_zero() && a.currency == cfg.local_currency {
            l.local = -(asset_local - acc) - a.tax.iter().filter(|x| x.deductible).map(|x| x.amount).sum::<Decimal>();
        }
        l.partner = partner;
        b.add(l)?;
    }
    lva_check(&mut b, cfg, st, &a.asset, m)?;
    check_signs(cfg, st, &b.values)?;
    let text = if a.text.is_empty() { format!("Acquisition {}", a.asset) } else { a.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, a.reference.clone(), None))
}

// ---------------------------------------------------------------- what leaves an asset

/// The part of an asset that leaves it in one area (retirement, transfer), with the
/// depreciation of the leaving part up to the event that is not yet posted (AST-048).
#[derive(Clone, Debug, Default)]
pub(crate) struct Out {
    pub area: String,
    pub cost: Decimal,
    /// Part of `cost` that comes from acquisitions of the current year (AST-052, 064).
    pub cost_cy: Decimal,
    pub grant: Decimal,
    pub reval: Decimal,
    /// Accumulated depreciation leaving (positive), incl. the catch-up.
    pub ordinary: Decimal,
    pub special: Decimal,
    pub unplanned: Decimal,
    /// Depreciation of the leaving part not yet posted (posted with the transaction).
    pub catch_o: Decimal,
    pub catch_s: Decimal,
    pub quantity: Decimal,
    /// Revaluation reserve leaving (positive = credit balance).
    pub reserve: Decimal,
    /// Deferred grant leaving (positive = credit balance).
    pub deferred: Decimal,
    pub member: bool,
}

impl Out {
    pub fn nbv(&self) -> Decimal {
        self.cost + self.grant + self.reval - self.ordinary - self.special - self.unplanned
    }
}

/// Share of an asset as a fraction (book acquisition value for amounts).
pub(crate) fn share_of(cfg: &Config, st: &State, asset: &str, s: Share) -> R<(Decimal, bool)> {
    let lead = &cfg.assets.leading_area;
    let t = totals(st, asset, lead, &[]);
    let f = match s {
        Share::Full => return Ok((Decimal::ONE, true)),
        Share::Percent(p) => p / Decimal::ONE_HUNDRED,
        Share::Amount(a) => {
            if t.apc() <= Decimal::ZERO {
                return fail(AssetError::NothingToRetire(asset.to_string()));
            }
            a / t.apc()
        }
        Share::Quantity(q) => {
            if t.quantity <= Decimal::ZERO {
                return fail(AssetError::NothingToRetire(asset.to_string()));
            }
            q / t.quantity
        }
    };
    if f <= Decimal::ZERO {
        return Err(Rejection::NotPositive("share"));
    }
    if f > Decimal::ONE {
        return fail(AssetError::ShareTooLarge);
    }
    Ok((f, f == Decimal::ONE))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn leaving(cfg: &Config, st: &State, asset: &str, m: &AssetMaster, aid: &str, f: Decimal, full: bool, vd: Date, doc_fy: i32) -> R<Out> {
    let ar = area(cfg, aid)?;
    let dp = dp_of(cfg, ar)?;
    let t = totals(st, asset, aid, &[]);
    let part = |x: Decimal| if full { x } else { round_to(x * f, dp) };
    let mut o = Out { area: aid.to_string(), ..Out::default() };
    o.cost = part(t.cost);
    o.grant = part(t.grant);
    o.reval = part(t.reval);
    o.quantity = part(t.quantity);
    o.reserve = part(-t.reserve);
    o.deferred = part(-t.deferred);
    let cy: Decimal = entries(st, asset)
        .iter()
        .filter(|e| e.value.area == aid && e.value.kind == Kind::Cost && e.value.column == Column::Acquisition && e.fiscal_year == doc_fy)
        .map(|e| e.value.amount)
        .sum();
    o.cost_cy = part(cy.max(Decimal::ZERO).min(t.cost.max(Decimal::ZERO)));
    if m.group.contains_key(aid) {
        o.member = true;
        return Ok(o);
    }
    let tm = terms(cfg, m, aid)?;
    let k = key(cfg, &tm.key)?;
    let r = calc::point(cfg, k.periods.retirement, vd.add_days(1))?;
    let sim = calc::simulate(cfg, st, asset, aid, &[], r, Exclude::default())?;
    let (target_o, target_s) = (sim.target_o(), sim.target_s());
    if ar.posting.depreciation() {
        o.catch_o = part(target_o + t.posted_o);
        o.catch_s = part(target_s + t.posted_s);
    }
    o.ordinary = part(sim.lump_o + target_o);
    o.special = part(sim.lump_s + target_s);
    o.unplanned = part(-t.unplanned);
    Ok(o)
}

/// Values and lines for the leaving part (sender side). Returns the lines' net amount of
/// the area (company currency).
#[allow(clippy::too_many_arguments)]
fn post_leaving(
    b: &mut Build,
    cfg: &Config,
    asset: &str,
    m: &AssetMaster,
    o: &Out,
    tid: &str,
    t: &TransactionType,
    vd: Date,
    cc: Option<String>,
) -> R<Decimal> {
    let aid = o.area.as_str();
    let ar = area(cfg, aid)?;
    let now = ar.posting.values_now();
    let mut sum = Decimal::ZERO;
    let cy_tid = t.current_year_type.clone().unwrap_or_else(|| tid.to_string());
    let cy_col = cfg.assets.transaction_types.get(&cy_tid).map_or(t.column, |x| x.column);
    let push = |b: &mut Build, kind: Kind, ttype: &str, column: Column, amount: Decimal, ledger: bool, quantity: Decimal| {
        if amount.is_zero() && quantity.is_zero() {
            return;
        }
        let mut v = AssetValue::new(asset, aid, ttype, kind, column, vd, amount);
        v.quantity = quantity;
        if ledger {
            v.ledger = amount;
        }
        b.values.push(v);
    };
    let prior = o.cost - o.cost_cy;
    push(b, Kind::Cost, tid, t.column, -prior, now, -o.quantity);
    push(b, Kind::Cost, &cy_tid, cy_col, -o.cost_cy, now, Decimal::ZERO);
    push(b, Kind::Grant, tid, t.column, -o.grant, now, Decimal::ZERO);
    push(b, Kind::Revaluation, tid, t.column, -o.reval, now, Decimal::ZERO);
    if !o.member {
        if !o.catch_o.is_zero() {
            let mut v = AssetValue::new(asset, aid, tid, Kind::Ordinary, Column::Depreciation, vd, -o.catch_o);
            v.expense = true;
            v.ledger = -o.catch_o;
            v.cost_center = cc.clone();
            b.values.push(v);
        }
        if !o.catch_s.is_zero() {
            let mut v = AssetValue::new(asset, aid, tid, Kind::Special, Column::Depreciation, vd, -o.catch_s);
            v.expense = true;
            v.ledger = -o.catch_s;
            v.cost_center = cc.clone();
            b.values.push(v);
        }
        push(b, Kind::Ordinary, tid, t.column, o.ordinary, now, Decimal::ZERO);
        push(b, Kind::Special, tid, t.column, o.special, now, Decimal::ZERO);
        push(b, Kind::Unplanned, tid, t.column, o.unplanned, now, Decimal::ZERO);
    }
    if ar.posting.depreciation() && !o.member {
        for (c, exp, acc) in [(o.catch_o, AssetKey::ExpOrdinary, AssetKey::AccOrdinary), (o.catch_s, AssetKey::ExpSpecial, AssetKey::AccSpecial)] {
            if c.is_zero() {
                continue;
            }
            let mut l = b.loc(LineRole::Asset, account(cfg, m, aid, exp)?, c, Some(asset));
            l.cost_center = cc.clone();
            b.add(l)?;
            let l = b.loc(LineRole::Asset, account(cfg, m, aid, acc)?, -c, Some(asset));
            b.add(l)?;
        }
    }
    if now {
        for (amount, k) in [
            (-o.cost, AssetKey::Cost),
            (-o.grant, AssetKey::Grant),
            (-o.reval, AssetKey::Revaluation),
            (o.ordinary, AssetKey::AccOrdinary),
            (o.special, AssetKey::AccSpecial),
            (o.unplanned, AssetKey::AccUnplanned),
        ] {
            if amount.is_zero() || (o.member && k != AssetKey::Cost) {
                continue;
            }
            let l = b.loc(LineRole::Asset, account(cfg, m, aid, k)?, amount, Some(asset));
            b.add(l)?;
            sum += amount;
        }
    }
    Ok(sum)
}

/// Values and lines for the arriving part (receiver side of a transfer or settlement).
#[allow(clippy::too_many_arguments)]
fn post_arriving(
    b: &mut Build,
    cfg: &Config,
    asset: &str,
    m: &AssetMaster,
    o: &Out,
    tid: &str,
    t: &TransactionType,
    vd: Date,
    orig: Option<Date>,
) -> R<Decimal> {
    let aid = o.area.as_str();
    let ar = area(cfg, aid)?;
    let now = ar.posting.values_now();
    let cy_tid = t.current_year_type.clone().unwrap_or_else(|| tid.to_string());
    let cy_col = cfg.assets.transaction_types.get(&cy_tid).map_or(t.column, |x| x.column);
    let prior = o.cost - o.cost_cy;
    let mut sum = Decimal::ZERO;
    for (kind, ttype, column, amount, qty) in [
        (Kind::Cost, tid.to_string(), t.column, prior, o.quantity),
        (Kind::Cost, cy_tid, cy_col, o.cost_cy, Decimal::ZERO),
        (Kind::Grant, tid.to_string(), t.column, o.grant, Decimal::ZERO),
        (Kind::Revaluation, tid.to_string(), t.column, o.reval, Decimal::ZERO),
        (Kind::Ordinary, tid.to_string(), t.column, -o.ordinary, Decimal::ZERO),
        (Kind::Special, tid.to_string(), t.column, -o.special, Decimal::ZERO),
        (Kind::Unplanned, tid.to_string(), t.column, -o.unplanned, Decimal::ZERO),
        (Kind::RevaluationReserve, tid.to_string(), Column::Statistical, -o.reserve, Decimal::ZERO),
        (Kind::GrantDeferred, tid.to_string(), Column::Statistical, -o.deferred, Decimal::ZERO),
    ] {
        if amount.is_zero() && qty.is_zero() {
            continue;
        }
        let mut v = AssetValue::new(asset, aid, &ttype, kind, column, vd, amount);
        v.quantity = qty;
        v.orig_date = orig;
        let posts = now && kind != Kind::RevaluationReserve;
        if posts {
            v.ledger = amount;
            let l = b.loc(LineRole::Asset, kind_account(cfg, m, aid, kind)?, amount, Some(asset));
            b.add(l)?;
            sum += amount;
        }
        b.values.push(v);
    }
    Ok(sum)
}

// ---------------------------------------------------------------- retirement

fn split(total: Decimal, weights: &[Decimal], dp: u32) -> Vec<Decimal> {
    let sum: Decimal = weights.iter().copied().sum();
    let mut out = Vec::with_capacity(weights.len());
    let mut given = Decimal::ZERO;
    for (i, w) in weights.iter().enumerate() {
        let x = if i + 1 == weights.len() {
            total - given
        } else if sum.is_zero() {
            Decimal::ZERO
        } else {
            round_to(total * *w / sum, dp)
        };
        given += x;
        out.push(x);
    }
    out
}

pub(crate) fn retirement(cfg: &Config, st: &State, r: &Retirement) -> R<Draft> {
    if r.items.is_empty() {
        return fail(AssetError::NothingToRetire(String::new()));
    }
    let doc_fy = year_open(cfg, r.date, false)?;
    let vd = r.value_date.unwrap_or(r.date);
    let (tid, t) = ttype(cfg, r.ttype.as_ref(), Category::Retirement, &[Category::Retirement])?;
    reason_check(cfg, t, &r.reason)?;
    let lead = cfg.assets.leading_area.clone();
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let revenue = match &r.proceeds {
        Proceeds::Scrap => Decimal::ZERO,
        Proceeds::Customer { amount, .. } | Proceeds::Clearing(amount) | Proceeds::Affiliated { amount, .. } => *amount,
    };
    if revenue < Decimal::ZERO {
        return Err(Rejection::NotPositive("revenue"));
    }
    // Leaving values of every item in every area.
    let mut items: Vec<(&RetireItem, &AssetMaster, Vec<Out>)> = Vec::new();
    for it in &r.items {
        let m = master(cfg, &it.asset)?;
        usable(cfg, st, &it.asset, m, false)?;
        let (f, full) = share_of(cfg, st, &it.asset, it.share)?;
        let mut outs = Vec::new();
        for (aid, _) in real_areas(cfg) {
            if !active(cfg, m, aid) || !type_area(t, aid) {
                continue;
            }
            outs.push(leaving(cfg, st, &it.asset, m, aid, f, full, vd, doc_fy)?);
        }
        if outs.iter().find(|o| o.area == lead).is_none_or(|o| o.cost.is_zero() && o.grant.is_zero()) {
            return fail(AssetError::NothingToRetire(it.asset.clone()));
        }
        items.push((it, m, outs));
    }
    // Revenue distribution over the assets (AST-054).
    let weights: Vec<Decimal> = items
        .iter()
        .map(|(_, _, outs)| {
            outs.iter().find(|o| o.area == lead).map_or(Decimal::ZERO, |o| match r.split {
                RevenueSplit::ByCost => o.cost,
                RevenueSplit::ByNetBookValue => o.nbv(),
            })
        })
        .collect();
    let shares = split(revenue, &weights, dl);
    // Partner side.
    let first_m = items.first().map(|(_, m, _)| *m).ok_or(Rejection::Internal("no item".into()))?;
    let mut partner: Option<String> = None;
    let sale_tax = super::sale_tax::wanted(cfg, r)?;
    let mut sold_tax = None;
    match &r.proceeds {
        Proceeds::Scrap => {}
        Proceeds::Customer { account: acc, partner: p, amount, tax } => {
            if engine::account(cfg, acc)?.kind != AccountKind::Customer {
                return Err(Rejection::WrongAccountKind { account: acc.clone(), expected: AccountKind::Customer });
            }
            let mut tax = tax.clone();
            if let Some(g) = &r.used_goods_gst {
                let parts: Vec<(String, Decimal)> = items
                    .iter()
                    .map(|(it, _, outs)| (it.asset.clone(), outs.iter().find(|o| o.area == lead).map_or(Decimal::ZERO, |o| o.cost)))
                    .collect();
                let c = super::gst::used_goods_tax(cfg, st, &parts, r.date, *amount, g.rate)?;
                tax.push(TaxLine { account: g.account.clone(), amount: c.payable, deductible: true });
            }
            let taxed = match &sale_tax {
                Some(t) => {
                    let mut x = super::sale_tax::compute(cfg, &b.rt, r.date, acc, p, *amount, t)?;
                    // Used capital goods by the tax module (AST-117): the reduced credit when
                    // it is higher than the tax by the code.
                    if t.used_goods {
                        let parts: Vec<(String, Decimal)> = items
                            .iter()
                            .map(|(it, _, outs)| (it.asset.clone(), outs.iter().find(|o| o.area == lead).map_or(Decimal::ZERO, |o| o.cost)))
                            .collect();
                        let c = super::gst::used_goods_tax(cfg, st, &parts, r.date, *amount, Decimal::ZERO)?;
                        super::sale_tax::raise_to(cfg, &b.rt, r.date, &mut x, c.credit_reduced)?;
                    }
                    Some(x)
                }
                None => None,
            };
            let tax_total: Decimal = tax.iter().map(|x| x.amount).sum::<Decimal>() + taxed.as_ref().map_or(Decimal::ZERO, |x| x.total);
            let mut l = b.loc(LineRole::Customer, acc.clone(), *amount + tax_total, None);
            l.partner = Some(p.clone());
            b.add(l)?;
            for x in &tax {
                let l = b.loc(LineRole::Entered, x.account.clone(), -x.amount, None);
                b.add(l)?;
            }
            if let Some(x) = taxed {
                b.lines.extend(x.lines);
                sold_tax = Some((x.items, x.data));
            }
            partner = Some(p.clone());
        }
        Proceeds::Clearing(amount) => {
            let l = b.loc(LineRole::Asset, account(cfg, first_m, &lead, AssetKey::RetirementClearing)?, *amount, None);
            b.add(l)?;
        }
        Proceeds::Affiliated { company, amount } => {
            let mut l = b.loc(LineRole::Asset, account(cfg, first_m, &lead, AssetKey::Intercompany)?, *amount, None);
            l.partner = Some(company.clone());
            b.add(l)?;
            partner = Some(company.clone());
        }
    }
    if r.used_goods_gst.is_some() && !matches!(r.proceeds, Proceeds::Customer { .. }) {
        return fail(AssetError::Other("GST on used capital goods needs a sale to a customer".into()));
    }
    let affiliated = matches!(r.proceeds, Proceeds::Affiliated { .. });
    for ((it, m, outs), rev) in items.iter().zip(shares) {
        let cc = calc::cost_center(m, vd);
        for o in outs {
            let aid = o.area.as_str();
            let ar = area(cfg, aid)?;
            let sum = post_leaving(&mut b, cfg, &it.asset, m, o, &tid, t, vd, cc.clone())?;
            let nbv = o.nbv();
            let gain = rev - nbv;
            let mut g = AssetValue::new(&it.asset, aid, &tid, Kind::GainLoss, Column::GainLoss, vd, if o.member { Decimal::ZERO } else { gain });
            g.partner = partner.clone();
            if !g.amount.is_zero() {
                b.values.push(g);
            }
            if !rev.is_zero() {
                b.values.push(AssetValue::new(&it.asset, aid, &tid, Kind::Proceeds, Column::Statistical, vd, rev));
            }
            if !ar.posting.values_now() || o.member {
                continue;
            }
            if *aid == lead {
                if ar.nbv_at_retirement {
                    let rk = if affiliated { AssetKey::SaleRevenueAffiliated } else { AssetKey::SaleRevenue };
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, rk)?, -rev, Some(&it.asset));
                    b.add(l)?;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::NbvRetired)?, nbv, Some(&it.asset));
                    b.add(l)?;
                } else if gain > Decimal::ZERO {
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::Gain)?, -gain, Some(&it.asset));
                    b.add(l)?;
                } else if gain < Decimal::ZERO {
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::Loss)?, -gain, Some(&it.asset));
                    b.add(l)?;
                }
            } else {
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AreaOffset)?, -sum, Some(&it.asset));
                b.add(l)?;
            }
            // Revaluation reserve of the asset goes to retained earnings (Ind AS 16 ¶41); the
            // deferred grant left is released to income.
            if !o.reserve.is_zero() {
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::RevaluationReserve)?, o.reserve, Some(&it.asset));
                b.add(l)?;
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::RetainedEarnings)?, -o.reserve, Some(&it.asset));
                b.add(l)?;
                let mut v = AssetValue::new(&it.asset, aid, &tid, Kind::RevaluationReserve, Column::Statistical, vd, o.reserve);
                v.ledger = o.reserve;
                b.values.push(v);
            }
            if !o.deferred.is_zero() {
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::GrantDeferred)?, o.deferred, Some(&it.asset));
                b.add(l)?;
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::GrantIncome)?, -o.deferred, Some(&it.asset));
                b.add(l)?;
                let mut v = AssetValue::new(&it.asset, aid, &tid, Kind::GrantDeferred, Column::Statistical, vd, o.deferred);
                v.ledger = o.deferred;
                b.values.push(v);
            }
        }
    }
    check_signs(cfg, st, &b.values)?;
    let text = if r.text.is_empty() {
        format!("Retirement {}", r.items.iter().map(|i| i.asset.as_str()).collect::<Vec<_>>().join(", "))
    } else {
        r.text.clone()
    };
    let mut d = b.draft(&cfg.assets.doc_type, text, None, None);
    if let Some((items, data)) = sold_tax {
        super::sale_tax::attach(&mut d, items, data);
    }
    Ok(d)
}

/// Costs or revenue after retirement go to the asset's loss or gain (AST-032).
pub(crate) fn after_retirement(cfg: &Config, st: &State, r: &AfterRetirement) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    year_open(cfg, r.date, false)?;
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let cat = if r.revenue { Category::SubsequentRevenue } else { Category::RetirementCosts };
    let (tid, _) = ttype(cfg, None, cat, &[cat])?;
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let signed = if r.revenue { r.amount } else { -r.amount };
    let (k, _) = if r.revenue { (AssetKey::Gain, ()) } else { (AssetKey::Loss, ()) };
    let acc = engine::account(cfg, &r.offset_account)?;
    let role = match acc.kind {
        AccountKind::Customer => LineRole::Customer,
        AccountKind::Vendor => LineRole::Vendor,
        AccountKind::Gl => LineRole::Entered,
    };
    let mut l = b.loc(role, r.offset_account.clone(), signed, None);
    l.partner = r.partner.clone();
    b.add(l)?;
    let l = b.loc(LineRole::Asset, account(cfg, m, &lead, k)?, -signed, Some(&r.asset));
    b.add(l)?;
    let _ = st;
    b.values.push(AssetValue::new(&r.asset, &lead, &tid, Kind::GainLoss, Column::GainLoss, r.date, signed));
    let text = if r.text.is_empty() { format!("After retirement {}", r.asset) } else { r.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, None, None))
}

// ---------------------------------------------------------------- transfer

pub(crate) fn transfer(cfg: &Config, st: &State, r: &Transfer) -> R<Draft> {
    if r.from == r.to {
        return fail(AssetError::Other("transfer to the same asset".into()));
    }
    let mf = master(cfg, &r.from)?;
    let mt = master(cfg, &r.to)?;
    usable(cfg, st, &r.from, mf, false)?;
    usable(cfg, st, &r.to, mt, true)?;
    let doc_fy = year_open(cfg, r.date, false)?;
    let vd = r.value_date.unwrap_or(r.date);
    let (tid, t) = ttype(cfg, r.ttype.as_ref(), Category::TransferOut, &[Category::TransferOut])?;
    reason_check(cfg, t, &r.reason)?;
    let in_id =
        cfg.assets.default_types.get(&Category::TransferIn).cloned().ok_or_else(|| Rejection::Asset(AssetError::UnknownType("TransferIn".into())))?;
    let (tin_id, tin) = ttype(cfg, Some(&in_id), Category::TransferIn, &[Category::TransferIn])?;
    let (f, full) = share_of(cfg, st, &r.from, r.share)?;
    let orig = orig_date(st, &r.from, mf);
    let cc = calc::cost_center(mf, vd);
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let mut any = false;
    for (aid, _) in real_areas(cfg) {
        if r.area.as_ref().is_some_and(|x| x != aid) || !active(cfg, mf, aid) || !type_area(t, aid) {
            continue;
        }
        if !active(cfg, mt, aid) {
            return fail(AssetError::NoTerms { asset: r.to.clone(), area: aid.clone() });
        }
        let o = leaving(cfg, st, &r.from, mf, aid, f, full, vd, doc_fy)?;
        if o.cost.is_zero() && o.grant.is_zero() && o.ordinary.is_zero() {
            continue;
        }
        any = true;
        let ar = area(cfg, aid)?;
        let mut s_out = post_leaving(&mut b, cfg, &r.from, mf, &o, &tid, t, vd, cc.clone())?;
        // Reserve and deferred grant move with the asset.
        for (kind, x) in [(Kind::RevaluationReserve, o.reserve), (Kind::GrantDeferred, o.deferred)] {
            if !x.is_zero() {
                let mut v = AssetValue::new(&r.from, aid, &tid, kind, Column::Statistical, vd, x);
                if ar.posting.values_now() && kind == Kind::GrantDeferred {
                    v.ledger = x;
                    let l = b.loc(LineRole::Asset, kind_account(cfg, mf, aid, kind)?, x, Some(&r.from));
                    b.add(l)?;
                    // The receiver's line is in `s_in`, so the sender's belongs in `s_out` (#165).
                    s_out += x;
                }
                b.values.push(v);
            }
        }
        let s_in = post_arriving(&mut b, cfg, &r.to, mt, &o, &tin_id, tin, vd, orig)?;
        if *aid != cfg.assets.leading_area && ar.posting.values_now() && !(s_out + s_in).is_zero() {
            let l = b.loc(LineRole::Asset, account(cfg, mf, aid, AssetKey::AreaOffset)?, -(s_out + s_in), None);
            b.add(l)?;
        }
    }
    if !any {
        return fail(AssetError::NothingToRetire(r.from.clone()));
    }
    b.net();
    check_signs(cfg, st, &b.values)?;
    let text = if r.text.is_empty() { format!("Transfer {} to {}", r.from, r.to) } else { r.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, None, None))
}

// ---------------------------------------------------------------- value changes

pub(crate) fn value_change(cfg: &Config, st: &State, r: &ValueChange) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    usable(cfg, st, &r.asset, m, false)?;
    year_open(cfg, r.date, false)?;
    let vd = r.value_date.unwrap_or(r.date);
    let cat = match r.kind {
        ChangeKind::Unplanned => Category::Unplanned,
        ChangeKind::WriteUp => Category::WriteUp,
        ChangeKind::Revaluation => Category::Revaluation,
        ChangeKind::Manual => Category::ManualDepreciation,
        ChangeKind::Adjustment(_) => Category::Adjustment,
    };
    let (tid, t) = ttype(cfg, r.ttype.as_ref(), cat, &[cat])?;
    reason_check(cfg, t, &r.reason)?;
    if r.amount.is_zero() || (r.amount < Decimal::ZERO && !matches!(r.kind, ChangeKind::Revaluation | ChangeKind::Adjustment(_))) {
        return Err(Rejection::NotPositive("amount"));
    }
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let areas: Vec<String> = real_areas(cfg)
        .into_iter()
        .map(|(a, _)| a.clone())
        .filter(|a| active(cfg, m, a) && type_area(t, a) && (r.areas.is_empty() || r.areas.contains(a)))
        .collect();
    if areas.is_empty() {
        return fail(AssetError::TypeNotAllowed { ttype: tid, reason: "no area of the type is managed for the asset" });
    }
    for aid in &areas {
        let ar = area(cfg, aid)?;
        let dp = dp_of(cfg, ar)?;
        let x = in_area(cfg, ar, r.amount, vd)?;
        let now = ar.posting.values_now();
        let tot = totals(st, &r.asset, aid, &b.values);
        match &r.kind {
            ChangeKind::Unplanned => {
                // Entered in the register; the ledger gets it from the next run (AST-069, 102).
                b.values.push(AssetValue::new(&r.asset, aid, &tid, Kind::Unplanned, Column::Depreciation, vd, -x));
            }
            ChangeKind::Manual => {
                b.values.push(AssetValue::new(&r.asset, aid, &tid, Kind::Manual, Column::Depreciation, vd, -x));
            }
            ChangeKind::WriteUp => {
                let tm = terms(cfg, m, aid)?;
                let k = key(cfg, &tm.key)?;
                let pt = calc::point(cfg, Timing::ProRata, vd.add_days(1))?;
                // Unplanned depreciation of the write-up's own day counts only when the company
                // says so (AST-068, decision 26).
                let through = cfg.assets.write_up_cap_same_day.unwrap_or(true);
                let with = calc::simulate(cfg, st, &r.asset, aid, &[], pt, Exclude { through, ..Exclude::default() })?;
                let without = calc::simulate(cfg, st, &r.asset, aid, &[], pt, Exclude { unplanned: true, revaluation: false, through })?;
                let _ = k;
                let max = (without.nbv() - with.nbv()).max(Decimal::ZERO);
                if x > max {
                    return fail(AssetError::WriteUpCap { asset: r.asset.clone(), area: aid.clone(), max: round_to(max, dp) });
                }
                let mut v = AssetValue::new(&r.asset, aid, &tid, Kind::WriteUp, Column::WriteUp, vd, x);
                if now {
                    v.ledger = x;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AccUnplanned)?, x, Some(&r.asset));
                    b.add(l)?;
                    let k2 = if *aid == lead { AssetKey::WriteUpRevenue } else { AssetKey::AreaOffset };
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, k2)?, -x, Some(&r.asset));
                    b.add(l)?;
                }
                b.values.push(v);
            }
            ChangeKind::Revaluation => {
                // Ind AS 16 ¶39-40: an increase first reverses losses taken to profit and loss,
                // the rest goes to the reserve; a decrease first uses the reserve.
                let mut v = AssetValue::new(&r.asset, aid, &tid, Kind::Revaluation, Column::Revaluation, vd, x);
                let (to_pl, to_reserve) = if x > Decimal::ZERO {
                    let back = x.min(tot.reval_pl.max(Decimal::ZERO));
                    (-back, x - back)
                } else {
                    let d = -x;
                    let from_reserve = d.min((-tot.reserve).max(Decimal::ZERO));
                    (d - from_reserve, -from_reserve)
                };
                if now {
                    v.ledger = x;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::Revaluation)?, x, Some(&r.asset));
                    b.add(l)?;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::RevaluationReserve)?, -to_reserve, Some(&r.asset));
                    b.add(l)?;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::RevaluationLoss)?, to_pl, Some(&r.asset));
                    b.add(l)?;
                }
                b.values.push(v);
                if !to_reserve.is_zero() {
                    let mut v = AssetValue::new(&r.asset, aid, &tid, Kind::RevaluationReserve, Column::Statistical, vd, -to_reserve);
                    if now {
                        v.ledger = -to_reserve;
                    }
                    b.values.push(v);
                }
                if !to_pl.is_zero() {
                    b.values.push(AssetValue::new(&r.asset, aid, &tid, Kind::RevaluationPl, Column::Statistical, vd, to_pl));
                }
            }
            ChangeKind::Adjustment(kind) => {
                let mut v = AssetValue::new(&r.asset, aid, &tid, *kind, t.column, vd, x);
                if now {
                    let off = r
                        .offset_account
                        .clone()
                        .ok_or_else(|| Rejection::Asset(AssetError::Other(format!("area {aid} posts: an offset account is needed"))))?;
                    v.ledger = x;
                    let l = b.loc(LineRole::Asset, kind_account(cfg, m, aid, *kind)?, x, Some(&r.asset));
                    b.add(l)?;
                    let l = b.loc(LineRole::Entered, off, -x, None);
                    b.add(l)?;
                }
                b.values.push(v);
            }
        }
    }
    check_signs(cfg, st, &b.values)?;
    let text = if r.text.is_empty() { format!("{:?} {}", r.kind, r.asset) } else { r.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, None, None))
}

// ---------------------------------------------------------------- grants

pub(crate) fn grant(cfg: &Config, st: &State, g: &Grant) -> R<Draft> {
    let m = master(cfg, &g.asset)?;
    usable(cfg, st, &g.asset, m, false)?;
    year_open(cfg, g.date, false)?;
    if g.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let vd = g.value_date.unwrap_or(g.date);
    let (tid, t) = ttype(cfg, None, Category::Grant, &[Category::Grant])?;
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, g.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let sign = if g.repayment { -Decimal::ONE } else { Decimal::ONE };
    let mut lead_posted = false;
    for (aid, ar) in real_areas(cfg) {
        if !active(cfg, m, aid) || !type_area(t, aid) {
            continue;
        }
        let now = ar.posting.values_now();
        let x = in_area(cfg, ar, g.amount, vd)?;
        let mut sum = Decimal::ZERO;
        match ar.grant_method {
            GrantMethod::ReduceCost => {
                let mut v = AssetValue::new(&g.asset, aid, &tid, Kind::Grant, Column::Grant, vd, -x * sign);
                if now {
                    v.ledger = v.amount;
                    let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::Grant)?, v.amount, Some(&g.asset));
                    sum += v.amount;
                    b.add(l)?;
                }
                b.values.push(v);
            }
            GrantMethod::DeferredIncome => {
                if g.repayment {
                    // Ind AS 20 ¶32: against the unamortised deferred income first, the rest
                    // to profit and loss.
                    let left = (-totals(st, &g.asset, aid, &[]).deferred).max(Decimal::ZERO);
                    let from_def = x.min(left);
                    let excess = x - from_def;
                    let mut v = AssetValue::new(&g.asset, aid, &tid, Kind::GrantDeferred, Column::Statistical, vd, from_def);
                    if now {
                        v.ledger = from_def;
                        let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::GrantDeferred)?, from_def, Some(&g.asset));
                        b.add(l)?;
                        let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::GrantIncome)?, excess, Some(&g.asset));
                        b.add(l)?;
                        sum += x;
                    }
                    b.values.push(v);
                } else {
                    let mut v = AssetValue::new(&g.asset, aid, &tid, Kind::GrantDeferred, Column::Statistical, vd, -x);
                    if now {
                        v.ledger = -x;
                        let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::GrantDeferred)?, -x, Some(&g.asset));
                        b.add(l)?;
                        sum -= x;
                    }
                    b.values.push(v);
                }
            }
        }
        if now {
            if *aid == lead {
                lead_posted = true;
            } else {
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AreaOffset)?, -sum, Some(&g.asset));
                b.add(l)?;
            }
        }
    }
    if lead_posted {
        let acc = engine::account(cfg, &g.offset_account)?;
        if acc.automatic_only {
            return Err(Rejection::AutomaticOnly(g.offset_account.clone()));
        }
        let l = b.loc(LineRole::Entered, g.offset_account.clone(), g.amount * sign, None);
        b.add(l)?;
    }
    check_signs(cfg, st, &b.values)?;
    let text = if g.text.is_empty() { format!("Grant {}", g.asset) } else { g.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, None, None))
}

// ---------------------------------------------------------------- down payments

/// Down payment on an asset (capital advance, Schedule III) through the special-ledger
/// framework: the vendor line goes to the special reconciliation account of the
/// down-payment indicator, which must be the asset's down-payment account, as an open
/// special-ledger item with the asset on it; the register takes the value in every area.
/// Clearing transfers the used advances to the vendor's normal account against the final
/// invoice (framework down-payment clearing, tax on the advance reversed) and takes the down
/// payment out of the register (the invoice itself is the acquisition).
pub(crate) fn down_payment(cfg: &Config, st: &State, r: &DownPayment) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    usable(cfg, st, &r.asset, m, !r.clear)?;
    year_open(cfg, r.date, false)?;
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    if engine::account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    let (tid, t) = ttype(cfg, None, Category::DownPayment, &[Category::DownPayment])?;
    let lead = cfg.assets.leading_area.clone();
    let ind = r.indicator.clone().unwrap_or_else(|| cfg.assets.down_payment_indicator.clone());
    if ind.is_empty() {
        return fail(AssetError::Other("no down-payment indicator for assets".into()));
    }
    let special = crate::items::special_account(cfg, AccountKind::Vendor, &ind, &r.vendor_account)?;
    if crate::items::ledger_or_refuse(cfg, AccountKind::Vendor, &ind)?.class != crate::items::SpecialClass::DownPayment {
        return Err(Rejection::SpecialNotAllowed { indicator: ind, reason: "not a down-payment indicator" });
    }
    if special != account(cfg, m, &lead, AssetKey::DownPayment)? {
        return fail(AssetError::Other(format!("special account {special} of indicator {ind} is not the asset's down-payment account")));
    }
    let local = cfg.local_currency.clone();
    let doc_type = cfg.assets.doc_type.clone();
    let mut d = if r.clear {
        let open = totals(st, &r.asset, &lead, &[]).down_payment;
        if r.amount > open {
            return fail(AssetError::DownPaymentExceeded { open, requested: r.amount });
        }
        let invoice = r.invoice.clone().ok_or_else(|| Rejection::Asset(AssetError::Other("down-payment clearing needs the final invoice".into())))?;
        let candidates: Vec<ItemRef> = if r.advances.is_empty() {
            let mut v: Vec<(Date, ItemRef)> = st
                .open
                .iter()
                .filter_map(|it| {
                    let (doc, l) = crate::terms::item_line(st, it).ok()?;
                    let mine = l.account == special
                        && l.special.as_deref() == Some(ind.as_str())
                        && l.partner.as_deref() == Some(r.vendor.as_str())
                        && l.asset.as_deref() == Some(r.asset.as_str());
                    mine.then(|| (doc.date, it.clone()))
                })
                .collect();
            v.sort();
            v.into_iter().map(|(_, it)| it).collect()
        } else {
            r.advances.clone()
        };
        let mut rest = r.amount;
        let mut advances = Vec::new();
        for it in candidates {
            if rest.is_zero() {
                break;
            }
            let (_, l) = crate::special::open_item(st, &it)?;
            if l.asset.as_deref() != Some(r.asset.as_str()) {
                return Err(Rejection::ItemMismatch { item: it, reason: "down payment for another asset" });
            }
            let use_ = rest.min(l.doc.abs());
            rest -= use_;
            advances.push((it, Some(use_)));
        }
        if !rest.is_zero() {
            return fail(AssetError::DownPaymentExceeded { open: r.amount - rest, requested: r.amount });
        }
        let c = crate::special::DownPaymentClearing {
            date: r.date,
            doc_type: doc_type.clone(),
            account: r.vendor_account.clone(),
            partner: r.vendor.clone(),
            invoice,
            advances,
            text: r.text.clone(),
        };
        crate::special::down_payment_clearing(cfg, st, &c)?
    } else {
        let p = crate::special::DownPayment {
            date: r.date,
            doc_type: doc_type.clone(),
            currency: local.clone(),
            account: r.vendor_account.clone(),
            partner: r.vendor.clone(),
            indicator: Some(ind.clone()),
            amount: r.amount,
            bank: r.bank_account.clone(),
            request: r.request.clone(),
            tax: r.tax.clone(),
            rate: None,
            text: r.text.clone(),
            reference: None,
        };
        crate::special::down_payment(cfg, st, &p)?
    };
    for l in d.lines.iter_mut().filter(|l| l.account == special) {
        l.asset = Some(r.asset.clone());
    }
    // The special-account lines carry the leading area; other areas that post in real time
    // post against their own offset account; the rest are register values only.
    let x = if r.clear { -r.amount } else { r.amount };
    let mut b = Build::new(cfg, r.date, &local, &doc_type)?;
    for (aid, ar) in real_areas(cfg) {
        if !active(cfg, m, aid) || !type_area(t, aid) {
            continue;
        }
        let cur = ar.currency.as_deref().unwrap_or(&local);
        let ax = round_to(translate_rt(cfg, &cfg.rate_type, x, &local, cur, r.date)?, dp_of(cfg, ar)?);
        let mut v = AssetValue::new(&r.asset, aid, &tid, Kind::DownPayment, Column::DownPayment, r.date, ax);
        v.partner = Some(r.vendor.clone());
        if *aid == lead {
            v.ledger = x;
        } else if ar.posting.values_now() {
            v.ledger = x;
            let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::DownPayment)?, x, Some(&r.asset));
            b.add(l)?;
            let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AreaOffset)?, -x, Some(&r.asset));
            b.add(l)?;
        }
        b.values.push(v);
    }
    check_signs(cfg, st, &b.values)?;
    d.lines.extend(b.lines);
    d.assets = Some(AssetPosting { values: b.values, run: None, grir: Vec::new() });
    if r.text.is_empty() {
        d.text = format!("Down payment {} {}", if r.clear { "clearing" } else { "for" }, r.asset);
    }
    Ok(d)
}

// ---------------------------------------------------------------- construction in progress

pub(crate) fn settlement(cfg: &Config, st: &State, r: &Settlement) -> R<Draft> {
    let m = master(cfg, &r.cwip)?;
    usable(cfg, st, &r.cwip, m, false)?;
    year_open(cfg, r.date, false)?;
    let vd = r.value_date.unwrap_or(r.date);
    let (tid, t) = ttype(cfg, None, Category::Settlement, &[Category::Settlement])?;
    let (tin_id, tin) = ttype(cfg, None, Category::SettlementIn, &[Category::SettlementIn])?;
    if r.rules.is_empty() {
        return fail(AssetError::Other("no settlement rule".into()));
    }
    let pct_sum: Decimal = r.rules.iter().filter_map(|x| x.pct).sum();
    if pct_sum > Decimal::ONE_HUNDRED {
        return fail(AssetError::Other("percentages above 100".into()));
    }
    for x in &r.rules {
        if let Receiver::Asset(a) = &x.receiver {
            if *a == r.cwip {
                return fail(AssetError::Other("settlement to itself".into()));
            }
            usable(cfg, st, a, master(cfg, a)?, true)?;
        }
    }
    let lead = cfg.assets.leading_area.clone();
    // Open line items: values of the CWIP asset that are not themselves settlements, grouped by
    // document and kind across areas.
    let es = entries(st, &r.cwip);
    let settled = |it: &ItemRef| -> Decimal { es.iter().filter(|e| e.value.settles.as_ref() == Some(it)).map(|e| e.value.amount).sum() };
    let mut groups: BTreeMap<(String, Kind), Vec<(&Entry, Decimal)>> = BTreeMap::new();
    for e in es {
        let v = &e.value;
        if v.settles.is_some() || !matches!(v.kind, Kind::Cost | Kind::DownPayment) {
            continue;
        }
        let d = st.documents.get(&e.document);
        if st.reversed.contains(&e.document) || d.is_some_and(|d| d.reverses.is_some()) {
            continue;
        }
        let open = v.amount + settled(&e.item());
        if open.is_zero() {
            continue;
        }
        groups.entry((e.document.clone(), v.kind)).or_default().push((e, open));
    }
    if !r.lines.is_empty() {
        groups.retain(|_, list| list.iter().any(|(e, _)| r.lines.contains(&e.item())));
    }
    if groups.is_empty() {
        return fail(AssetError::NoOpenLines(r.cwip.clone()));
    }
    let lead_total: Decimal = groups.values().flatten().filter(|(e, _)| e.value.area == lead).map(|(_, o)| *o).sum();
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    for list in groups.values() {
        for (e, open) in list {
            let aid = e.value.area.as_str();
            let ar = area(cfg, aid)?;
            let dp = dp_of(cfg, ar)?;
            let now = ar.posting.values_now();
            let l_amt = *open;
            // Distribution: amounts (share of the total), percentages, equivalence numbers.
            let mut parts: Vec<Decimal> = r
                .rules
                .iter()
                .map(|x| {
                    let by_amount = match (x.amount, lead_total.is_zero()) {
                        (Some(a), false) => a * l_amt / lead_total,
                        _ => Decimal::ZERO,
                    };
                    let by_pct = x.pct.map_or(Decimal::ZERO, |p| l_amt * p / Decimal::ONE_HUNDRED);
                    round_to(by_amount + by_pct, dp)
                })
                .collect();
            let rest = l_amt - parts.iter().copied().sum::<Decimal>();
            let eq_sum: Decimal = r.rules.iter().filter_map(|x| x.equivalence).sum();
            if eq_sum > Decimal::ZERO {
                let weights: Vec<Decimal> = r.rules.iter().map(|x| x.equivalence.unwrap_or_default()).collect();
                let idx: Vec<usize> = (0..weights.len()).filter(|i| weights.get(*i).is_some_and(|w| !w.is_zero())).collect();
                let sub: Vec<Decimal> = idx.iter().filter_map(|i| weights.get(*i).copied()).collect();
                for (i, x) in idx.iter().zip(split(rest, &sub, dp)) {
                    if let Some(p) = parts.get_mut(*i) {
                        *p += x;
                    }
                }
            } else if !rest.is_zero() {
                let full = pct_sum == Decimal::ONE_HUNDRED || r.rules.iter().any(|x| x.amount.is_some());
                if !full || rest.abs() > Decimal::from(r.rules.len()) * engine::minor(dp) {
                    return fail(AssetError::NotFullyDistributed { line: e.item(), rest });
                }
                if let Some(p) = parts.iter_mut().rev().find(|p| !p.is_zero()) {
                    *p += rest;
                }
            }
            let mut v = AssetValue::new(&r.cwip, aid, &tid, e.value.kind, t.column, vd, -l_amt);
            v.settles = Some(e.item());
            let mut sum = Decimal::ZERO;
            if now {
                v.ledger = -l_amt;
                let l = b.loc(LineRole::Asset, kind_account(cfg, m, aid, e.value.kind)?, -l_amt, Some(&r.cwip));
                b.add(l)?;
                sum -= l_amt;
            }
            b.values.push(v);
            for (rule, part) in r.rules.iter().zip(parts) {
                if part.is_zero() {
                    continue;
                }
                match &rule.receiver {
                    Receiver::Asset(a) => {
                        let ma = master(cfg, a)?;
                        if !active(cfg, ma, aid) {
                            continue;
                        }
                        let mut v = AssetValue::new(a, aid, &tin_id, e.value.kind, tin.column, vd, part);
                        if now {
                            v.ledger = part;
                            let l = b.loc(LineRole::Asset, kind_account(cfg, ma, aid, e.value.kind)?, part, Some(a));
                            b.add(l)?;
                            sum += part;
                        }
                        b.values.push(v);
                    }
                    Receiver::CostCenter { account: acc, cost_center } => {
                        if now && *aid == lead {
                            let mut l = b.loc(LineRole::Entered, acc.clone(), part, None);
                            l.cost_center = Some(cost_center.clone());
                            b.add(l)?;
                            sum += part;
                        }
                    }
                    Receiver::Account(acc) => {
                        if now && *aid == lead {
                            let l = b.loc(LineRole::Entered, acc.clone(), part, None);
                            b.add(l)?;
                            sum += part;
                        }
                    }
                }
            }
            if now && *aid != lead && !sum.is_zero() {
                let l = b.loc(LineRole::Asset, account(cfg, m, aid, AssetKey::AreaOffset)?, -sum, None);
                b.add(l)?;
            }
        }
    }
    b.net();
    check_signs(cfg, st, &b.values)?;
    let text = if r.text.is_empty() { format!("Settlement of {}", r.cwip) } else { r.text.clone() };
    Ok(b.draft(&cfg.assets.doc_type, text, None, None))
}

// ---------------------------------------------------------------- purchase orders

pub(crate) fn goods_receipt(cfg: &Config, st: &State, r: &AssetGoodsReceipt) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    usable(cfg, st, &r.asset, m, true)?;
    let doc_fy = year_open(cfg, r.date, false)?;
    if r.quantity <= Decimal::ZERO || r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity and amount"));
    }
    if let Some(g) = st.asset_grir.get(&r.po) {
        if g.asset != r.asset {
            return Err(Rejection::PurchaseOrderMismatch { po: r.po.clone(), reason: "asset differs from earlier receipts" });
        }
    }
    let (tid, t) = ttype(cfg, None, Category::Acquisition, &ACQ)?;
    year_rule(&tid, t, doc_fy, doc_fy)?;
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &r.currency, &cfg.assets.doc_type)?;
    let local = translate_rt(cfg, &b.rt, r.amount, &r.currency, &cfg.local_currency, r.date)?;
    let amounts = area_amounts(cfg, m, &tid, t, local, r.date, &BTreeMap::new())?;
    for (aid, amt) in amounts {
        let ar = area(cfg, &aid)?;
        let mut v = AssetValue::new(&r.asset, &aid, &tid, Kind::Cost, t.column, r.date, round_to(amt, dp_of(cfg, ar)?));
        v.quantity = r.quantity;
        if ar.posting.values_now() {
            v.ledger = v.amount;
            if aid == lead {
                let mut l = b.docl(LineRole::Asset, account(cfg, m, &aid, AssetKey::Cost)?, r.amount, Some(&r.asset))?;
                l.local = local;
                b.add(l)?;
                let mut l = b.docl(LineRole::Asset, account(cfg, m, &aid, AssetKey::GrIr)?, -r.amount, Some(&r.asset))?;
                l.local = -local;
                l.po = Some(r.po.clone());
                b.add(l)?;
            } else {
                let l = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::Cost)?, v.amount, Some(&r.asset));
                b.add(l)?;
                let l = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::AreaOffset)?, -v.amount, Some(&r.asset));
                b.add(l)?;
            }
        }
        b.values.push(v);
    }
    b.grir.push(AssetGrir { po: r.po.clone(), asset: r.asset.clone(), quantity: r.quantity, local });
    check_signs(cfg, st, &b.values)?;
    Ok(b.draft(&cfg.assets.doc_type, format!("Goods receipt {} for {}", r.po, r.asset), None, None))
}

/// Invoice for an asset purchase order: clears GR/IR at receipt value, the difference goes to
/// the asset (AST-023); without a valuated receipt the invoice posts the asset (AST-024).
pub(crate) fn invoice(cfg: &Config, st: &State, r: &AssetInvoice) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    if r.quantity <= Decimal::ZERO || r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity and amount"));
    }
    if !r.valuated_receipt {
        return acquisition(
            cfg,
            st,
            &Acquisition {
                asset: r.asset.clone(),
                date: r.date,
                value_date: None,
                ttype: None,
                currency: r.currency.clone(),
                amount: r.amount,
                offset: Offset::Vendor { account: r.vendor_account.clone(), partner: r.vendor.clone() },
                quantity: Some(r.quantity),
                area_amounts: BTreeMap::new(),
                accumulated: None,
                orig_date: None,
                tax: r.tax.clone(),
                reason: None,
                reference: r.reference.clone(),
                text: format!("Invoice {} for {}", r.po, r.asset),
            },
        );
    }
    usable(cfg, st, &r.asset, m, false)?;
    let doc_fy = year_open(cfg, r.date, false)?;
    let open = st.asset_grir.get(&r.po).ok_or_else(|| Rejection::Asset(AssetError::NoReceipt(r.po.clone())))?;
    if open.asset != r.asset {
        return Err(Rejection::PurchaseOrderMismatch { po: r.po.clone(), reason: "asset differs from the receipt" });
    }
    if r.quantity > open.quantity {
        return fail(AssetError::ReceiptExceeded { po: r.po.clone(), open: open.quantity, requested: r.quantity });
    }
    if engine::account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let cleared = if r.quantity == open.quantity { open.local } else { round_to(open.local * r.quantity / open.quantity, dl) };
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &r.currency, &cfg.assets.doc_type)?;
    let local = translate_rt(cfg, &b.rt, r.amount, &r.currency, &cfg.local_currency, r.date)?;
    let diff = local - cleared;
    let tax_total: Decimal = r.tax.iter().map(|x| x.amount).sum();
    let nd: Decimal = r.tax.iter().filter(|x| !x.deductible).map(|x| x.amount).sum();
    let nd_local = translate_rt(cfg, &b.rt, nd, &r.currency, &cfg.local_currency, r.date)?;
    let mut l = b.loc(LineRole::Asset, account(cfg, m, &lead, AssetKey::GrIr)?, cleared, Some(&r.asset));
    l.po = Some(r.po.clone());
    if r.currency != cfg.local_currency {
        // Foreign currency: the GR/IR line carries the document amount less the difference.
        l.doc = translate_rt(cfg, &b.rt, cleared, &cfg.local_currency, &r.currency, r.date)?;
    }
    let grir_doc = l.doc;
    b.add(l)?;
    let to_asset = diff + nd_local;
    if !to_asset.is_zero() {
        let (tid, t) = ttype(cfg, None, Category::Acquisition, &ACQ)?;
        year_rule(&tid, t, doc_fy, doc_fy)?;
        let amounts = area_amounts(cfg, m, &tid, t, to_asset, r.date, &BTreeMap::new())?;
        for (aid, amt) in amounts {
            let ar = area(cfg, &aid)?;
            let mut v = AssetValue::new(&r.asset, &aid, &tid, Kind::Cost, t.column, r.date, round_to(amt, dp_of(cfg, ar)?));
            if ar.posting.values_now() {
                v.ledger = v.amount;
                let mut l = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::Cost)?, v.amount, Some(&r.asset));
                if aid == lead {
                    l.doc = r.amount + nd - grir_doc;
                }
                b.add(l)?;
                if aid != lead {
                    let l = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::AreaOffset)?, -v.amount, Some(&r.asset));
                    b.add(l)?;
                }
            }
            b.values.push(v);
        }
    }
    for x in r.tax.iter().filter(|x| x.deductible) {
        let l = b.docl(LineRole::Entered, x.account.clone(), x.amount, Some(&r.asset))?;
        b.add(l)?;
    }
    let mut l = b.docl(LineRole::Vendor, r.vendor_account.clone(), -(r.amount + tax_total), None)?;
    l.partner = Some(r.vendor.clone());
    b.add(l)?;
    b.grir.push(AssetGrir { po: r.po.clone(), asset: r.asset.clone(), quantity: -r.quantity, local: -cleared });
    check_signs(cfg, st, &b.values)?;
    Ok(b.draft(&cfg.assets.doc_type, format!("Invoice {} for {}", r.po, r.asset), r.reference.clone(), None))
}

// ---------------------------------------------------------------- legacy data

pub(crate) fn legacy(cfg: &Config, st: &State, r: &Legacy) -> R<Draft> {
    if !cfg.assets.legacy_open {
        return fail(AssetError::LegacyClosed);
    }
    let m = master(cfg, &r.asset)?;
    usable(cfg, st, &r.asset, m, true)?;
    year_open(cfg, r.date, true)?;
    let (fy, _) = fiscal(cfg, r.date)?;
    let ys = calc::year_start(cfg, fy);
    let (tid, _) = ttype(cfg, None, Category::Legacy, &[Category::Legacy])?;
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let orig = m.capitalised;
    for (aid, lv) in &r.areas {
        let ar = area(cfg, aid)?;
        if !active(cfg, m, aid) {
            return fail(AssetError::NoTerms { asset: r.asset.clone(), area: aid.clone() });
        }
        let now = ar.posting.values_now();
        let mut sum = Decimal::ZERO;
        let rows = [
            (Kind::Cost, Column::Opening, lv.cost, false, ys),
            (Kind::Ordinary, Column::Opening, -lv.ordinary, false, ys),
            (Kind::Special, Column::Opening, -lv.special, false, ys),
            (Kind::Unplanned, Column::Opening, -lv.unplanned, false, ys),
            (Kind::Ordinary, Column::Depreciation, -lv.current_ordinary, true, r.date),
        ];
        for (kind, column, amount, expense, vd) in rows {
            if amount.is_zero() && !(kind == Kind::Cost && !lv.quantity.is_zero()) {
                continue;
            }
            let mut v = AssetValue::new(&r.asset, aid, &tid, kind, column, vd, amount);
            v.expense = expense;
            if kind == Kind::Cost {
                v.quantity = lv.quantity;
                v.orig_date = orig;
            }
            if now {
                v.ledger = amount;
                let l = b.loc(LineRole::Asset, kind_account(cfg, m, aid, kind)?, amount, Some(&r.asset));
                b.add(l)?;
                sum += amount;
            }
            b.values.push(v);
        }
        if now && !sum.is_zero() {
            let k = if *aid == lead { AssetKey::LegacyClearing } else { AssetKey::AreaOffset };
            let l = b.loc(LineRole::Asset, account(cfg, m, aid, k)?, -sum, Some(&r.asset));
            b.add(l)?;
        }
    }
    check_signs(cfg, st, &b.values)?;
    Ok(b.draft(&cfg.assets.doc_type, format!("Legacy data transfer {}", r.asset), None, None))
}

// ---------------------------------------------------------------- leases (Ind AS 116)

/// Payments may fall at most this many months after commencement (100 years).
const LEASE_MAX_MONTHS: i64 = 1200;

/// `x` to the power `n`; refuses instead of overflowing (#167).
fn pow(x: Decimal, n: i64) -> R<Decimal> {
    if n > LEASE_MAX_MONTHS {
        return Err(Rejection::Overflow);
    }
    let mut out = Decimal::ONE;
    for _ in 0..n.max(0) {
        out = out.checked_mul(x).ok_or(Rejection::Overflow)?;
    }
    Ok(out)
}

/// Whole months from `from` to the end of the day `to` (a payment on 31 March is 12 months
/// after 1 April).
fn months(from: Date, to: Date) -> i64 {
    let to = to.add_days(1);
    let m = i64::from(to.y - from.y) * 12 + i64::from(to.m) - i64::from(from.m);
    if to.d < from.d {
        m - 1
    } else {
        m
    }
}

/// One scheduled lease payment split into interest and principal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseRow {
    pub due: Date,
    pub payment: Decimal,
    pub interest: Decimal,
    pub principal: Decimal,
    pub closing: Decimal,
}

/// Lease liability at commencement (present value of the payments at the monthly
/// compounded rate) and its amortisation (effective interest).
pub fn lease_schedule(cfg: &Config, l: &Lease) -> R<(Decimal, Vec<LeaseRow>)> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let i = l.rate_pct / Decimal::from(1200);
    let mut pays = l.payments.clone();
    pays.sort_by_key(|p| p.0);
    let mut pv = Decimal::ZERO;
    for (d, a) in &pays {
        let n = months(l.commencement, *d);
        pv = pv.checked_add(engine::div(*a, pow(Decimal::ONE + i, n)?)?).ok_or(Rejection::Overflow)?;
    }
    let pv = round_to(pv, dl);
    let mut bal = pv;
    let mut prev = 0i64;
    let mut rows = Vec::new();
    for (k, (d, a)) in pays.iter().enumerate() {
        let n = months(l.commencement, *d);
        let growth = pow(Decimal::ONE + i, n - prev)? - Decimal::ONE;
        prev = n;
        let (interest, principal) = if k + 1 == pays.len() {
            (a.checked_sub(bal).ok_or(Rejection::Overflow)?, bal)
        } else {
            let int = round_to(engine::mul(bal, growth)?, dl);
            (int, a.checked_sub(int).ok_or(Rejection::Overflow)?)
        };
        bal = bal.checked_sub(principal).ok_or(Rejection::Overflow)?;
        rows.push(LeaseRow { due: *d, payment: *a, interest, principal, closing: bal });
    }
    Ok((pv, rows))
}

pub(crate) fn lease_start(cfg: &Config, st: &State, r: &LeaseStart) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    usable(cfg, st, &r.asset, m, true)?;
    year_open(cfg, r.date, false)?;
    let l = m.lease.as_ref().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("asset {} has no lease", r.asset))))?;
    if !l.capitalise {
        return fail(AssetError::LeaseNotCapitalised(r.asset.clone()));
    }
    // A commencement counts while neither it nor its document is reversed (#166).
    let started = entries(st, &r.asset).iter().any(|e| {
        e.value.kind == Kind::LeaseLiability
            && e.value.quantity.is_zero()
            && e.value.settles.is_none()
            && !st.reversed.contains(&e.document)
            && st.documents.get(&e.document).is_none_or(|d| d.reverses.is_none())
    });
    if started {
        return fail(AssetError::Other(format!("lease of {} already started", r.asset)));
    }
    let (pv, _) = lease_schedule(cfg, l)?;
    let (tid, t) = ttype(cfg, None, Category::Lease, &[Category::Lease])?;
    let lead = cfg.assets.leading_area.clone();
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let cost = pv + l.initial_costs;
    let amounts = area_amounts(cfg, m, &tid, t, cost, l.commencement, &BTreeMap::new())?;
    for (aid, amt) in amounts {
        let ar = area(cfg, &aid)?;
        let mut v = AssetValue::new(&r.asset, &aid, &tid, Kind::Cost, t.column, l.commencement, amt);
        if ar.posting.values_now() {
            v.ledger = amt;
            let line = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::Cost)?, amt, Some(&r.asset));
            b.add(line)?;
            if aid == lead {
                let mut lv = AssetValue::new(&r.asset, &aid, &tid, Kind::LeaseLiability, Column::Statistical, l.commencement, -pv);
                lv.ledger = -pv;
                b.values.push(lv);
                let line = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::LeaseLiability)?, -pv, Some(&r.asset));
                b.add(line)?;
                if !l.initial_costs.is_zero() {
                    let off =
                        r.offset_account.clone().ok_or_else(|| Rejection::Asset(AssetError::Other("initial costs need an offset account".into())))?;
                    let line = b.loc(LineRole::Entered, off, -l.initial_costs, None);
                    b.add(line)?;
                }
            } else {
                let line = b.loc(LineRole::Asset, account(cfg, m, &aid, AssetKey::AreaOffset)?, -amt, Some(&r.asset));
                b.add(line)?;
            }
        }
        b.values.push(v);
    }
    check_signs(cfg, st, &b.values)?;
    Ok(b.draft(&cfg.assets.doc_type, format!("Lease commencement {}", r.asset), None, None))
}

pub(crate) fn lease_payment(cfg: &Config, st: &State, r: &LeasePayment) -> R<Draft> {
    let m = master(cfg, &r.asset)?;
    year_open(cfg, r.date, false)?;
    let l = m.lease.as_ref().ok_or_else(|| Rejection::Asset(AssetError::Other(format!("asset {} has no lease", r.asset))))?;
    let (_, rows) = lease_schedule(cfg, l)?;
    let (idx, row) =
        rows.iter().enumerate().find(|(_, x)| x.due == r.due).ok_or_else(|| {
            Rejection::Asset(AssetError::LeasePayment { asset: r.asset.clone(), due: r.due, reason: "no payment due on that date" })
        })?;
    let item = ItemRef { document: r.asset.clone(), line: u32::try_from(idx + 1).unwrap_or(u32::MAX) };
    let paid: Decimal = entries(st, &r.asset)
        .iter()
        .filter(|e| e.value.kind == Kind::LeaseLiability && e.value.settles.as_ref() == Some(&item))
        .map(|e| e.value.quantity)
        .sum();
    if paid > Decimal::ZERO {
        return fail(AssetError::LeasePayment { asset: r.asset.clone(), due: r.due, reason: "already paid" });
    }
    let lead = cfg.assets.leading_area.clone();
    let (tid, _) = ttype(cfg, None, Category::Lease, &[Category::Lease])?;
    let mut b = Build::new(cfg, r.date, &cfg.local_currency, &cfg.assets.doc_type)?;
    let mut v = AssetValue::new(&r.asset, &lead, &tid, Kind::LeaseLiability, Column::Statistical, r.due, Decimal::ZERO);
    v.quantity = Decimal::ONE;
    v.settles = Some(item);
    if l.capitalise {
        v.amount = row.principal;
        v.ledger = row.principal;
        let line = b.loc(LineRole::Asset, account(cfg, m, &lead, AssetKey::LeaseLiability)?, row.principal, Some(&r.asset));
        b.add(line)?;
        let line = b.loc(LineRole::Asset, account(cfg, m, &lead, AssetKey::LeaseInterest)?, row.interest, Some(&r.asset));
        b.add(line)?;
    } else {
        let line = b.loc(LineRole::Asset, account(cfg, m, &lead, AssetKey::LeaseExpense)?, row.payment, Some(&r.asset));
        b.add(line)?;
    }
    b.values.push(v);
    let line = b.loc(LineRole::Payment, r.offset_account.clone(), -row.payment, None);
    b.add(line)?;
    Ok(b.draft(&cfg.assets.doc_type, format!("Lease payment {} due {}", r.asset, r.due), None, None))
}

// ---------------------------------------------------------------- inter-company transfer

/// Inter-company asset transfer (AST-065, 066): one pure call produces the sender's and the
/// receiver's documents; the caller applies both or neither. The engine posts one company per
/// document, so the pair is the unit of work. Without a caller: refused for a company with a
/// control policy (see `intercompany_with`).
pub fn intercompany(
    sender: &Config,
    sst: &State,
    receiver: &Config,
    rst: &State,
    r: &IcTransfer,
) -> R<(crate::engine::Posting, crate::engine::Posting)> {
    let ctx = crate::periods::Context::default();
    intercompany_with(sender, sst, receiver, rst, r, &ctx, &ctx)
}

/// Inter-company asset transfer with the caller of each company: each document passes that
/// company's controls (authority, separation of duties, audit trail) as any other posting.
pub fn intercompany_with(
    sender: &Config,
    sst: &State,
    receiver: &Config,
    rst: &State,
    r: &IcTransfer,
    sender_ctx: &crate::periods::Context,
    receiver_ctx: &crate::periods::Context,
) -> R<(crate::engine::Posting, crate::engine::Posting)> {
    let sctx = crate::controls::context(sender, sender_ctx)?;
    let rctx = crate::controls::context(receiver, receiver_ctx)?;
    if sender.local_currency != receiver.local_currency {
        return fail(AssetError::CurrencyMismatch);
    }
    let m = master(sender, &r.asset)?;
    let doc_fy = year_open(sender, r.date, false)?;
    let vd = r.value_date.unwrap_or(r.date);
    let (f, full) = share_of(sender, sst, &r.asset, r.share)?;
    let lead = sender.assets.leading_area.clone();
    let o = leaving(sender, sst, &r.asset, m, &lead, f, full, vd, doc_fy)?;
    let nbv = o.nbv();
    let revenue = match r.variant {
        IcVariant::Gross | IcVariant::Net => nbv,
        IcVariant::WithRevenue(p) => p,
    };
    let ret = Retirement {
        items: vec![RetireItem { asset: r.asset.clone(), share: r.share }],
        date: r.date,
        value_date: Some(vd),
        ttype: r.sender_type.clone().or_else(|| sender.assets.default_types.get(&Category::Retirement).cloned()),
        proceeds: Proceeds::Affiliated { company: receiver.company.clone(), amount: revenue },
        split: RevenueSplit::ByCost,
        reason: None,
        text: format!("Inter-company transfer of {} to {}", r.asset, receiver.company),
        used_goods_gst: None,
        output_tax: None,
    };
    let mut sd = retirement(sender, sst, &ret)?;
    let (amount, accumulated, orig) = match r.variant {
        IcVariant::Gross => (o.cost + o.grant + o.reval, Some(o.ordinary + o.special + o.unplanned), orig_date(sst, &r.asset, m)),
        IcVariant::Net => (nbv, None, None),
        IcVariant::WithRevenue(p) => (p, None, None),
    };
    let acq = Acquisition {
        asset: r.receiver_asset.clone(),
        date: r.date,
        value_date: Some(vd),
        ttype: r.receiver_type.clone(),
        currency: receiver.local_currency.clone(),
        amount,
        offset: Offset::Affiliated { company: sender.company.clone() },
        quantity: if o.quantity.is_zero() { None } else { Some(o.quantity) },
        area_amounts: BTreeMap::new(),
        accumulated: accumulated.filter(|a| !a.is_zero()),
        orig_date: orig,
        tax: Vec::new(),
        reason: None,
        reference: None,
        text: format!("Inter-company transfer of {} from {}", r.asset, sender.company),
    };
    let mut rd = acquisition(receiver, rst, &acq)?;
    // Each half is controlled as the asset request it stands for.
    let sreq = Request::Asset(crate::assets::AssetRequest::Retirement(ret));
    crate::controls::hook(sender, sst, &sreq, &mut sd, "Asset", &sctx)?;
    let rreq = Request::Asset(crate::assets::AssetRequest::Acquisition(acq));
    crate::controls::hook(receiver, rst, &rreq, &mut rd, "Asset", &rctx)?;
    let sp = crate::engine::finish(sender, sst, sd, "Asset", &sctx)?;
    let rp = crate::engine::finish(receiver, rst, rd, "Asset", &rctx)?;
    Ok((sp, rp))
}
