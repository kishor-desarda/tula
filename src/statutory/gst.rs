//! GST returns: outward statement tables, summary return, reconciliation, supplier statement
//! matching and input-credit reconciliation (STA-001..019).

use super::*;
use crate::engine::{div, mul, round_to};
use crate::tax::{GstDocKind, ItemKind, PartnerClass, Supply, TaxCategory, TaxItem, TaxKind, TaxPosting};

/// Taxable value and tax per head (company currency, positive for supplies / credits).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Heads {
    pub taxable: Decimal,
    pub igst: Decimal,
    pub cgst: Decimal,
    pub sgst: Decimal,
    pub cess: Decimal,
}

impl Heads {
    pub fn add_tax(&mut self, head: &str, x: Decimal) {
        match head {
            "CGST" => self.cgst += x,
            "SGST" | "UTGST" => self.sgst += x,
            "CESS" => self.cess += x,
            _ => self.igst += x,
        }
    }
    pub fn tax(&self) -> Decimal {
        self.igst + self.cgst + self.sgst + self.cess
    }
    pub fn add(&mut self, o: &Heads) {
        self.taxable += o.taxable;
        self.igst += o.igst;
        self.cgst += o.cgst;
        self.sgst += o.sgst;
        self.cess += o.cess;
    }
    fn is_zero(&self) -> bool {
        self.taxable.is_zero() && self.tax().is_zero()
    }
}

/// Head of a tax item: the component's head, else its key.
pub fn head_of(t: &TaxItem) -> String {
    t.head.clone().unwrap_or_else(|| t.key.to_uppercase())
}

/// Tax period and registration selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Period {
    /// GSTIN; none = every registration.
    pub registration: Option<String>,
    pub from: Date,
    pub to: Date,
}

impl Period {
    fn takes(&self, t: &TaxItem) -> bool {
        t.tax_date >= self.from && t.tax_date <= self.to && self.registration.as_ref().is_none_or(|g| t.registration.as_ref() == Some(g))
    }
}

/// Is this the first component of its code (its base is counted once per code)?
fn first_component(cfg: &Config, t: &TaxItem) -> bool {
    cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key)
}

/// The refund leg of an export with tax paid: a negative component of an output code that
/// books the refund receivable (TAX-054). The tax was paid; the leg is not a supply and is
/// left out of the outward tables and the summary return.
fn refund_leg(cfg: &Config, t: &TaxItem) -> bool {
    t.kind == TaxKind::Output && cfg.tax.codes.get(&t.code).and_then(|c| c.components.iter().find(|x| x.key == t.key)).is_some_and(|x| x.negative)
}

/// One rate of a document: total rate of the code and the heads (sign: supply positive).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RateRow {
    pub rate: Decimal,
    pub heads: Heads,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvoiceRow {
    pub document: String,
    pub date: Date,
    pub kind: Option<GstDocKind>,
    pub partner: Option<String>,
    pub gstin: Option<String>,
    pub place_of_supply: Option<String>,
    /// Invoice value incl. tax (company currency, positive).
    pub value: Decimal,
    pub original: Option<String>,
    pub rates: Vec<RateRow>,
    /// Export / SEZ: tax paid (refund route) or not (LUT).
    pub with_payment: bool,
    /// Shipping bill (number, date, port) from the trade register.
    pub shipping_bill: Option<(String, Date, String)>,
}

impl InvoiceRow {
    pub fn total(&self) -> Heads {
        let mut h = Heads::default();
        for r in &self.rates {
            h.add(&r.heads);
        }
        h
    }
}

/// Summary row (place of supply, rate) of small B2C supplies and of advances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummaryRow {
    pub place_of_supply: Option<String>,
    pub rate: Decimal,
    pub heads: Heads,
}

/// Nil-rated, exempt and non-GST supplies by inter / intra-state and registered recipient.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NilRow {
    pub inter_state: bool,
    pub registered: bool,
    pub nil: Decimal,
    pub exempt: Decimal,
    pub non_gst: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HsnRow {
    pub hsn: String,
    pub quantity: Decimal,
    pub heads: Heads,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeriesRow {
    pub series: String,
    pub from: String,
    pub to: String,
    pub total: usize,
    pub cancelled: usize,
}

/// The outward statement (STA-001..009).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outward {
    pub b2b: Vec<InvoiceRow>,
    pub b2cl: Vec<InvoiceRow>,
    pub b2cs: Vec<SummaryRow>,
    pub exports: Vec<InvoiceRow>,
    pub sez: Vec<InvoiceRow>,
    /// Deemed exports (invoices covered by a shipping bill with destination deemed export).
    pub deemed: Vec<InvoiceRow>,
    pub cdnr: Vec<InvoiceRow>,
    pub cdnur: Vec<InvoiceRow>,
    pub nil: Vec<NilRow>,
    pub advances: Vec<SummaryRow>,
    pub advances_adjusted: Vec<SummaryRow>,
    pub hsn: Vec<HsnRow>,
    /// The HSN summary split into supplies to registered recipients (B2B, SEZ, deemed exports,
    /// their notes) and the others (B2C, exports, notes to unregistered) (STA-008).
    pub hsn_b2b: Vec<HsnRow>,
    pub hsn_b2c: Vec<HsnRow>,
    pub documents: Vec<SeriesRow>,
    /// Corrections of invoices reported in earlier periods (STA-010); revised invoices are
    /// here and not in the invoice tables.
    pub amendments: Vec<super::amend::AmendmentRow>,
}

impl Outward {
    /// Liability per head of the statement (supplies, notes, advances less adjustments).
    pub fn liability(&self) -> Heads {
        let mut h = Heads::default();
        for r in self.b2b.iter().chain(&self.b2cl).chain(&self.exports).chain(&self.sez).chain(&self.deemed).chain(&self.cdnr).chain(&self.cdnur) {
            h.add(&r.total());
        }
        for r in self.b2cs.iter().chain(&self.advances) {
            h.add(&r.heads);
        }
        // Amendments change the liability by revised less reported (a cancellation by the
        // reported value with the opposite sign), never by the revised value in full.
        for a in &self.amendments {
            h.add(&a.difference);
        }
        for r in &self.advances_adjusted {
            let mut neg = r.heads.clone();
            neg.taxable = -neg.taxable;
            neg.igst = -neg.igst;
            neg.cgst = -neg.cgst;
            neg.sgst = -neg.sgst;
            neg.cess = -neg.cess;
            h.add(&neg);
        }
        h
    }
}

fn state_of(gstin: &str) -> String {
    gstin.chars().take(2).collect()
}

fn add_summary(rows: &mut Vec<SummaryRow>, pos: Option<String>, rate: Decimal, h: &Heads) {
    match rows.iter_mut().find(|r| r.place_of_supply == pos && r.rate == rate) {
        Some(r) => r.heads.add(h),
        None => rows.push(SummaryRow { place_of_supply: pos, rate, heads: h.clone() }),
    }
}

/// Shipping bills per export invoice document.
fn shipping_bills(st: &State) -> BTreeMap<String, (String, Date, String)> {
    let reg = crate::trade::report::register(st);
    let mut out = BTreeMap::new();
    for (n, (_, _, s)) in &reg.sbs {
        for it in &s.invoices {
            out.insert(it.document.clone(), (n.clone(), s.sb_date, s.port.clone()));
        }
    }
    out
}

/// Build the outward statement for a period (by tax date) and registration.
pub fn outward(cfg: &Config, st: &State, p: &Period) -> Outward {
    let limit = cfg.statutory.b2cl_limit.unwrap_or_else(|| Decimal::new(100_000, 0));
    let digits = cfg.statutory.hsn_digits.unwrap_or(6);
    let sbs = shipping_bills(st);
    let reg = crate::trade::report::register(st);
    let deemed_docs: BTreeSet<&String> = reg
        .sbs
        .values()
        .filter(|(_, _, s)| s.destination == crate::trade::Destination::DeemedExport)
        .flat_map(|(_, _, s)| s.invoices.iter().map(|i| &i.document))
        .collect();
    let mut out = Outward::default();
    let mut hsn: BTreeMap<String, HsnRow> = BTreeMap::new();
    let mut hsn_split: BTreeMap<(bool, String), HsnRow> = BTreeMap::new();
    let mut nil: BTreeMap<(bool, bool), NilRow> = BTreeMap::new();
    for d in live(st) {
        let items: Vec<&TaxItem> =
            d.tax_items.iter().filter(|t| t.kind == TaxKind::Output && t.deferred.is_none() && p.takes(t) && !refund_leg(cfg, t)).collect();
        if items.is_empty() {
            continue;
        }
        let td = d.tax_data.clone();
        let partner = td.as_ref().and_then(|t| t.partner.clone());
        let ptax = partner.as_ref().and_then(|x| cfg.tax.partners.get(x));
        let gstin = td.as_ref().and_then(|t| t.partner_gstin.clone()).or_else(|| ptax.and_then(|x| x.gstin.clone()));
        let pos = td.as_ref().and_then(|t| t.place_of_supply.clone()).or_else(|| ptax.and_then(|x| x.state.clone()));
        let reg_state = items.first().and_then(|t| t.registration.as_deref()).map(state_of);
        let inter = pos.is_some() && pos.as_deref() != reg_state.as_deref();
        let foreign = ptax.is_some_and(|x| x.class == PartnerClass::Overseas || x.country.as_ref().is_some_and(|c| *c != cfg.tax.country));
        let sez = ptax.is_some_and(|x| x.class == PartnerClass::Sez);
        let registered = gstin.is_some() && !foreign;
        // Advances and their adjustment go to their own tables.
        for t in items.iter().filter(|t| matches!(t.item, ItemKind::DownPayment | ItemKind::AdvanceReversal)) {
            let mut h = Heads::default();
            if first_component(cfg, t) {
                h.taxable = -t.base_local;
            }
            h.add_tax(&head_of(t), -t.tax_local);
            let rate =
                cfg.tax.codes.get(&t.code).map_or(t.rate, |c| c.components.iter().map(|x| x.rates.last().map_or(Decimal::ZERO, |r| r.1)).sum());
            if t.item == ItemKind::DownPayment {
                add_summary(&mut out.advances, pos.clone(), rate, &h);
            } else {
                // Reversal of advance tax is a negative output item; the table shows it positive.
                let mut pos_h = Heads { taxable: -h.taxable, ..Heads::default() };
                pos_h.add_tax(&head_of(t), t.tax_local);
                add_summary(&mut out.advances_adjusted, pos.clone(), rate, &pos_h);
            }
        }
        let normal: Vec<&&TaxItem> = items.iter().filter(|t| t.item == ItemKind::Normal).collect();
        if normal.is_empty() {
            continue;
        }
        let mut rates: BTreeMap<String, RateRow> = BTreeMap::new();
        for t in &normal {
            let h = head_of(t);
            if matches!(t.supply, Supply::Exempt | Supply::NilRated | Supply::NonGst) {
                if first_component(cfg, t) {
                    let e = nil.entry((inter, gstin.is_some())).or_insert_with(|| NilRow {
                        inter_state: inter,
                        registered: gstin.is_some(),
                        ..NilRow::default()
                    });
                    match t.supply {
                        Supply::NilRated => e.nil -= t.base_local,
                        Supply::Exempt => e.exempt -= t.base_local,
                        _ => e.non_gst -= t.base_local,
                    }
                }
                continue;
            }
            let r = rates.entry(t.code.clone()).or_default();
            r.rate += t.rate;
            if first_component(cfg, t) {
                r.heads.taxable -= t.base_local;
                let key = t.hsn.clone().unwrap_or_default().chars().take(digits).collect::<String>();
                let qty = t.quantity.map_or(Decimal::ZERO, |q| if t.base_local > Decimal::ZERO { -q.abs() } else { q.abs() });
                let e = hsn.entry(key.clone()).or_insert_with(|| HsnRow { hsn: key.clone(), ..HsnRow::default() });
                e.heads.taxable -= t.base_local;
                e.quantity += qty;
                let e = hsn_split.entry((registered, key.clone())).or_insert_with(|| HsnRow { hsn: key, ..HsnRow::default() });
                e.heads.taxable -= t.base_local;
                e.quantity += qty;
            }
            r.heads.add_tax(&h, -t.tax_local);
            let key = t.hsn.clone().unwrap_or_default().chars().take(digits).collect::<String>();
            if let Some(e) = hsn_split.get_mut(&(registered, key.clone())) {
                e.heads.add_tax(&h, -t.tax_local);
            }
            if let Some(e) = hsn.get_mut(&key) {
                e.heads.add_tax(&h, -t.tax_local);
            }
        }
        if rates.is_empty() {
            continue;
        }
        let customer: Decimal =
            d.lines.iter().filter(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer)).map(|l| l.local).sum();
        let rates: Vec<RateRow> = rates.into_values().collect();
        let mut row = InvoiceRow {
            document: d.number.clone(),
            date: items.first().map_or(d.date, |t| t.tax_date),
            kind: td.as_ref().and_then(|t| t.doc_kind),
            partner: partner.clone(),
            gstin: gstin.clone(),
            place_of_supply: pos.clone(),
            value: Decimal::ZERO,
            original: td.as_ref().and_then(|t| t.original.clone()),
            rates,
            with_payment: false,
            shipping_bill: sbs.get(&d.number).cloned(),
        };
        let tot = row.total();
        row.value = if customer.is_zero() { (tot.taxable + tot.tax()).abs() } else { customer.abs() };
        row.with_payment = !tot.tax().is_zero();
        if super::amend::amends_before(st, d, p.from) {
            continue;
        }
        // A note to an unregistered recipient is reported note-wise only against a large
        // inter-state invoice (B2CL) or an export; against a small B2C supply it is netted in
        // the B2CS summary by place of supply and rate.
        let original_value = row.original.as_ref().and_then(|o| st.documents.get(o)).map_or(row.value, |o| {
            o.lines
                .iter()
                .filter(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer))
                .map(|l| l.local)
                .sum::<Decimal>()
                .abs()
        });
        match row.kind {
            Some(GstDocKind::CreditNote | GstDocKind::DebitNote) if gstin.is_some() && !foreign => out.cdnr.push(row),
            Some(GstDocKind::CreditNote | GstDocKind::DebitNote) if !foreign && !sez && !(inter && original_value > limit) => {
                for r in &row.rates {
                    add_summary(&mut out.b2cs, pos.clone(), r.rate, &r.heads);
                }
            }
            Some(GstDocKind::CreditNote | GstDocKind::DebitNote) => out.cdnur.push(row),
            _ if foreign => out.exports.push(row),
            _ if sez => out.sez.push(row),
            _ if deemed_docs.contains(&d.number) => out.deemed.push(row),
            _ if gstin.is_some() => out.b2b.push(row),
            _ if inter && row.value > limit => out.b2cl.push(row),
            _ => {
                for r in &row.rates {
                    add_summary(&mut out.b2cs, pos.clone(), r.rate, &r.heads);
                }
            }
        }
    }
    out.nil = nil.into_values().collect();
    out.hsn = hsn.into_values().filter(|h| !h.heads.is_zero()).collect();
    for ((b2b, _), h) in hsn_split {
        if !h.heads.is_zero() {
            if b2b {
                out.hsn_b2b.push(h);
            } else {
                out.hsn_b2c.push(h);
            }
        }
    }
    out.documents = series(cfg, st, p);
    out.amendments = super::amend::amendments(cfg, st, p);
    out
}

/// Document summary: per series the first and last number, total and cancelled (STA-009).
fn series(cfg: &Config, st: &State, p: &Period) -> Vec<SeriesRow> {
    let mut by: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() || !d.legal_numbering {
            continue;
        }
        let Some(td) = &d.tax_data else { continue };
        if !matches!(
            td.doc_kind,
            Some(GstDocKind::TaxInvoice | GstDocKind::ExportInvoice | GstDocKind::BillOfSupply | GstDocKind::CreditNote | GstDocKind::DebitNote)
        ) {
            continue;
        }
        if td.tax_date < p.from || td.tax_date > p.to || p.registration.as_ref().is_some_and(|g| td.registration.as_ref() != Some(g)) {
            continue;
        }
        let _ = cfg;
        by.entry(d.doc_type.clone()).or_default().push((d.number.clone(), st.reversed.contains(&d.number)));
    }
    by.into_iter()
        .map(|(s, mut v)| {
            v.sort();
            SeriesRow {
                series: s,
                from: v.first().map(|x| x.0.clone()).unwrap_or_default(),
                to: v.last().map(|x| x.0.clone()).unwrap_or_default(),
                total: v.len(),
                cancelled: v.iter().filter(|x| x.1).count(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- summary return

/// Summary return layout (STA-011, 012).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// 3.1 (a) taxable outward, (b) zero-rated, (c) nil / exempt, (d) inward reverse charge,
    /// (e) non-GST.
    pub outward_taxable: Heads,
    pub outward_zero: Heads,
    pub outward_nil: Heads,
    pub inward_reverse_charge: Heads,
    pub non_gst: Heads,
    /// 4 (A) credit: (1) import of goods, (2) import of services, (3) reverse charge, (4) ISD,
    /// (5) all other; (B) reversed: (1) apportionment and blocked, (2) others; (D) ineligible.
    pub itc_import_goods: Heads,
    pub itc_import_services: Heads,
    pub itc_reverse_charge: Heads,
    pub itc_isd: Heads,
    pub itc_other: Heads,
    pub itc_reversed_rules: Heads,
    pub itc_reversed_other: Heads,
    pub itc_ineligible: Heads,
}

impl Summary {
    pub fn net_itc(&self) -> Heads {
        let mut h = Heads::default();
        for x in [&self.itc_import_goods, &self.itc_import_services, &self.itc_reverse_charge, &self.itc_isd, &self.itc_other] {
            h.add(x);
        }
        for x in [&self.itc_reversed_rules, &self.itc_reversed_other] {
            h.igst -= x.igst;
            h.cgst -= x.cgst;
            h.sgst -= x.sgst;
            h.cess -= x.cess;
        }
        h
    }
    /// Outward liability (3.1 a and b) per head.
    pub fn liability(&self) -> Heads {
        let mut h = self.outward_taxable.clone();
        h.add(&self.outward_zero);
        h
    }
}

fn foreign_partner(cfg: &Config, d: &Document) -> bool {
    d.tax_data.as_ref().and_then(|t| t.partner.as_ref()).and_then(|p| cfg.tax.partners.get(p)).is_some_and(|x| {
        x.class == PartnerClass::Overseas || x.class == PartnerClass::Sez || x.country.as_ref().is_some_and(|c| *c != cfg.tax.country)
    })
}

pub fn summary(cfg: &Config, st: &State, p: &Period) -> Summary {
    let mut s = Summary::default();
    for d in live(st) {
        // A revised invoice of an earlier reported period counts by its amendment below.
        let revision = super::amend::amends_before(st, d, p.from);
        let foreign = foreign_partner(cfg, d);
        let boe = d.tax_data.as_ref().is_some_and(|t| t.doc_kind == Some(GstDocKind::BillOfEntry));
        for t in d.tax_items.iter().filter(|t| t.item != ItemKind::Settlement && t.deferred.is_none() && p.takes(t) && !refund_leg(cfg, t)) {
            let h = head_of(t);
            let first = first_component(cfg, t);
            let add = |target: &mut Heads, sign: Decimal| {
                if first {
                    target.taxable += sign * t.base_local;
                }
                target.add_tax(&h, sign * t.tax_local);
            };
            match t.kind {
                TaxKind::Output if revision => {}
                TaxKind::Output => {
                    let target = match t.supply {
                        Supply::ZeroRated => &mut s.outward_zero,
                        Supply::Exempt | Supply::NilRated => &mut s.outward_nil,
                        Supply::NonGst => &mut s.non_gst,
                        Supply::Taxable if foreign => &mut s.outward_zero,
                        Supply::Taxable => &mut s.outward_taxable,
                    };
                    add(target, Decimal::NEGATIVE_ONE);
                }
                TaxKind::Input => {
                    if t.reverse_charge && (t.cash_only || t.tax_local < Decimal::ZERO) && t.item == ItemKind::Normal {
                        add(&mut s.inward_reverse_charge, Decimal::NEGATIVE_ONE);
                        continue;
                    }
                    if t.posting != TaxPosting::Separate {
                        add(&mut s.itc_ineligible, Decimal::ONE);
                        continue;
                    }
                    match t.item {
                        ItemKind::Apportionment => add(&mut s.itc_reversed_rules, Decimal::NEGATIVE_ONE),
                        ItemKind::Reversal180 => add(&mut s.itc_reversed_other, Decimal::NEGATIVE_ONE),
                        ItemKind::Isd => add(&mut s.itc_isd, Decimal::ONE),
                        _ if boe => add(&mut s.itc_import_goods, Decimal::ONE),
                        _ if t.reverse_charge && foreign => add(&mut s.itc_import_services, Decimal::ONE),
                        _ if t.reverse_charge => add(&mut s.itc_reverse_charge, Decimal::ONE),
                        _ => add(&mut s.itc_other, Decimal::ONE),
                    }
                }
            }
        }
    }
    // Amendments of invoices reported in earlier periods (STA-010): revised less reported.
    for a in super::amend::amendments(cfg, st, p) {
        let target = match a.table {
            super::amend::AmendedTable::Export | super::amend::AmendedTable::Sez => &mut s.outward_zero,
            _ => &mut s.outward_taxable,
        };
        target.add(&a.difference);
    }
    s
}

/// Liability per head in the outward statement, the summary return and the output tax
/// accounts of the period: (head, statement, summary, ledger) (STA-014).
pub fn reconcile(cfg: &Config, st: &State, p: &Period) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let o = outward(cfg, st, p).liability();
    let s = summary(cfg, st, p).liability();
    // The ledger as posted: every document, reversals included. A reversal carries the tax
    // date of its original but is posted on its own date, so it counts in the period of its
    // posting date (STA-010: the cancellation of an invoice of an earlier period).
    let mut ledger = Heads::default();
    for d in st.order.iter().filter_map(|n| st.documents.get(n)) {
        for t in &d.tax_items {
            let on_output_account =
                t.account.as_ref().and_then(|a| cfg.tax.accounts.get(a)).is_some_and(|c| matches!(c.category, TaxCategory::OutputTax));
            let in_period = if d.reverses.is_some() {
                d.date >= p.from && d.date <= p.to && p.registration.as_ref().is_none_or(|g| t.registration.as_ref() == Some(g))
            } else {
                p.takes(t)
            };
            if t.kind == TaxKind::Output && t.item != ItemKind::Settlement && t.deferred.is_none() && on_output_account && in_period {
                ledger.add_tax(&head_of(t), -t.tax_local);
            }
        }
    }
    let pick = |h: &Heads, k: &str| match k {
        "IGST" => h.igst,
        "CGST" => h.cgst,
        "SGST" => h.sgst,
        _ => h.cess,
    };
    ["IGST", "CGST", "SGST", "CESS"].iter().map(|k| (k.to_string(), pick(&o, k), pick(&s, k), pick(&ledger, k))).collect()
}

// ---------------------------------------------------------------- supplier statement

/// One line of the supplier statement (or of customs data for imports).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatementLine {
    pub gstin: String,
    pub number: String,
    pub date: Date,
    /// Bill of entry (customs data, matched with the trade register).
    pub bill_of_entry: bool,
    pub heads: Heads,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchStatus {
    Matched,
    AmountDiffers,
    /// Same supplier and amounts, different number.
    Probable,
    BooksOnly,
    StatementOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchRow {
    pub status: MatchStatus,
    pub document: Option<String>,
    pub statement: Option<usize>,
    pub gstin: String,
    pub number: String,
    pub books: Heads,
    pub portal: Heads,
}

/// Invoice number for matching: letters upper-cased, separators dropped, leading zeros of
/// each run of digits dropped ("inv/001" = "INV-1").
pub fn normalise(n: &str) -> String {
    let mut out = String::new();
    let mut in_digits = false;
    let mut leading = true;
    for c in n.chars().filter(char::is_ascii_alphanumeric) {
        if c.is_ascii_digit() {
            if !in_digits {
                in_digits = true;
                leading = true;
            }
            if leading && c == '0' {
                continue;
            }
            leading = false;
            out.push(c);
        } else {
            if in_digits && leading {
                out.push('0');
            }
            in_digits = false;
            out.push(c.to_ascii_uppercase());
        }
    }
    if in_digits && leading {
        out.push('0');
    }
    out
}

struct Book {
    document: String,
    gstin: String,
    number: String,
    heads: Heads,
    boe: bool,
}

fn books(cfg: &Config, st: &State, p: &Period) -> Vec<Book> {
    let mut out = Vec::new();
    for d in live(st) {
        let items: Vec<&TaxItem> = d
            .tax_items
            .iter()
            .filter(|t| {
                t.kind == TaxKind::Input
                    && t.item == ItemKind::Normal
                    && t.source.is_none()
                    && !t.cash_only
                    && t.tax_local >= Decimal::ZERO
                    && p.takes(t)
            })
            .collect();
        if items.is_empty() || items.iter().all(|t| t.reverse_charge) {
            continue;
        }
        let mut h = Heads::default();
        for t in &items {
            if first_component(cfg, t) {
                h.taxable += t.base_local;
            }
            h.add_tax(&head_of(t), t.tax_local);
        }
        let boe = d.tax_data.as_ref().is_some_and(|t| t.doc_kind == Some(GstDocKind::BillOfEntry));
        let gstin = d
            .tax_data
            .as_ref()
            .and_then(|t| t.partner_gstin.clone().or_else(|| t.partner.as_ref().and_then(|x| cfg.tax.partners.get(x)).and_then(|x| x.gstin.clone())))
            .unwrap_or_default();
        let number = if boe {
            d.trade.as_deref().and_then(|r| match r {
                crate::trade::TradeRecord::BillOfEntry(b) => Some(b.number.clone()),
                crate::trade::TradeRecord::BoeFinal(f) => Some(f.bill.clone()),
                _ => None,
            })
        } else {
            d.reference.clone()
        };
        out.push(Book { document: d.number.clone(), gstin, number: number.unwrap_or_default(), heads: h, boe });
    }
    out
}

fn close(a: &Heads, b: &Heads, tol: Decimal) -> bool {
    (a.taxable - b.taxable).abs() <= tol
        && (a.igst - b.igst).abs() <= tol
        && (a.cgst - b.cgst).abs() <= tol
        && (a.sgst - b.sgst).abs() <= tol
        && (a.cess - b.cess).abs() <= tol
}

/// Match the supplier statement against input-tax documents of the period (STA-015, 016):
/// first by supplier and normalised number (matched, or amount differs beyond the
/// tolerance per head), then by supplier and amounts (probable), the rest one-sided.
pub fn match_statement(cfg: &Config, st: &State, p: &Period, lines: &[StatementLine], tolerance: Decimal) -> Vec<MatchRow> {
    let bk = books(cfg, st, p);
    let mut used_b = vec![false; bk.len()];
    let mut used_s = vec![false; lines.len()];
    let mut out = Vec::new();
    for (i, s) in lines.iter().enumerate() {
        let n = normalise(&s.number);
        let hit = bk.iter().enumerate().find(|(j, b)| {
            !used_b.get(*j).copied().unwrap_or(true) && b.boe == s.bill_of_entry && (b.boe || b.gstin == s.gstin) && normalise(&b.number) == n
        });
        if let Some((j, b)) = hit {
            if let (Some(ub), Some(us)) = (used_b.get_mut(j), used_s.get_mut(i)) {
                *ub = true;
                *us = true;
            }
            let status = if close(&b.heads, &s.heads, tolerance) { MatchStatus::Matched } else { MatchStatus::AmountDiffers };
            out.push(MatchRow {
                status,
                document: Some(b.document.clone()),
                statement: Some(i),
                gstin: s.gstin.clone(),
                number: s.number.clone(),
                books: b.heads.clone(),
                portal: s.heads.clone(),
            });
        }
    }
    for (i, s) in lines.iter().enumerate() {
        if used_s.get(i).copied().unwrap_or(true) {
            continue;
        }
        let hit = bk
            .iter()
            .enumerate()
            .find(|(j, b)| !used_b.get(*j).copied().unwrap_or(true) && b.gstin == s.gstin && close(&b.heads, &s.heads, tolerance));
        if let Some((j, b)) = hit {
            if let (Some(ub), Some(us)) = (used_b.get_mut(j), used_s.get_mut(i)) {
                *ub = true;
                *us = true;
            }
            out.push(MatchRow {
                status: MatchStatus::Probable,
                document: Some(b.document.clone()),
                statement: Some(i),
                gstin: s.gstin.clone(),
                number: s.number.clone(),
                books: b.heads.clone(),
                portal: s.heads.clone(),
            });
        }
    }
    for (j, b) in bk.iter().enumerate() {
        if !used_b.get(j).copied().unwrap_or(true) {
            out.push(MatchRow {
                status: MatchStatus::BooksOnly,
                document: Some(b.document.clone()),
                statement: None,
                gstin: b.gstin.clone(),
                number: b.number.clone(),
                books: b.heads.clone(),
                portal: Heads::default(),
            });
        }
    }
    for (i, s) in lines.iter().enumerate() {
        if !used_s.get(i).copied().unwrap_or(true) {
            out.push(MatchRow {
                status: MatchStatus::StatementOnly,
                document: None,
                statement: Some(i),
                gstin: s.gstin.clone(),
                number: s.number.clone(),
                books: Heads::default(),
                portal: s.heads.clone(),
            });
        }
    }
    out
}

/// Input-credit reconciliation per head through a date (STA-017): credit taken, credit
/// waiting for the supplier statement or payment, reversed, used in settlements, and the
/// balance of the input tax accounts, which must equal the sum of the four.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItcRow {
    pub head: String,
    pub taken: Decimal,
    pub pending: Decimal,
    pub reversed: Decimal,
    pub utilised: Decimal,
    pub ledger: Decimal,
}

impl ItcRow {
    pub fn agrees(&self) -> bool {
        self.taken + self.pending + self.reversed + self.utilised == self.ledger
    }
}

pub fn itc_reconciliation(cfg: &Config, st: &State, through: Date) -> Vec<ItcRow> {
    let mut rows: BTreeMap<String, ItcRow> = BTreeMap::new();
    for d in live(st) {
        for t in &d.tax_items {
            if t.tax_date > through {
                continue;
            }
            let Some(acc) = &t.account else { continue };
            if !cfg.tax.accounts.get(acc).is_some_and(|c| c.category == TaxCategory::InputTax) {
                continue;
            }
            let h = head_of(t);
            let r = rows.entry(h.clone()).or_insert_with(|| ItcRow { head: h, ..ItcRow::default() });
            r.ledger += t.tax_local;
            match t.item {
                _ if t.deferred.is_some() => r.pending += t.tax_local,
                ItemKind::Settlement => r.utilised += t.tax_local,
                ItemKind::Reversal180 | ItemKind::Apportionment => r.reversed += t.tax_local,
                _ => r.taken += t.tax_local,
            }
        }
    }
    rows.into_values().collect()
}

/// Interest on GST paid late (STA-019): `rate` % a year (18) on the cash paid after the due
/// date, by days, rounded to the rupee.
pub fn interest(amount: Decimal, due: Date, paid: Date, rate: Decimal) -> Decimal {
    let days = due.days_until(paid);
    if days <= 0 || amount <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let raw = mul(amount, rate).and_then(|x| mul(x, Decimal::from(days))).and_then(|x| div(x, Decimal::new(36_500, 0))).unwrap_or_default();
    round_to(raw, 0)
}

/// Late fee for a return filed after its due date (CGST Act s. 47; STA-019): a fixed amount a
/// day (50 a day, 20 for a nil return: half CGST, half SGST), at most the cap notified for the
/// taxpayer's turnover band (given by the caller). Returns (CGST, SGST).
pub fn late_fee(due: Date, filed: Date, nil_return: bool, cap: Option<Decimal>) -> (Decimal, Decimal) {
    let days = due.days_until(filed);
    if days <= 0 {
        return (Decimal::ZERO, Decimal::ZERO);
    }
    let per_day = if nil_return { Decimal::new(20, 0) } else { Decimal::new(50, 0) };
    let mut fee = mul(per_day, Decimal::from(days)).unwrap_or(Decimal::MAX);
    if let Some(c) = cap {
        fee = fee.min(c.max(Decimal::ZERO));
    }
    let half = round_to(fee / Decimal::TWO, 2);
    (half, fee - half)
}
