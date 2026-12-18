//! Authorisations as data (CTL-001..020): users with validity, lock and kind; roles of grants
//! assigned with dates; one check for every request.
//!
//! A grant allows one activity, optionally narrowed by lists (empty list = any). A request
//! passes when at least one grant of the user's active roles allows its header (activity,
//! transaction, company, document type, period, object), the document total stays within the
//! largest document limit of those grants, and every checked line (entered, customer, vendor
//! bank and clearing lines; generated lines are not checked) is allowed by one of them (account kind,
//! account range, partner range, cost-centre range, line limit). Several roles add up.

use super::Controls;
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum UserKind {
    /// A person: never posts as an interface.
    #[default]
    Dialog,
    /// Interface or batch user: posts only as an interface (import).
    Technical,
    /// Reference user: never acts; holds roles that users naming it in `reference` receive in
    /// addition to their own (CTL-088).
    Reference,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    #[serde(default)]
    pub kind: UserKind,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub roles: Vec<RoleAssignment>,
    /// Tolerance profile (limits for documents, items, discounts and payment differences).
    #[serde(default)]
    pub tolerance_group: Option<String>,
    /// Reference user whose roles this user also holds (CTL-088).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Tolerance profile for physical inventory differences (`mm.count_tolerances`, CTL-062):
    /// a posting of count differences must name this group, no other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAssignment {
    pub role: String,
    #[serde(default)]
    pub from: Option<Date>,
    #[serde(default)]
    pub to: Option<Date>,
}

impl RoleAssignment {
    pub fn always(role: &str) -> Self {
        Self { role: role.to_string(), from: None, to: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub grants: Vec<Grant>,
    /// Authorisation groups the role gives (closing team, account and document-type groups,
    /// approver groups of release levels).
    #[serde(default)]
    pub groups: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Activity {
    /// Post a document (any request that is not one of the others).
    #[default]
    Post,
    /// Park, change, complete or delete a parked document; park an invoice.
    Park,
    /// Release (approve), reject or revoke a release.
    Release,
    /// Submit a requisition or a payment proposal for release.
    Submit,
    /// Change partner, account or material master data.
    ChangeMaster,
    /// Confirm or reject sensitive master-data changes.
    ConfirmMaster,
    /// Change other configuration.
    ChangeConfig,
    /// Open and close periods.
    PeriodControl,
    /// Change users, roles and the control policy.
    SecurityAdmin,
    /// See documents and reports (enforced by the service through `allowed`).
    Display,
}

/// Inclusive range of keys (accounts, partners, cost centres); `from == to` for one key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub from: String,
    pub to: String,
}

impl Range {
    pub fn new(from: &str, to: &str) -> Self {
        Self { from: from.to_string(), to: to.to_string() }
    }
    pub fn one(x: &str) -> Self {
        Self::new(x, x)
    }
    pub fn contains(&self, x: &str) -> bool {
        // Numeric keys compare by value: 4000001 and 45 are not in 510900..664883.
        crate::rules::key_cmp(&self.from, x) != std::cmp::Ordering::Greater && crate::rules::key_cmp(x, &self.to) != std::cmp::Ordering::Greater
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeriodWindow {
    Between {
        from_year: i32,
        from_period: u32,
        to_year: i32,
        to_period: u32,
    },
    /// Today's period and `back` periods before it (and any later period).
    Recent {
        back: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub activity: Activity,
    #[serde(default)]
    pub transactions: Vec<String>,
    #[serde(default)]
    pub companies: Vec<String>,
    #[serde(default)]
    pub doc_types: Vec<String>,
    #[serde(default)]
    pub account_kinds: Vec<AccountKind>,
    #[serde(default)]
    pub accounts: Vec<Range>,
    #[serde(default)]
    pub partners: Vec<Range>,
    #[serde(default)]
    pub cost_centers: Vec<Range>,
    /// Release object kinds ("PurchaseOrder"), or configuration paths ("partners",
    /// "partners/bank_account") for master-data and configuration activities.
    #[serde(default)]
    pub objects: Vec<String>,
    /// Largest document (total debits, company currency).
    #[serde(default)]
    pub max_document: Option<Decimal>,
    /// Largest checked line (company currency).
    #[serde(default)]
    pub max_line: Option<Decimal>,
    #[serde(default)]
    pub periods: Vec<PeriodWindow>,
}

impl Grant {
    pub fn new(activity: Activity) -> Self {
        Self { activity, ..Default::default() }
    }
}

fn within(from: Option<Date>, to: Option<Date>, day: Date) -> bool {
    from.is_none_or(|f| f <= day) && to.is_none_or(|t| day <= t)
}

/// The acting user, checked: known, not locked, valid today, of the right kind.
pub(crate) fn active_user<'a>(p: &'a Controls, ctx: &'a Context) -> R<(&'a str, &'a User, Date)> {
    let name = ctx.user.as_deref().filter(|u| !u.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "user" })?;
    let user = p.users.get(name).ok_or_else(|| Rejection::NotAuthorised(format!("unknown user {name}")))?;
    let today = ctx.today.ok_or(Rejection::HeaderFieldRequired { field: "today" })?;
    if user.locked {
        return Err(Rejection::NotAuthorised(format!("user {name} is locked")));
    }
    if !within(user.valid_from, user.valid_to, today) {
        return Err(Rejection::NotAuthorised(format!("user {name} is not valid on {today:?}")));
    }
    if let Some(r) = &user.reference {
        if p.users.get(r).is_none_or(|x| x.kind != UserKind::Reference) {
            return Err(Rejection::NotAuthorised(format!("user {name} refers to {r}, which is not a reference user")));
        }
    }
    match (user.kind, ctx.import) {
        (UserKind::Reference, _) => Err(Rejection::NotAuthorised(format!("reference user {name} cannot act"))),
        (UserKind::Technical, false) => Err(Rejection::NotAuthorised(format!("technical user {name} posts only as an interface"))),
        (UserKind::Dialog, true) => Err(Rejection::NotAuthorised(format!("dialog user {name} cannot post as an interface"))),
        _ => Ok((name, user, today)),
    }
}

/// Roles of a user that are assigned on a day and exist, with those of its reference user
/// (one level: a reference user's own reference is not followed).
pub fn active_roles<'a>(p: &'a Controls, user: &'a User, day: Date) -> impl Iterator<Item = (&'a str, &'a Role)> + 'a {
    let inherited = user.reference.as_ref().and_then(|r| p.users.get(r)).filter(|r| r.kind == UserKind::Reference);
    let assigned = user.roles.iter().chain(inherited.into_iter().flat_map(|r| r.roles.iter()));
    assigned.filter(move |a| within(a.from, a.to, day)).filter_map(move |a| p.roles.get(&a.role).map(|r| (a.role.as_str(), r)))
}

pub fn groups(p: &Controls, user: &User, day: Date) -> BTreeSet<String> {
    active_roles(p, user, day).flat_map(|(_, r)| r.groups.iter().cloned()).collect()
}

/// Grants of an activity a user holds on a day.
pub fn grants<'a>(p: &'a Controls, user: &'a User, day: Date, activity: Activity) -> Vec<&'a Grant> {
    active_roles(p, user, day).flat_map(|(_, r)| r.grants.iter()).filter(|g| g.activity == activity).collect()
}

fn listed<T: PartialEq>(list: &[T], x: &T) -> bool {
    list.is_empty() || list.contains(x)
}

fn period_index(fy: i32, p: u32) -> i64 {
    i64::from(fy) * 12 + i64::from(p.min(12))
}

fn window_allows(w: &PeriodWindow, fy: i32, p: u32, today: Option<(i32, u32)>) -> bool {
    match w {
        PeriodWindow::Between { from_year, from_period, to_year, to_period } => {
            (*from_year, *from_period) <= (fy, p) && (fy, p) <= (*to_year, *to_period)
        }
        PeriodWindow::Recent { back } => today.is_some_and(|(ty, tp)| period_index(fy, p) >= period_index(ty, tp) - i64::from(*back)),
    }
}

/// Configuration paths match by prefix: "partners" allows "partners/V100/bank_account".
pub fn object_allows(objects: &[String], object: &str) -> bool {
    objects.is_empty()
        || objects.iter().any(|o| object == o || object.strip_prefix(o.as_str()).is_some_and(|rest| rest.starts_with('/')) || path_pattern(o, object))
}

/// "partners/*/bank_account" style patterns ('*' = one path segment).
fn path_pattern(pattern: &str, object: &str) -> bool {
    if !pattern.contains('*') {
        return false;
    }
    let ps: Vec<&str> = pattern.split('/').collect();
    let os: Vec<&str> = object.split('/').collect();
    ps.len() <= os.len() && ps.iter().zip(&os).all(|(p, o)| *p == "*" || p == o)
}

/// What a request asks for, beyond its lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub transaction: Option<String>,
    pub doc_type: Option<String>,
    /// (fiscal year, period) posted into.
    pub period: Option<(i32, u32)>,
    pub object: Option<String>,
    pub account: Option<String>,
    pub partner: Option<String>,
    pub cost_center: Option<String>,
    pub amount: Option<Decimal>,
}

fn header_ok(cfg: &Config, g: &Grant, s: &Scope, today: Option<(i32, u32)>) -> bool {
    // A grant for a transaction name that has since been split covers its parts (PROJ-104).
    s.transaction.as_ref().is_none_or(|t| {
        listed(&g.transactions, t) || crate::projects::legacy_transaction(t).is_some_and(|old| g.transactions.iter().any(|x| x == old))
    }) && listed(&g.companies, &cfg.company)
        && s.doc_type.as_ref().is_none_or(|t| listed(&g.doc_types, t))
        && s.period.is_none_or(|(fy, p)| g.periods.is_empty() || g.periods.iter().any(|w| window_allows(w, fy, p, today)))
        && s.object.as_ref().is_none_or(|o| object_allows(&g.objects, o))
}

fn line_ok(cfg: &Config, g: &Grant, account: &str, partner: Option<&str>, cost_center: Option<&str>, amount: Decimal) -> bool {
    let kind = cfg.accounts.get(account).map(|a| a.kind);
    (g.account_kinds.is_empty() || kind.is_some_and(|k| g.account_kinds.contains(&k)))
        && (g.accounts.is_empty() || g.accounts.iter().any(|r| r.contains(account)))
        && partner.is_none_or(|p| g.partners.is_empty() || g.partners.iter().any(|r| r.contains(p)))
        && cost_center.is_none_or(|c| g.cost_centers.is_empty() || g.cost_centers.iter().any(|r| r.contains(c)))
        && g.max_line.is_none_or(|m| amount <= m)
}

fn today_period(cfg: &Config, today: Date) -> Option<(i32, u32)> {
    crate::engine::fiscal(cfg, today).ok()
}

/// May `user` do `activity` within `scope` today? The same rules as postings; the service
/// uses it for display authorisation and menus (CTL-017). Without a policy: yes.
pub fn allowed(cfg: &Config, user: &str, activity: Activity, scope: &Scope, today: Date) -> bool {
    let Some(p) = cfg.controls.as_deref() else { return true };
    let Some(u) = p.users.get(user) else { return false };
    if u.locked || u.kind == UserKind::Reference || !within(u.valid_from, u.valid_to, today) {
        return false;
    }
    let tp = today_period(cfg, today);
    let hs: Vec<&Grant> = grants(p, u, today, activity).into_iter().filter(|g| header_ok(cfg, g, scope, tp)).collect();
    if hs.is_empty() {
        return false;
    }
    let amount = scope.amount.unwrap_or_default();
    if let Some(a) = &scope.account {
        return hs.iter().any(|g| {
            line_ok(cfg, g, a, scope.partner.as_deref(), scope.cost_center.as_deref(), amount) && g.max_document.is_none_or(|m| amount <= m)
        });
    }
    hs.iter().any(|g| g.max_document.is_none_or(|m| amount <= m))
}

/// Activity, document type and object of a request (before its lines are looked at).
fn classify(st: &State, req: &Request, d: &Draft) -> (Activity, Option<String>, Option<String>) {
    use crate::gl::model::GlRequest as G;
    use crate::logistics::LogisticsRequest as L;
    let parked_type = |id: &str| st.gl.parked.get(id).map(|p| p.entry.journal.doc_type.clone());
    match req {
        Request::Gl(G::Park(p) | G::ChangeParked(p)) => (Activity::Park, Some(p.entry.journal.doc_type.clone()), None),
        Request::Gl(G::CompleteParked(a) | G::DeleteParked(a)) => (Activity::Park, parked_type(&a.id), None),
        Request::Gl(G::ReleaseParked(a)) => (Activity::Release, parked_type(&a.id), Some("ParkedDocument".to_string())),
        Request::Logistics(L::Park(_) | L::DeleteParked(_)) => (Activity::Park, Some(d.doc_type.clone()), None),
        // A request posted to one ledger set is checked as the request it carries.
        Request::Ledger(l) => classify(st, &l.request, d),
        // An actual posting that relieves encumbrances is checked as the posting it carries.
        r if crate::encumbrance::settled(r).is_some() => match crate::encumbrance::settled(r) {
            Some(inner) => classify(st, inner, d),
            None => (Activity::Post, Some(d.doc_type.clone()), None),
        },
        _ => (Activity::Post, Some(d.doc_type.clone()), None),
    }
}

/// Transaction name used in grants: the engine's name, with logistics requests split.
pub fn transaction_name(req: &Request, transaction: &str) -> String {
    use crate::logistics::LogisticsRequest as L;
    match req {
        Request::Logistics(l) => match l {
            L::PurchaseOrder(_) => "PurchaseOrder",
            L::Receipt(_) => "Receipt",
            L::Invoice(_) => "OrderInvoice",
            L::Park(_) => "ParkInvoice",
            L::PostParked(_) => "PostParkedInvoice",
            L::DeleteParked(_) => "DeleteParkedInvoice",
            L::ReductionCreditMemo(_) => "ReductionCreditMemo",
            L::StockMovement(_) => "StockMovement",
            L::Special(_) => "SpecialStockMovement",
            L::SpecialSettlement(_) => "SpecialStockSettlement",
            L::SubcontractAdjustment(_) => "SubcontractAdjustment",
            L::TwoStep(_) => "TwoStepTransfer",
            L::MaterialTransfer(_) => "MaterialTransfer",
            L::TransportIssue(_) => "TransportIssue",
            L::CountCreate(_) => "CountCreate",
            L::CountEnter(_) => "CountEnter",
            L::CountPost(_) => "CountPost",
            L::PriceControlChange(_) => "PriceControlChange",
            L::WriteDown(_) => "WriteDown",
            L::Revaluation(_) => "Revaluation",
            L::InvoicingPlan(_) => "InvoicingPlan",
            // Logistics requests added by other streams: the engine's name until named here.
            #[allow(unreachable_patterns)]
            _ => return transaction.to_string(),
        }
        .to_string(),
        // A request posted to one ledger set is named as the request it carries.
        Request::Ledger(l) => transaction_name(&l.request, transaction),
        r if crate::encumbrance::settled(r).is_some() => match crate::encumbrance::settled(r) {
            Some(inner) => transaction_name(inner, transaction),
            None => transaction.to_string(),
        },
        _ => transaction.to_string(),
    }
}

fn checked(role: LineRole) -> bool {
    matches!(role, LineRole::Entered | LineRole::Vendor | LineRole::Customer | LineRole::Payment | LineRole::Clearing)
}

/// The authority check of a posting request (CTL-006..018).
pub(crate) fn check_request(cfg: &Config, p: &Controls, st: &State, req: &Request, d: &Draft, transaction: &str, ctx: &Context) -> R<()> {
    let (name, user, today) = active_user(p, ctx)?;
    let (activity, doc_type, object) = classify(st, req, d);
    let txn = transaction_name(req, transaction);
    let period = if d.lines.is_empty() { None } else { Some(crate::engine::fiscal(cfg, d.date)?) };
    let scope = Scope { transaction: Some(txn.clone()), doc_type: doc_type.clone(), period, object, ..Default::default() };
    let tp = today_period(cfg, today);
    let hs: Vec<&Grant> = grants(p, user, today, activity).into_iter().filter(|g| header_ok(cfg, g, &scope, tp)).collect();
    if hs.is_empty() {
        let at = period.map(|(y, p)| format!(" in {y}/{p}")).unwrap_or_default();
        return Err(Rejection::NotAuthorised(format!("{name} may not {activity:?} {txn} (document type {}){at}", doc_type.unwrap_or_default())));
    }
    let total: Decimal = d.lines.iter().map(|l| l.local).filter(|x| *x > Decimal::ZERO).sum();
    if hs.iter().all(|g| g.max_document.is_some()) {
        let max = hs.iter().filter_map(|g| g.max_document).max().unwrap_or_default();
        if total > max {
            return Err(Rejection::AmountAboveUserLimit { amount: total, max });
        }
    }
    for l in d.lines.iter().filter(|l| checked(l.role)) {
        let amount = l.local.abs();
        if !hs.iter().any(|g| line_ok(cfg, g, &l.account, l.partner.as_deref(), l.cost_center.as_deref(), amount)) {
            let what = match (&l.partner, &l.cost_center) {
                (Some(p), _) => format!("account {} partner {p}", l.account),
                (None, Some(c)) => format!("account {} cost centre {c}", l.account),
                _ => format!("account {}", l.account),
            };
            return Err(Rejection::NotAuthorised(format!("{name} may not post {what} ({amount})")));
        }
    }
    // Inventory differences: a user with an inventory group posts under that group only
    // (CTL-062); users without one keep posting as before.
    if let Request::Logistics(crate::logistics::LogisticsRequest::CountPost(c)) = req {
        if user.inventory_group.is_some() && c.user_group != user.inventory_group {
            return Err(Rejection::NotAuthorised(format!("user {name} belongs to inventory tolerance profile {:?}", user.inventory_group)));
        }
    }
    Ok(())
}

/// Bind the effective user profile before clearing calculates any differences (CTL-058).
/// Keep the caller's original request intact for the replay stamp.
pub(crate) fn with_tolerance(req: &Request, ctx: &Context) -> R<Option<Request>> {
    use crate::cheques::ChequeRequest;
    use crate::items::ItemRequest;
    use crate::tax::TaxRequest;

    let mut copy = match req {
        Request::Clearing(_)
        | Request::Cheque(ChequeRequest::Pay { .. } | ChequeRequest::Deposit { .. })
        | Request::Tax(TaxRequest::Payment(_))
        | Request::Items(ItemRequest::ClearingEx(_)) => req.clone(),
        _ => return Ok(None),
    };
    let c = match &mut copy {
        Request::Clearing(c) => c,
        Request::Cheque(ChequeRequest::Pay { clearing, .. } | ChequeRequest::Deposit { clearing, .. }) => clearing,
        Request::Tax(TaxRequest::Payment(x)) => &mut x.clearing,
        Request::Items(ItemRequest::ClearingEx(x)) => &mut x.clearing,
        _ => return Ok(None),
    };
    if c.user_group.is_some() && c.user_group != ctx.user_group {
        return Err(Rejection::NotAuthorised(format!("user belongs to tolerance profile {:?}", ctx.user_group)));
    }
    c.user_group.clone_from(&ctx.user_group);
    Ok(Some(copy))
}

/// Authority for the controls' own requests: an activity on an object.
pub(crate) fn require(cfg: &Config, p: &Controls, ctx: &Context, activity: Activity, object: &str) -> R<String> {
    let (name, user, today) = active_user(p, ctx)?;
    let scope = Scope { object: Some(object.to_string()), ..Default::default() };
    if grants(p, user, today, activity).into_iter().any(|g| header_ok(cfg, g, &scope, None)) {
        Ok(name.to_string())
    } else {
        Err(Rejection::NotAuthorised(format!("{name} may not {activity:?} {object}")))
    }
}
