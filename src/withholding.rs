//! Withholding tax (TDS / TCS): types and partner data, deduction at invoice and at
//! payment, thresholds with accumulation and catch-up, base without GST, lower-deduction
//! certificates, recipient rates, grossing up, surcharge and cess, collection at source,
//! customer-side deduction, challan clearing, certificate numbering and the quarterly return.

use crate::engine::{decimals, div, factor, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use crate::tax::{refuse, round_tax, ItemKind, TaxEvent, TaxHeader, TaxItem, TaxPayment, TaxPosting, TaxRef, TaxRefusal, TaxRounding, R};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn hundred() -> Decimal {
    Decimal::ONE_HUNDRED
}

/// When the tax is deducted (TAX-140/141).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhtTime {
    #[default]
    Invoice,
    Payment,
}

/// Base of the deduction (TAX-142): net of tax (India: value without GST shown separately),
/// gross, the tax amount, or the modified amounts that count only the tax of the type's
/// `base_tax_keys`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhtBase {
    #[default]
    Net,
    Gross,
    Tax,
    /// Net amount plus the tax of the selected tax keys.
    ModifiedNet,
    /// The tax of the selected tax keys only.
    ModifiedTax,
}

/// Accumulation period of the base for thresholds (TAX-145).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Accumulation {
    /// Each document on its own.
    None,
    #[default]
    FiscalYear,
    Quarter,
    Month,
    CalendarYear,
}

/// Vendor reduced (standard), grossed up (we bear the tax, TAX-148), or offset to a G/L
/// account (we bear the tax at the normal rate, without grossing up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhtPosting {
    #[default]
    Reduce,
    GrossUp,
    /// The tax at the normal rate is credited to the withholding account against the
    /// account of modifier `<type>:OFFSET`; the vendor is not reduced.
    OffsetToAccount,
}

/// Partial payments of one invoice (TAX-152): proportional base or the whole base at the
/// first payment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartialRule {
    #[default]
    Proportional,
    FirstPayment,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recipient {
    #[default]
    Company,
    Individual,
}

/// A withholding type (one per section and posting time).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhtType {
    pub description: String,
    /// Legal section (e.g. "194C").
    pub section: String,
    #[serde(default)]
    pub at: WhtTime,
    #[serde(default)]
    pub base: WhtBase,
    /// Tax keys (component tax account keys) whose tax counts in a modified base.
    #[serde(default)]
    pub base_tax_keys: Vec<String>,
    /// Share of the base subject to withholding (%).
    #[serde(default = "hundred")]
    pub base_pct: Decimal,
    /// Rate (%) for companies (and the default).
    pub rate: Decimal,
    #[serde(default)]
    pub rate_individual: Option<Decimal>,
    /// Rate without PAN (s.206AA); the higher of this and the normal rate applies.
    #[serde(default)]
    pub no_pan_rate: Option<Decimal>,
    /// No deduction up to this single-document base ...
    #[serde(default)]
    pub single_limit: Option<Decimal>,
    /// ... unless the period's base exceeds this; then the whole period is taxed (catch-up).
    #[serde(default)]
    pub aggregate_limit: Option<Decimal>,
    #[serde(default)]
    pub accumulation: Accumulation,
    /// Only the base above this amount in the period is taxed (e.g. s.194Q).
    #[serde(default)]
    pub exempt_base: Option<Decimal>,
    #[serde(default)]
    pub min_amount: Option<Decimal>,
    #[serde(default)]
    pub max_amount: Option<Decimal>,
    #[serde(default)]
    pub rounding: TaxRounding,
    /// Rounding unit (e.g. 1 rupee).
    #[serde(default)]
    pub unit: Option<Decimal>,
    #[serde(default)]
    pub posting: WhtPosting,
    /// Tax collected at source on sales (TCS): added to the customer.
    #[serde(default)]
    pub collect: bool,
    /// Deducted by the customer: receivable from the authority at payment receipt.
    #[serde(default)]
    pub customer: bool,
    /// Surcharge or cess: computed on this type's withholding.
    #[serde(default)]
    pub depends_on: Option<String>,
    #[serde(default)]
    pub manual_allowed: bool,
    /// Rate type for foreign-currency documents (e.g. the bank's TT buying rate).
    #[serde(default)]
    pub rate_type: Option<String>,
    /// At payment: base reduced by the cash discount taken.
    #[serde(default)]
    pub after_discount: bool,
    #[serde(default)]
    pub partial: PartialRule,
    /// Return form (26Q, 27Q, 27EQ); default by type and partner.
    #[serde(default)]
    pub form: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WhtConfig {
    pub types: BTreeMap<String, WhtType>,
    /// Specified persons (non-filers) and their higher rate (STA-054).
    pub specified: crate::statutory::tds_return::SpecifiedPersons,
}

/// Lower or nil deduction certificate (s.197) with validity and an amount limit (TAX-146).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exemption {
    pub number: String,
    pub rate: Decimal,
    pub from: Date,
    pub to: Date,
    /// Base up to which the certificate rate applies.
    #[serde(default)]
    pub limit: Option<Decimal>,
}

/// A partner's assignment to a withholding type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerWht {
    pub wtype: String,
    #[serde(default)]
    pub recipient: Recipient,
    #[serde(default)]
    pub exemption: Option<Exemption>,
}

/// Manual base or amount (only where the type allows it, TAX-154).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhtManual {
    pub wtype: String,
    #[serde(default)]
    pub base: Option<Decimal>,
    #[serde(default)]
    pub amount: Option<Decimal>,
}

/// Tax the customer deducted from a payment (document currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerWht {
    pub wtype: String,
    pub amount: Decimal,
    #[serde(default)]
    pub base: Option<Decimal>,
}

/// One withholding of a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhtItem {
    pub wtype: String,
    pub section: String,
    pub partner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<String>,
    pub at: WhtTime,
    pub date: Date,
    /// Accumulation period key.
    pub period: String,
    pub rate: Decimal,
    pub base_doc: Decimal,
    pub base_local: Decimal,
    /// Company-currency base the tax was calculated on (with catch-up of earlier documents).
    pub taxed_base: Decimal,
    /// Signed amounts on the withholding account (payable credit negative).
    pub amount_doc: Decimal,
    pub amount_local: Decimal,
    pub amount_group: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    #[serde(default)]
    pub cert_base: Decimal,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub manual: bool,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub collected: bool,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub receivable: bool,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub gross_up: bool,
    /// Borne by the company and offset to a G/L account (vendor not reduced, no grossing up).
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub offset: bool,
    /// Invoice item a payment-time deduction belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice: Option<ItemRef>,
    /// Advance documents whose withholding base this deduction used, with the base used
    /// (document currency): an advance covers its base once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offsets: Vec<(String, Decimal)>,
}

/// No negative zero in stored amounts (the document hash would change on a round trip).
fn nz(v: Decimal) -> Decimal {
    let mut v = v;
    if v.is_zero() {
        v.set_sign_positive(true);
    }
    v
}

fn clean(w: WhtItem) -> WhtItem {
    WhtItem {
        rate: nz(w.rate),
        base_doc: nz(w.base_doc),
        base_local: nz(w.base_local),
        taxed_base: nz(w.taxed_base),
        amount_doc: nz(w.amount_doc),
        amount_local: nz(w.amount_local),
        amount_group: nz(w.amount_group),
        cert_base: nz(w.cert_base),
        ..w
    }
}

fn wt(msg: String) -> Rejection {
    Rejection::Tax(TaxRefusal::Withholding(msg))
}

fn wtype<'a>(cfg: &'a Config, id: &str) -> R<&'a WhtType> {
    cfg.tax.withholding.types.get(id).ok_or_else(|| wt(format!("unknown withholding type {id}")))
}

/// Withholding account of a type (key `AutoKey::Withholding`, modifier = type).
pub fn wht_account(cfg: &Config, modifier: &str, credit: bool) -> R<String> {
    let r = cfg
        .account_determination
        .iter()
        .find(|r| r.key == AutoKey::Withholding && r.modifier.as_deref() == Some(modifier))
        .ok_or_else(|| wt(format!("no withholding account for {modifier}")))?;
    Ok(match (&r.credit_account, credit) {
        (Some(c), true) => c.clone(),
        _ => r.account.clone(),
    })
}

/// Accumulation period key of a date.
pub fn period_key(cfg: &Config, acc: Accumulation, date: Date) -> R<String> {
    let (fy, p) = crate::engine::fiscal(cfg, date)?;
    Ok(match acc {
        Accumulation::None => String::new(),
        Accumulation::FiscalYear => format!("FY{fy}"),
        Accumulation::Quarter => format!("FY{fy}Q{}", (p - 1) / 3 + 1),
        Accumulation::Month => format!("{:04}-{:02}", date.y, date.m),
        Accumulation::CalendarYear => format!("CY{}", date.y),
    })
}

/// Currency context of a deduction.
struct WCtx<'a> {
    currency: &'a str,
    rt: &'a str,
    date: Date,
    /// Original invoice of a credit memo (limits the withholding given back).
    original: Option<&'a str>,
    /// Accumulation within this document (several deductions for one partner).
    overlay: std::cell::RefCell<Overlay>,
}

/// Overlay of accumulation within one document (several deductions for one partner).
type Overlay = BTreeMap<crate::tax::AccumKey, (Decimal, Decimal)>;

struct Deduction {
    base_local: Decimal,
    taxed: Decimal,
    rate: Decimal,
    amount_local: Decimal,
    amount_doc: Decimal,
    period: String,
    cert: Option<String>,
    cert_base: Decimal,
    manual: bool,
}

/// The calculation shared by invoice and payment (TAX-143..148, 155, 160).
fn deduct(cfg: &Config, st: &State, partner: &str, pw: &PartnerWht, base_doc: Decimal, c: &WCtx, manual: Option<&WhtManual>) -> R<Deduction> {
    let mut overlay = c.overlay.borrow_mut();
    let t = wtype(cfg, &pw.wtype)?;
    if manual.is_some() && !t.manual_allowed {
        return Err(wt(format!("manual withholding not allowed for {}", pw.wtype)));
    }
    let rt = t.rate_type.as_deref().unwrap_or(c.rt);
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dd = decimals(cfg, c.currency)?;
    let base_doc = match manual.and_then(|m| m.base) {
        Some(b) => b,
        None => round_to(div(mul(base_doc, t.base_pct)?, Decimal::ONE_HUNDRED)?, dd),
    };
    let base_local = translate_rt(cfg, rt, base_doc, c.currency, &cfg.local_currency, c.date)?;
    let period = period_key(cfg, t.accumulation, c.date)?;
    let key = (partner.to_string(), pw.wtype.clone(), period.clone());
    let (mut total, mut taxed) =
        if t.accumulation == Accumulation::None { (Decimal::ZERO, Decimal::ZERO) } else { st.tax.wht_accum.get(&key).copied().unwrap_or_default() };
    if let Some(o) = overlay.get(&key) {
        total += o.0;
        taxed += o.1;
    }
    let untaxed = (total - taxed).max(Decimal::ZERO);
    let mut taxable = if base_local < Decimal::ZERO {
        // Credit memo: reduces the base; tax given back only where tax was taken.
        let thresholds = t.single_limit.is_some() || t.aggregate_limit.is_some();
        let period_cap = if t.accumulation != Accumulation::None && taxed > Decimal::ZERO { base_local.max(-taxed) } else { Decimal::ZERO };
        let orig = match c.original {
            Some(o) => original_left(cfg, st, o, partner, &pw.wtype, t.accumulation, &period)?,
            None => None,
        };
        match orig {
            // Threshold types within the original's period: the period's taxed base.
            Some((_, true)) if thresholds && t.accumulation != Accumulation::None => period_cap,
            // Otherwise up to what is still taxed on the original invoice.
            Some((left, _)) => {
                if left > Decimal::ZERO {
                    base_local.max(-left)
                } else {
                    Decimal::ZERO
                }
            }
            // No thresholds: every invoice of the type was taxed at its rate.
            None if !thresholds => base_local,
            None => period_cap,
        }
    } else if t.single_limit.is_none() && t.aggregate_limit.is_none() {
        base_local
    } else {
        let crossed = t.aggregate_limit.is_some_and(|a| total > a) || taxed > Decimal::ZERO && t.aggregate_limit.is_some_and(|a| total >= a);
        let now = t.aggregate_limit.is_some_and(|a| total + base_local > a);
        let single = t.single_limit.is_some_and(|s| base_local > s);
        if crossed {
            base_local
        } else if now {
            base_local + untaxed
        } else if single {
            base_local
        } else {
            Decimal::ZERO
        }
    };
    if let Some(ex) = t.exempt_base {
        let over = |x: Decimal| (x - ex).max(Decimal::ZERO);
        taxable = over(total + base_local) - over(total);
    }
    if manual.and_then(|m| m.base).is_some() {
        taxable = base_local;
    }
    let pan = cfg.tax.partners.get(partner).and_then(|p| p.pan.clone());
    let mut rate = match pw.recipient {
        Recipient::Company => t.rate,
        Recipient::Individual => t.rate_individual.unwrap_or(t.rate),
    };
    if pan.as_deref().is_none_or(str::is_empty) {
        if let Some(np) = t.no_pan_rate {
            rate = rate.max(np);
        }
    }
    // Specified person who has not filed returns: higher rate (STA-054).
    if let Some(sp) = crate::statutory::tds_return::specified_rate(cfg, partner, t, pw.recipient, c.date) {
        rate = rate.max(sp);
    }
    // Lower-deduction certificate (s.197) up to its limit.
    let mut cert = None;
    let mut cert_base = Decimal::ZERO;
    if let Some(e) = &pw.exemption {
        if e.from <= c.date && c.date <= e.to && taxable > Decimal::ZERO {
            let used = st.tax.wht_cert_used.get(&e.number).copied().unwrap_or_default();
            let left = e.limit.map_or(taxable, |l| (l - used).max(Decimal::ZERO));
            cert_base = taxable.min(left);
            if cert_base > Decimal::ZERO {
                cert = Some(e.number.clone());
            }
        }
    }
    let cert_rate = pw.exemption.as_ref().map_or(rate, |e| e.rate);
    let mut raw = div(mul(cert_base, cert_rate)? + mul(taxable - cert_base, rate)?, Decimal::ONE_HUNDRED)?;
    if t.posting == WhtPosting::GrossUp && rate < Decimal::ONE_HUNDRED && cert_rate < Decimal::ONE_HUNDRED {
        // Grossed up (s.195A): each part at its own rate (certificate part at its rate).
        raw = div(mul(cert_base, cert_rate)?, Decimal::ONE_HUNDRED - cert_rate)? + div(mul(taxable - cert_base, rate)?, Decimal::ONE_HUNDRED - rate)?;
    }
    // Rounded on its own in company and in document currency by the type's rule (TAX-147);
    // the rounding unit is a company-currency rule.
    let fx = c.currency != cfg.local_currency;
    let to_doc = |v: Decimal| -> R<Decimal> { div(v, factor(cfg, rt, c.currency, &cfg.local_currency, c.date)?) };
    let mut amount = round_tax(raw, dl, t.rounding, t.unit)?;
    let mut amount_doc = if fx { round_tax(to_doc(raw)?, dd, t.rounding, None)? } else { amount };
    if t.min_amount.is_some_and(|m| amount.abs() < m) {
        amount = Decimal::ZERO;
        amount_doc = Decimal::ZERO;
    }
    // The maximum caps the absolute amount; a credit memo keeps its sign (TAX-144).
    if let Some(m) = t.max_amount {
        if amount.abs() > m {
            amount = if amount < Decimal::ZERO { -m } else { m };
            amount_doc = if fx { round_to(to_doc(amount)?, dd) } else { amount };
        }
    }
    let is_manual = manual.is_some();
    if let Some(a) = manual.and_then(|m| m.amount) {
        amount = a;
        amount_doc = if fx { round_to(to_doc(amount)?, dd) } else { amount };
    }
    let e = overlay.entry(key).or_default();
    e.0 += base_local;
    e.1 += taxable;
    Ok(Deduction { base_local, taxed: taxable, rate, amount_local: amount, amount_doc, period, cert, cert_base, manual: is_manual })
}

/// Build the line(s) and item of one deduction; `partner_line` is reduced (or the expense
/// line added for grossing up). Returns the items (main type, then dependent types).
fn post_deduction(
    cfg: &Config,
    st: &State,
    (partner, pw): (&str, &PartnerWht),
    base_doc: Decimal,
    c: &WCtx,
    lines: &mut Vec<Line>,
    (partner_line, h): (Option<usize>, Option<&TaxHeader>),
) -> R<Vec<WhtItem>> {
    let t = wtype(cfg, &pw.wtype)?;
    let manual = h.and_then(|h| h.wht.iter().find(|m| m.wtype == pw.wtype));
    let dd = deduct(cfg, st, partner, pw, base_doc, c, manual)?;
    let mut out = Vec::new();
    let pan = cfg.tax.partners.get(partner).and_then(|p| p.pan.clone());
    let emit =
        |wtype: &str, section: &str, d: &Deduction, base_doc: Decimal, posting: WhtPosting, collected: bool, lines: &mut Vec<Line>| -> R<WhtItem> {
            let gross_up = posting == WhtPosting::GrossUp;
            let offset = posting == WhtPosting::OffsetToAccount;
            let (mut account, mut line_no) = (None, None);
            let (mut al, mut ag) = (Decimal::ZERO, Decimal::ZERO);
            if !d.amount_local.is_zero() {
                let acc = wht_account(cfg, wtype, true)?;
                let mut l = new_line(LineRole::Withholding, acc.clone());
                l.partner = None;
                l.doc = -d.amount_doc;
                l.local = -d.amount_local;
                l.group = to_group(cfg, c.rt, l.doc, l.local, c.currency, c.date)?;
                (al, ag) = (l.local, l.group);
                l.text = Some(format!("{section} {partner}"));
                lines.push(l);
                line_no = Some(u32::try_from(lines.len()).map_err(|_| Rejection::Overflow)?);
                account = Some(acc);
                if gross_up || offset {
                    let modifier = if gross_up { format!("{wtype}:GROSSUP") } else { format!("{wtype}:OFFSET") };
                    let mut x = new_line(LineRole::Withholding, wht_account(cfg, &modifier, false)?);
                    x.doc = d.amount_doc;
                    x.local = d.amount_local;
                    x.group = -ag;
                    lines.push(x);
                } else if let Some(pi) = partner_line {
                    let local_at_doc_rate = translate_rt(cfg, c.rt, d.amount_doc, c.currency, &cfg.local_currency, c.date)?;
                    if let Some(p) = lines.get_mut(pi) {
                        p.doc += d.amount_doc;
                        p.local += local_at_doc_rate;
                        p.group += to_group(cfg, c.rt, d.amount_doc, local_at_doc_rate, c.currency, c.date)?;
                    }
                }
            }
            Ok(WhtItem {
                wtype: wtype.to_string(),
                section: section.to_string(),
                partner: partner.to_string(),
                pan: pan.clone(),
                at: t.at,
                date: c.date,
                period: d.period.clone(),
                rate: d.rate.normalize(),
                base_doc,
                base_local: d.base_local,
                taxed_base: d.taxed,
                amount_doc: -d.amount_doc,
                amount_local: al,
                amount_group: ag,
                account,
                line: line_no,
                certificate: d.cert.clone(),
                cert_base: d.cert_base,
                manual: d.manual,
                collected,
                receivable: false,
                gross_up,
                offset,
                invoice: None,
                offsets: Vec::new(),
            })
        };
    let main = emit(&pw.wtype, &t.section, &dd, base_doc, t.posting, t.collect, lines)?;
    out.push(clean(main));
    // Surcharge and cess on this type's amount (TAX-153).
    let deps: Vec<PartnerWht> = cfg
        .tax
        .partners
        .get(partner)
        .map(|p| {
            p.wht
                .iter()
                .filter(|x| cfg.tax.withholding.types.get(&x.wtype).is_some_and(|y| y.depends_on.as_deref() == Some(pw.wtype.as_str())))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for dep in deps {
        let t2 = wtype(cfg, &dep.wtype)?;
        let dl = decimals(cfg, &cfg.local_currency)?;
        let amount = round_tax(div(mul(dd.amount_local, t2.rate)?, Decimal::ONE_HUNDRED)?, dl, t2.rounding, t2.unit)?;
        let amount_doc = if dd.amount_local.is_zero() {
            Decimal::ZERO
        } else {
            round_to(div(mul(dd.amount_doc, amount)?, dd.amount_local)?, decimals(cfg, c.currency)?)
        };
        let d2 = Deduction {
            base_local: dd.amount_local,
            taxed: Decimal::ZERO,
            rate: t2.rate,
            amount_local: amount,
            amount_doc,
            period: String::new(),
            cert: None,
            cert_base: Decimal::ZERO,
            manual: false,
        };
        let it = emit(&dep.wtype, &t2.section, &d2, dd.amount_doc, t.posting, t.collect, lines)?;
        out.push(clean(it));
    }
    Ok(out)
}

fn types_for(cfg: &Config, partner: &str, f: &dyn Fn(&WhtType) -> bool) -> Vec<PartnerWht> {
    cfg.tax
        .partners
        .get(partner)
        .map(|p| p.wht.iter().filter(|x| cfg.tax.withholding.types.get(&x.wtype).is_some_and(|t| t.depends_on.is_none() && f(t))).cloned().collect())
        .unwrap_or_default()
}

/// Base of an invoice-time deduction for one partner line; `selected_share` is the line's
/// share of the tax of the type's `base_tax_keys`.
fn invoice_base(t: &WhtType, partner_doc: Decimal, tax_share: Decimal, selected_share: Decimal, vendor_side: bool) -> Decimal {
    let s = if vendor_side { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    match t.base {
        WhtBase::Net => s * (partner_doc + tax_share),
        WhtBase::Gross => s * partner_doc,
        WhtBase::Tax => -s * tax_share,
        WhtBase::ModifiedNet => s * (partner_doc + tax_share - selected_share),
        WhtBase::ModifiedTax => -s * selected_share,
    }
}

/// Base still covered by earlier documents' withholding (advance, provision, TAX-150/161):
/// per listed document its taxed base less what live documents already offset against it.
fn offset_left(st: &State, h: &TaxHeader, partner: &str, wtype: &str) -> Vec<(String, Decimal)> {
    let mut out: Vec<(String, Decimal)> = Vec::new();
    for n in &h.wht_offsets {
        if out.iter().any(|(x, _)| x == n) || st.reversed.contains(n) {
            continue;
        }
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() {
            continue;
        }
        let base: Decimal = d.wht_items.iter().filter(|w| w.partner == partner && w.wtype == wtype && !w.receivable).map(|w| w.base_doc).sum();
        let used: Decimal = live(st)
            .flat_map(|x| x.wht_items.iter())
            .filter(|w| w.partner == partner && w.wtype == wtype)
            .flat_map(|w| w.offsets.iter())
            .filter(|(x, _)| x == n)
            .map(|(_, b)| *b)
            .sum();
        out.push((n.clone(), base - used));
    }
    out
}

/// Withholding base still taxed on a credit memo's original invoice for a partner and type
/// (its taxed base less what live credit memos gave back), and whether the original lies in
/// the same accumulation period. None when the original is unknown.
fn original_left(cfg: &Config, st: &State, orig: &str, partner: &str, wtype: &str, acc: Accumulation, period: &str) -> R<Option<(Decimal, bool)>> {
    let Some(d) = st.documents.get(orig) else { return Ok(None) };
    let same = period_key(cfg, acc, d.date)? == period;
    if d.reverses.is_some() || st.reversed.contains(orig) {
        return Ok(Some((Decimal::ZERO, same)));
    }
    let of = |x: &Document| -> Decimal {
        x.wht_items.iter().filter(|w| w.partner == partner && w.wtype == wtype && !w.receivable).map(|w| w.taxed_base).sum()
    };
    let given: Decimal = live(st).filter(|x| x.tax_data.as_ref().and_then(|t| t.original.as_deref()) == Some(orig)).map(of).sum();
    Ok(Some((of(d) + given, same)))
}

/// Base already deducted at payment for an invoice item and type by live documents.
fn paid_base(st: &State, it: &ItemRef, wtype: &str) -> Decimal {
    live(st)
        .flat_map(|x| x.wht_items.iter())
        .filter(|w| w.invoice.as_ref() == Some(it) && w.wtype == wtype && !w.receivable)
        .map(|w| w.base_doc)
        .sum()
}

fn invoice_wht(cfg: &Config, st: &State, c: &WCtx, lines: &mut Vec<Line>, items: &[TaxItem], h: &TaxHeader) -> R<Vec<WhtItem>> {
    if h.no_wht {
        return Ok(Vec::new());
    }
    let tax_total: Decimal = items.iter().filter(|t| t.item == ItemKind::Normal && t.posting != TaxPosting::NoPosting).map(|t| t.tax_doc).sum();
    let mut partner_lines: Vec<(usize, String, bool)> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.role != LineRole::Withholding)
        .filter_map(|(i, l)| {
            let kind = cfg.accounts.get(&l.account).map(|a| a.kind)?;
            let p = l.partner.clone()?;
            match kind {
                AccountKind::Vendor => Some((i, p, true)),
                AccountKind::Customer => Some((i, p, false)),
                AccountKind::Gl => None,
            }
        })
        .collect();
    if partner_lines.is_empty() {
        if let Some(p) = &h.wht_partner {
            // Provision: the credit G/L line stands for the deductee.
            let pi = lines.iter().enumerate().filter(|(_, l)| l.role == LineRole::Entered).min_by_key(|(_, l)| l.doc).map(|(i, _)| i);
            if let Some(pi) = pi {
                partner_lines.push((pi, p.clone(), true));
            }
        }
    }
    let partner_sum: Decimal = partner_lines.iter().filter_map(|(i, _, _)| lines.get(*i)).map(|l| l.doc).sum();
    let mut out = Vec::new();
    // Advance base offset within this document: (advance, partner, type) -> base.
    let mut used_now: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    for (pi, partner, vendor_side) in partner_lines {
        let Some(pdoc) = lines.get(pi).map(|l| l.doc) else { continue };
        let pws = if h.down_payment {
            if vendor_side {
                types_for(cfg, &partner, &|t| !t.collect && !t.customer)
            } else {
                Vec::new()
            }
        } else if vendor_side {
            types_for(cfg, &partner, &|t| !t.collect && !t.customer && t.at == WhtTime::Invoice)
        } else {
            types_for(cfg, &partner, &|t| t.collect && t.at == WhtTime::Invoice)
        };
        let share = if partner_sum.is_zero() { Decimal::ZERO } else { div(mul(tax_total, pdoc)?, partner_sum)? };
        for pw in pws {
            let t = wtype(cfg, &pw.wtype)?;
            let dd = decimals(cfg, c.currency)?;
            let selected = if h.down_payment || partner_sum.is_zero() || t.base_tax_keys.is_empty() {
                Decimal::ZERO
            } else {
                let sel: Decimal = items
                    .iter()
                    .filter(|x| x.item == ItemKind::Normal && x.posting != TaxPosting::NoPosting && t.base_tax_keys.contains(&x.key))
                    .map(|x| x.tax_doc)
                    .sum();
                div(mul(sel, pdoc)?, partner_sum)?
            };
            let mut base = round_to(invoice_base(t, pdoc, if h.down_payment { Decimal::ZERO } else { share }, selected, vendor_side), dd);
            // Each advance's base covers invoices once (TAX-150).
            let mut consumed: Vec<(String, Decimal)> = Vec::new();
            if base > Decimal::ZERO {
                for (n, left) in offset_left(st, h, &partner, &pw.wtype) {
                    let key = (n.clone(), partner.clone(), pw.wtype.clone());
                    let left = left - used_now.get(&key).copied().unwrap_or_default();
                    if left <= Decimal::ZERO || base <= Decimal::ZERO {
                        continue;
                    }
                    let take = base.min(left);
                    base -= take;
                    *used_now.entry(key).or_default() += take;
                    consumed.push((n, take));
                }
            }
            let mut its = post_deduction(cfg, st, (&partner, &pw), base, c, lines, (Some(pi), Some(h)))?;
            if let Some(w) = its.first_mut() {
                w.offsets = consumed;
            }
            out.extend(its);
        }
    }
    Ok(out)
}

/// Withholding of a taxed journal (vendor invoice, TCS on sales, provision).
pub(crate) fn at_invoice(cfg: &Config, st: &State, j: &Journal, h: &TaxHeader, lines: &mut Vec<Line>, items: &[TaxItem]) -> R<Vec<WhtItem>> {
    let c = WCtx { currency: &j.currency, rt: rt_for(cfg, &j.doc_type), date: j.date, original: h.original.as_deref(), overlay: Default::default() };
    invoice_wht(cfg, st, &c, lines, items, h)
}

/// Withholding of a document built by another module (order invoice, credit memo).
pub(crate) fn on_draft(cfg: &Config, st: &State, d: &mut Draft, h: &TaxHeader) -> R<Vec<WhtItem>> {
    let cur = d.currency.clone();
    let rt = rt_for(cfg, &d.doc_type).to_string();
    let c = WCtx { currency: &cur, rt: &rt, date: d.date, original: h.original.as_deref(), overlay: Default::default() };
    let items = d.tax_items.clone();
    invoice_wht(cfg, st, &c, &mut d.lines, &items, h)
}

/// Withholding on an invoice against purchase-order lines (logistics invoice or credit memo):
/// the vendor's invoice-time types, as for a taxed journal (e.g. 194Q on goods, 194C on
/// work ordered by purchase order). Nothing changes for a company without withholding types.
pub(crate) fn on_order_invoice(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    if cfg.tax.withholding.types.is_empty() {
        return Ok(());
    }
    let items = on_draft(cfg, st, d, &TaxHeader::default())?;
    d.wht_items.extend(items);
    Ok(())
}

/// Withholding at payment (TAX-141, 149-152): payment-time types on cleared invoices, every
/// type on an advance (whichever earlier), and tax deducted by a customer.
pub(crate) fn at_payment(cfg: &Config, st: &State, r: &TaxPayment, d: &mut Draft) -> R<Vec<WhtItem>> {
    let cl = &r.clearing;
    let rt = rt_for(cfg, &cl.doc_type).to_string();
    let c = WCtx { currency: &cl.currency, rt: &rt, date: cl.date, original: None, overlay: Default::default() };
    let dd = decimals(cfg, &cl.currency)?;
    let mut out = Vec::new();
    let partner = cl.partner.clone().unwrap_or_default();
    for cw in &r.customer_wht {
        let t = wtype(cfg, &cw.wtype)?;
        if !t.customer {
            return Err(wt(format!("{} is not a customer deduction type", cw.wtype)));
        }
        if cw.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("customer withholding"));
        }
        let acc = wht_account(cfg, &cw.wtype, false)?;
        let mut l = new_line(LineRole::Withholding, acc.clone());
        l.doc = cw.amount;
        l.local = translate_rt(cfg, &rt, cw.amount, &cl.currency, &cfg.local_currency, cl.date)?;
        l.group = to_group(cfg, &rt, l.doc, l.local, &cl.currency, cl.date)?;
        d.lines.push(l.clone());
        let base = cw.base.unwrap_or_default();
        out.push(clean(WhtItem {
            wtype: cw.wtype.clone(),
            section: t.section.clone(),
            partner: partner.clone(),
            pan: None,
            at: WhtTime::Payment,
            date: cl.date,
            period: period_key(cfg, t.accumulation, cl.date)?,
            rate: if base.is_zero() { Decimal::ZERO } else { div(mul(cw.amount, Decimal::ONE_HUNDRED)?, base)?.round_dp(4).normalize() },
            base_doc: base,
            base_local: translate_rt(cfg, &rt, base, &cl.currency, &cfg.local_currency, cl.date)?,
            taxed_base: Decimal::ZERO,
            amount_doc: cw.amount,
            amount_local: l.local,
            amount_group: l.group,
            account: Some(acc),
            line: Some(u32::try_from(d.lines.len()).map_err(|_| Rejection::Overflow)?),
            certificate: None,
            cert_base: Decimal::ZERO,
            manual: true,
            collected: false,
            receivable: true,
            gross_up: false,
            offset: false,
            invoice: cl.items.first().cloned(),
            offsets: Vec::new(),
        }));
    }
    if !r.withholding {
        return Ok(out);
    }
    let vendor_side = cfg.accounts.get(&cl.account).is_some_and(|a| a.kind == AccountKind::Vendor);
    if !vendor_side {
        return Ok(out);
    }
    let settled = cl.bank.as_ref().map(|b| b.1).unwrap_or_default();
    if cl.mode == ClearingMode::OnAccount {
        // Advance: taxed now (whichever earlier, TAX-150).
        let base = round_to(r.wht_base.unwrap_or(settled), dd);
        for pw in types_for(cfg, &partner, &|t| !t.collect && !t.customer) {
            out.extend(post_deduction(cfg, st, (&partner, &pw), base, &c, &mut d.lines, (None, None))?);
        }
        return Ok(out);
    }
    let disc: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Discount).map(|l| l.doc.abs()).sum();
    let mut gross_total = Decimal::ZERO;
    let mut bases: Vec<(ItemRef, Decimal, Decimal)> = Vec::new();
    for it in &cl.items {
        let Some(doc) = st.documents.get(&it.document) else { continue };
        let Some(l) = doc.lines.iter().find(|x| x.no == it.line) else { continue };
        // A partial payment of an invoice is no base of its own: the invoice's remaining
        // base (net of what earlier payments were taxed on) is taxed below.
        if l.invoice_ref.is_some() && doc.lines.iter().any(|x| x.role == LineRole::Payment) {
            continue;
        }
        let net = crate::tax::item_net(cfg, st, it, l)?;
        gross_total += l.doc.abs();
        bases.push((it.clone(), -net, l.doc.abs()));
    }
    for pw in types_for(cfg, &partner, &|t| !t.collect && !t.customer && t.at == WhtTime::Payment) {
        let t = wtype(cfg, &pw.wtype)?;
        for (it, net, gross) in &bases {
            // Base already taxed for this invoice by earlier live payments (reversed ones
            // do not count).
            let done = paid_base(st, it, &pw.wtype);
            let left = if *net > Decimal::ZERO { (*net - done).max(Decimal::ZERO) } else { *net };
            let mut base = left;
            if cl.mode == ClearingMode::Partial && !gross.is_zero() {
                base = match t.partial {
                    PartialRule::Proportional => {
                        let p = round_to(div(mul(*net, settled)?, *gross)?, dd);
                        if *net > Decimal::ZERO {
                            p.min(left)
                        } else {
                            p
                        }
                    }
                    PartialRule::FirstPayment if done.is_zero() => *net,
                    PartialRule::FirstPayment => Decimal::ZERO,
                };
            }
            if t.after_discount && !gross_total.is_zero() && !disc.is_zero() {
                let share = div(mul(disc, *gross)?, gross_total)?;
                base -= round_to(div(mul(share, *net)?, *gross)?, dd);
            }
            let mut its = post_deduction(cfg, st, (&partner, &pw), base, &c, &mut d.lines, (None, None))?;
            for w in &mut its {
                w.invoice = Some(it.clone());
            }
            out.extend(its);
        }
    }
    Ok(out)
}

/// Withholding that would be deducted if the item were paid now (payment proposal, TAX-162).
pub fn at_payment_preview(cfg: &Config, st: &State, partner: &str, item: &ItemRef, date: Date) -> R<Decimal> {
    let Some(doc) = st.documents.get(&item.document) else { return Err(Rejection::DocumentNotFound(item.document.clone())) };
    let Some(l) = doc.lines.iter().find(|x| x.no == item.line) else { return Err(Rejection::NotAnItem(item.clone())) };
    let net = crate::tax::item_net(cfg, st, item, l)?;
    let c = WCtx { currency: &doc.currency, rt: &cfg.rate_type, date, original: None, overlay: Default::default() };
    let mut total = Decimal::ZERO;
    for pw in types_for(cfg, partner, &|t| !t.collect && !t.customer && t.at == WhtTime::Payment) {
        let mut base = -net;
        if base > Decimal::ZERO {
            base = (base - paid_base(st, item, &pw.wtype)).max(Decimal::ZERO);
        }
        total += deduct(cfg, st, partner, &pw, base, &c, None)?.amount_doc;
    }
    Ok(total)
}

/// Reversal: withholding items mirrored (accumulation reduced, TAX-156).
pub(crate) fn mirror_items(orig: &Document) -> Vec<WhtItem> {
    let z = |v: Decimal| {
        let mut v = -v;
        if v.is_zero() {
            v.set_sign_positive(true);
        }
        v
    };
    orig.wht_items
        .iter()
        .map(|w| WhtItem {
            base_doc: z(w.base_doc),
            base_local: z(w.base_local),
            taxed_base: z(w.taxed_base),
            amount_doc: z(w.amount_doc),
            amount_local: z(w.amount_local),
            amount_group: z(w.amount_group),
            cert_base: z(w.cert_base),
            ..w.clone()
        })
        .collect()
}

// ---------------------------------------------------------------- challan, certificates

/// Payment of withheld tax to the government (TAX-157): clears the payable lines of the
/// listed withholding items and stamps the challan number on them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challan {
    pub date: Date,
    pub doc_type: String,
    /// Withholding payable account (open-item managed).
    pub account: String,
    pub items: Vec<TaxRef>,
    pub bank: String,
    pub challan: String,
    #[serde(default)]
    pub user_group: Option<String>,
}

fn wht_item<'a>(st: &'a State, r: &TaxRef) -> R<(&'a Document, &'a WhtItem)> {
    let d = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    let w = d
        .wht_items
        .get(usize::try_from(r.index).unwrap_or(usize::MAX))
        .ok_or_else(|| wt(format!("no withholding item {}/{}", r.document, r.index)))?;
    Ok((d, w))
}

pub(crate) fn challan(cfg: &Config, st: &State, r: &Challan) -> R<Draft> {
    if r.challan.trim().is_empty() {
        return refuse(TaxRefusal::DataRequired("challan number"));
    }
    let mut items = Vec::new();
    let mut total = Decimal::ZERO;
    let mut currency: Option<String> = None;
    for x in &r.items {
        let (d, w) = wht_item(st, x)?;
        if w.account.as_deref() != Some(r.account.as_str()) || w.receivable {
            return Err(wt(format!("item {}/{} is not on {}", x.document, x.index, r.account)));
        }
        if let Some(c) = st.tax.challans.get(x) {
            return refuse(TaxRefusal::AlreadyDone(format!("item {}/{} paid by challan {c}", x.document, x.index)));
        }
        let line = w.line.ok_or_else(|| wt("item without payable line".into()))?;
        if currency.as_ref().is_some_and(|c| *c != d.currency) {
            return Err(wt("one challan per document currency".into()));
        }
        currency = Some(d.currency.clone());
        total -= w.amount_doc;
        items.push(ItemRef { document: x.document.clone(), line });
    }
    if items.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let cl = Clearing {
        date: r.date,
        doc_type: r.doc_type.clone(),
        currency: currency.unwrap_or_else(|| cfg.local_currency.clone()),
        account: r.account.clone(),
        partner: None,
        items,
        bank: Some((r.bank.clone(), total)),
        mode: ClearingMode::Full,
        user_group: r.user_group.clone(),
        reason: None,
        text: format!("Challan {}", r.challan),
        reference: Some(r.challan.clone()),
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    };
    let mut d = crate::clearing::clearing(cfg, st, &cl)?;
    d.tax_events = r.items.iter().map(|x| TaxEvent::Challan { item: x.clone(), challan: r.challan.clone(), date: r.date }).collect();
    Ok(d)
}

/// Certificate numbering per section and quarter (TAX-158): one number per deductee for
/// the deposited deductions of the quarter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateRun {
    pub date: Date,
    pub doc_type: String,
    pub section: String,
    pub fiscal_year: i32,
    pub quarter: u32,
}

fn quarter_of(cfg: &Config, date: Date) -> R<(i32, u32)> {
    let (fy, p) = crate::engine::fiscal(cfg, date)?;
    Ok((fy, (p - 1) / 3 + 1))
}

fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

pub(crate) fn certificates(cfg: &Config, st: &State, r: &CertificateRun) -> R<Draft> {
    let mut per_partner: BTreeMap<String, Vec<TaxRef>> = BTreeMap::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            let x = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            if w.section != r.section
                || w.receivable
                || w.amount_local.is_zero()
                || st.tax.certificates.contains_key(&x)
                || !st.tax.challans.contains_key(&x)
            {
                continue;
            }
            if quarter_of(cfg, w.date)? != (r.fiscal_year, r.quarter) {
                continue;
            }
            per_partner.entry(w.partner.clone()).or_default().push(x);
        }
    }
    if per_partner.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut seq = st.tax.cert_counters.get(&(r.section.clone(), r.fiscal_year, r.quarter)).copied().unwrap_or(0);
    let mut events = Vec::new();
    for refs in per_partner.values() {
        seq += 1;
        let number = format!("{}/{}/Q{}/{:05}", r.section, r.fiscal_year, r.quarter, seq);
        for x in refs {
            events.push(TaxEvent::Certificate {
                item: x.clone(),
                number: number.clone(),
                section: r.section.clone(),
                fiscal_year: r.fiscal_year,
                quarter: r.quarter,
                seq,
            });
        }
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Withholding certificates {} {} Q{}", r.section, r.fiscal_year, r.quarter),
        tax_events: events,
        ..Draft::default()
    })
}

/// Certificate received from a customer for tax it deducted (TAX-149).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerCertificate {
    pub date: Date,
    pub doc_type: String,
    pub items: Vec<TaxRef>,
    pub number: String,
}

pub(crate) fn customer_certificate(cfg: &Config, st: &State, r: &CustomerCertificate) -> R<Draft> {
    let mut events = Vec::new();
    for x in &r.items {
        let (_, w) = wht_item(st, x)?;
        if !w.receivable {
            return Err(wt(format!("item {}/{} is not deducted by a customer", x.document, x.index)));
        }
        if st.tax.customer_certificates.contains_key(x) {
            return refuse(TaxRefusal::AlreadyDone(format!("item {}/{} has a certificate", x.document, x.index)));
        }
        events.push(TaxEvent::CustomerCertificate { item: x.clone(), number: r.number.clone() });
    }
    if events.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Customer withholding certificate {}", r.number),
        tax_events: events,
        ..Draft::default()
    })
}

/// One row of the quarterly withholding return (TAX-159).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhtReturnRow {
    pub form: String,
    pub section: String,
    pub partner: String,
    pub pan: Option<String>,
    pub date: Date,
    pub base: Decimal,
    pub amount: Decimal,
    pub rate: Decimal,
    pub challan: Option<String>,
    pub certificate: Option<String>,
    pub item: TaxRef,
}

/// Form of a deduction: the type's, else 27EQ for collection, 27Q for a foreign partner,
/// 26Q otherwise.
pub fn form_of(cfg: &Config, w: &WhtItem) -> String {
    if let Some(f) = cfg.tax.withholding.types.get(&w.wtype).and_then(|t| t.form.clone()) {
        return f;
    }
    if w.collected {
        return "27EQ".into();
    }
    let foreign = cfg.tax.partners.get(&w.partner).and_then(|p| p.country.as_ref()).is_some_and(|c| *c != cfg.tax.country);
    if foreign {
        "27Q".into()
    } else {
        "26Q".into()
    }
}

/// Quarterly return data (26Q / 27Q / 27EQ) from withholding items.
pub fn quarterly_return(cfg: &Config, st: &State, form: &str, fiscal_year: i32, quarter: u32) -> R<Vec<WhtReturnRow>> {
    let mut out = Vec::new();
    for d in live(st) {
        for (i, w) in d.wht_items.iter().enumerate() {
            if w.receivable || w.amount_local.is_zero() || form_of(cfg, w) != form || quarter_of(cfg, w.date)? != (fiscal_year, quarter) {
                continue;
            }
            let x = TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
            out.push(WhtReturnRow {
                form: form.to_string(),
                section: w.section.clone(),
                partner: w.partner.clone(),
                pan: w.pan.clone(),
                date: w.date,
                base: w.taxed_base,
                amount: -w.amount_local,
                rate: w.rate,
                challan: st.tax.challans.get(&x).cloned(),
                certificate: st.tax.certificates.get(&x).cloned(),
                item: x,
            });
        }
    }
    Ok(out)
}
