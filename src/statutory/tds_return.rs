//! TDS / TCS return data beyond the deduction rows (STA-050..054): deductee rows with the
//! reason for a lower, nil or higher deduction and the certificate number, the challan-wise
//! layout of a quarterly return, the use of lower-deduction certificates, the reconciliation
//! of the withholding payable accounts with the deductions not yet deposited, and the higher
//! rate for specified persons who have not filed their returns.

use super::*;
use crate::engine::{div, fiscal, mul, round_to};
use crate::tax::{TaxEvent, TaxRef};
use crate::withholding::{form_of, Recipient, WhtItem, WhtType};

/// Higher rate for specified persons (non-filers) on deduction and collection at source
/// (income-tax sections 206AB / 206CCA as enacted): the higher of `multiple` times the
/// section's rate and `floor` %, and the no-PAN rate when that is higher still.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpecifiedPersons {
    /// Partners that are specified persons (from the department's compliance check).
    pub partners: BTreeSet<String>,
    pub multiple: Decimal,
    pub floor: Decimal,
    /// Sections the rule does not apply to, compared without hyphens and spaces, case
    /// ignored ("194-IA" = "194IA").
    pub excluded_sections: BTreeSet<String>,
    /// Non-resident partners that have a permanent establishment in India; other
    /// non-residents (country other than the company's) are not specified persons.
    pub non_resident_with_pe: BTreeSet<String>,
    /// Deductions dated from / until. Default `until` 31 March 2025: the sections were
    /// omitted from 1 April 2025, so under current law the rule applies to earlier
    /// deductions only; a company clears or moves it when the law changes.
    pub from: Option<Date>,
    pub until: Option<Date>,
}

impl Default for SpecifiedPersons {
    fn default() -> Self {
        SpecifiedPersons {
            partners: BTreeSet::new(),
            multiple: Decimal::TWO,
            floor: Decimal::new(5, 0),
            excluded_sections: ["192", "192A", "194B", "194BA", "194BB", "194IA", "194IB", "194LBC", "194M", "194N", "194S"]
                .into_iter()
                .map(String::from)
                .collect(),
            non_resident_with_pe: BTreeSet::new(),
            from: None,
            until: Some(Date::new(2025, 3, 31)),
        }
    }
}

/// The specified-person rate of a deduction, if the partner is one (STA-054).
pub fn specified_rate(cfg: &Config, partner: &str, t: &WhtType, recipient: Recipient, date: Date) -> Option<Decimal> {
    let sp = &cfg.tax.withholding.specified;
    let norm = |x: &str| x.chars().filter(|c| !matches!(c, '-' | ' ')).collect::<String>().to_uppercase();
    let section = norm(&t.section);
    if !sp.partners.contains(partner) || sp.excluded_sections.iter().any(|x| norm(x) == section) || t.customer || t.depends_on.is_some() {
        return None;
    }
    let non_resident = cfg.tax.partners.get(partner).and_then(|p| p.country.as_ref()).is_some_and(|c| *c != cfg.tax.country);
    if non_resident && !sp.non_resident_with_pe.contains(partner) {
        return None;
    }
    if sp.from.is_some_and(|f| date < f) || sp.until.is_some_and(|u| date > u) {
        return None;
    }
    let normal = match recipient {
        Recipient::Company => t.rate,
        Recipient::Individual => t.rate_individual.unwrap_or(t.rate),
    };
    Some(mul(normal, sp.multiple).ok()?.max(sp.floor))
}

/// Reason reported with a deductee row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// Lower or nil deduction under a certificate (code A).
    Certificate,
    /// Higher rate because the deductee has no PAN (code C).
    NoPan,
    /// Higher rate for a specified person (non-filer).
    SpecifiedPerson,
}

impl Reason {
    /// Return code of the reason, where the return has one.
    pub fn code(self) -> Option<&'static str> {
        match self {
            Reason::Certificate => Some("A"),
            Reason::NoPan => Some("C"),
            Reason::SpecifiedPerson => None,
        }
    }
}

/// One deductee row of a quarterly return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeducteeRow {
    pub item: TaxRef,
    pub form: String,
    pub section: String,
    pub partner: String,
    pub pan: Option<String>,
    pub date: Date,
    /// Amount paid or credited.
    pub paid: Decimal,
    /// Base the tax was calculated on.
    pub base: Decimal,
    pub tax: Decimal,
    pub rate: Decimal,
    pub reason: Option<Reason>,
    /// Lower-deduction certificate number.
    pub certificate: Option<String>,
    pub challan: Option<String>,
    pub challan_date: Option<Date>,
}

fn challans(st: &State) -> BTreeMap<TaxRef, (String, Date)> {
    let mut out = BTreeMap::new();
    for d in live(st) {
        for e in &d.tax_events {
            if let TaxEvent::Challan { item, challan, date } = e {
                out.insert(item.clone(), (challan.clone(), *date));
            }
        }
    }
    out
}

fn quarter(cfg: &Config, date: Date) -> Option<(i32, u32)> {
    fiscal(cfg, date).ok().map(|(fy, p)| (fy, p.saturating_sub(1) / 3 + 1))
}

fn reason(cfg: &Config, w: &WhtItem) -> Option<Reason> {
    if w.certificate.is_some() {
        return Some(Reason::Certificate);
    }
    let t = cfg.tax.withholding.types.get(&w.wtype)?;
    let recipient =
        cfg.tax.partners.get(&w.partner).and_then(|p| p.wht.iter().find(|x| x.wtype == w.wtype)).map_or(Recipient::Company, |x| x.recipient);
    let normal = match recipient {
        Recipient::Company => t.rate,
        Recipient::Individual => t.rate_individual.unwrap_or(t.rate),
    };
    if w.rate <= normal {
        return None;
    }
    let no_pan = w.pan.as_deref().is_none_or(str::is_empty) && t.no_pan_rate.is_some_and(|r| w.rate == r.max(normal));
    if no_pan {
        return Some(Reason::NoPan);
    }
    if specified_rate(cfg, &w.partner, t, recipient, w.date).is_some_and(|r| w.rate == r) {
        return Some(Reason::SpecifiedPerson);
    }
    None
}

/// Deductee rows of a return form (26Q, 27Q, 27EQ) for a quarter (1..4) of a fiscal year:
/// every deduction with tax and every nil deduction under a certificate, with the reason
/// and certificate number (STA-050).
pub fn deductee_rows(cfg: &Config, st: &State, form: &str, fiscal_year: i32, q: u32) -> Vec<DeducteeRow> {
    let ch = challans(st);
    let mut out = Vec::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            if w.receivable
                || cfg.tax.withholding.types.get(&w.wtype).is_some_and(|t| t.depends_on.is_some())
                || (w.amount_local.is_zero() && w.certificate.is_none())
            {
                continue;
            }
            if form_of(cfg, w) != form || quarter(cfg, w.date) != Some((fiscal_year, q)) {
                continue;
            }
            let item = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            let c = ch.get(&item);
            out.push(DeducteeRow {
                form: form.to_string(),
                section: w.section.clone(),
                partner: w.partner.clone(),
                pan: w.pan.clone(),
                date: w.date,
                paid: w.base_local.abs(),
                base: w.taxed_base.abs(),
                tax: -w.amount_local,
                rate: w.rate,
                reason: reason(cfg, w),
                certificate: w.certificate.clone(),
                challan: c.map(|x| x.0.clone()),
                challan_date: c.map(|x| x.1),
                item,
            });
        }
    }
    out
}

/// One challan of a return with its deductee rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChallanBlock {
    pub challan: String,
    pub date: Date,
    /// Tax deposited by the challan (all its deductions, of any quarter or form).
    pub deposited: Decimal,
    pub rows: Vec<DeducteeRow>,
    /// Tax of the rows of this return.
    pub rows_tax: Decimal,
    /// Deposited but not used by the rows of this return.
    pub unconsumed: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChallanLayout {
    pub challans: Vec<ChallanBlock>,
    /// Nil deductions (no deposit needed).
    pub nil_rows: Vec<DeducteeRow>,
    /// Deductions with tax and no challan: a return defect.
    pub without_challan: Vec<DeducteeRow>,
    pub total_tax: Decimal,
    pub total_deposited: Decimal,
}

/// The challan-wise layout of a quarterly return: challans in date order with their rows,
/// nil rows and rows without a challan (STA-051).
pub fn challan_layout(cfg: &Config, st: &State, form: &str, fiscal_year: i32, q: u32) -> ChallanLayout {
    let mut deposited: BTreeMap<String, Decimal> = BTreeMap::new();
    for d in live(st) {
        for e in &d.tax_events {
            if let TaxEvent::Challan { item, challan, .. } = e {
                let tax = st
                    .documents
                    .get(&item.document)
                    .and_then(|x| x.wht_items.get(usize::try_from(item.index).unwrap_or(usize::MAX)))
                    .map_or(Decimal::ZERO, |w| -w.amount_local);
                *deposited.entry(challan.clone()).or_default() += tax;
            }
        }
    }
    let mut out = ChallanLayout::default();
    let mut blocks: BTreeMap<(Date, String), Vec<DeducteeRow>> = BTreeMap::new();
    for r in deductee_rows(cfg, st, form, fiscal_year, q) {
        out.total_tax += r.tax;
        match (&r.challan, r.challan_date) {
            (Some(c), Some(dt)) => blocks.entry((dt, c.clone())).or_default().push(r),
            _ if r.tax.is_zero() => out.nil_rows.push(r),
            _ => out.without_challan.push(r),
        }
    }
    for ((date, challan), rows) in blocks {
        let rows_tax: Decimal = rows.iter().map(|r| r.tax).sum();
        let dep = deposited.get(&challan).copied().unwrap_or_default();
        out.total_deposited += dep;
        out.challans.push(ChallanBlock { challan, date, deposited: dep, rows, rows_tax, unconsumed: dep - rows_tax });
    }
    out
}

/// Use of a lower-deduction certificate (STA-052).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateUse {
    pub number: String,
    pub partner: String,
    pub section: String,
    pub rate: Decimal,
    pub normal_rate: Decimal,
    pub from: Date,
    pub to: Date,
    pub limit: Option<Decimal>,
    /// Base deducted at the certificate rate up to the key date.
    pub used: Decimal,
    pub remaining: Option<Decimal>,
    /// Tax at the certificate rate on the base used, and the tax not deducted against the
    /// normal rate.
    pub tax: Decimal,
    pub tax_forgone: Decimal,
    pub expired: bool,
    pub exhausted: bool,
}

/// Lower-deduction certificates of the partners: base used up to the key date, what is left
/// of the limit, the tax deducted and forgone, expiry (STA-052).
pub fn certificate_use(cfg: &Config, st: &State, key_date: Date) -> Vec<CertificateUse> {
    let mut used: BTreeMap<&str, Decimal> = BTreeMap::new();
    for d in live(st) {
        for w in d.wht_items.iter().filter(|w| w.date <= key_date) {
            if let Some(c) = &w.certificate {
                *used.entry(c.as_str()).or_default() += w.cert_base;
            }
        }
    }
    let mut out = Vec::new();
    for (partner, p) in &cfg.tax.partners {
        for pw in &p.wht {
            let (Some(e), Some(t)) = (&pw.exemption, cfg.tax.withholding.types.get(&pw.wtype)) else { continue };
            let normal_rate = match pw.recipient {
                Recipient::Company => t.rate,
                Recipient::Individual => t.rate_individual.unwrap_or(t.rate),
            };
            let u = used.get(e.number.as_str()).copied().unwrap_or_default();
            let pct = |r: Decimal| round_to(mul(u, r).and_then(|x| div(x, Decimal::ONE_HUNDRED)).unwrap_or_default(), 0);
            let remaining = e.limit.map(|l| (l - u).max(Decimal::ZERO));
            out.push(CertificateUse {
                number: e.number.clone(),
                partner: partner.clone(),
                section: t.section.clone(),
                rate: e.rate,
                normal_rate,
                from: e.from,
                to: e.to,
                limit: e.limit,
                used: u,
                remaining,
                tax: pct(e.rate),
                tax_forgone: pct(normal_rate) - pct(e.rate),
                expired: key_date > e.to,
                exhausted: remaining.is_some_and(|r| r.is_zero()),
            });
        }
    }
    out
}

/// Withholding payable account against the deductions not deposited (STA-053).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PayableRow {
    pub account: String,
    /// Credit balance of the account at the key date (positive = payable).
    pub ledger: Decimal,
    /// Deductions on the account not deposited by the key date, per section.
    pub open_by_section: BTreeMap<String, Decimal>,
    pub open: Decimal,
    /// Ledger minus open deductions: postings to the account that are not deductions or
    /// deposits outside a challan.
    pub difference: Decimal,
}

/// Reconciliation of each withholding payable account at a key date: ledger balance =
/// deductions not deposited by challan (STA-053).
pub fn payable_reconciliation(_cfg: &Config, st: &State, key_date: Date) -> Vec<PayableRow> {
    let ch = challans(st);
    let mut rows: BTreeMap<String, PayableRow> = BTreeMap::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            let Some(acc) = &w.account else { continue };
            if w.receivable {
                continue;
            }
            rows.entry(acc.clone()).or_insert_with(|| PayableRow { account: acc.clone(), ..PayableRow::default() });
            if w.date > key_date || w.amount_local >= Decimal::ZERO {
                continue;
            }
            let item = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            if ch.get(&item).is_some_and(|c| c.1 <= key_date) {
                continue;
            }
            let r = rows.entry(acc.clone()).or_insert_with(|| PayableRow { account: acc.clone(), ..PayableRow::default() });
            *r.open_by_section.entry(w.section.clone()).or_default() -= w.amount_local;
            r.open -= w.amount_local;
        }
    }
    for d in live(st).filter(|d| d.date <= key_date) {
        for l in &d.lines {
            if let Some(r) = rows.get_mut(&l.account) {
                r.ledger -= l.local;
            }
        }
    }
    let mut out: Vec<PayableRow> = rows.into_values().collect();
    for r in &mut out {
        r.difference = r.ledger - r.open;
    }
    out
}
