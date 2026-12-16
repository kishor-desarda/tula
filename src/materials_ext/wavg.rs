//! Periodic weighted average (the materials spec MAT-181 to MAT-189, MAT-200 to MAT-202): the cost of the goods
//! issued in a period is the weighted average of the period, (opening value + receipts) /
//! (opening quantity + receipts), next to the moving average (the perpetual weighted average,
//! recomputed with every receipt), the standard price and the cost layers of FIFO, LIFO and
//! specific identification (`materials_ext::layers`). IAS 2 allows the weighted average "on a periodic
//! basis, or as each additional shipment is received"; this module is the first, the moving
//! average the second.
//!
//! * Method `PeriodicAverage` in `materials_options.cost_flow` (per valuation category or
//!   material); the material needs moving price control.
//! * During the period every movement posts exactly as for a moving-average material: the
//!   provisional issue cost is the moving average at the time of the issue (reference
//!   choice: it is known at posting, needs no estimate and keeps the stock value equal to the
//!   stock account at every moment).
//! * Period-close settlement (`AverageRun`, dated the last day of a fiscal period; optional
//!   material and plant filters): per valuation record, opening = the record's stock at the
//!   end of the day before the period (after the previous settlement); receipts = every stock
//!   increase of the period (order and other receipts, production receipts, transfers in,
//!   customer returns, inventory gains) and every value change without quantity (invoice
//!   differences, revaluations); issues = every other stock decrease of the period. A return
//!   to the vendor and a reversal undo a receipt (or an earlier period's issue): they count
//!   with the receipts at their value, so a return leaves at its original receipt cost. A
//!   movement and its reversal both dated in the period are left out (they cancel). Price
//!   differences of the record posted in the period (the part of an invoice difference whose
//!   goods were already gone) are taken back from the price-difference account into the
//!   average, so the consumed goods carry them through the average. The
//!   period's average is (opening value + receipts) / (opening quantity + receipts) in company
//!   and group currency; the issues take issued quantity x average (all of it when the closing
//!   stock is zero), spread over the issues by quantity, the last taking the rest.
//! * Posting (one document for the run): for each issue the difference between its average
//!   cost and its provisional cost goes to the line that took the issue's value (consumption,
//!   cost of sales, scrapping, inventory difference, production order; cost objects are
//!   derived from that line again), for a transfer to the receiving record (its stock; at a
//!   standard-price receiver its price differences), else to the record's price differences;
//!   the record's stock takes the total with a value-only movement. The closing stock is then
//!   worth closing quantity x average (to the rounding).
//! * After a settlement nothing may post to the record dated on or before its end (movements,
//!   value changes, reversals): reverse the settlement first. A settlement is reversed only
//!   while no later period of the record is settled. A period with issues must be settled
//!   before a later one; records settled for the period already are left alone, so the run
//!   can be repeated for records added since.
//! * A write-down to net realisable value is an allowance outside the stock value: it does
//!   not enter the average. A customer return valued by reference comes back at the cost of
//!   its delivery: the provisional cost while the delivery's period is open, the settled cost
//!   once a settlement in force trued the delivery up (`settled_issue`, read by the return's
//!   valuation), so the return takes back exactly the cost of sales the delivery bears.
//! * A return in the period of its delivery (MAT-200) is an un-issue: the return document
//!   notes the issue it was valued by (`ReturnRef`, from the sales delivery or a special-stock
//!   movement valued by reference), and the settlement takes its quantity and value off that
//!   issue instead of counting it as a receipt. The rest of the issue takes the period's
//!   average; the returned units never enter the average, so they neither dilute it at their
//!   provisional cost nor carry a difference. A later return of the same delivery comes back
//!   at the settled average (the units already returned are left out of the delivery's unit
//!   cost). A return of an issue of an earlier period, of another valuation record, or of
//!   more than is left of the issue counts as a receipt at its value, as before.
//! * Transfers between records settled in the same run (MAT-201): the difference of a transfer
//!   goes to the receiving record and enters its own average in the same run (a value
//!   receipt of the receiver, `transfers_in`). The run solves the records together by
//!   repeated substitution: each round settles every record with the transfer differences of
//!   the round before, until a round changes no transfer difference. Without a cycle this is
//!   settling senders before receivers (as many rounds as the longest chain); with transfers
//!   both ways (plant A to B and B to A in one period) each round shrinks the change by the
//!   share of the goods that went round, so it settles on a fixed point to the cent. The
//!   order of rounds and of records is fixed (record key), so the result is deterministic; a
//!   run that has not settled after 100 rounds is refused.
//! * Settlement sequence (MAT-202): the first settlement of a record needs every earlier
//!   period with issues of the record settled, unless those issues are dated before the start
//!   of the periodic average (`periodic_start` in the cost-flow settings, per material or
//!   valuation category). A period with only receipts and value changes needs no settlement:
//!   its average is its stock value. A period whose issues come out at their provisional cost
//!   (no difference) is still settled: the run then records the settlement without lines.
//! * The difference of a delivery whose cost of sales is deferred (revenue recognition with a
//!   deferred cost account) goes to the cost of sales account: the revenue schedule keeps the
//!   deferred cost at the delivery's value.
//! * A settlement is reversed on its own date (so that it and its reversal cancel out for a
//!   new run of the period).
//! * Negative stock follows the plant's option as for the moving average; a settlement of a
//!   record with stock below zero at the period end is refused.
//! * Refused: no quantity to average over (opening + receipts not above zero), and a closing
//!   stock below zero.

use super::layers::{method, takes_value, CostFlow};
use super::{standing, MaterialsRecord};
use crate::engine::{decimals, fiscal, share, standard_price, Draft};
use crate::logistics::{Amt, R};
use crate::model::*;
use crate::state::State;
use crate::valuation::{pd_line, real_plant, stock_line};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type RecordKey = (String, String);
type Triple = (Decimal, Decimal, Decimal);
type Pair = (Decimal, Decimal);

/// Settlement of the periodic weighted average for a period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AverageRun {
    /// Last day of the fiscal period settled.
    pub date: Date,
    /// Materials settled; empty = every periodic-average material.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<String>,
    /// Plants settled; empty = every plant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plants: Vec<String>,
}

/// One issue of the period: its provisional and its average cost (company, group currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AverageIssue {
    pub document: String,
    pub quantity: Decimal,
    pub provisional: (Decimal, Decimal),
    pub average: (Decimal, Decimal),
    /// A transfer: the receiving record (material, valuation key) took the difference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<(String, String)>,
    /// Returns in the issue's own period valued by reference to it (MAT-200), taken off the
    /// issue: `quantity` and `provisional` are what is left after them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returned: Vec<Unissued>,
}

/// Part of an issue taken back in its own period by a return valued by reference to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unissued {
    /// The return document.
    pub document: String,
    pub quantity: Decimal,
    /// Its value (company, group currency).
    pub value: (Decimal, Decimal),
}

/// A receipt valued by reference to the issue `document` (a customer return), noted on the
/// return document for the periodic average (MAT-200).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnRef {
    pub material: String,
    pub key: String,
    pub document: String,
}

/// What a settlement did for one valuation record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AverageRecord {
    pub material: String,
    pub key: String,
    pub from: Date,
    pub to: Date,
    /// Quantity, company and group value.
    pub opening: Triple,
    pub receipts: Triple,
    pub issues: Vec<AverageIssue>,
    /// Price differences of the record posted in the period (the part of invoice
    /// differences whose goods were gone), taken into the average (company, group currency).
    #[serde(default)]
    pub differences: (Decimal, Decimal),
    /// Differences of transfers into the record from records settled in the same run, taken
    /// into its average (company, group currency; MAT-201).
    #[serde(default)]
    pub transfers_in: (Decimal, Decimal),
    /// Closing stock at the average.
    pub closing: Triple,
}

impl AverageRecord {
    /// Difference posted to the record's stock (company, group currency).
    pub fn stock_change(&self) -> (Decimal, Decimal) {
        self.issues.iter().fold(self.differences, |a, i| (a.0 - (i.average.0 - i.provisional.0), a.1 - (i.average.1 - i.provisional.1)))
    }
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::StockRule { key: key.to_string(), reason }
}

/// The material is valued at the periodic weighted average.
pub fn periodic(cfg: &Config, mat: &str) -> bool {
    method(cfg, mat) == CostFlow::PeriodicAverage && !crate::materials_nonval::is_non_valuated(cfg, mat)
}

/// First day of the material's periodic weighted average, where set (its own, else its
/// valuation category's).
pub fn start(cfg: &Config, mat: &str) -> Option<Date> {
    let s = cfg.materials_options.cost_flow.as_ref()?;
    s.periodic_start.get(mat).or_else(|| cfg.materials.get(mat).and_then(|m| s.periodic_start.get(&m.valuation_class))).copied()
}

/// Receipts of a periodic-average material in `stock` valued by reference to the issue
/// `document` (customer returns), to be noted on the return document (MAT-200).
pub fn returns_of(cfg: &Config, stock: &[StockDelta], document: &str, mat: &str) -> Vec<ReturnRef> {
    let mut out: Vec<ReturnRef> = Vec::new();
    for x in stock.iter().filter(|x| x.material == mat && x.quantity > Decimal::ZERO && periodic(cfg, &x.material)) {
        let r = ReturnRef { material: x.material.clone(), key: x.plant.clone(), document: document.to_string() };
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// The issue a receipt of a document was valued by (a return noted with `returns_of`).
fn returned_from<'a>(d: &'a Document, x: &StockDelta) -> Option<&'a str> {
    if x.quantity <= Decimal::ZERO {
        return None;
    }
    let rec = d.materials.as_deref()?;
    rec.returned_from.iter().find(|r| r.material == x.material && r.key == x.plant).map(|r| r.document.as_str())
}

/// Settlements in force: valuation record -> end of its last settled period.
pub fn settled(st: &State) -> BTreeMap<RecordKey, Date> {
    let mut out: BTreeMap<RecordKey, Date> = BTreeMap::new();
    for d in standing(st) {
        let Some(rec) = d.materials.as_deref() else { continue };
        for a in &rec.average {
            let e = out.entry((a.material.clone(), a.key.clone())).or_insert(a.to);
            if a.to > *e {
                *e = a.to;
            }
        }
    }
    out
}

/// Records of a periodic-average material need moving price control, and nothing posts into
/// a settled period.
pub(crate) fn check(cfg: &Config, st: &State, d: &Draft) -> R<()> {
    if cfg.materials_options.cost_flow.is_none() {
        return Ok(());
    }
    let keys: BTreeSet<RecordKey> = d.stock.iter().filter(|x| periodic(cfg, &x.material)).map(|x| (x.material.clone(), x.plant.clone())).collect();
    if keys.is_empty() {
        return Ok(());
    }
    let done = settled(st);
    for (m, k) in &keys {
        if standard_price(cfg, st, m, k)?.is_some() {
            return Err(rule(m, "a periodic weighted average needs moving price control"));
        }
        if done.get(&(m.clone(), k.clone())).is_some_and(|t| d.date <= *t) {
            return Err(rule(m, "the period's weighted average of the material is settled: reverse the settlement first"));
        }
    }
    Ok(())
}

/// Reversal: of a settlement while no later period of its records is settled; of anything
/// else outside the settled periods.
pub(crate) fn reversal(cfg: &Config, st: &State, orig: &Document, d: &Draft) -> R<()> {
    let own = orig.materials.as_deref().map(|m| m.average.as_slice()).unwrap_or_default();
    if own.is_empty() {
        return check(cfg, st, d);
    }
    let done = settled(st);
    if own.iter().any(|a| done.get(&(a.material.clone(), a.key.clone())).is_some_and(|t| *t > a.to)) {
        return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a later period is settled: reverse its settlement first" });
    }
    // Dated in the settled period, the settlement and its reversal cancel out for the next
    // run of the period (and for the opening stock of the periods after it).
    if d.date != orig.date {
        return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a settlement is reversed on its own date" });
    }
    Ok(())
}

fn add(a: Triple, x: &StockDelta) -> Triple {
    (a.0 + x.quantity, a.1 + x.local, a.2 + x.group)
}

/// Where an issue's difference goes.
enum Target {
    Line(Box<Line>),
    Receiver(String, String),
}

fn target(cfg: &Config, st: &State, doc: &Document, x: &StockDelta) -> R<Target> {
    // A transfer: the receiving record of the same quantity.
    if let Some(y) = doc.stock.iter().find(|y| y.quantity == -x.quantity && (y.material != x.material || y.plant != x.plant)) {
        if standard_price(cfg, st, &y.material, &y.plant)?.is_some() {
            return Ok(Target::Line(Box::new(pd_line(cfg, &y.material, &y.plant, Amt::default())?)));
        }
        return Ok(Target::Receiver(y.material.clone(), y.plant.clone()));
    }
    let mine = |l: &&Line| takes_value(l.role) && l.material.as_deref() == Some(x.material.as_str());
    let exact = doc.lines.iter().filter(mine).find(|l| l.local == -x.local);
    let line = exact.or_else(|| doc.lines.iter().filter(mine).max_by_key(|l| l.local.abs()));
    let Some(l) = line else { return Ok(Target::Line(Box::new(pd_line(cfg, &x.material, &x.plant, Amt::default())?))) };
    let mut t = l.clone();
    // The goods issue of a delivery with deferred cost of sales: the revenue schedule holds the
    // deferred cost at the delivery's value, so the period's difference goes to cost of sales.
    if let Some(rv) = cfg.sales.revenue.as_ref() {
        if let (Some(dc), Some(ca)) = (rv.deferred_cost_account.as_deref(), rv.cost_account.as_deref()) {
            if t.account == dc {
                t.account = ca.to_string();
            }
        }
    }
    t.no = 0;
    t.quantity = None;
    t.payment_block = Vec::new();
    t.invoice_ref = None;
    t.noted = None;
    t.open_item = false;
    t.tax_code = None;
    t.currency = None;
    Ok(Target::Line(Box::new(t)))
}

/// Rounds of the joint settlement of records that transfer to each other (MAT-201).
const MAX_ROUNDS: usize = 100;

/// An issue of the period, after the returns that took part of it back (MAT-200).
struct Issue<'a> {
    doc: &'a Document,
    /// Quantity and provisional cost left (company, group currency).
    q: Decimal,
    l: Decimal,
    g: Decimal,
    returned: Vec<Unissued>,
    to: Target,
}

/// A record to settle: what its average is made of, apart from the transfer differences it
/// receives from records settled in the same run.
struct Plan<'a> {
    key: RecordKey,
    opening: Triple,
    /// Receipts of the period with the price differences taken into the average.
    receipts: Triple,
    differences: (Decimal, Decimal),
    issues: Vec<Issue<'a>>,
}

/// Average cost of each issue of `p` (company, group currency) with `inc` received from
/// transfers settled in the same run, and the total the issues take.
fn averages(p: &Plan, inc: Pair, dl: u32, dg: u32) -> R<(Vec<Pair>, Pair)> {
    let cq = p.opening.0.checked_add(p.receipts.0).ok_or(Rejection::Overflow)?;
    let cl = p.opening.1.checked_add(p.receipts.1).and_then(|v| v.checked_add(inc.0)).ok_or(Rejection::Overflow)?;
    let cg = p.opening.2.checked_add(p.receipts.2).and_then(|v| v.checked_add(inc.1)).ok_or(Rejection::Overflow)?;
    let iq: Decimal = p.issues.iter().map(|i| i.q).sum();
    let closing_q = cq - iq;
    let (tl, tg) = if closing_q.is_zero() { (cl, cg) } else { (share(cl, iq, cq, dl)?, share(cg, iq, cq, dg)?) };
    let (mut rl, mut rg) = (tl, tg);
    let mut out = Vec::with_capacity(p.issues.len());
    let count = p.issues.len();
    for (n, i) in p.issues.iter().enumerate() {
        let (al, ag) = if n + 1 == count {
            (rl, rg)
        } else if iq.is_zero() {
            (Decimal::ZERO, Decimal::ZERO)
        } else {
            (share(tl, i.q, iq, dl)?, share(tg, i.q, iq, dg)?)
        };
        rl -= al;
        rg -= ag;
        out.push((al, ag));
    }
    Ok((out, (tl, tg)))
}

/// The settlement document of a period.
pub(crate) fn run(cfg: &Config, st: &State, r: &AverageRun) -> R<Draft> {
    if cfg.materials_options.cost_flow.is_none() {
        return Err(Rejection::HeaderFieldRequired { field: "cost-flow settings" });
    }
    let (fy, p) = fiscal(cfg, r.date)?;
    if crate::gl::fiscal::period_end(cfg, fy, p) != Some(r.date) {
        return Err(rule("weighted average", "the settlement is dated the last day of a period"));
    }
    // First day of the period.
    let mut from = r.date;
    for _ in 0..400 {
        let prev = from.add_days(-1);
        if fiscal(cfg, prev).ok() != Some((fy, p)) {
            break;
        }
        from = prev;
    }
    let to = r.date;
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let wanted = |m: &str, k: &str| {
        periodic(cfg, m)
            && (r.materials.is_empty() || r.materials.iter().any(|x| x == m))
            && (r.plants.is_empty() || r.plants.iter().any(|x| x == real_plant(k)))
    };
    let inside = |dt: Date| dt >= from && dt <= to;
    // Movements and their reversals both dated in the period cancel: both left out. An issue
    // of an earlier period reversed in its own period needs no settlement either.
    let mut cancelled: BTreeSet<&str> = BTreeSet::new();
    let mut void: BTreeSet<&str> = BTreeSet::new();
    for d in st.documents.values() {
        if let Some(o) = d.reverses.as_deref().and_then(|n| st.documents.get(n)) {
            if inside(d.date) && inside(o.date) {
                cancelled.insert(d.number.as_str());
                cancelled.insert(o.number.as_str());
            }
            if o.date < from && fiscal(cfg, o.date).ok().is_some_and(|x| fiscal(cfg, d.date).ok() == Some(x)) {
                void.insert(o.number.as_str());
            }
        }
    }
    let done = settled(st);
    #[derive(Default)]
    struct Acc<'a> {
        opening: Triple,
        receipts: Triple,
        issues: Vec<(&'a Document, &'a StockDelta)>,
        returns: Vec<(&'a Document, &'a StockDelta, &'a str)>,
        differences: (Decimal, Decimal),
        gap: bool,
        first: bool,
    }
    // An issue: a stock decrease that is neither a reversal nor a return to the vendor (those
    // undo a receipt and count with the receipts at their value).
    let is_issue = |d: &Document, x: &StockDelta| {
        x.quantity < Decimal::ZERO
            && d.reverses.is_none()
            && !d
                .grir
                .iter()
                .any(|g| g.receipt && g.quantity < Decimal::ZERO && g.material == x.material && real_plant(&g.plant) == real_plant(&x.plant))
    };
    let mut acc: BTreeMap<RecordKey, Acc> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date > to {
            continue;
        }
        for x in d.stock.iter().filter(|x| wanted(&x.material, &x.plant)) {
            let key = (x.material.clone(), x.plant.clone());
            let last = done.get(&key).copied();
            let a = acc.entry(key).or_default();
            if d.date < from {
                a.opening = add(a.opening, x);
                // An earlier period with issues must be settled first (MAT-187, MAT-202): after
                // the last settlement, or since the start of the method before the first.
                let begun = start(cfg, &x.material).is_none_or(|s| d.date >= s);
                if is_issue(d, x) && !void.contains(d.number.as_str()) && begun {
                    match last {
                        Some(t) if d.date > t => a.gap = true,
                        None => a.first = true,
                        _ => {}
                    }
                }
            } else if !cancelled.contains(d.number.as_str()) {
                if is_issue(d, x) {
                    a.issues.push((d, x));
                } else if let Some(of) = returned_from(d, x) {
                    a.returns.push((d, x, of));
                } else {
                    a.receipts = add(a.receipts, x);
                }
            }
        }
        // Price differences of the record in the period go into the average.
        let own = d.materials.as_deref().is_some_and(|m| !m.average.is_empty());
        if d.date >= from && !own && !cancelled.contains(d.number.as_str()) {
            for l in d.lines.iter().filter(|l| l.role == LineRole::PriceDifference) {
                let (Some(m), Some(k)) = (l.material.as_deref(), l.plant.as_deref()) else { continue };
                if !wanted(m, k) {
                    continue;
                }
                let a = acc.entry((m.to_string(), k.to_string())).or_default();
                a.differences = (a.differences.0 + l.local, a.differences.1 + l.group);
            }
        }
    }
    let mut plans: Vec<Plan> = Vec::new();
    for ((m, k), mut a) in acc {
        if done.get(&(m.clone(), k.clone())).is_some_and(|t| *t >= from) || a.issues.is_empty() {
            continue;
        }
        if a.gap {
            return Err(rule(&m, "an earlier period with issues of the material is not settled: settle it first"));
        }
        if a.first {
            return Err(rule(
                &m,
                "the first settlement of the material needs the earlier periods with issues settled: settle them first or set the start of the periodic average",
            ));
        }
        let mut issues: Vec<Issue> = Vec::with_capacity(a.issues.len());
        for &(doc, x) in &a.issues {
            issues.push(Issue { doc, q: -x.quantity, l: -x.local, g: -x.group, returned: Vec::new(), to: target(cfg, st, doc, x)? });
        }
        // A return in the period of its issue takes its part off the issue (MAT-200).
        for (rd, rx, of) in &a.returns {
            match issues.iter_mut().find(|i| i.doc.number == *of && i.q >= rx.quantity) {
                Some(i) => {
                    i.q -= rx.quantity;
                    i.l -= rx.local;
                    i.g -= rx.group;
                    i.returned.push(Unissued { document: rd.number.clone(), quantity: rx.quantity, value: (rx.local, rx.group) });
                }
                None => a.receipts = add(a.receipts, rx),
            }
        }
        issues.retain(|i| !(i.q.is_zero() && i.l.is_zero() && i.g.is_zero()));
        let receipts = (a.receipts.0, a.receipts.1 + a.differences.0, a.receipts.2 + a.differences.1);
        let cq = a.opening.0 + receipts.0;
        if cq <= Decimal::ZERO {
            return Err(rule(&m, "no quantity to average over in the period"));
        }
        let iq: Decimal = issues.iter().map(|i| i.q).sum();
        if cq - iq < Decimal::ZERO {
            return Err(rule(&m, "a stock below zero at the end of the period cannot be averaged"));
        }
        plans.push(Plan { key: (m, k), opening: a.opening, receipts, differences: a.differences, issues });
    }
    // Transfers between records settled together (MAT-201): the receivers' averages take the
    // senders' differences; repeated until no transfer difference changes.
    let keys: BTreeSet<RecordKey> = plans.iter().map(|p| p.key.clone()).collect();
    let mut incoming: BTreeMap<RecordKey, (Decimal, Decimal)> = BTreeMap::new();
    let mut solved = None;
    for _ in 0..MAX_ROUNDS {
        let mut next: BTreeMap<RecordKey, (Decimal, Decimal)> = BTreeMap::new();
        let mut round = Vec::with_capacity(plans.len());
        for plan in &plans {
            let (av, total) = averages(plan, incoming.get(&plan.key).copied().unwrap_or_default(), dl, dg)?;
            for (i, (al, ag)) in plan.issues.iter().zip(&av) {
                if let Target::Receiver(m2, k2) = &i.to {
                    let rk = (m2.clone(), k2.clone());
                    if keys.contains(&rk) {
                        let e = next.entry(rk).or_default();
                        *e = (e.0 + (*al - i.l), e.1 + (*ag - i.g));
                    }
                }
            }
            round.push((av, total));
        }
        next.retain(|_, v| !(v.0.is_zero() && v.1.is_zero()));
        if next == incoming {
            solved = Some(round);
            break;
        }
        incoming = next;
    }
    let Some(solved) = solved else {
        return Err(rule("weighted average", "transfers between the records settled together do not reach a fixed average"));
    };
    let mut lines: Vec<Line> = Vec::new();
    let mut stock: Vec<StockDelta> = Vec::new();
    let mut records: Vec<AverageRecord> = Vec::new();
    for (plan, (av, (tl, tg))) in plans.into_iter().zip(solved) {
        let (m, k) = plan.key.clone();
        let inc = incoming.get(&plan.key).copied().unwrap_or_default();
        let mut issues = Vec::new();
        let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
        for (i, (al, ag)) in plan.issues.into_iter().zip(av) {
            let doc = i.doc;
            let (pl, pg) = (i.l, i.g);
            let (fl, fg) = (al - pl, ag - pg);
            let receiver = match &i.to {
                Target::Receiver(m2, k2) if !(fl.is_zero() && fg.is_zero()) => Some((m2.clone(), k2.clone())),
                _ => None,
            };
            issues.push(AverageIssue {
                document: doc.number.clone(),
                quantity: i.q,
                provisional: (pl, pg),
                average: (al, ag),
                receiver,
                returned: i.returned,
            });
            if fl.is_zero() && fg.is_zero() {
                continue;
            }
            sl -= fl;
            sg -= fg;
            let amt = Amt { doc: fl, local: fl, group: fg };
            match i.to {
                Target::Line(t) => {
                    let mut l = *t;
                    (l.doc, l.local, l.group) = (amt.doc, amt.local, amt.group);
                    l.text = Some(format!("Periodic weighted average: issue {}", doc.number));
                    lines.push(l);
                }
                Target::Receiver(m2, k2) => {
                    let mut l = stock_line(cfg, &m2, &k2, Decimal::ZERO, amt)?;
                    l.quantity = None;
                    l.text = Some(format!("Periodic weighted average: transfer {}", doc.number));
                    lines.push(l);
                    stock.push(StockDelta { material: m2, plant: k2, quantity: Decimal::ZERO, local: fl, group: fg });
                }
            }
        }
        // The price differences taken into the average leave their account.
        let (xl, xg) = plan.differences;
        if !(xl.is_zero() && xg.is_zero()) {
            let mut l = pd_line(cfg, &m, &k, Amt { doc: -xl, local: -xl, group: -xg })?;
            l.text = Some("Periodic weighted average: price differences of the period".to_string());
            lines.push(l);
            sl += xl;
            sg += xg;
        }
        if !(sl.is_zero() && sg.is_zero()) {
            let mut l = stock_line(cfg, &m, &k, Decimal::ZERO, Amt { doc: sl, local: sl, group: sg })?;
            l.quantity = None;
            l.text = Some("Periodic weighted average".to_string());
            lines.push(l);
            stock.push(StockDelta { material: m.clone(), plant: k.clone(), quantity: Decimal::ZERO, local: sl, group: sg });
        }
        let iq: Decimal = issues.iter().map(|i| i.quantity).sum();
        let cq = plan.opening.0 + plan.receipts.0;
        let (cl, cg) = (plan.opening.1 + plan.receipts.1 + inc.0, plan.opening.2 + plan.receipts.2 + inc.1);
        let closing = (cq - iq, cl - tl, cg - tg);
        records.push(AverageRecord {
            material: m,
            key: k,
            from,
            to,
            opening: plan.opening,
            receipts: plan.receipts,
            issues,
            differences: plan.differences,
            transfers_in: inc,
            closing,
        });
    }
    if records.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    // Issues at exactly their provisional cost: the settlement is recorded without lines
    // (the period is settled all the same, MAT-202).
    let event = lines.is_empty();
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: to,
        currency: cfg.local_currency.clone(),
        text: format!("Periodic weighted average {fy}/{p:02}"),
        lines,
        material_movement: !stock.is_empty(),
        stock,
        event,
        materials: Some(Box::new(MaterialsRecord { average: records, ..MaterialsRecord::default() })),
        ..Draft::default()
    })
}

/// `check::audit`: a settlement's stock movement of each record is the sum of its issues'
/// differences (plus the differences of transfers it received), and the closing stock it
/// reports is opening + receipts - average issues.
pub fn audit(st: &State) -> Result<(), String> {
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() {
            continue;
        }
        let Some(rec) = d.materials.as_deref() else { continue };
        if rec.average.is_empty() {
            continue;
        }
        let mut want: BTreeMap<RecordKey, (Decimal, Decimal)> = BTreeMap::new();
        for a in &rec.average {
            let (l, g) = a.stock_change();
            let e = want.entry((a.material.clone(), a.key.clone())).or_default();
            *e = (e.0 + l, e.1 + g);
            for i in &a.issues {
                if let Some(r) = &i.receiver {
                    let e = want.entry(r.clone()).or_default();
                    *e = (e.0 + i.average.0 - i.provisional.0, e.1 + i.average.1 - i.provisional.1);
                }
            }
            let iq: Decimal = a.issues.iter().map(|i| i.quantity).sum();
            let il: Decimal = a.issues.iter().map(|i| i.average.0).sum();
            let ig: Decimal = a.issues.iter().map(|i| i.average.1).sum();
            let close = (
                a.opening.0 + a.receipts.0 - iq,
                a.opening.1 + a.receipts.1 + a.transfers_in.0 - il,
                a.opening.2 + a.receipts.2 + a.transfers_in.1 - ig,
            );
            if close != a.closing {
                return Err(format!("document {n}: weighted average settlement of {} {} does not add up", a.material, a.key));
            }
        }
        let mut moved: BTreeMap<RecordKey, (Decimal, Decimal)> = BTreeMap::new();
        for x in &d.stock {
            let e = moved.entry((x.material.clone(), x.plant.clone())).or_default();
            *e = (e.0 + x.local, e.1 + x.group);
        }
        want.retain(|_, v| !(v.0.is_zero() && v.1.is_zero()));
        moved.retain(|_, v| !(v.0.is_zero() && v.1.is_zero()));
        if want != moved {
            return Err(format!("document {n}: weighted average settlement differs from its stock movements"));
        }
    }
    Ok(())
}

/// Periodic weighted average (MAT-188, MAT-200): what the settlements in force did to the
/// issues of `document` from the records of `mat` that `of` selects, so that a return valued
/// by reference to that issue comes back at its settled cost: the quantity that returns in
/// the issue's own period took back, and the change of the value still issued (company,
/// group currency): the settled cost of what is left minus the provisional cost issued.
pub fn settled_issue(st: &State, document: &str, mat: &str, of: &dyn Fn(&str) -> bool) -> Triple {
    let mut out = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for d in standing(st) {
        let Some(rec) = d.materials.as_deref() else { continue };
        for a in rec.average.iter().filter(|a| a.material == mat && of(&a.key)) {
            for i in a.issues.iter().filter(|i| i.document == document) {
                out = (out.0, out.1 + i.average.0 - i.provisional.0, out.2 + i.average.1 - i.provisional.1);
                for u in &i.returned {
                    out = (out.0 + u.quantity, out.1 - u.value.0, out.2 - u.value.1);
                }
            }
        }
    }
    out
}
