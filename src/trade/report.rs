//! Registers and reports derived from the trade records of live documents (pure functions).

use super::*;
use crate::engine;

/// Everything the trade records say, from documents that are neither reversed nor reversals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TradeRegister {
    /// Bill-of-entry number -> (document, record).
    pub boes: BTreeMap<String, (String, BoeRecord)>,
    /// Provisional bill-of-entry number -> (document, final assessment).
    pub finals: BTreeMap<String, (String, BoeFinalRecord)>,
    /// Shipping-bill number -> (document, posting date, record).
    pub sbs: BTreeMap<String, (String, Date, SbRecord)>,
    /// (document, date, event) in posting order.
    pub incentives: Vec<(String, Date, IncentiveEvent)>,
    /// Licence -> (document, event): redeemed or defaulted.
    pub licence_events: BTreeMap<String, (String, LicenceEvent)>,
    pub eway: BTreeMap<String, (String, EwayRecord)>,
    pub eway_cancelled: BTreeMap<String, crate::tax::Stamp>,
}

pub fn register(st: &State) -> TradeRegister {
    let mut r = TradeRegister::default();
    for d in live(st) {
        let Some(rec) = d.trade.as_deref() else { continue };
        match rec {
            TradeRecord::BillOfEntry(b) => {
                r.boes.insert(b.number.clone(), (d.number.clone(), b.clone()));
            }
            TradeRecord::BoeFinal(f) => {
                r.finals.insert(f.bill.clone(), (d.number.clone(), f.clone()));
            }
            TradeRecord::ShippingBill(s) => {
                r.sbs.insert(s.number.clone(), (d.number.clone(), d.date, s.clone()));
            }
            TradeRecord::Incentive(e) => r.incentives.push((d.number.clone(), d.date, e.clone())),
            TradeRecord::Licence(e) => {
                let l = match e {
                    LicenceEvent::Redeemed { licence, .. } | LicenceEvent::Defaulted { licence, .. } => licence.clone(),
                };
                r.licence_events.insert(l, (d.number.clone(), e.clone()));
            }
            TradeRecord::Eway(e) => {
                r.eway.insert(e.number.clone(), (d.number.clone(), e.clone()));
            }
            TradeRecord::EwayCancelled { number, at } => {
                r.eway_cancelled.insert(number.clone(), *at);
            }
            TradeRecord::Grant(_) => {}
        }
    }
    r
}

/// Bills of entry that count for licences. A warehousing bill and its ex-bond bill describe the
/// same goods: once cleared (or while `clearing` names it, during its clearance) the
/// warehousing bill is left out and the goods count through the ex-bond bill.
pub(crate) fn licence_bills<'a>(reg: &'a TradeRegister, clearing: Option<&'a str>) -> impl Iterator<Item = &'a BoeRecord> + 'a {
    let cleared: BTreeSet<&str> = reg
        .boes
        .values()
        .filter_map(|(_, b)| match &b.kind {
            BoeKind::ExBond { warehousing } => Some(warehousing.as_str()),
            _ => None,
        })
        .chain(clearing)
        .collect();
    reg.boes.values().map(|(_, b)| b).filter(move |b| !cleared.contains(b.number.as_str()))
}

/// Amount received for an incentive of a shipping bill.
pub fn received(reg: &TradeRegister, sb: &str, kind: IncentiveKind) -> Decimal {
    reg.incentives
        .iter()
        .filter_map(|(_, _, e)| match e {
            IncentiveEvent::Received { shipping_bill, kind: k, amount, .. } if shipping_bill == sb && *k == kind => Some(*amount),
            _ => None,
        })
        .sum()
}

/// Claim still receivable: claimed (when accrued) less what receipts cleared and recoveries
/// cancelled.
pub fn outstanding(reg: &TradeRegister, sb: &SbRecord, kind: IncentiveKind) -> Decimal {
    if !sb.accrued && kind != IncentiveKind::IgstRefund {
        return Decimal::ZERO;
    }
    let mut out = sb.claimed(kind);
    for (_, _, e) in &reg.incentives {
        match e {
            IncentiveEvent::Received { shipping_bill, kind: k, cleared, .. } if *shipping_bill == sb.number && *k == kind => out -= *cleared,
            IncentiveEvent::Recovered { shipping_bill, kind: k, cancelled, .. } if *shipping_bill == sb.number && *k == kind => out -= *cancelled,
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------- landed cost (TRD-025)

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandedRow {
    pub bill: String,
    pub document: String,
    pub description: String,
    pub value: Decimal,
    pub bcd: Decimal,
    pub sws: Decimal,
    pub other: Decimal,
    pub igst: Decimal,
    pub cess: Decimal,
    pub licence: Option<String>,
    /// Duties assessed but not paid (licence) or deferred (warehousing).
    pub not_paid: bool,
    /// Assessable value + duties that are cost (zero duty when not paid).
    pub landed: Decimal,
}

/// Landed cost per bill-of-entry item; a finally assessed bill shows the final figures (TRD-016).
pub fn landed_cost(st: &State) -> Vec<LandedRow> {
    let reg = register(st);
    let mut out = Vec::new();
    for (n, (doc, b)) in &reg.boes {
        let items = reg.finals.get(n).map_or(&b.items, |(_, f)| &f.items);
        for i in items {
            let not_paid = i.foregone || b.kind == BoeKind::Warehousing;
            out.push(LandedRow {
                bill: n.clone(),
                document: doc.clone(),
                description: i.description.clone(),
                value: i.value,
                bcd: i.bcd,
                sws: i.sws,
                other: i.other,
                igst: i.igst,
                cess: i.cess,
                licence: i.licence.clone(),
                not_paid,
                landed: i.value + if not_paid { Decimal::ZERO } else { i.cost_duty() },
            });
        }
    }
    out
}

// ---------------------------------------------------------------- licences (TRD-030..037)

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenceStatus {
    pub licence: String,
    pub scheme: Scheme,
    /// Assessable value imported under the licence.
    pub imports: Decimal,
    /// Duties foregone (cost duties, IGST, cess).
    pub duty_saved: Decimal,
    pub obligation: Decimal,
    /// FOB (company currency) of shipping bills under the licence up to the key date.
    pub fulfilled: Decimal,
    pub remaining: Decimal,
    pub deadline: Date,
    /// Capital goods: first block (due date, required, fulfilled by then, met).
    pub block: Option<(Date, Decimal, Decimal, bool)>,
    /// Duty that would be demanded if the rest of the obligation is not met (Ind AS 37
    /// disclosure); zero once the licence is closed.
    pub contingent: Decimal,
    pub redeemed: bool,
    pub defaulted: bool,
    pub closed: bool,
    pub overdue: bool,
    /// Status set on the licence, last day of import validity and whether it has passed at
    /// the key date (TRD-030).
    pub status: LicenceState,
    pub valid_until: Date,
    pub expired: bool,
    /// Quantity and value balances per licence item (TRD-032).
    pub items: Vec<super::licence::ItemBalance>,
}

pub fn licence_status(cfg: &Config, st: &State, licence: &str, key_date: Date) -> Result<LicenceStatus, Rejection> {
    let lic = cfg.trade.licences.get(licence).ok_or_else(|| Rejection::TradeInvalid(format!("licence {licence} not found")))?;
    let reg = register(st);
    status_of(cfg, &reg, licence, lic, key_date)
}

fn status_of(cfg: &Config, reg: &TradeRegister, licence: &str, lic: &Licence, key_date: Date) -> Result<LicenceStatus, Rejection> {
    let dl = engine::decimals(cfg, &cfg.local_currency)?;
    let items = || licence_bills(reg, None).flat_map(|b| b.items.iter()).filter(|i| i.licence.as_deref() == Some(licence));
    let imports = super::customs::sum(items().map(|i| i.value))?;
    let duty_saved = super::customs::sum(items().map(BoeItemRecord::total))?;
    let obligation = match lic.scheme {
        Scheme::AdvanceAuthorisation => lic.obligation.unwrap_or_default(),
        Scheme::CapitalGoods => engine::round_to(engine::mul(duty_saved, lic.multiple.unwrap_or_else(|| Decimal::new(6, 0)))?, dl),
    };
    let fob_until = |d: Date| -> Result<Decimal, Rejection> {
        super::customs::sum(reg.sbs.values().filter(|(_, _, s)| s.licence.as_deref() == Some(licence) && s.sb_date <= d).map(|(_, _, s)| s.fob_local))
    };
    let fulfilled = fob_until(key_date)?;
    let remaining = (obligation - fulfilled).max(Decimal::ZERO);
    let default_months = match lic.scheme {
        Scheme::AdvanceAuthorisation => 18,
        Scheme::CapitalGoods => 72,
    };
    let deadline = lic.issued.add_months(lic.months.unwrap_or(default_months), None);
    let block = match lic.scheme {
        Scheme::CapitalGoods => {
            let due = lic.issued.add_months(lic.block_months.unwrap_or(48), None);
            let required = engine::round_to(super::customs::pct(obligation, lic.block_pct.unwrap_or_else(|| Decimal::new(50, 0)))?, dl);
            let by_then = fob_until(due)?;
            Some((due, required, by_then, by_then >= required))
        }
        Scheme::AdvanceAuthorisation => None,
    };
    let ev = reg.licence_events.get(licence).map(|x| &x.1);
    let redeemed = matches!(ev, Some(LicenceEvent::Redeemed { .. }));
    let defaulted = matches!(ev, Some(LicenceEvent::Defaulted { .. }));
    let closed = redeemed || defaulted;
    let contingent = if closed || obligation.is_zero() {
        Decimal::ZERO
    } else {
        engine::round_to(engine::div(engine::mul(duty_saved, remaining)?, obligation)?, dl)
    };
    let block_missed = block.as_ref().is_some_and(|(due, _, _, met)| key_date > *due && !met);
    let overdue = !closed && remaining > Decimal::ZERO && (key_date > deadline || block_missed);
    Ok(LicenceStatus {
        licence: licence.to_string(),
        scheme: lic.scheme,
        imports,
        duty_saved,
        obligation,
        fulfilled,
        remaining,
        deadline,
        block,
        contingent,
        redeemed,
        defaulted,
        closed,
        overdue,
        status: lic.status,
        valid_until: super::licence::import_valid_until(cfg, lic),
        expired: key_date > super::licence::import_valid_until(cfg, lic),
        items: super::licence::item_balances(reg, licence, lic)?,
    })
}

/// Status of every licence; the total contingent liability is the sum of `contingent`.
pub fn licences(cfg: &Config, st: &State, key_date: Date) -> Result<Vec<LicenceStatus>, Rejection> {
    let reg = register(st);
    cfg.trade.licences.iter().map(|(n, l)| status_of(cfg, &reg, n, l, key_date)).collect()
}

// ---------------------------------------------------------------- exports (TRD-071)

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRow {
    pub shipping_bill: String,
    pub document: String,
    pub sb_date: Date,
    pub destination: Destination,
    pub fob_local: Decimal,
    /// Per kind: (claimed, received, outstanding).
    pub incentives: BTreeMap<IncentiveKind, (Decimal, Decimal, Decimal)>,
}

pub fn exports(st: &State) -> Vec<ExportRow> {
    let reg = register(st);
    reg.sbs
        .iter()
        .map(|(n, (doc, _, s))| ExportRow {
            shipping_bill: n.clone(),
            document: doc.clone(),
            sb_date: s.sb_date,
            destination: s.destination,
            fob_local: s.fob_local,
            incentives: [IncentiveKind::Drawback, IncentiveKind::Remission, IncentiveKind::IgstRefund]
                .into_iter()
                .filter(|k| !s.claimed(*k).is_zero() || !received(&reg, n, *k).is_zero())
                .map(|k| (k, (s.claimed(k), received(&reg, n, k), outstanding(&reg, s, k))))
                .collect(),
        })
        .collect()
}

// ---------------------------------------------------------------- realisation (TRD-062)

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Realisation {
    Realised,
    RealisedLate,
    PartlyRealised,
    Outstanding,
    Overdue,
    /// The invoice was cancelled (cleared by its reversal).
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RealisationRow {
    pub shipping_bill: String,
    pub invoice: ItemRef,
    pub currency: String,
    /// Invoice amount and the part still open (invoice currency).
    pub amount: Decimal,
    pub open: Decimal,
    /// Due date; none = no period in the regulations (the contract governs and the item
    /// carries no payment terms).
    pub due: Option<Date>,
    pub realised_on: Option<Date>,
    pub status: Realisation,
}

/// Amount of an item still open: the item itself, less open partial payments that refer to
/// it (invoice currency).
fn open_amount(st: &State, it: &ItemRef) -> Option<(Decimal, String)> {
    let d = st.documents.get(&it.document)?;
    let l = d.lines.iter().find(|l| l.no == it.line)?;
    let cur = d.line_currency(l).to_string();
    if !st.open.contains(it) {
        return Some((Decimal::ZERO, cur));
    }
    let mut open = l.doc;
    for r in &st.open {
        if r.document == it.document {
            continue;
        }
        if let Some(x) = st.documents.get(&r.document).and_then(|d| d.lines.iter().find(|l| l.no == r.line)) {
            if x.invoice_ref.as_ref() == Some(it) {
                open += x.doc;
            }
        }
    }
    Some((open, cur))
}

/// Status of an item against its due date at the key date.
fn item_status(st: &State, it: &ItemRef, open: Decimal, amount: Decimal, due: Option<Date>, key_date: Date) -> (Realisation, Option<Date>) {
    let cleared = st.cleared.get(it);
    let cancelled = cleared.and_then(|(by, _)| st.documents.get(by)).is_some_and(|d| d.reverses.as_deref() == Some(it.document.as_str()));
    let late = |on: Date| due.is_some_and(|d| on > d);
    if cancelled {
        (Realisation::Cancelled, None)
    } else if let Some((_, on)) = cleared {
        (if late(*on) { Realisation::RealisedLate } else { Realisation::Realised }, Some(*on))
    } else if late(key_date) {
        (Realisation::Overdue, None)
    } else if open != amount {
        (Realisation::PartlyRealised, None)
    } else {
        (Realisation::Outstanding, None)
    }
}

/// Realisation of export proceeds against the legal period at a key date (TRD-062, TRD-066):
/// from the date of export for goods, from the invoice date for services; the period is the
/// setting, else the regulations in force at that date (`fema`). Exports invoiced in rupees are
/// tracked too (twelve months from 1 October 2026); supplies to special economic zones and
/// deemed exports invoiced in rupees are left out.
pub fn realisation(cfg: &Config, st: &State, key_date: Date) -> Vec<RealisationRow> {
    let reg = register(st);
    let mut out = Vec::new();
    for (n, (_, _, s)) in &reg.sbs {
        for it in &s.invoices {
            let Some(d) = st.documents.get(&it.document) else { continue };
            let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
            let Some((open, cur)) = open_amount(st, it) else { continue };
            let rupee = cur == cfg.local_currency;
            if rupee && !matches!(s.destination, Destination::Export | Destination::Services) {
                continue;
            }
            let start = if s.destination == Destination::Services { d.date } else { s.sb_date };
            let months = cfg.trade.realisation_months.unwrap_or_else(|| super::fema::realisation_months(start, rupee));
            let due = Some(start.add_months(months, None));
            let (status, realised_on) = item_status(st, it, open, l.doc, due, key_date);
            out.push(RealisationRow { shipping_bill: n.clone(), invoice: it.clone(), currency: cur, amount: l.doc, open, due, realised_on, status });
        }
    }
    out
}

/// Bills of entry and the payment of their supplier item against the import payment period
/// (TRD-020): from the date of shipment (the bill-of-entry date when not stated), six months
/// for imports shipped before 1 October 2026, then the contract: the net due date of the
/// supplier item's payment terms (no due date without terms). The setting replaces both.
pub fn import_payments(cfg: &Config, st: &State, key_date: Date) -> Vec<RealisationRow> {
    let reg = register(st);
    let mut out = Vec::new();
    for (n, (_, b)) in &reg.boes {
        let Some(it) = &b.supplier_item else { continue };
        let Some(l) = st.documents.get(&it.document).and_then(|d| d.lines.iter().find(|l| l.no == it.line)) else { continue };
        let Some((open, cur)) = open_amount(st, it) else { continue };
        let start = b.shipped.unwrap_or(b.be_date);
        let due = match cfg.trade.import_payment_months.or_else(|| super::fema::import_payment_months(start)) {
            Some(m) => Some(start.add_months(m, None)),
            None => contract_due(cfg, st, it, l),
        };
        let (status, on) = item_status(st, it, open, l.doc, due, key_date);
        out.push(RealisationRow { shipping_bill: n.clone(), invoice: it.clone(), currency: cur, amount: l.doc, open, due, realised_on: on, status });
    }
    out
}

/// Net due date of an item that carries payment terms (the contract).
fn contract_due(cfg: &Config, st: &State, it: &ItemRef, l: &Line) -> Option<Date> {
    crate::items::terms_of(st, it, l)?;
    crate::terms::item_due(cfg, st, it).ok().map(|d| d.net)
}

/// Open export advances (customer down payments in foreign currency) not shipped within the
/// legal period at the key date (TRD-064): one year for advances received before 14 November
/// 2025, three years up to 30 September 2026, no period from 1 October 2026 (the setting
/// replaces all three). (item, partner, amount, received on, due).
pub fn export_advances(cfg: &Config, st: &State, key_date: Date) -> Vec<(ItemRef, Option<String>, Decimal, Date, Date)> {
    let mut out = Vec::new();
    for it in &st.open {
        let Some(d) = st.documents.get(&it.document) else { continue };
        let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
        let customer = cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer);
        if !customer || l.special.is_none() || d.line_currency(l) == cfg.local_currency || l.doc >= Decimal::ZERO {
            continue;
        }
        let Some(months) = cfg.trade.advance_months.or_else(|| super::fema::export_advance_months(d.date)) else { continue };
        let due = d.date.add_months(months, None);
        if key_date > due {
            out.push((it.clone(), l.partner.clone(), -l.doc, d.date, due));
        }
    }
    out
}

/// Advances paid abroad for imports (vendor down payments in foreign currency) still open, so
/// without the import they pay for, after the legal period at the key date (TRD-021): six
/// months from the remittance, three years for capital goods (down-payment indicators listed
/// as capital), for advances paid before 1 October 2026; from then the contract governs and
/// nothing is reported unless a period is set. (item, partner, amount, paid on, due).
pub fn import_advances(cfg: &Config, st: &State, key_date: Date) -> Vec<(ItemRef, Option<String>, Decimal, Date, Date)> {
    let mut out = Vec::new();
    for it in &st.open {
        let Some(d) = st.documents.get(&it.document) else { continue };
        let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
        let vendor = cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor);
        let Some(ind) = l.special.as_ref() else { continue };
        if !vendor || d.line_currency(l) == cfg.local_currency || l.doc <= Decimal::ZERO {
            continue;
        }
        let capital = cfg.trade.capital_advance_indicators.contains(ind);
        let set = if capital { cfg.trade.capital_advance_months } else { cfg.trade.import_advance_months };
        let Some(months) = set.or_else(|| super::fema::import_advance_months(d.date, capital)) else { continue };
        let due = d.date.add_months(months, None);
        if key_date > due {
            out.push((it.clone(), l.partner.clone(), l.doc, d.date, due));
        }
    }
    out
}
