//! Shared harness of the robustness tests.
//!
//! `Harness` posts requests through the engine and checks, after every request:
//! * determinism: posting the same request twice on the same state gives the same posting,
//!   and the document's JSON is byte-identical;
//! * a rejected request leaves the state untouched;
//! * an accepted document balances in document, local and group currency, its hash matches,
//!   the totals and the full audit (`check::audit`) pass;
//! * JSON round trip: the document, the configuration and the whole state (rebuilt from the
//!   stored documents) come back equal, and serialise to the same bytes again;
//! * reversal: reversing the document (on a copy of the state), when the engine allows it, is
//!   an exact mirror of the original lines and the audit still passes.
//! * with `deep_checks` (the randomized sequences of tests/robust_seq.rs): the request posted
//!   again on configuration, state and request read back from JSON gives the same answer; the
//!   quantity-level audit (stock value = quantity x standard price, stock ledger per material,
//!   GR/IR and work in process per object) passes; a fully invoiced order line leaves nothing
//!   on GR/IR; a full settlement leaves nothing on the settled object.
//!
//! Every step is recorded (state before, request, context) so the fuzz tests can replay
//! hostile variants of each request on the state it was posted on.
#![allow(dead_code)]

use ledger_kernel::sim::Rng;
use ledger_kernel::*;
use rust_decimal::Decimal;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::{self, AssertUnwindSafe};

/// One recorded request with the state it was posted on.
#[derive(Clone)]
pub struct Step {
    pub area: &'static str,
    pub state: State,
    pub request: Request,
    pub ctx: Context,
}

pub struct Harness {
    pub area: &'static str,
    pub k: Kernel,
    pub ctx: Context,
    pub steps: Vec<Step>,
    pub stats: BTreeMap<String, usize>,
    /// Reversal reason tried for the mirror check.
    pub reversal_reason: String,
    /// Run the (quadratic) full audit and state round trip after every posting.
    pub full_checks: bool,
    /// Check that a reversal restores the state the document was posted on (documents,
    /// numbering and turnover aside): see `restored`.
    pub restore_checks: bool,
    /// The extra checks of the randomized sequences (see the module comment).
    pub deep_checks: bool,
    /// Documents whose reversal is known not to restore the state (an open issue): the
    /// restore check is skipped and counted.
    pub restore_skip: fn(&Document) -> Option<&'static str>,
    /// A reversal that does not restore the state exactly is accepted when its only lines
    /// beyond the mirror are rounding corrections of standard-price stock (stock against price
    /// differences, under one currency unit) and they leave the stock worth exactly quantity x
    /// standard price: see `rounding_only`.
    pub restore_rounding: bool,
}

fn no_restore_skip(_: &Document) -> Option<&'static str> {
    None
}

/// Audit options of the full checks: the quantity-level proofs too.
pub const PROOFS: check::AuditOptions = check::AuditOptions { quantities: true };

/// The close certificate of the document's period (taken as if closed: the period status is
/// not checked) passes every check: balance, hashes, hash chain and every subledger against
/// its control account at period end.
pub fn certified(cfg: &Config, st: &State, doc: &Document) -> Result<(), String> {
    let cert = assurance::close::certificate(cfg, st, doc.fiscal_year, doc.period)?;
    for c in cert.checks.iter().filter(|c| c.name != assurance::close::CLOSED) {
        if !c.ok {
            return Err(format!("close certificate {}/{}: {}: {}", doc.fiscal_year, doc.period, c.name, c.detail));
        }
    }
    Ok(())
}

pub fn s(x: &str) -> String {
    x.to_string()
}

impl Harness {
    pub fn new(area: &'static str, cfg: Config) -> Self {
        // The configuration must survive JSON unchanged before anything is posted with it.
        config_round_trip(&cfg);
        located_panics();
        Self {
            area,
            k: Kernel::new(cfg),
            ctx: Context::default(),
            steps: Vec::new(),
            stats: BTreeMap::new(),
            reversal_reason: s("01"),
            full_checks: true,
            restore_checks: false,
            deep_checks: false,
            restore_skip: no_restore_skip,
            restore_rounding: false,
        }
    }

    fn count(&mut self, key: String) {
        *self.stats.entry(key).or_default() += 1;
    }

    /// Post a request and check every property; returns what the engine returned.
    pub fn step(&mut self, req: &Request) -> Result<Document, Rejection> {
        let ctx = self.ctx.clone();
        self.step_with(req, &ctx)
    }

    pub fn step_with(&mut self, req: &Request, ctx: &Context) -> Result<Document, Rejection> {
        let before = self.k.state.clone();
        self.steps.push(Step { area: self.area, state: before.clone(), request: req.clone(), ctx: ctx.clone() });
        // Determinism: the same input twice gives the same posting, byte for byte.
        let a = engine::post_with(&self.k.config, &self.k.state, req, ctx);
        let b = engine::post_with(&self.k.config, &self.k.state, req, ctx);
        assert_eq!(a, b, "[{}] posting is not deterministic for {req:?}", self.area);
        if let (Ok(a), Ok(b)) = (&a, &b) {
            let ja = serde_json::to_string(&a.document).unwrap_or_default();
            let jb = serde_json::to_string(&b.document).unwrap_or_default();
            assert_eq!(ja, jb, "[{}] document JSON differs between two identical postings", self.area);
        }
        // Request JSON round trip (requests come from outside as JSON).
        request_round_trip(req);
        if self.deep_checks {
            json_repost(&self.k.config, &self.k.state, req, ctx, &a).unwrap_or_else(|e| panic!("[{}] {e}", self.area));
        }
        let r = self.k.execute_with(req, ctx);
        match &r {
            Err(e) => {
                assert_eq!(self.k.state, before, "[{}] rejection {e:?} changed the state", self.area);
                let name = format!("{e:?}");
                let short = name.split(['(', ' ', '{']).next().unwrap_or("").to_string();
                self.count(format!("rejected {short}"));
            }
            Ok(doc) => {
                if let Ok(p) = &a {
                    assert_eq!(&p.document, doc, "[{}] execute and post differ", self.area);
                }
                self.count(format!("posted {}", kind_of(req)));
                self.check_posted(doc);
                if self.deep_checks {
                    deep_check(&self.k.config, &self.k.state, req).unwrap_or_else(|e| panic!("[{}] after {}: {e}", self.area, doc.number));
                    if let Some(kind) = invoice_reversal_kind(&before, doc).unwrap_or_else(|e| panic!("[{}] {e}", self.area)) {
                        self.count(s(kind));
                    }
                }
            }
        }
        r
    }

    /// Post a request that must be accepted.
    pub fn ok(&mut self, req: &Request) -> Document {
        match self.step(req) {
            Ok(d) => d,
            Err(e) => panic!("[{}] expected a posting, got {e:?} for {req:?}", self.area),
        }
    }

    pub fn ok_with(&mut self, req: &Request, ctx: &Context) -> Document {
        match self.step_with(req, ctx) {
            Ok(d) => d,
            Err(e) => panic!("[{}] expected a posting, got {e:?} for {req:?}", self.area),
        }
    }

    /// Post a request that must be refused.
    pub fn refused(&mut self, req: &Request) -> Rejection {
        match self.step(req) {
            Ok(d) => panic!("[{}] expected a rejection, got document {} for {req:?}", self.area, d.number),
            Err(e) => e,
        }
    }

    fn check_posted(&mut self, doc: &Document) {
        let area = self.area;
        document_checked(doc).unwrap_or_else(|e| panic!("[{area}] {e}"));
        balanced_three_ways(doc).unwrap_or_else(|e| panic!("[{area}] {e}"));
        check::totals(&self.k.state).unwrap_or_else(|e| panic!("[{area}] {e}"));
        document_round_trip(doc);
        if self.full_checks {
            // The full audit with the quantity-level proofs.
            check::audit_with(&self.k.config, &self.k.state, &PROOFS).unwrap_or_else(|e| panic!("[{area}] after {}: {e}", doc.number));
            certified(&self.k.config, &self.k.state, doc).unwrap_or_else(|e| panic!("[{area}] after {}: {e}", doc.number));
            state_round_trip(&self.k.state);
        }
        self.check_reversal(doc);
    }

    /// Reverse the document on a copy of the state: when allowed, the reversal mirrors the
    /// original line by line and the audit still passes.
    fn check_reversal(&mut self, doc: &Document) {
        // Documents without ledger lines (statuses, cost-accounting-only postings) are
        // reversed only when the state restore is checked too.
        if doc.reverses.is_some() || (doc.lines.is_empty() && !self.restore_checks) {
            return;
        }
        let req = Request::Reversal(Reversal { date: doc.date, document: doc.number.clone(), reason: self.reversal_reason.clone() });
        let mut copy = Kernel { config: self.k.config.clone(), state: self.k.state.clone() };
        // The reversal is entered by the user who posted the document.
        let ctx = self.steps.last().map(|s| s.ctx.clone()).unwrap_or_else(|| self.ctx.clone());
        match copy.execute_with(&req, &ctx) {
            Err(e) => {
                let name = format!("{e:?}");
                let short = name.split(['(', ' ', '{']).next().unwrap_or("").to_string();
                self.count(format!("reversal refused {short}"));
            }
            Ok(rev) => {
                self.count(s("reversal mirrored"));
                mirror(doc, &rev).unwrap_or_else(|e| panic!("[{}] {e}", self.area));
                document_checked(&rev).unwrap_or_else(|e| panic!("[{}] reversal of {}: {e}", self.area, doc.number));
                if self.full_checks {
                    check::audit_with(&copy.config, &copy.state, &PROOFS)
                        .unwrap_or_else(|e| panic!("[{}] after reversal of {}: {e}", self.area, doc.number));
                }
                if self.deep_checks {
                    deep_check(&copy.config, &copy.state, &req).unwrap_or_else(|e| panic!("[{}] after reversal of {}: {e}", self.area, doc.number));
                }
                if let Some(issue) = (self.restore_skip)(doc).filter(|_| self.restore_checks) {
                    self.count(format!("reversal restore skipped ({issue})"));
                } else if self.restore_checks {
                    if let Some(before) = self.steps.last().map(|s| &s.state) {
                        match restored(before, &copy.state) {
                            Ok(()) => self.count(s("reversal restored")),
                            Err(_) if self.restore_rounding && rounding_only(&copy.config, &copy.state, doc, &rev) => {
                                self.count(s("reversal restored up to a standard-price rounding correction"))
                            }
                            Err(e) => panic!("[{}] reversal of {} ({}): {e}", self.area, doc.number, doc.doc_type),
                        }
                    }
                }
            }
        }
    }

    pub fn print_stats(&self) {
        println!("[{}] {} requests", self.area, self.steps.len());
        for (k, v) in &self.stats {
            println!("  {k:<40} {v:>6}");
        }
    }
}

/// Short name of a request kind (for statistics).
pub fn kind_of(req: &Request) -> String {
    let v = serde_json::to_value(req).unwrap_or(Value::Null);
    let mut name = String::new();
    let mut cur = &v;
    // Enum nesting: {"Items": {"DownPayment": {...}}} -> "Items/DownPayment".
    for _ in 0..3 {
        match cur {
            Value::Object(m) if m.len() == 1 => {
                let Some((k, inner)) = m.iter().next() else { break };
                if k.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    if !name.is_empty() {
                        name.push('/');
                    }
                    name.push_str(k);
                    cur = inner;
                } else {
                    break;
                }
            }
            Value::String(x) if name.is_empty() => {
                name.push_str(x);
                break;
            }
            _ => break,
        }
    }
    name
}

pub fn balanced_three_ways(d: &Document) -> Result<(), String> {
    let (mut a, mut b, mut c) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for l in &d.lines {
        a = a.checked_add(if l.currency.is_some() { l.local } else { l.doc }).ok_or("doc sum overflows")?;
        b = b.checked_add(l.local).ok_or("local sum overflows")?;
        c = c.checked_add(l.group).ok_or("group sum overflows")?;
    }
    if !(a.is_zero() && b.is_zero() && c.is_zero()) {
        return Err(format!("document {} does not balance: {a} / {b} / {c}", d.number));
    }
    Ok(())
}

/// The reversal's first lines are the original lines with the signs turned, on the same
/// accounts and partners (extra lines may follow: stock price differences, rounding).
pub fn mirror(orig: &Document, rev: &Document) -> Result<(), String> {
    if rev.reverses.as_deref() != Some(orig.number.as_str()) {
        return Err(format!("reversal {} does not point at {}", rev.number, orig.number));
    }
    if rev.lines.len() < orig.lines.len() {
        return Err(format!("reversal {} has fewer lines than {}", rev.number, orig.number));
    }
    for (o, r) in orig.lines.iter().zip(&rev.lines) {
        let same = o.account == r.account
            && o.partner == r.partner
            && o.material == r.material
            && o.plant == r.plant
            && o.quantity == r.quantity
            && r.doc == -o.doc
            && r.local == -o.local
            && r.group == -o.group;
        if !same {
            return Err(format!("reversal {} line {} is not the mirror of {} line {}: {r:?} vs {o:?}", rev.number, r.no, orig.number, o.no));
        }
    }
    Ok(())
}

/// Stock lines of an invoice: (material, plant) of its stock and price-difference lines.
fn invoice_records(d: &Document) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = d
        .lines
        .iter()
        .filter(|l| matches!(l.role, LineRole::Stock | LineRole::PriceDifference))
        .filter_map(|l| Some((l.material.clone()?, l.plant.clone()?)))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// A reversal of a vendor invoice: when no document between the invoice and its reversal moved
/// the stock (quantity or value) of the invoice's materials, the reversal is the exact mirror
/// (no correction lines); otherwise the re-split by today's coverage may add lines (MAT-137).
/// Returns the case for the statistics.
pub fn invoice_reversal_kind(before: &State, rev: &Document) -> Result<Option<&'static str>, String> {
    let Some(orig) = rev.reverses.as_deref().and_then(|n| before.documents.get(n)) else { return Ok(None) };
    if orig.doc_type != DOC_VENDOR_INVOICE {
        return Ok(None);
    }
    let records = invoice_records(orig);
    if records.is_empty() {
        return Ok(None);
    }
    let moved = before
        .order
        .iter()
        .skip_while(|n| **n != orig.number)
        .skip(1)
        .filter_map(|n| before.documents.get(n))
        .any(|d| d.stock.iter().any(|s| records.iter().any(|(m, p)| &s.material == m && &s.plant == p)));
    if moved {
        return Ok(Some("invoice reversal after a stock movement (split by coverage)"));
    }
    if rev.lines.len() != orig.lines.len() {
        return Err(format!("reversal {} of invoice {} adds lines although no stock moved in between: {:?}", rev.number, orig.number, rev.lines));
    }
    Ok(Some("invoice reversal without stock movement (exact mirror)"))
}

/// The reversal's lines beyond the mirror of the original are only stock / price-difference
/// pairs under one currency unit on standard-price materials, and after the reversal each such
/// stock record is worth exactly quantity x standard price (rounded to the company currency).
pub fn rounding_only(cfg: &Config, st: &State, orig: &Document, rev: &Document) -> bool {
    // Invoices are never let off: their reversal restores exactly unless stock moved.
    if orig.doc_type == DOC_VENDOR_INVOICE {
        return false;
    }
    let extra = rev.lines.get(orig.lines.len()..).unwrap_or_default();
    if extra.is_empty() {
        return false;
    }
    let dl = cfg.currency_decimals.get(&cfg.local_currency).copied().unwrap_or(2);
    extra.iter().all(|l| {
        let small = l.local.abs() < Decimal::ONE && l.group.abs() < Decimal::ONE;
        let role = matches!(l.role, LineRole::Stock | LineRole::PriceDifference);
        let exact = match (&l.material, &l.plant) {
            (Some(m), Some(p)) => {
                let std = st
                    .prices
                    .get(&(m.clone(), p.clone()))
                    .copied()
                    .or_else(|| cfg.materials.get(m).filter(|x| x.price_control == PriceControl::Standard).and_then(|x| x.standard_price));
                let have = st.stock_of(m, p);
                std.is_some_and(|x| {
                    cfg.materials.get(m).is_some_and(|mm| mm.price_control == PriceControl::Standard)
                        && have.local == engine::round_to(have.quantity * x, dl)
                })
            }
            _ => false,
        };
        small && role && exact
    })
}

/// The part of the state a reversal must restore: everything except the documents
/// themselves, their numbering, the reversal marks, the debit/credit turnover (a reversal
/// adds to both sides) and the open items of the two documents (they clear each other);
/// balances, stock and open receipts with nothing left on them count as absent.
fn ledger_view(st: &State) -> State {
    let mut v = st.clone();
    v.documents.clear();
    v.order.clear();
    v.counters.clear();
    v.reversed.clear();
    v.turnover.clear();
    v.daily.clear();
    v.balances.retain(|_, b| !(b.local.is_zero() && b.group.is_zero()));
    v.stock.retain(|_, b| !(b.quantity.is_zero() && b.local.is_zero() && b.group.is_zero()));
    v.open_receipts.retain(|_, r| {
        ![r.received_quantity, r.received_doc, r.received_local, r.received_group, r.quantity, r.doc, r.local, r.group].iter().all(Decimal::is_zero)
    });
    // The date of the last movement records the reversal date too.
    for r in v.open_receipts.values_mut() {
        r.last_date = Date::new(2000, 1, 1);
    }
    v.dims.balances.retain(|_, b| !(b.local.is_zero() && b.group.is_zero()));
    // Actual consumption per period (encumbrance module): like the turnover, a reversal on
    // another date moves it between periods.
    v.encumbrance.actual.clear();
    // Registers that keep the history of documents (purchase orders with their receipt
    // history, parked documents, contracts, sales documents, service orders, release
    // records, payables/receivables and tax registers, cheques, valuation runs, asset runs)
    // record the reversal instead of forgetting the document: not compared.
    v.logistics = Default::default();
    v.gl = Default::default();
    v.contracts = Default::default();
    v.sales = Default::default();
    v.service = Default::default();
    v.controls = Default::default();
    v.apar = Default::default();
    v.tax = Default::default();
    v.register = Default::default();
    v.fx_runs.clear();
    v.asset_runs.clear();
    v
}

/// Drop the open-item records of documents that did not exist before (the reversed document
/// and its reversal clear each other's items).
fn without_new_items(v: &mut State, before: &State) {
    let new = |r: &ItemRef| !before.documents.contains_key(&r.document);
    v.open.retain(|r| !new(r));
    v.cleared.retain(|r, _| !new(r));
    v.blocks.retain(|r, _| !new(r));
    v.baselines.retain(|r, _| !new(r));
    v.fx_items.retain(|r, _| !new(r));
    // Asset values of the two documents (they net to zero in the register).
    for entries in v.asset_entries.values_mut() {
        entries.retain(|e| before.documents.contains_key(&e.document));
    }
    v.asset_entries.retain(|_, e| !e.is_empty());
    // Inspection lots opened by the reversed receipt (the reversal cancels them).
    v.quality.lots.retain(|r, _| !new(r));
    v.quality.certificates_for_lot.retain(|r| !new(r));
    for set in v.open_by_account.values_mut() {
        set.retain(|r| !new(r));
    }
    v.open_by_account.retain(|_, s| !s.is_empty());
    for set in v.cleared_on.values_mut() {
        set.retain(|r| !new(r));
    }
    v.cleared_on.retain(|_, s| !s.is_empty());
}

/// Post and reverse gives back the state before the posting (`ledger_view`); the error
/// names the parts of the state that differ.
pub fn restored(before: &State, after: &State) -> Result<(), String> {
    let (a, mut b) = (ledger_view(before), ledger_view(after));
    without_new_items(&mut b, before);
    if a == b {
        return Ok(());
    }
    let mut diff = Vec::new();
    macro_rules! field {
        ($($f:ident),*) => {
            $(if a.$f != b.$f {
                let (x, y) = (format!("{:?}", a.$f), format!("{:?}", b.$f));
                // Show the neighbourhood of the first difference.
                let at = x.chars().zip(y.chars()).take_while(|(p, q)| p == q).count().saturating_sub(200);
                let x: String = x.chars().skip(at).take(500).collect();
                let y: String = y.chars().skip(at).take(500).collect();
                diff.push(format!("{} (from character {at}): before {x} after {y}", stringify!($f)));
            })*
        };
    }
    field!(
        stock,
        open_receipts,
        balances,
        open,
        cleared,
        blocks,
        baselines,
        prices,
        open_by_account,
        cleared_on,
        fx_runs,
        fx_items,
        register,
        apar,
        tax,
        sales,
        gl,
        logistics,
        contracts,
        service,
        controls,
        quality,
        asset_entries,
        asset_runs,
        asset_grir,
        planning,
        controlling,
        projects,
        dims
    );
    if diff.is_empty() {
        diff.push(s("a part of the state outside the compared fields"));
    }
    Err(format!("post and reverse does not restore the state: {}", diff.join("; ")))
}

/// State rebuilt from its documents stored as JSON (the state itself is derived data).
pub fn state_from_json(st: &State) -> Result<State, String> {
    let docs: Vec<&Document> = st.order.iter().filter_map(|n| st.documents.get(n)).collect();
    let text = serde_json::to_string(&docs).map_err(|e| format!("documents do not serialise: {e}"))?;
    let back: Vec<Document> = serde_json::from_str(&text).map_err(|e| format!("documents do not read back: {e}"))?;
    let mut rebuilt = State::default();
    for d in back {
        rebuilt.apply_document(d).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    Ok(rebuilt)
}

/// The request posted on the configuration, the state and the request read back from JSON
/// gives exactly the answer of the live objects (document or rejection).
pub fn json_repost(cfg: &Config, st: &State, req: &Request, ctx: &Context, expected: &Result<engine::Posting, Rejection>) -> Result<(), String> {
    let c = serde_json::to_string(cfg).map_err(|e| format!("config does not serialise: {e}"))?;
    let cfg2: Config = serde_json::from_str(&c).map_err(|e| format!("config does not read back: {e}"))?;
    let r = serde_json::to_string(req).map_err(|e| format!("request does not serialise: {e}"))?;
    let req2: Request = serde_json::from_str(&r).map_err(|e| format!("request does not read back: {e}"))?;
    let st2 = state_from_json(st)?;
    let got = engine::post_with(&cfg2, &st2, &req2, ctx);
    if &got != expected {
        let short = |x: &Result<engine::Posting, Rejection>| -> String {
            match x {
                Ok(p) => format!("document {} hash {}", p.document.number, p.document.hash),
                Err(e) => format!("rejection {e:?}"),
            }
        };
        return Err(format!("posting after a JSON round trip differs: {} vs {} for {r}", short(&got), short(expected)));
    }
    Ok(())
}

/// Quantity-level audit, GR/IR of fully invoiced order lines, and nothing left on an object
/// after its full settlement.
pub fn deep_check(cfg: &Config, st: &State, req: &Request) -> Result<(), String> {
    // The proofs `check::audit_with` adds to the audit (the audit itself runs with
    // `full_checks`), with their report for the GR/IR check below.
    let report = ledger_kernel::quantity::prove(cfg, st)?;
    for o in &report.orders {
        if o.open_quantity.is_zero() && !o.received_quantity.is_zero() {
            let ledger = o.ledger.unwrap_or_default();
            if !o.open_value.is_zero() || !ledger.is_zero() {
                return Err(format!("order line {} is fully invoiced but GR/IR keeps {} (ledger {ledger}): {o:?}", o.key, o.open_value));
            }
        }
    }
    if let Request::Controlling(ledger_kernel::controlling::ControllingRequest::Settle(s)) = req {
        if s.full {
            let v = st.controlling.balance(&s.sender, None);
            if !v.local.is_zero() || !v.group.is_zero() {
                return Err(format!("{:?} fully settled but keeps {} / {}", s.sender, v.local, v.group));
            }
        }
    }
    Ok(())
}

pub fn config_round_trip(cfg: &Config) {
    let text = serde_json::to_string(cfg).unwrap_or_else(|e| panic!("config does not serialise: {e}"));
    let back: Config = serde_json::from_str(&text).unwrap_or_else(|e| panic!("config does not read back: {e}"));
    assert_eq!(&back, cfg, "config changes in a JSON round trip");
    let again = serde_json::to_string(&back).unwrap_or_default();
    assert_eq!(text, again, "config JSON is not stable");
}

pub fn request_round_trip(req: &Request) {
    let text = serde_json::to_string(req).unwrap_or_else(|e| panic!("request does not serialise: {e}"));
    let back: Request = serde_json::from_str(&text).unwrap_or_else(|e| panic!("request does not read back: {e}: {text}"));
    assert_eq!(&back, req, "request changes in a JSON round trip");
}

pub fn document_round_trip(d: &Document) {
    let text = serde_json::to_string(d).unwrap_or_else(|e| panic!("document does not serialise: {e}"));
    let back: Document = serde_json::from_str(&text).unwrap_or_else(|e| panic!("document does not read back: {e}"));
    assert_eq!(&back, d, "document {} changes in a JSON round trip", d.number);
    assert_eq!(serde_json::to_string(&back).unwrap_or_default(), text, "document {} JSON is not stable", d.number);
}

/// The state is derived from the documents: storing them as JSON and applying them again,
/// in order, gives the same state.
pub fn state_round_trip(st: &State) {
    let docs: Vec<&Document> = st.order.iter().filter_map(|n| st.documents.get(n)).collect();
    assert_eq!(docs.len(), st.order.len(), "state order names a missing document");
    let text = serde_json::to_string(&docs).unwrap_or_else(|e| panic!("documents do not serialise: {e}"));
    let back: Vec<Document> = serde_json::from_str(&text).unwrap_or_else(|e| panic!("documents do not read back: {e}"));
    let mut rebuilt = State::default();
    for d in back {
        rebuilt.apply_document(d).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    assert!(rebuilt == *st, "state rebuilt from the stored documents differs from the live state");
}

// ---------------------------------------------------------------- hostile input

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The innermost frame of the kernel or of the tests in the current backtrace (a panic in a
/// library, such as a decimal overflow, is reported where the kernel called it).
pub fn kernel_frame() -> String {
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    bt.lines()
        .map(str::trim)
        .find(|l| {
            l.starts_with("at ")
                && (l.contains("/src/") || l.contains("./src/"))
                && !l.contains(".cargo")
                && !l.contains("/rustc/")
                && !l.contains("library/")
        })
        .unwrap_or("")
        .to_string()
}

/// Panics print the kernel frame they come from (see `kernel_frame`).
pub fn located_panics() {
    panic::set_hook(Box::new(|info| {
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|x| x.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        eprintln!("panicked at {at} ({}): {msg}", kernel_frame());
    }));
}

/// Silence the default panic output and remember the last message (with its location).
pub fn quiet_panics() {
    panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|x| x.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let mut at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        if at.contains(".cargo") {
            at = format!("{at} ({})", kernel_frame());
        }
        LAST_PANIC.with(|p| *p.borrow_mut() = Some(format!("{at}: {msg}")));
    }));
}

/// Run `f`; a panic comes back as its message.
pub fn no_panic<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    LAST_PANIC.with(|p| *p.borrow_mut() = None);
    panic::catch_unwind(AssertUnwindSafe(f)).map_err(|_| LAST_PANIC.with(|p| p.borrow_mut().take()).unwrap_or_else(|| s("panic")))
}

/// Decimal strings at and around the limits.
pub const DECIMALS: &[&str] = &[
    "0",
    "-0",
    "0.00",
    "1",
    "-1",
    "0.0000000000000000000000000001",
    "-0.0000000000000000000000000001",
    "79228162514264337593543950335",
    "-79228162514264337593543950335",
    "7922816251426433759354395033.5",
    "39614081257132168796771975168",
    "9999999999999999999",
    "-9999999999999999999",
    "100000000000000",
    "123456789012.123456789",
    "0.5",
    "0.005",
    "-0.005",
    "1000",
    "100",
];

pub const NUMBERS: &[i128] = &[
    0,
    1,
    -1,
    2,
    12,
    13,
    28,
    29,
    30,
    31,
    32,
    59,
    60,
    366,
    999,
    1000,
    9999,
    10000,
    i32::MAX as i128,
    i32::MIN as i128,
    u32::MAX as i128,
    i64::MAX as i128,
    i64::MIN as i128,
    u64::MAX as i128,
];

pub const STRINGS: &[&str] = &["", " ", "NOPE", "0", "01", "X", "ÄÖ漢字🙂", "\u{0}", "-1", "1e400", "NaN", "2026-02-30"];

/// Dates at the edges of the calendar and the fiscal year.
pub const DATES: &[(i64, i64, i64)] = &[
    (2026, 2, 29),
    (2028, 2, 29),
    (2026, 13, 1),
    (2026, 0, 1),
    (2026, 4, 0),
    (2026, 4, 31),
    (2026, 12, 31),
    (2027, 1, 1),
    (2027, 3, 31),
    (2026, 4, 1),
    (0, 1, 1),
    (-1, 12, 31),
    (9999, 12, 31),
    (i32::MAX as i64, 12, 31),
    (i32::MIN as i64, 1, 1),
    (1970, 1, 1),
    (2100, 2, 29),
];

fn is_decimal(x: &str) -> bool {
    !x.is_empty() && x.parse::<Decimal>().is_ok() && x.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

fn is_date(v: &Value) -> bool {
    matches!(v, Value::Object(m) if m.len() == 3 && m.contains_key("y") && m.contains_key("m") && m.contains_key("d"))
}

fn pick<'a, T>(rng: &mut Rng, xs: &'a [T]) -> &'a T {
    let i = rng.below(xs.len() as u64) as usize;
    &xs[i]
}

/// Every place (path) in a JSON value, as a list of keys / indexes.
fn paths(v: &Value, here: &mut Vec<Key>, out: &mut Vec<Vec<Key>>) {
    out.push(here.clone());
    match v {
        Value::Object(m) => {
            if is_date(v) {
                // A date is mutated as a whole and per field.
            }
            for (k, x) in m {
                here.push(Key::Field(k.clone()));
                paths(x, here, out);
                here.pop();
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate().take(64) {
                here.push(Key::Index(i));
                paths(x, here, out);
                here.pop();
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug)]
enum Key {
    Field(String),
    Index(usize),
}

fn at<'a>(v: &'a mut Value, path: &[Key]) -> Option<&'a mut Value> {
    let mut cur = v;
    for k in path {
        cur = match (k, cur) {
            (Key::Field(f), Value::Object(m)) => m.get_mut(f)?,
            (Key::Index(i), Value::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Strings worth swapping in: names that exist (accounts, documents, partners, ...).
pub fn pool(cfg: &Config, st: &State) -> Vec<String> {
    let mut p: Vec<String> = Vec::new();
    p.extend(cfg.accounts.keys().take(40).cloned());
    p.extend(cfg.partners.keys().take(20).cloned());
    p.extend(cfg.series.keys().take(20).cloned());
    p.extend(cfg.currency_decimals.keys().cloned());
    p.extend(cfg.materials.keys().take(20).cloned());
    p.extend(st.order.iter().rev().take(30).cloned());
    p
}

/// Change one place of a JSON value in a hostile way.
pub fn mutate(rng: &mut Rng, v: &mut Value, names: &[String]) {
    let mut all = Vec::new();
    paths(v, &mut Vec::new(), &mut all);
    if all.is_empty() {
        return;
    }
    let path = pick(rng, &all).clone();
    let Some(target) = at(v, &path) else { return };
    if is_date(target) && rng.below(2) == 0 {
        let (y, m, d) = *pick(rng, DATES);
        *target = serde_json::json!({"y": y, "m": m, "d": d});
        return;
    }
    let new = match target {
        Value::Null => match rng.below(4) {
            0 => Value::String(pick(rng, DECIMALS).to_string()),
            1 => Value::String(pick(rng, names).clone()),
            2 => serde_json::json!(*pick(rng, NUMBERS) as i64),
            _ => Value::Bool(true),
        },
        Value::Bool(b) => Value::Bool(!*b),
        Value::Number(_) => {
            let n = *pick(rng, NUMBERS);
            if let Ok(x) = i64::try_from(n) {
                serde_json::json!(x)
            } else if let Ok(x) = u64::try_from(n) {
                serde_json::json!(x)
            } else {
                serde_json::json!(0)
            }
        }
        Value::String(x) if is_decimal(x) => match rng.below(5) {
            0..=2 => Value::String(pick(rng, DECIMALS).to_string()),
            3 => {
                let d: Decimal = x.parse().unwrap_or_default();
                Value::String((-d).to_string())
            }
            _ => {
                let d: Decimal = x.parse().unwrap_or_default();
                let f = Decimal::from(10_i64.pow(rng.below(15) as u32));
                Value::String(d.checked_mul(f).unwrap_or(Decimal::MAX).to_string())
            }
        },
        Value::String(_) => match rng.below(3) {
            0 if !names.is_empty() => Value::String(pick(rng, names).clone()),
            1 => Value::String("A".repeat(1 + rng.below(5000) as usize)),
            _ => Value::String(pick(rng, STRINGS).to_string()),
        },
        Value::Array(a) => {
            let mut a = a.clone();
            match rng.below(4) {
                0 => a.clear(),
                1 if !a.is_empty() => {
                    let i = rng.below(a.len() as u64) as usize;
                    a.remove(i);
                }
                2 if !a.is_empty() => {
                    let i = rng.below(a.len() as u64) as usize;
                    let x = a[i].clone();
                    let n = *pick(rng, &[1_usize, 2, 10, 1000, 1500]);
                    for _ in 0..n {
                        a.push(x.clone());
                    }
                }
                _ => a.reverse(),
            }
            Value::Array(a)
        }
        Value::Object(m) => {
            let mut m = m.clone();
            if !m.is_empty() {
                let keys: Vec<String> = m.keys().cloned().collect();
                let k = pick(rng, &keys).clone();
                if rng.below(2) == 0 {
                    m.remove(&k);
                } else {
                    m.insert(k, Value::Null);
                }
            }
            Value::Object(m)
        }
    };
    *target = new;
}

/// What one hostile case did.
#[derive(Debug, Default)]
pub struct FuzzStats {
    pub cases: usize,
    pub unreadable: usize,
    pub rejected: usize,
    pub accepted: usize,
    /// panic message -> (count, first input JSON, truncated)
    pub panics: BTreeMap<String, (usize, String)>,
}

impl FuzzStats {
    pub fn report(&self, what: &str) {
        println!(
            "{what}: {} cases, {} unreadable JSON, {} rejected, {} accepted, {} distinct panics",
            self.cases,
            self.unreadable,
            self.rejected,
            self.accepted,
            self.panics.len()
        );
        for (msg, (n, input)) in &self.panics {
            println!("PANIC x{n}: {msg}\n  input: {input}");
        }
    }

    pub fn record_panic(&mut self, msg: String, input: &str) {
        let short: String = input.chars().take(1500).collect();
        // Group by location: the message after the location may hold values.
        let key = msg.chars().take(200).collect::<String>();
        let e = self.panics.entry(key).or_insert((0, short));
        e.0 += 1;
    }
}

/// Post hostile variants of each recorded request on the state it was posted on: nothing
/// may panic, and whatever the engine accepts must still balance and pass the audit.
pub fn fuzz_steps(cfg: &Config, steps: &[Step], seed: u64, per_step: usize, out: &mut FuzzStats) {
    let mut rng = Rng::new(seed);
    for st in steps {
        let names = pool(cfg, &st.state);
        let base = serde_json::to_value(&st.request).unwrap_or(Value::Null);
        for _ in 0..per_step {
            let mut v = base.clone();
            for _ in 0..1 + rng.below(3) {
                mutate(&mut rng, &mut v, &names);
            }
            out.cases += 1;
            let text = v.to_string();
            let req: Request = match no_panic(|| serde_json::from_value::<Request>(v.clone())) {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => {
                    out.unreadable += 1;
                    continue;
                }
                Err(p) => {
                    out.record_panic(format!("deserialise: {p}"), &text);
                    continue;
                }
            };
            let res = no_panic(|| -> Result<bool, String> {
                let r = engine::post_with(cfg, &st.state, &req, &st.ctx);
                match r {
                    Err(_) => Ok(false),
                    Ok(p) => {
                        let mut state = st.state.clone();
                        let d = p.document.clone();
                        state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
                        check::document(&d)?;
                        check::audit(cfg, &state)?;
                        Ok(true)
                    }
                }
            });
            match res {
                Ok(Ok(true)) => out.accepted += 1,
                Ok(Ok(false)) => out.rejected += 1,
                Ok(Err(e)) => out.record_panic(format!("invariant broken by accepted hostile input: {e}"), &text),
                Err(p) => out.record_panic(p, &text),
            }
        }
    }
}

/// Hostile variants of the configuration: whatever reads back as a configuration must not
/// make the engine panic on the recorded requests.
pub fn fuzz_config(cfg: &Config, steps: &[Step], seed: u64, cases: usize, out: &mut FuzzStats) {
    let mut rng = Rng::new(seed);
    let base = serde_json::to_value(cfg).unwrap_or(Value::Null);
    let names = pool(cfg, &State::default());
    if steps.is_empty() {
        return;
    }
    for _ in 0..cases {
        let mut v = base.clone();
        for _ in 0..1 + rng.below(3) {
            mutate(&mut rng, &mut v, &names);
        }
        let Ok(c) = serde_json::from_value::<Config>(v.clone()) else {
            out.unreadable += 1;
            continue;
        };
        let i = rng.below(steps.len() as u64) as usize;
        let st = &steps[i];
        out.cases += 1;
        match no_panic(|| engine::post_with(&c, &st.state, &st.request, &st.ctx).is_ok()) {
            Ok(true) => out.accepted += 1,
            Ok(false) => out.rejected += 1,
            Err(p) => {
                // Keep the diff small: name what was changed, not the whole configuration.
                let changed = diff_summary(&base, &v);
                out.record_panic(p, &format!("{} | request: {}", changed, serde_json::to_string(&st.request).unwrap_or_default()));
            }
        }
    }
}

fn diff_summary(a: &Value, b: &Value) -> String {
    fn walk(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
        if out.len() > 5 {
            return;
        }
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for (k, va) in x {
                    match y.get(k) {
                        Some(vb) => walk(va, vb, &format!("{path}.{k}"), out),
                        None => out.push(format!("{path}.{k} removed")),
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                    walk(va, vb, &format!("{path}[{i}]"), out);
                }
            }
            _ if a != b => {
                let t: String = b.to_string().chars().take(120).collect();
                out.push(format!("{path} = {t}"));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(a, b, "", &mut out);
    out.join("; ")
}

/// `check::document`, showing where the stored form differs when a document does not read
/// back identical.
pub fn document_checked(d: &Document) -> Result<(), String> {
    check::document(d).map_err(|e| {
        let a = serde_json::to_string(d).unwrap_or_default();
        let b = serde_json::from_str::<Document>(&a).ok().and_then(|x| serde_json::to_string(&x).ok()).unwrap_or_default();
        let at = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count().saturating_sub(200);
        let w = |t: &str| t.chars().skip(at).take(500).collect::<String>();
        format!("{e}: stored {} read back {}", w(&a), w(&b))
    })
}
