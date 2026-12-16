//! Export regimes kept as registers over the ledger (TRD-039, 040, 069): the bond / letter of
//! undertaking register for exports without payment of tax, the net foreign-exchange
//! position of a unit in a special economic zone or an export-oriented unit, and merchanting
//! trade (goods bought abroad and sold abroad without entering India).

use super::*;
use crate::engine::{div, mul, round_to};

// ---------------------------------------------------------------- TRD-039

/// Kind of a bond for exports without payment of tax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BondKind {
    /// A bond for one amount; exports debit it and proof of export restores it.
    #[default]
    Running,
    /// A bond for one consignment or a fixed set; never restored.
    Fixed,
    /// Letter of undertaking: no amount, nothing is debited.
    Undertaking,
}

/// A bond or letter of undertaking (TRD-039). Exports under it carry its reference on the
/// invoice (`TaxHeader::lut`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bond {
    pub kind: BondKind,
    /// Bond amount (company currency).
    pub amount: Decimal,
    /// Tax the bond secures, in % of the taxable value of the export (default 18: the IGST
    /// that would be payable).
    pub tax_pct: Option<Decimal>,
    /// Restore the debit only when the export proceeds are realised (the invoice item is
    /// cleared) instead of at proof of export (the shipping bill).
    pub restore_on_realisation: bool,
    /// Accept an export whose secured tax exceeds the bond's free balance (the register then
    /// shows it as exceeded). Off by default: a compliance pack's hook refuses such an export
    /// (reference behaviour, issue #230).
    pub allow_excess: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondEntry {
    pub date: Date,
    pub document: String,
    /// Debit (tax secured on an export) and credit (restored).
    pub debit: Decimal,
    pub credit: Decimal,
    /// Bond amount still free after the entry (none for a letter of undertaking).
    pub balance: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondRegister {
    pub bond: String,
    pub kind: BondKind,
    pub amount: Decimal,
    pub entries: Vec<BondEntry>,
    /// Tax secured on exports not yet restored at the key date.
    pub outstanding: Decimal,
    /// The free balance went below zero on some day: exports exceeded the bond.
    pub exceeded: bool,
}

/// Taxable value (company currency, positive) of the zero-rated output items of a document.
fn export_value(cfg: &Config, d: &Document) -> Decimal {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut v = Decimal::ZERO;
    for t in d.tax_items.iter().filter(|t| t.kind == crate::tax::TaxKind::Output && t.item == crate::tax::ItemKind::Normal) {
        let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
        if first && seen.insert(t.code.as_str()) {
            v = v.saturating_sub(t.base_local);
        }
    }
    v
}

/// The register of a bond at a key date (TRD-039): each export under it debits the tax it
/// secures at the invoice date; proof of export (the shipping bill, or the realisation of
/// the proceeds when the bond says so) restores it; a fixed bond is never restored and a
/// letter of undertaking carries no amount.
pub fn bond_register(cfg: &Config, st: &State, bond: &str, key_date: Date) -> Option<BondRegister> {
    let b = cfg.trade.bonds.get(bond)?;
    let pct = b.tax_pct.unwrap_or_else(|| Decimal::new(18, 0));
    let reg = report::register(st);
    let mut moves: Vec<(Date, String, Decimal, Decimal)> = Vec::new();
    for d in live(st).filter(|d| d.date <= key_date) {
        if d.tax_data.as_ref().and_then(|t| t.lut.as_deref()) != Some(bond) {
            continue;
        }
        let value = export_value(cfg, d);
        if value <= Decimal::ZERO {
            continue;
        }
        let secured = if b.kind == BondKind::Undertaking {
            Decimal::ZERO
        } else {
            round_to(div(mul(value, pct).unwrap_or_default(), Decimal::ONE_HUNDRED).unwrap_or_default(), 2)
        };
        moves.push((d.date, d.number.clone(), secured, Decimal::ZERO));
        if b.kind != BondKind::Running || secured.is_zero() {
            continue;
        }
        let restored = if b.restore_on_realisation {
            let customer = d.lines.iter().find(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer));
            customer.and_then(|l| crate::statutory::paid_on(st, &ItemRef { document: d.number.clone(), line: l.no }))
        } else {
            reg.sbs.values().filter(|(_, _, s)| s.invoices.iter().any(|i| i.document == d.number)).map(|(_, _, s)| s.sb_date).min()
        };
        if let Some(on) = restored.filter(|on| *on <= key_date) {
            moves.push((on, d.number.clone(), Decimal::ZERO, secured));
        }
    }
    moves.sort_by(|a, b| a.0.cmp(&b.0).then(b.2.cmp(&a.2)));
    let mut out =
        BondRegister { bond: bond.to_string(), kind: b.kind, amount: b.amount, entries: Vec::new(), outstanding: Decimal::ZERO, exceeded: false };
    for (date, document, debit, credit) in moves {
        out.outstanding = out.outstanding.saturating_add(debit.saturating_sub(credit));
        let balance = (b.kind != BondKind::Undertaking).then(|| b.amount.saturating_sub(out.outstanding));
        if balance.is_some_and(|x| x < Decimal::ZERO) {
            out.exceeded = true;
        }
        out.entries.push(BondEntry { date, document, debit, credit, balance });
    }
    Some(out)
}

// ---------------------------------------------------------------- TRD-040

/// Net foreign-exchange position of a unit in a special economic zone or an export-oriented
/// unit over its block (TRD-040).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetForeignExchange {
    /// Free-on-board value of exports (company currency) in the block.
    pub exports: Decimal,
    /// Assessable value of imports other than capital goods.
    pub imports: Decimal,
    /// Assessable value of imported capital goods and the share counted in the block (the
    /// value spread over the amortisation years, a started year counting in full).
    pub capital_goods: Decimal,
    pub capital_share: Decimal,
    /// Exports less imports less the capital goods share; must be positive.
    pub net: Decimal,
    pub positive: bool,
}

/// Net foreign exchange of the unit for the block `from` to `to` (TRD-040): exports of
/// shipping bills with destination export or services by their date of export; imports of
/// bills of entry by their date; items whose duty went to an account in
/// `TradeConfig::capital_accounts` (or under a capital-goods licence) are capital goods,
/// amortised over `capital_years` (default 10) from their own import date: each year of the
/// block (a started year counting in full) takes one share of every capital item whose
/// amortisation runs in that year, including items imported before the block.
pub fn net_foreign_exchange(cfg: &Config, st: &State, from: Date, to: Date) -> NetForeignExchange {
    let reg = report::register(st);
    let mut n = NetForeignExchange::default();
    for (_, _, s) in reg.sbs.values() {
        if s.sb_date >= from && s.sb_date <= to && matches!(s.destination, Destination::Export | Destination::Services) {
            n.exports = n.exports.saturating_add(s.fob_local);
        }
    }
    let capital = |i: &BoeItemRecord| {
        matches!(&i.target, DutyTarget::Account { account, .. } if cfg.trade.capital_accounts.contains(account))
            || i.licence.as_ref().and_then(|l| cfg.trade.licences.get(l)).is_some_and(|l| l.scheme == Scheme::CapitalGoods)
    };
    let years = i64::from(cfg.trade.capital_years.unwrap_or(10).max(1));
    let month = |d: Date| i64::from(d.y) * 12 + i64::from(d.m) - 1;
    let (start, end) = (month(from), month(to));
    let block_years = if end < start { 0 } else { (end - start) / 12 + 1 };
    for (_, b) in reg.boes.values().filter(|(_, b)| b.be_date <= to && !matches!(b.kind, BoeKind::ExBond { .. })) {
        let in_block = b.be_date >= from;
        let imported = month(b.be_date);
        // Years of the block in which this import is still being amortised.
        let counted = (0..block_years)
            .filter(|k| {
                let (ys, ye) = (start + 12 * k, start + 12 * k + 11);
                imported <= ye && imported + 12 * years > ys
            })
            .count();
        for i in &b.items {
            if capital(i) {
                if in_block {
                    n.capital_goods = n.capital_goods.saturating_add(i.value);
                }
                let share = mul(i.value, Decimal::from(counted)).and_then(|v| div(v, Decimal::from(years))).unwrap_or_default();
                n.capital_share = n.capital_share.saturating_add(round_to(share, 2));
            } else if in_block {
                n.imports = n.imports.saturating_add(i.value);
            }
        }
    }
    n.net = n.exports.saturating_sub(n.imports).saturating_sub(n.capital_share);
    n.positive = n.net > Decimal::ZERO;
    n
}

// ---------------------------------------------------------------- TRD-069

/// A merchanting trade: the purchase abroad (vendor invoice item) and the sale abroad
/// (customer invoice item) of the same goods (TRD-069).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merchanting {
    pub purchase: ItemRef,
    pub sale: ItemRef,
}

/// Limits of merchanting trades in force from a date (TRD-069, issue #231).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerchantingLimit {
    pub from: Date,
    /// Months from the earlier invoice within which both legs are settled; none = no overall
    /// completion limit.
    #[serde(default)]
    pub completion_months: Option<u32>,
    /// Longest foreign-exchange outlay in months.
    pub outlay_months: u32,
    /// The outlay limit applies to the period between the two remittances in either order,
    /// not only to a payment made before the realisation.
    #[serde(default)]
    pub either_order: bool,
}

/// The limits in force for a trade that starts on `start`: (completion months, outlay
/// months, either order). None of them when nothing is configured: the kernel holds no
/// country's periods (a country's dated limits come from its compliance pack).
fn merchanting_limit(cfg: &Config, start: Date) -> (Option<u32>, Option<u32>, bool) {
    let t = &cfg.trade;
    let dated = t.merchanting_limits.iter().filter(|l| l.from <= start).max_by_key(|l| l.from);
    let (mut completion, mut outlay, either) = match dated {
        Some(l) => (l.completion_months, Some(l.outlay_months), l.either_order),
        None => (None, None, false),
    };
    if let Some(m) = t.merchanting_months {
        completion = Some(m);
    }
    if let Some(m) = t.merchanting_outlay_months {
        outlay = Some(m);
    }
    (completion, outlay, either)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MerchantingStatus {
    /// Both legs settled within the completion period and the outlay limit.
    Completed,
    /// Settled, but outside the completion period or the outlay limit.
    CompletedLate,
    /// A leg is open and the completion period has not run out.
    Open,
    /// A leg is open after the completion period.
    Overdue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerchantingRow {
    pub trade: String,
    /// Purchase and sale in company currency (positive) and the margin.
    pub purchase: Decimal,
    pub sale: Decimal,
    pub margin: Decimal,
    pub paid_on: Option<Date>,
    pub realised_on: Option<Date>,
    /// Completion due: the earlier invoice date plus the completion months. Under
    /// a limit without an overall completion period (`completion_limit` false): the date by
    /// which the second remittance is due (first remittance, or the earlier invoice while
    /// neither is made, plus the outlay months). With no limit configured: the earlier invoice
    /// date, and nothing is checked.
    pub due: Date,
    /// The limit in force has an overall completion period.
    pub completion_limit: bool,
    /// Days the company was out of funds: payment before realisation, to realisation (or
    /// the key date); and whether that exceeds the outlay limit (none configured: never).
    pub outlay_days: i64,
    pub outlay_exceeded: bool,
    pub status: MerchantingStatus,
}

/// Merchanting trades at a key date (TRD-069): both legs, margin, completion within the
/// period and the foreign-exchange outlay against its limit.
pub fn merchanting(cfg: &Config, st: &State, key_date: Date) -> Vec<MerchantingRow> {
    let leg = |it: &ItemRef| -> Option<(Date, Decimal, Option<Date>)> {
        let d = st.documents.get(&it.document)?;
        let l = d.lines.iter().find(|l| l.no == it.line)?;
        Some((d.date, l.local.abs(), crate::statutory::paid_on(st, it).filter(|on| *on <= key_date)))
    };
    let mut out = Vec::new();
    for (id, m) in &cfg.trade.merchanting {
        let (Some((pd, purchase, paid_on)), Some((sd, sale, realised_on))) = (leg(&m.purchase), leg(&m.sale)) else { continue };
        let start = pd.min(sd);
        let (completion_months, outlay_months, either_order) = merchanting_limit(cfg, start);
        // The outlay runs from the first remittance to the second (or the key date); without
        // `either_order` only a payment before the realisation counts.
        let (first, second) = match (paid_on, realised_on) {
            (Some(p), Some(r)) if p < r || (either_order && p != r) => (Some(p.min(r)), Some(p.max(r))),
            (Some(p), None) => (Some(p), None),
            (None, Some(r)) if either_order => (Some(r), None),
            _ => (None, None),
        };
        let outlay_days = first.map_or(0, |f| f.days_until(second.unwrap_or(key_date)));
        let outlay_exceeded = outlay_months.is_some_and(|m| first.is_some_and(|f| f.add_months(m, None) < second.unwrap_or(key_date)));
        let (due, status) = match completion_months {
            Some(months) => {
                let due = start.add_months(months, None);
                let status = match (paid_on, realised_on) {
                    (Some(p), Some(r)) if p.max(r) <= due && !outlay_exceeded => MerchantingStatus::Completed,
                    (Some(_), Some(_)) => MerchantingStatus::CompletedLate,
                    _ if key_date > due => MerchantingStatus::Overdue,
                    _ => MerchantingStatus::Open,
                };
                (due, status)
            }
            None => {
                let from = paid_on.into_iter().chain(realised_on).min().unwrap_or(start);
                let status = match (paid_on, realised_on) {
                    (Some(_), Some(_)) if !outlay_exceeded => MerchantingStatus::Completed,
                    (Some(_), Some(_)) => MerchantingStatus::CompletedLate,
                    _ if outlay_exceeded => MerchantingStatus::Overdue,
                    _ => MerchantingStatus::Open,
                };
                // No limit configured at all: nothing falls due (the earlier invoice date).
                (outlay_months.map_or(start, |m| from.add_months(m, None)), status)
            }
        };
        out.push(MerchantingRow {
            trade: id.clone(),
            purchase,
            sale,
            margin: sale.saturating_sub(purchase),
            paid_on,
            realised_on,
            due,
            completion_limit: completion_months.is_some(),
            outlay_days,
            outlay_exceeded,
            status,
        });
    }
    out
}
