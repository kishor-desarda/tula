//! GST and statutory tax processes on top of the tax module: tax code determination (place of
//! supply, GSTIN), document data checks, the return with its reported mark and form boxes,
//! the settlement with the legal set-off order, deferred tax transfer, 180-day and GSTR-2B
//! input credit rules, apportionment of common credit, ISD distribution, e-invoice reference
//! with the 24-hour cancellation rule, job work and deemed supply, code corrections and the
//! tax rate change on open advances.

use crate::engine::{decimals, div, mul, new_line, round_to, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use crate::tax::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------- determination and data

/// Supply type: export / import by the partner's country, SEZ by class, else the place of
/// supply (ship-to state, else the partner's state) against the registration's state.
pub fn supply_type(cfg: &Config, kind: TaxKind, bp: Option<&str>, partner: Option<&str>, pos: Option<&str>, lut: bool) -> R<SupplyType> {
    let reg = registration(cfg, bp).ok_or(Rejection::Tax(TaxRefusal::DataRequired("business place (GSTIN)")))?;
    let pt = partner.and_then(|p| cfg.tax.partners.get(p));
    let foreign = pt.and_then(|p| p.country.as_ref()).is_some_and(|c| *c != cfg.tax.country);
    if foreign {
        return Ok(match (kind, lut) {
            (TaxKind::Output, true) => SupplyType::ExportLut,
            (TaxKind::Output, false) => SupplyType::Export,
            (TaxKind::Input, _) => SupplyType::Import,
        });
    }
    if pt.is_some_and(|p| p.class == PartnerClass::Sez) && kind == TaxKind::Output {
        return Ok(if lut { SupplyType::SezLut } else { SupplyType::Sez });
    }
    let other =
        pos.map(str::to_string).or_else(|| pt.and_then(|p| p.state.clone())).ok_or(Rejection::Tax(TaxRefusal::DataRequired("place of supply")))?;
    Ok(if other == reg.state { SupplyType::Intra } else { SupplyType::Inter })
}

/// Tax code from the determination table (TAX-018): most specific matching rule.
pub fn determine_code(
    cfg: &Config,
    kind: TaxKind,
    bp: Option<&str>,
    partner: Option<&str>,
    pos: Option<&str>,
    class: Option<&str>,
    lut: bool,
) -> R<String> {
    let supply = supply_type(cfg, kind, bp, partner, pos, lut)?;
    let pclass = partner.and_then(|p| cfg.tax.partners.get(p)).map(|p| p.class);
    let mut best: Option<(usize, &Determination)> = None;
    for r in &cfg.tax.determination {
        if r.kind != kind || r.supply != supply {
            continue;
        }
        if r.item_class.as_deref().is_some_and(|c| Some(c) != class) {
            continue;
        }
        if r.partner_class.is_some_and(|c| Some(c) != pclass) {
            continue;
        }
        let score = usize::from(r.item_class.is_some()) + usize::from(r.partner_class.is_some());
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, r));
        }
    }
    best.map(|(_, r)| r.code.clone()).ok_or_else(|| Rejection::Tax(TaxRefusal::NoDetermination { kind, supply, class: class.map(str::to_string) }))
}

/// GST document kind: typed, else from the codes and the customer side (TAX-180).
pub(crate) fn doc_kind(cfg: &Config, h: &TaxHeader, lines: &[Line], codes: &BTreeSet<String>, has_original: bool) -> R<Option<GstDocKind>> {
    if h.doc_kind.is_some() {
        return Ok(h.doc_kind);
    }
    let gst_output: Vec<&TaxCode> = codes.iter().filter_map(|c| cfg.tax.codes.get(c)).filter(|c| c.gst && c.kind == TaxKind::Output).collect();
    if gst_output.is_empty() || h.down_payment {
        return Ok(None);
    }
    let cust: Decimal = lines.iter().filter(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer)).map(|l| l.doc).sum();
    if cust < Decimal::ZERO {
        if !has_original {
            return refuse(TaxRefusal::DataRequired("original invoice of the credit note"));
        }
        return Ok(Some(GstDocKind::CreditNote));
    }
    if has_original {
        return Ok(Some(GstDocKind::DebitNote));
    }
    if gst_output.iter().all(|c| c.supply == Supply::ZeroRated) {
        return Ok(Some(GstDocKind::ExportInvoice));
    }
    if gst_output.iter().all(|c| matches!(c.supply, Supply::Exempt | Supply::NilRated | Supply::NonGst)) {
        return Ok(Some(GstDocKind::BillOfSupply));
    }
    Ok(Some(GstDocKind::TaxInvoice))
}

/// GST document data required by law (TAX-180): registration, partner GSTIN of a registered
/// partner, place of supply of outward supplies, HSN / SAC when the company requires it.
pub(crate) fn check_gst_data(
    cfg: &Config,
    bp: Option<&str>,
    partner: Option<&str>,
    pos: Option<&str>,
    codes: &BTreeSet<String>,
    lines: &[Line],
    lt: &[Option<LineTax>],
) -> R<()> {
    if registration(cfg, bp).is_none() {
        return refuse(TaxRefusal::DataRequired("business place (GSTIN)"));
    }
    let pt = partner.and_then(|p| cfg.tax.partners.get(p));
    if let Some(p) = pt {
        if p.class == PartnerClass::Registered
            && p.country.as_ref().is_none_or(|c| *c == cfg.tax.country)
            && p.gstin.as_deref().is_none_or(str::is_empty)
        {
            return refuse(TaxRefusal::DataRequired("partner GSTIN"));
        }
    }
    let output = codes.iter().filter_map(|c| cfg.tax.codes.get(c)).any(|c| c.gst && c.kind == TaxKind::Output && c.supply != Supply::ZeroRated);
    let foreign = pt.and_then(|p| p.country.as_ref()).is_some_and(|c| *c != cfg.tax.country);
    if output && !foreign && pos.is_none() && pt.and_then(|p| p.state.as_ref()).is_none() {
        return refuse(TaxRefusal::DataRequired("place of supply"));
    }
    if cfg.tax.hsn_required {
        for (i, l) in lines.iter().enumerate() {
            let gst = l.tax_code.as_ref().and_then(|c| cfg.tax.codes.get(c)).is_some_and(|c| c.gst);
            if gst && l.role == LineRole::Entered && lt.get(i).cloned().flatten().and_then(|t| t.hsn).is_none_or(|h| h.trim().is_empty()) {
                return refuse(TaxRefusal::DataRequired("HSN / SAC code"));
            }
        }
    }
    Ok(())
}

/// First cash discount percent of the partner line's terms (TAX-072).
pub(crate) fn first_discount(cfg: &Config, lines: &[Line]) -> R<Option<Decimal>> {
    for l in lines {
        if !cfg.accounts.get(&l.account).is_some_and(|a| a.kind != AccountKind::Gl) {
            continue;
        }
        let t = l.terms.clone().or_else(|| l.partner.as_ref().and_then(|p| cfg.partners.get(p)).and_then(|p| p.payment_terms.clone()));
        if let Some(t) = t {
            let term = crate::terms::term(cfg, &t)?;
            return Ok(term.entries.first().and_then(|e| e.discount1).map(|(_, p)| p));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------- helpers

fn local_line(cfg: &Config, role: LineRole, account: &str, local: Decimal, date: Date) -> R<Line> {
    let mut l = new_line(role, account.to_string());
    l.doc = local;
    l.local = local;
    l.group = translate_rt(cfg, &cfg.rate_type, local, &cfg.local_currency, &cfg.group_currency, date)?;
    Ok(l)
}

fn local_draft(cfg: &Config, doc_type: &str, date: Date, text: String) -> Draft {
    Draft { doc_type: doc_type.to_string(), date, currency: cfg.local_currency.clone(), text, ..Draft::default() }
}

/// A company-currency item for run postings.
fn run_item(cfg: &Config, src: &TaxItem, tax_local: Decimal, base_local: Decimal, account: Option<String>, date: Date, kind: ItemKind) -> R<TaxItem> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let g = |v: Decimal| translate_rt(cfg, &cfg.rate_type, v, &cfg.local_currency, &cfg.group_currency, date);
    Ok(TaxItem {
        base_doc: round_to(base_local, dl),
        base_local: round_to(base_local, dl),
        base_group: g(base_local)?,
        tax_doc: round_to(tax_local, dl),
        tax_local: round_to(tax_local, dl),
        tax_group: g(tax_local)?,
        account,
        tax_date: date,
        item: kind,
        manual: false,
        deferred: None,
        ..src.clone()
    })
}

fn live_docs(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

fn tref(d: &Document, i: usize) -> TaxRef {
    TaxRef { document: d.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) }
}

// ---------------------------------------------------------------- return

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReturnSelection {
    /// GSTINs to report; empty = all registrations together (tax group).
    pub registrations: Vec<String>,
    pub from: Option<Date>,
    pub to: Date,
    /// Show items already reported too (reprint); else only new items (late ones included).
    pub include_reported: bool,
    /// Period label stored with the reported mark (e.g. "2026-12").
    pub period: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxReturn {
    pub date: Date,
    pub doc_type: String,
    pub selection: ReturnSelection,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnRow {
    pub registration: Option<String>,
    pub box_id: String,
    pub code: String,
    pub key: String,
    pub base: Decimal,
    pub tax: Decimal,
    pub items: Vec<TaxRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnReport {
    pub rows: Vec<ReturnRow>,
    /// Box -> (taxable value counted once per code, tax).
    pub boxes: BTreeMap<String, (Decimal, Decimal)>,
}

fn box_for(cfg: &Config, t: &TaxItem) -> String {
    cfg.tax
        .boxes
        .iter()
        .find(|b| {
            b.kind.is_none_or(|k| k == t.kind)
                && b.code.as_ref().is_none_or(|c| *c == t.code)
                && b.key.as_ref().is_none_or(|k| *k == t.key)
                && b.supply.is_none_or(|s| s == t.supply)
                && b.doc_kind.is_none_or(|k| Some(k) == t.doc_kind)
                && b.reverse_charge.is_none_or(|r| r == t.reverse_charge)
        })
        .map_or_else(|| "UNMAPPED".to_string(), |b| b.box_id.clone())
}

/// The tax return read from tax items (TAX-120, 121, 126): per registration, box, code and
/// key; settlement legs and tax still on interim accounts are not reported.
pub fn return_report(cfg: &Config, st: &State, sel: &ReturnSelection) -> ReturnReport {
    let mut rows: BTreeMap<(Option<String>, String, String, String), ReturnRow> = BTreeMap::new();
    let mut boxes: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for (i, t) in d.tax_items.iter().enumerate() {
            if t.item == ItemKind::Settlement || t.deferred.is_some() || t.tax_date > sel.to {
                continue;
            }
            let r = tref(d, i);
            let reported = st.tax.reported.contains_key(&r);
            if sel.include_reported {
                if sel.from.is_some_and(|f| t.tax_date < f) {
                    continue;
                }
            } else if reported {
                continue;
            }
            if !sel.registrations.is_empty() && !t.registration.as_ref().is_some_and(|g| sel.registrations.contains(g)) {
                continue;
            }
            let b = box_for(cfg, t);
            let first_key = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
            let e = boxes.entry(b.clone()).or_default();
            if first_key {
                e.0 += t.base_local;
            }
            e.1 += t.tax_local;
            let row = rows.entry((t.registration.clone(), b.clone(), t.code.clone(), t.key.clone())).or_insert_with(|| ReturnRow {
                registration: t.registration.clone(),
                box_id: b,
                code: t.code.clone(),
                key: t.key.clone(),
                ..ReturnRow::default()
            });
            row.base += t.base_local;
            row.tax += t.tax_local;
            row.items.push(r);
        }
    }
    ReturnReport { rows: rows.into_values().collect(), boxes }
}

/// Post the return: marks its items as reported (a rerun shows only new items).
pub(crate) fn post_return(cfg: &Config, st: &State, r: &TaxReturn) -> R<Draft> {
    let mut sel = r.selection.clone();
    sel.include_reported = false;
    let rep = return_report(cfg, st, &sel);
    let items: Vec<TaxRef> = rep.rows.iter().flat_map(|x| x.items.iter().cloned()).collect();
    if items.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, format!("Tax return {}", r.selection.period));
    d.tax_events = items.into_iter().map(|item| TaxEvent::Reported { item, period: r.selection.period.clone() }).collect();
    Ok(d)
}

// ---------------------------------------------------------------- settlement

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOff {
    /// Head of the input credit used (e.g. "IGST").
    pub credit: String,
    /// Head of the liability it pays.
    pub liability: String,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settlement {
    pub date: Date,
    pub doc_type: String,
    /// Business place (registration) settled; none = all.
    #[serde(default)]
    pub business_place: Option<String>,
    /// Tax items with tax date up to this date.
    pub through: Date,
    /// Set-off chosen by the user; empty = the legal default order.
    #[serde(default)]
    pub manual: Vec<SetOff>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetOffPlan {
    pub credits: BTreeMap<String, Decimal>,
    pub liabilities: BTreeMap<String, Decimal>,
    /// Reverse-charge liability per head: paid in cash only.
    pub cash_only: BTreeMap<String, Decimal>,
    pub setoffs: Vec<SetOff>,
    /// Cash to pay per head (rounded to the settlement unit).
    pub cash: BTreeMap<String, Decimal>,
    /// Credit left per head (carried forward).
    pub credit_left: BTreeMap<String, Decimal>,
}

#[derive(Clone, Debug)]
struct AccBal {
    head: String,
    input: bool,
    cash_only: bool,
    balance: Decimal,
}

/// Balance of each tax account from tax items (registration, tax date), with its head.
fn balances(cfg: &Config, st: &State, gstin: Option<&str>, through: Date) -> BTreeMap<String, AccBal> {
    let mut out: BTreeMap<String, AccBal> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for t in &d.tax_items {
            if t.deferred.is_some() || t.tax_date > through || gstin.is_some_and(|g| t.registration.as_deref() != Some(g)) {
                continue;
            }
            let Some(acc) = &t.account else { continue };
            let Some(cat) = cfg.tax.accounts.get(acc) else { continue };
            if !cat.category.is_tax_account() {
                continue;
            }
            let e = out.entry(acc.clone()).or_insert_with(|| AccBal {
                head: t.head.clone().unwrap_or_else(|| t.key.clone()),
                input: cat.category == TaxCategory::InputTax,
                cash_only: false,
                balance: Decimal::ZERO,
            });
            if t.item != ItemKind::Settlement && t.head.is_some() {
                e.head = t.head.clone().unwrap_or_default();
            }
            e.cash_only |= t.cash_only;
            e.balance += t.tax_local;
        }
    }
    out
}

fn legal(credit: &str, liability: &str) -> Result<(), &'static str> {
    match (credit, liability) {
        (c, l) if c == l => Ok(()),
        ("IGST", "CGST" | "SGST" | "UTGST") => Ok(()),
        ("CGST" | "SGST" | "UTGST", "IGST") => Ok(()),
        ("CGST", "SGST" | "UTGST") | ("SGST" | "UTGST", "CGST") => Err("central tax credit never pays state tax and vice versa"),
        ("CESS", _) | (_, "CESS") => Err("cess credit pays cess only"),
        _ => Err("credit of another tax"),
    }
}

/// Rule 88A / section 49(5) on a manual set-off as a whole: CGST, SGST or UTGST credit is
/// used only once the IGST credit is used up (IGST credit can pay any of these heads), and
/// SGST / UTGST credit pays IGST only when no CGST credit is left for it.
fn check_manual_88a(credit_left: &BTreeMap<String, Decimal>, setoffs: &[SetOff]) -> R<()> {
    let left = |h: &str| credit_left.get(h).copied().unwrap_or_default() > Decimal::ZERO;
    if left("IGST") {
        if let Some(x) = setoffs.iter().find(|x| matches!(x.credit.as_str(), "CGST" | "SGST" | "UTGST")) {
            return refuse(TaxRefusal::IllegalSetOff {
                credit: x.credit.clone(),
                liability: x.liability.clone(),
                reason: "IGST credit must be used first",
            });
        }
    }
    if left("CGST") {
        if let Some(x) = setoffs.iter().find(|x| matches!(x.credit.as_str(), "SGST" | "UTGST") && x.liability == "IGST") {
            return refuse(TaxRefusal::IllegalSetOff {
                credit: x.credit.clone(),
                liability: x.liability.clone(),
                reason: "CGST credit must pay IGST before SGST credit",
            });
        }
    }
    Ok(())
}

/// The set-off of input credit against liabilities in the legal order (TAX-123, 063):
/// IGST credit first (IGST, then CGST, then SGST), then CGST (CGST, then IGST), then SGST
/// (SGST, then IGST); never CGST against SGST; cess only against cess; reverse-charge
/// liability in cash. A user's own set-off is checked against the same rules.
pub fn setoff(cfg: &Config, st: &State, s: &Settlement) -> R<SetOffPlan> {
    let gstin = match &s.business_place {
        Some(bp) => Some(registration(cfg, Some(bp)).ok_or(Rejection::Tax(TaxRefusal::DataRequired("business place (GSTIN)")))?.gstin.clone()),
        None => None,
    };
    let bal = balances(cfg, st, gstin.as_deref(), s.through);
    let mut plan = SetOffPlan::default();
    for b in bal.values() {
        if b.input {
            *plan.credits.entry(b.head.clone()).or_default() += b.balance;
        } else if b.cash_only {
            *plan.cash_only.entry(b.head.clone()).or_default() -= b.balance;
        } else {
            *plan.liabilities.entry(b.head.clone()).or_default() -= b.balance;
        }
    }
    let mut credit = plan.credits.clone();
    let mut liab = plan.liabilities.clone();
    let use_ = |c: &str,
                l: &str,
                want: Option<Decimal>,
                credit: &mut BTreeMap<String, Decimal>,
                liab: &mut BTreeMap<String, Decimal>,
                out: &mut Vec<SetOff>|
     -> R<()> {
        let have_c = credit.get(c).copied().unwrap_or_default().max(Decimal::ZERO);
        let have_l = liab.get(l).copied().unwrap_or_default().max(Decimal::ZERO);
        let amt = match want {
            Some(w) => {
                if w > have_c || w > have_l || w <= Decimal::ZERO {
                    return refuse(TaxRefusal::IllegalSetOff {
                        credit: c.to_string(),
                        liability: l.to_string(),
                        reason: "amount above the credit or the liability",
                    });
                }
                w
            }
            None => have_c.min(have_l),
        };
        if amt.is_zero() {
            return Ok(());
        }
        *credit.entry(c.to_string()).or_default() -= amt;
        *liab.entry(l.to_string()).or_default() -= amt;
        out.push(SetOff { credit: c.to_string(), liability: l.to_string(), amount: amt });
        Ok(())
    };
    let mut setoffs = Vec::new();
    if s.manual.is_empty() && cfg.tax.setoff_rule_88a {
        // Rule 88A: IGST credit pays IGST, then CGST / SGST in any proportion. It goes first to
        // the shortfall of each head's own credit, the rest over the remaining liabilities.
        use_("IGST", "IGST", None, &mut credit, &mut liab, &mut setoffs)?;
        for l in ["CGST", "SGST", "UTGST"] {
            let have_i = credit.get("IGST").copied().unwrap_or_default().max(Decimal::ZERO);
            let owed = liab.get(l).copied().unwrap_or_default().max(Decimal::ZERO);
            let own = credit.get(l).copied().unwrap_or_default().max(Decimal::ZERO);
            let short = owed.checked_sub(own).ok_or(Rejection::Overflow)?.max(Decimal::ZERO).min(have_i);
            if short > Decimal::ZERO {
                use_("IGST", l, Some(short), &mut credit, &mut liab, &mut setoffs)?;
            }
        }
        for (c, l) in [
            ("IGST", "CGST"),
            ("IGST", "SGST"),
            ("IGST", "UTGST"),
            ("CGST", "CGST"),
            ("CGST", "IGST"),
            ("SGST", "SGST"),
            ("SGST", "IGST"),
            ("UTGST", "UTGST"),
            ("UTGST", "IGST"),
            ("CESS", "CESS"),
        ] {
            use_(c, l, None, &mut credit, &mut liab, &mut setoffs)?;
        }
        let heads: Vec<String> = credit.keys().cloned().collect();
        for h in heads {
            if !["IGST", "CGST", "SGST", "UTGST", "CESS"].contains(&h.as_str()) {
                use_(&h, &h, None, &mut credit, &mut liab, &mut setoffs)?;
            }
        }
    } else if s.manual.is_empty() {
        for (c, l) in [
            ("IGST", "IGST"),
            ("IGST", "CGST"),
            ("IGST", "SGST"),
            ("IGST", "UTGST"),
            ("CGST", "CGST"),
            ("CGST", "IGST"),
            ("SGST", "SGST"),
            ("SGST", "IGST"),
            ("UTGST", "UTGST"),
            ("UTGST", "IGST"),
            ("CESS", "CESS"),
        ] {
            use_(c, l, None, &mut credit, &mut liab, &mut setoffs)?;
        }
        let heads: Vec<String> = credit.keys().cloned().collect();
        for h in heads {
            if !["IGST", "CGST", "SGST", "UTGST", "CESS"].contains(&h.as_str()) {
                use_(&h, &h, None, &mut credit, &mut liab, &mut setoffs)?;
            }
        }
    } else {
        for m in &s.manual {
            if let Err(reason) = legal(&m.credit, &m.liability) {
                return refuse(TaxRefusal::IllegalSetOff { credit: m.credit.clone(), liability: m.liability.clone(), reason });
            }
            // IGST credit must be used up before CGST / SGST credit pays IGST (rule 88A).
            if m.liability == "IGST" && m.credit != "IGST" && credit.get("IGST").copied().unwrap_or_default() > Decimal::ZERO {
                return refuse(TaxRefusal::IllegalSetOff {
                    credit: m.credit.clone(),
                    liability: m.liability.clone(),
                    reason: "IGST credit must be used first",
                });
            }
            use_(&m.credit, &m.liability, Some(m.amount), &mut credit, &mut liab, &mut setoffs)?;
        }
        check_manual_88a(&credit, &setoffs)?;
    }
    plan.setoffs = setoffs;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let unit = cfg.tax.settlement_unit;
    let mut cash: BTreeMap<String, Decimal> = BTreeMap::new();
    for (h, v) in liab.iter().chain(plan.cash_only.iter()) {
        *cash.entry(h.clone()).or_default() += v.max(&Decimal::ZERO);
    }
    for v in cash.values_mut() {
        *v = round_tax(*v, dl, TaxRounding::Commercial, unit)?;
    }
    cash.retain(|_, v| !v.is_zero());
    plan.cash = cash;
    credit.retain(|_, v| !v.is_zero());
    plan.credit_left = credit;
    Ok(plan)
}

/// Settlement posting (TAX-122, 125): liabilities transferred by set-off and cash, input
/// credit used, cash per head to the payable account ("PAY-<head>"); a rounding remainder
/// stays on the tax account and is carried to the next period.
pub(crate) fn settlement(cfg: &Config, st: &State, s: &Settlement) -> R<Draft> {
    if cfg.tax.enforce_itc_days {
        let due = itc_due(cfg, st, s.date);
        if !due.is_empty() {
            return refuse(TaxRefusal::Pending(format!("input credit of unpaid invoices to reverse first: {}", due.join(", "))));
        }
    }
    let plan = setoff(cfg, st, s)?;
    let gstin = s.business_place.as_ref().and_then(|bp| registration(cfg, Some(bp))).map(|r| r.gstin.clone());
    let bal = balances(cfg, st, gstin.as_deref(), s.through);
    let mut d = local_draft(cfg, &s.doc_type, s.date, format!("Tax settlement to {}", s.through));
    // Transfer per head = set-off + cash; spread over the head's liability accounts.
    let mut transfer: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut used: BTreeMap<String, Decimal> = BTreeMap::new();
    for so in &plan.setoffs {
        *transfer.entry(so.liability.clone()).or_default() += so.amount;
        *used.entry(so.credit.clone()).or_default() += so.amount;
    }
    for (h, v) in &plan.cash {
        *transfer.entry(h.clone()).or_default() += *v;
    }
    let mut lines = Vec::new();
    let mut items = Vec::new();
    let template = |acc: &str, head: &str| TaxItem {
        code: head.to_string(),
        key: "SETTLE".into(),
        head: Some(head.to_string()),
        kind: TaxKind::Output,
        rate: Decimal::ZERO,
        base_doc: Decimal::ZERO,
        base_local: Decimal::ZERO,
        base_group: Decimal::ZERO,
        tax_doc: Decimal::ZERO,
        tax_local: Decimal::ZERO,
        tax_group: Decimal::ZERO,
        account: Some(acc.to_string()),
        posting: TaxPosting::Separate,
        tax_date: s.through,
        registration: gstin.clone(),
        business_place: s.business_place.clone(),
        item: ItemKind::Settlement,
        supply: Supply::Taxable,
        reverse_charge: false,
        cash_only: false,
        deferred: None,
        manual: false,
        hsn: None,
        quantity: None,
        source: None,
        advance: None,
        offset_account: None,
        doc_kind: None,
        jurisdiction: None,
    };
    for (head, total) in &transfer {
        // Cash-only (reverse charge) accounts first, then the others; the last takes any rest.
        let mut accs: Vec<(&String, &AccBal)> = bal.iter().filter(|(_, b)| !b.input && b.head == *head).collect();
        accs.sort_by_key(|(a, b)| (!b.cash_only, (*a).clone()));
        let mut left = *total;
        for (k, (acc, b)) in accs.iter().enumerate() {
            let owed = (-b.balance).max(Decimal::ZERO);
            let take = if k + 1 == accs.len() { left } else { left.min(owed) };
            if take.is_zero() {
                continue;
            }
            left -= take;
            let l = local_line(cfg, LineRole::Tax, acc, take, s.date)?;
            let mut it = template(acc, head);
            (it.tax_doc, it.tax_local, it.tax_group) = (l.doc, l.local, l.group);
            items.push(it);
            lines.push(l);
        }
    }
    for (head, total) in &used {
        let mut accs: Vec<(&String, &AccBal)> = bal.iter().filter(|(_, b)| b.input && b.head == *head).collect();
        accs.sort_by_key(|(a, _)| (*a).clone());
        let mut left = *total;
        for (k, (acc, b)) in accs.iter().enumerate() {
            let have = b.balance.max(Decimal::ZERO);
            let take = if k + 1 == accs.len() { left } else { left.min(have) };
            if take.is_zero() {
                continue;
            }
            left -= take;
            let l = local_line(cfg, LineRole::Tax, acc, -take, s.date)?;
            let mut it = template(acc, head);
            it.kind = TaxKind::Input;
            (it.tax_doc, it.tax_local, it.tax_group) = (l.doc, l.local, l.group);
            items.push(it);
            lines.push(l);
        }
    }
    for (head, v) in &plan.cash {
        let acc = tax_account(cfg, &format!("PAY-{head}"), "", true)?;
        lines.push(local_line(cfg, LineRole::Tax, &acc, -*v, s.date)?);
    }
    if lines.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    d.lines = lines;
    d.tax_items = items;
    Ok(d)
}

// ---------------------------------------------------------------- code correction

/// Move base and tax from one code to another (TAX-129), e.g. CGST + SGST booked instead of
/// IGST. A difference in total tax goes to `offset_account`, else the posting is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeTransfer {
    pub date: Date,
    pub doc_type: String,
    pub from_code: String,
    pub to_code: String,
    /// Base in company currency, signed as on the taxed line (sales: negative).
    pub base: Decimal,
    #[serde(default)]
    pub business_place: Option<String>,
    #[serde(default)]
    pub offset_account: Option<String>,
}

fn simple_item(cfg: &Config, code: &str, c: &TaxCode, a: &TaxAmount, (tax, base): (Decimal, Decimal), date: Date, bp: Option<&str>) -> TaxItem {
    TaxItem {
        code: code.to_string(),
        key: a.key.clone(),
        head: a.head.clone(),
        kind: c.kind,
        rate: a.rate.normalize(),
        base_doc: base,
        base_local: base,
        base_group: Decimal::ZERO,
        tax_doc: tax,
        tax_local: tax,
        tax_group: Decimal::ZERO,
        account: None,
        posting: a.posting,
        tax_date: date,
        registration: registration(cfg, bp).map(|r| r.gstin.clone()),
        business_place: bp.map(str::to_string),
        item: ItemKind::Normal,
        supply: c.supply,
        reverse_charge: c.reverse_charge,
        cash_only: c.reverse_charge && a.negative,
        deferred: None,
        manual: false,
        hsn: None,
        quantity: None,
        source: None,
        advance: None,
        offset_account: None,
        doc_kind: None,
        jurisdiction: None,
    }
}

/// Company-currency tax postings for amounts of a code on a base: one line per component.
fn post_code(cfg: &Config, code: &str, base: Decimal, date: Date, bp: Option<&str>, sign: Decimal, kind: ItemKind) -> R<(Vec<Line>, Vec<TaxItem>)> {
    post_code_at(cfg, code, base, (date, date), bp, sign, kind)
}

/// As `post_code`, with the tax date (also the rate date) apart from the posting date.
fn post_code_at(
    cfg: &Config,
    code: &str,
    base: Decimal,
    (date, tax_date): (Date, Date),
    bp: Option<&str>,
    sign: Decimal,
    kind: ItemKind,
) -> R<(Vec<Line>, Vec<TaxItem>)> {
    let c = tax_code(cfg, code)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let amounts = compute(cfg, code, tax_date, base, None, dl)?;
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for a in &amounts {
        let tax = a.tax * sign;
        let mut acc = None;
        if !tax.is_zero() && matches!(a.posting, TaxPosting::Separate | TaxPosting::NonDeductible) {
            let credit = tax < Decimal::ZERO;
            let ac = tax_account(cfg, &a.key, code, credit)?;
            let mut l = local_line(cfg, LineRole::Tax, &ac, tax, date)?;
            l.tax_code = Some(code.to_string());
            lines.push(l);
            acc = Some(ac);
        }
        let mut it = simple_item(cfg, code, c, a, (tax, base * sign), tax_date, bp);
        it.account = acc;
        it.item = kind;
        it.tax_group = translate_rt(cfg, &cfg.rate_type, tax, &cfg.local_currency, &cfg.group_currency, date)?;
        it.base_group = translate_rt(cfg, &cfg.rate_type, base * sign, &cfg.local_currency, &cfg.group_currency, date)?;
        items.push(it);
    }
    Ok((lines, items))
}

pub(crate) fn code_transfer(cfg: &Config, _st: &State, r: &CodeTransfer) -> R<Draft> {
    check_tax_period(cfg, r.date)?;
    let bp = r.business_place.clone().or_else(|| cfg.tax.default_business_place.clone());
    let (mut lines, mut items) = post_code(cfg, &r.from_code, r.base, r.date, bp.as_deref(), Decimal::NEGATIVE_ONE, ItemKind::Correction)?;
    let (l2, i2) = post_code(cfg, &r.to_code, r.base, r.date, bp.as_deref(), Decimal::ONE, ItemKind::Correction)?;
    lines.extend(l2);
    items.extend(i2);
    let diff: Decimal = lines.iter().map(|l| l.local).sum();
    if !diff.is_zero() {
        match &r.offset_account {
            Some(a) => lines.push(local_line(cfg, LineRole::Entered, a, -diff, r.date)?),
            None => return refuse(TaxRefusal::Pending(format!("tax differs by {diff}: give an offsetting account"))),
        }
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, format!("Tax code correction {} to {}", r.from_code, r.to_code));
    d.lines = lines;
    d.tax_items = items;
    Ok(d)
}

// ---------------------------------------------------------------- deferred tax

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredRun {
    pub date: Date,
    pub doc_type: String,
    /// Transfer at the payment (run) date rate; difference to realised exchange (TAX-102).
    #[serde(default)]
    pub payment_rate: bool,
    /// One line per account instead of per invoice (TAX-101); items stay per invoice.
    #[serde(default)]
    pub per_code: bool,
}

/// Paid share of a document's partner items at a date: cleared items count in full, partial
/// payments by amount (TAX-101).
pub fn paid_fraction(st: &State, d: &Document, date: Date) -> Decimal {
    let mut gross = Decimal::ZERO;
    let mut paid = Decimal::ZERO;
    for l in d.lines.iter().filter(|l| l.open_item && matches!(l.role, LineRole::Customer | LineRole::Vendor | LineRole::Entered)) {
        let r = ItemRef { document: d.number.clone(), line: l.no };
        if l.partner.is_none() {
            continue;
        }
        gross += l.doc.abs();
        if st.cleared.get(&r).is_some_and(|(_, on)| *on <= date) {
            paid += l.doc.abs();
            continue;
        }
        for o in st.order.iter().filter_map(|n| st.documents.get(n)) {
            if o.date > date || o.reverses.is_some() || st.reversed.contains(&o.number) {
                continue;
            }
            for x in o.lines.iter().filter(|x| x.invoice_ref.as_ref() == Some(&r) && x.role != LineRole::Clearing) {
                if (x.doc > Decimal::ZERO) != (l.doc > Decimal::ZERO) {
                    paid += x.doc.abs();
                }
            }
        }
    }
    if gross.is_zero() {
        Decimal::ZERO
    } else {
        (paid / gross).min(Decimal::ONE)
    }
}

/// Move deferred tax of `src` from its interim account to the final account so that the
/// fraction `f` of it is transferred; returns nothing when already done.
fn transfer_item(
    cfg: &Config,
    st: &State,
    d: &Document,
    i: usize,
    f: Decimal,
    date: Date,
    payment_rate: bool,
) -> R<Option<(Vec<Line>, Vec<TaxItem>)>> {
    let Some(t) = d.tax_items.get(i) else { return Ok(None) };
    let Some(interim) = t.account.clone() else { return Ok(None) };
    let dl = decimals(cfg, &cfg.local_currency)?;
    let src = tref(d, i);
    let done = st.tax.deferred_done.get(&src).copied().unwrap_or_default();
    let target = round_to(mul(t.tax_local, f)?, dl);
    let delta = target - done.1;
    if delta.is_zero() {
        return Ok(None);
    }
    let base = if t.tax_local.is_zero() { Decimal::ZERO } else { round_to(div(mul(t.base_local, delta)?, t.tax_local)?, dl) };
    let credit = delta < Decimal::ZERO;
    let final_acc = tax_account(cfg, &t.key, &t.code, credit)?;
    let mut lines = vec![local_line(cfg, LineRole::Tax, &interim, -delta, date)?];
    let mut final_local = delta;
    if payment_rate && d.currency != cfg.local_currency && !t.tax_doc.is_zero() {
        let doc_part = div(mul(t.tax_doc, delta)?, t.tax_local)?;
        final_local = translate_rt(cfg, &cfg.rate_type, doc_part, &d.currency, &cfg.local_currency, date)?;
    }
    lines.push(local_line(cfg, LineRole::Tax, &final_acc, final_local, date)?);
    if final_local != delta {
        let diff = delta - final_local;
        let acc = crate::engine::determine_side(cfg, AutoKey::RealisedExchange, None, diff < Decimal::ZERO)?;
        lines.push(local_line(cfg, LineRole::ExchangeRealised, &acc, diff, date)?);
    }
    let mut a = run_item(cfg, t, -delta, -base, Some(interim), date, ItemKind::DeferredTransfer)?;
    a.deferred = t.deferred;
    a.source = Some(src.clone());
    let mut b = run_item(cfg, t, final_local, base, Some(final_acc), date, ItemKind::DeferredTransfer)?;
    b.source = Some(src);
    Ok(Some((lines, vec![a, b])))
}

fn merge_lines(lines: Vec<Line>) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for l in lines {
        match out.iter_mut().find(|m| m.account == l.account && m.role == l.role && (m.local < Decimal::ZERO) == (l.local < Decimal::ZERO)) {
            Some(m) => {
                m.doc += l.doc;
                m.local += l.local;
                m.group += l.group;
            }
            None => out.push(l),
        }
    }
    out
}

/// Deferred tax transfer (TAX-100..103): tax due on payment moves from the interim account
/// to the tax account in proportion to what is paid.
pub(crate) fn deferred_run(cfg: &Config, st: &State, r: &DeferredRun) -> R<Draft> {
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for d in live_docs(st) {
        if !d.tax_items.iter().any(|t| t.deferred == Some(Deferral::Cash) && t.source.is_none()) {
            continue;
        }
        let f = crate::tax_gaps::paid_fraction(cfg, st, d, r.date);
        for (i, t) in d.tax_items.iter().enumerate() {
            if t.deferred != Some(Deferral::Cash) || t.source.is_some() {
                continue;
            }
            if let Some((l, it)) = transfer_item(cfg, st, d, i, f, r.date, r.payment_rate)? {
                lines.extend(l);
                items.extend(it);
            }
        }
    }
    if lines.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, "Deferred tax transfer".into());
    d.lines = if r.per_code { merge_lines(lines) } else { lines };
    d.tax_items = items;
    Ok(d)
}

// ---------------------------------------------------------------- GSTR-2B

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gstr2bMatch {
    pub date: Date,
    pub doc_type: String,
    /// Invoices the supplier's statement shows.
    pub documents: Vec<String>,
}

/// Invoices whose input credit waits for the supplier's statement (TAX-041).
pub fn gstr2b_pending(st: &State) -> Vec<String> {
    live_docs(st)
        .filter(|d| d.tax_items.iter().any(|t| t.deferred == Some(Deferral::Gstr2b) && t.source.is_none()) && !st.tax.gstr2b.contains_key(&d.number))
        .map(|d| d.number.clone())
        .collect()
}

/// Match the supplier statement (GSTIN, invoice reference) against posted invoices: matched
/// document numbers and the invoices missing from the statement (report, TAX-041).
pub fn match_2b(cfg: &Config, st: &State, statement: &[(String, String)]) -> (Vec<String>, Vec<String>) {
    let mut matched = Vec::new();
    let mut missing = Vec::new();
    for d in live_docs(st) {
        let input = d.tax_items.iter().any(|t| t.kind == TaxKind::Input && t.item == ItemKind::Normal && t.source.is_none());
        if !input {
            continue;
        }
        let gstin = d.tax_data.as_ref().and_then(|t| t.partner.clone()).and_then(|p| cfg.tax.partners.get(&p)).and_then(|p| p.gstin.clone());
        let hit = statement.iter().any(|(g, rf)| Some(g) == gstin.as_ref() && Some(rf) == d.reference.as_ref());
        if hit {
            matched.push(d.number.clone());
        } else {
            missing.push(d.number.clone());
        }
    }
    (matched, missing)
}

pub(crate) fn gstr2b(cfg: &Config, st: &State, r: &Gstr2bMatch) -> R<Draft> {
    let mut lines = Vec::new();
    let mut items = Vec::new();
    let mut events = Vec::new();
    for n in &r.documents {
        let d = st.documents.get(n).ok_or_else(|| Rejection::DocumentNotFound(n.clone()))?;
        // A reversed invoice (or the reversal itself) has no credit to release.
        if st.reversed.contains(n) || d.reverses.is_some() {
            return Err(Rejection::AlreadyReversed(n.clone()));
        }
        if st.tax.gstr2b.contains_key(n) {
            return refuse(TaxRefusal::AlreadyDone(format!("{n} already matched")));
        }
        let mut any = false;
        for (i, t) in d.tax_items.iter().enumerate() {
            if t.deferred != Some(Deferral::Gstr2b) || t.source.is_some() {
                continue;
            }
            if let Some((l, it)) = transfer_item(cfg, st, d, i, Decimal::ONE, r.date, false)? {
                lines.extend(l);
                items.extend(it);
                any = true;
            }
        }
        if any {
            events.push(TaxEvent::Gstr2bMatched { document: n.clone() });
        }
    }
    if events.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, "Input credit released by GSTR-2B".into());
    d.lines = lines;
    d.tax_items = items;
    d.tax_events = events;
    Ok(d)
}

// ---------------------------------------------------------------- 180 days

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItcRun {
    pub date: Date,
    pub doc_type: String,
    /// Re-claim the credit of reversed invoices that are paid now.
    #[serde(default)]
    pub reclaim: bool,
}

fn vendor_open(cfg: &Config, st: &State, d: &Document) -> bool {
    d.lines.iter().any(|l| {
        cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor)
            && st.open.contains(&ItemRef { document: d.number.clone(), line: l.no })
    })
}

/// Unpaid part (positive, document currency) of a vendor item now: an open item less the
/// partial payments that refer to it; a cleared item by the residual items that refer to it,
/// followed to the item still open (rule 37 as amended).
fn item_unpaid(cfg: &Config, st: &State, r: &ItemRef, amount: Decimal, depth: u8) -> R<Decimal> {
    let positive = amount > Decimal::ZERO;
    let open = st.open.contains(r);
    let (mut paid, mut rest) = (Decimal::ZERO, Decimal::ZERO);
    for o in live_docs(st) {
        for x in o.lines.iter().filter(|x| {
            x.invoice_ref.as_ref() == Some(r)
                && x.role != LineRole::Clearing
                && cfg.accounts.get(&x.account).is_some_and(|a| a.kind != AccountKind::Gl)
        }) {
            if (x.doc > Decimal::ZERO) != positive {
                paid = paid.checked_add(x.doc.abs()).ok_or(Rejection::Overflow)?;
            } else if !open && depth < 16 {
                let xr = ItemRef { document: o.number.clone(), line: x.no };
                rest = rest.checked_add(item_unpaid(cfg, st, &xr, x.doc, depth.saturating_add(1))?).ok_or(Rejection::Overflow)?;
            }
        }
    }
    let whole = amount.abs();
    Ok(if open { whole.checked_sub(paid).ok_or(Rejection::Overflow)?.max(Decimal::ZERO) } else { rest.min(whole) })
}

/// (unpaid, gross) of a vendor invoice's vendor items now.
fn invoice_unpaid(cfg: &Config, st: &State, d: &Document) -> R<(Decimal, Decimal)> {
    let (mut unpaid, mut gross) = (Decimal::ZERO, Decimal::ZERO);
    for l in d.lines.iter().filter(|l| l.open_item && cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor)) {
        let r = ItemRef { document: d.number.clone(), line: l.no };
        gross = gross.checked_add(l.doc.abs()).ok_or(Rejection::Overflow)?;
        unpaid = unpaid.checked_add(item_unpaid(cfg, st, &r, l.doc, 0)?).ok_or(Rejection::Overflow)?;
    }
    Ok((unpaid.min(gross), gross))
}

/// Rule 37(1) reverses credit "proportionate to the amount not paid" from 1 October 2022
/// (words inserted with that effective date by the December 2022 amendment).
const RULE37_PROPORTIONAL_FROM: Date = Date::new(2022, 10, 1);

/// Proportional reversal applies to an invoice whose reversal falls due (`itc_days` after
/// its date) on or after the amendment's effective date, unless the company keeps the
/// pre-amendment behaviour.
fn itc_proportional(cfg: &Config, d: &Document) -> bool {
    !cfg.tax.itc_pre_amendment && d.date.add_days(cfg.tax.itc_days.unwrap_or(180)) >= RULE37_PROPORTIONAL_FROM
}

/// Is the invoice (partly) unpaid for the 180-day rule? Proportional mode follows partial
/// payments and residual items; else an open vendor item of the invoice itself.
fn itc_unpaid(cfg: &Config, st: &State, d: &Document) -> bool {
    if itc_proportional(cfg, d) {
        // An amount that cannot be computed counts as unpaid: the run then refuses.
        !matches!(invoice_unpaid(cfg, st, d), Ok((u, _)) if u <= Decimal::ZERO)
    } else {
        vendor_open(cfg, st, d)
    }
}

/// Credit of an input item reversed so far under the 180-day rule, net of re-claims
/// (tax, base; positive = reversed).
fn reversed_180(st: &State, src: &TaxRef) -> R<(Decimal, Decimal)> {
    let (mut tax, mut base) = (Decimal::ZERO, Decimal::ZERO);
    for d in live_docs(st) {
        for t in d.tax_items.iter().filter(|t| matches!(t.item, ItemKind::Reversal180 | ItemKind::Reclaim180) && t.source.as_ref() == Some(src)) {
            tax = tax.checked_sub(t.tax_local).ok_or(Rejection::Overflow)?;
            base = base.checked_sub(t.base_local).ok_or(Rejection::Overflow)?;
        }
    }
    Ok((tax, base))
}

fn input_credit_items(d: &Document) -> impl Iterator<Item = (usize, &TaxItem)> {
    d.tax_items.iter().enumerate().filter(|(_, t)| {
        t.kind == TaxKind::Input
            && t.item == ItemKind::Normal
            && t.posting == TaxPosting::Separate
            && t.deferred.is_none()
            && !t.cash_only
            && t.account.is_some()
    })
}

/// Vendor invoices with input credit unpaid for more than the legal days (default 180) and
/// not yet reversed (TAX-040, report).
pub fn itc_due(cfg: &Config, st: &State, date: Date) -> Vec<String> {
    let days = cfg.tax.itc_days.unwrap_or(180);
    live_docs(st)
        .filter(|d| input_credit_items(d).next().is_some())
        .filter(|d| d.date.add_days(days) < date && !st.tax.itc180.contains_key(&d.number) && itc_unpaid(cfg, st, d))
        .map(|d| d.number.clone())
        .collect()
}

pub(crate) fn itc_run(cfg: &Config, st: &State, r: &ItcRun) -> R<Draft> {
    let mut lines = Vec::new();
    let mut items = Vec::new();
    let mut events = Vec::new();
    let docs: Vec<String> = if r.reclaim {
        st.tax
            .itc180
            .keys()
            .filter(|n| !st.tax.itc180_reclaimed.contains_key(*n))
            .filter(|n| st.documents.get(*n).is_some_and(|d| itc_proportional(cfg, d) || !vendor_open(cfg, st, d)))
            .cloned()
            .collect()
    } else {
        itc_due(cfg, st, r.date)
    };
    let dl = decimals(cfg, &cfg.local_currency)?;
    for n in &docs {
        let Some(d) = st.documents.get(n) else { continue };
        let sign = if r.reclaim { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
        // Rule 37 as amended: the credit reversed is the unpaid share of the invoice; a
        // re-claim brings the reversed credit down to the share still unpaid.
        let share = if itc_proportional(cfg, d) { Some(invoice_unpaid(cfg, st, d)?) } else { None };
        for (i, t) in input_credit_items(d) {
            let Some(acc) = &t.account else { continue };
            let (tax, base) = match share {
                None => (mul(t.tax_local, sign)?, mul(t.base_local, sign)?),
                Some((_, gross)) if gross.is_zero() => continue,
                Some((unpaid, gross)) => {
                    let due_tax = crate::engine::share(t.tax_local, unpaid, gross, dl)?;
                    let due_base = crate::engine::share(t.base_local, unpaid, gross, dl)?;
                    if r.reclaim {
                        let (done_tax, done_base) = reversed_180(st, &tref(d, i))?;
                        let back = done_tax.checked_sub(due_tax).ok_or(Rejection::Overflow)?;
                        if back <= Decimal::ZERO {
                            continue;
                        }
                        (back, done_base.checked_sub(due_base).ok_or(Rejection::Overflow)?)
                    } else {
                        (-due_tax, -due_base)
                    }
                }
            };
            if tax.is_zero() && share.is_some() {
                continue;
            }
            let rev = tax_account(cfg, "ITC-REV", &t.code, false)?;
            lines.push(local_line(cfg, LineRole::Tax, acc, tax, r.date)?);
            lines.push(local_line(cfg, LineRole::Entered, &rev, -tax, r.date)?);
            let mut it =
                run_item(cfg, t, tax, base, Some(acc.clone()), r.date, if r.reclaim { ItemKind::Reclaim180 } else { ItemKind::Reversal180 })?;
            it.source = Some(tref(d, i));
            items.push(it);
        }
        // A partial re-claim leaves the invoice reversed; the last payment closes it.
        if r.reclaim && share.is_some_and(|(unpaid, _)| unpaid > Decimal::ZERO) {
            continue;
        }
        events.push(if r.reclaim { TaxEvent::Itc180Reclaimed { document: n.clone() } } else { TaxEvent::Itc180Reversed { document: n.clone() } });
    }
    if lines.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut d = local_draft(
        cfg,
        &r.doc_type,
        r.date,
        if r.reclaim { "Input credit re-claimed on payment".into() } else { "Input credit reversed: supplier unpaid".into() },
    );
    d.lines = lines;
    d.tax_items = items;
    d.tax_events = events;
    Ok(d)
}

// ---------------------------------------------------------------- apportionment

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Apportion {
    pub date: Date,
    pub doc_type: String,
    pub from: Date,
    pub to: Date,
    #[serde(default)]
    pub business_place: Option<String>,
    /// Account that takes the reversed credit as cost.
    pub expense_account: String,
}

/// Common input credit reversed in the ratio of exempt to total turnover (TAX-036, Rule 42).
pub(crate) fn apportion(cfg: &Config, st: &State, r: &Apportion) -> R<Draft> {
    let gstin = r.business_place.as_ref().and_then(|b| registration(cfg, Some(b))).map(|x| x.gstin.clone());
    let in_scope = |t: &TaxItem| t.tax_date >= r.from && t.tax_date <= r.to && gstin.as_ref().is_none_or(|g| t.registration.as_ref() == Some(g));
    let (mut total, mut exempt) = (Decimal::ZERO, Decimal::ZERO);
    let mut common: BTreeMap<(String, String, String), (Decimal, TaxItem)> = BTreeMap::new();
    // Credit already reversed by earlier apportionments of the same scope (re-run, annual
    // true-up): only the difference is posted.
    let mut done: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    for d in live_docs(st) {
        for t in d.tax_items.iter().filter(|t| in_scope(t) && t.item == ItemKind::Apportionment) {
            if let Some(a) = &t.account {
                let e = done.entry((a.clone(), t.code.clone(), t.key.clone())).or_default();
                *e = e.checked_sub(t.tax_local).ok_or(Rejection::Overflow)?;
            }
        }
        for t in d.tax_items.iter().filter(|t| in_scope(t) && t.item == ItemKind::Normal) {
            let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
            if t.kind == TaxKind::Output && first {
                // Turnover is signed: a sale (negative base) adds, a credit note (positive
                // base) reduces it (Rule 42: value of supplies, net of notes).
                total = total.checked_sub(t.base_local).ok_or(Rejection::Overflow)?;
                if matches!(t.supply, Supply::Exempt | Supply::NilRated | Supply::NonGst) {
                    exempt = exempt.checked_sub(t.base_local).ok_or(Rejection::Overflow)?;
                }
            }
            let common_code = cfg.tax.codes.get(&t.code).is_some_and(|c| c.common_credit);
            if t.kind == TaxKind::Input && common_code && t.posting == TaxPosting::Separate && t.deferred.is_none() {
                if let Some(a) = &t.account {
                    let e = common.entry((a.clone(), t.code.clone(), t.key.clone())).or_insert((Decimal::ZERO, t.clone()));
                    e.0 += t.tax_local;
                }
            }
        }
    }
    if total <= Decimal::ZERO || common.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let exempt = exempt.max(Decimal::ZERO).min(total);
    if exempt.is_zero() && done.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    // The run item keeps the run date as tax date when it falls in the period (or the period
    // is closed), else the period end, so that a later run of the same period finds it.
    let in_period = r.date >= r.from && r.date <= r.to;
    let tax_date = if in_period || cfg.tax.closed_through.is_some_and(|c| r.to <= c) { r.date } else { r.to };
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for (k, (credit, t)) in &common {
        let due = round_to(div(mul(*credit, exempt)?, total)?, dl);
        let rev = due.checked_sub(done.get(k).copied().unwrap_or_default()).ok_or(Rejection::Overflow)?;
        if rev.is_zero() {
            continue;
        }
        let acc = &k.0;
        lines.push(local_line(cfg, LineRole::Tax, acc, -rev, r.date)?);
        lines.push(local_line(cfg, LineRole::Entered, &r.expense_account, rev, r.date)?);
        let mut it = run_item(cfg, t, -rev, Decimal::ZERO, Some(acc.clone()), r.date, ItemKind::Apportionment)?;
        it.tax_date = tax_date;
        items.push(it);
    }
    if lines.is_empty() {
        return refuse(if done.is_empty() { TaxRefusal::Nothing } else { TaxRefusal::AlreadyDone(format!("apportionment {} to {}", r.from, r.to)) });
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, format!("Common credit reversed for exempt supplies {} to {}", r.from, r.to));
    d.lines = lines;
    d.tax_items = items;
    Ok(d)
}

// ---------------------------------------------------------------- ISD

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsdDistribution {
    pub date: Date,
    pub doc_type: String,
    /// Business place of the Input Service Distributor registration.
    pub from: String,
    pub through: Date,
    /// Recipient business places and their shares (e.g. turnover).
    pub shares: Vec<(String, Decimal)>,
}

/// ISD distribution (TAX-182): the ISD registration's input credit goes to the recipients by
/// share; same state keeps CGST / SGST, another state receives IGST (cess stays cess).
/// Recipient accounts by key "ISD-<head>".
pub(crate) fn isd(cfg: &Config, st: &State, r: &IsdDistribution) -> R<Draft> {
    let reg = registration(cfg, Some(&r.from)).ok_or(Rejection::Tax(TaxRefusal::DataRequired("ISD business place")))?;
    if !reg.isd {
        return refuse(TaxRefusal::DataRequired("an ISD registration"));
    }
    let total_share: Decimal = r.shares.iter().map(|(_, s)| *s).sum();
    if total_share <= Decimal::ZERO {
        return Err(Rejection::NotPositive("shares"));
    }
    let bal = balances(cfg, st, Some(&reg.gstin), r.through);
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut lines = Vec::new();
    let mut items = Vec::new();
    let template = |head: &str, acc: &str, tax: Decimal, bp: &str| -> R<TaxItem> {
        let rg = registration(cfg, Some(bp));
        Ok(TaxItem {
            code: format!("ISD-{head}"),
            key: format!("ISD-{head}"),
            head: Some(head.to_string()),
            kind: TaxKind::Input,
            rate: Decimal::ZERO,
            base_doc: Decimal::ZERO,
            base_local: Decimal::ZERO,
            base_group: Decimal::ZERO,
            tax_doc: tax,
            tax_local: tax,
            tax_group: translate_rt(cfg, &cfg.rate_type, tax, &cfg.local_currency, &cfg.group_currency, r.date)?,
            account: Some(acc.to_string()),
            posting: TaxPosting::Separate,
            tax_date: r.date,
            registration: rg.map(|x| x.gstin.clone()),
            business_place: Some(bp.to_string()),
            item: ItemKind::Isd,
            supply: Supply::Taxable,
            reverse_charge: false,
            cash_only: false,
            deferred: None,
            manual: false,
            hsn: None,
            quantity: None,
            source: None,
            advance: None,
            offset_account: None,
            doc_kind: Some(GstDocKind::IsdInvoice),
            jurisdiction: None,
        })
    };
    for (acc, b) in bal.iter().filter(|(_, b)| b.input && b.balance > Decimal::ZERO) {
        let weights: Vec<Decimal> = r.shares.iter().map(|(_, s)| *s).collect();
        let mut used = Decimal::ZERO;
        for (k, ((bp, _), w)) in r.shares.iter().zip(weights.iter()).enumerate() {
            let amt = if k + 1 == r.shares.len() { b.balance - used } else { round_to(div(mul(b.balance, *w)?, total_share)?, dl) };
            used += amt;
            if amt.is_zero() {
                continue;
            }
            let rc = registration(cfg, Some(bp)).ok_or(Rejection::Tax(TaxRefusal::DataRequired("recipient business place")))?;
            // Rule 39: CGST / SGST / UTGST credit reaches another state as IGST; IGST stays
            // IGST and cess stays cess (it pays cess only).
            let gst_head = matches!(b.head.as_str(), "CGST" | "SGST" | "UTGST");
            let head = if rc.state == reg.state || !gst_head { b.head.clone() } else { "IGST".to_string() };
            let to_acc = tax_account(cfg, &format!("ISD-{head}"), "", false)?;
            lines.push(local_line(cfg, LineRole::Tax, acc, -amt, r.date)?);
            lines.push(local_line(cfg, LineRole::Tax, &to_acc, amt, r.date)?);
            items.push(template(&b.head, acc, -amt, &r.from)?);
            items.push(template(&head, &to_acc, amt, bp)?);
        }
    }
    if lines.is_empty() {
        return refuse(TaxRefusal::Nothing);
    }
    let mut d = local_draft(cfg, &r.doc_type, r.date, format!("ISD distribution from {}", r.from));
    d.lines = lines;
    d.tax_items = items;
    d.tax_data = Some(TaxData {
        tax_date: r.date,
        rate_date: None,
        business_place: Some(r.from.clone()),
        registration: Some(reg.gstin.clone()),
        partner: None,
        partner_gstin: None,
        place_of_supply: None,
        doc_kind: Some(GstDocKind::IsdInvoice),
        lut: None,
        original: None,
    });
    Ok(d)
}

// ---------------------------------------------------------------- e-invoice

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EInvoiceAction {
    /// Invoice reference number and acknowledgement from the portal.
    Register { irn: String, ack: Stamp },
    /// Cancellation on the portal: only within 24 hours of the acknowledgement.
    Cancel { at: Stamp },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoice {
    pub date: Date,
    pub doc_type: String,
    pub document: String,
    pub action: EInvoiceAction,
}

/// E-invoice reference (TAX-181): an invoice with an active IRN cannot be reversed; the IRN
/// can be cancelled only within 24 hours, afterwards only a credit note corrects it.
pub(crate) fn einvoice(cfg: &Config, st: &State, r: &EInvoice) -> R<Draft> {
    let d = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    let event = match &r.action {
        EInvoiceAction::Register { irn, ack } => {
            let kind = d.tax_data.as_ref().and_then(|t| t.doc_kind);
            if !matches!(kind, Some(GstDocKind::TaxInvoice | GstDocKind::CreditNote | GstDocKind::DebitNote | GstDocKind::ExportInvoice)) {
                return refuse(TaxRefusal::DataRequired("a GST invoice, credit or debit note"));
            }
            if st.reversed.contains(&r.document) {
                return Err(Rejection::AlreadyReversed(r.document.clone()));
            }
            if st.tax.einvoice.get(&r.document).is_some_and(|e| e.cancelled.is_none()) {
                return refuse(TaxRefusal::AlreadyDone(format!("{} has an active IRN", r.document)));
            }
            if irn.trim().is_empty() {
                return refuse(TaxRefusal::DataRequired("IRN"));
            }
            TaxEvent::EInvoice { document: r.document.clone(), irn: irn.clone(), ack: *ack }
        }
        EInvoiceAction::Cancel { at } => {
            let e = st
                .tax
                .einvoice
                .get(&r.document)
                .filter(|e| e.cancelled.is_none())
                .ok_or_else(|| Rejection::Tax(TaxRefusal::NotFound(format!("active IRN for {}", r.document))))?;
            if at.minutes() < e.ack.minutes() || at.minutes() - e.ack.minutes() > 24 * 60 {
                return refuse(TaxRefusal::CancelWindowPassed { document: r.document.clone() });
            }
            TaxEvent::EInvoiceCancelled { document: r.document.clone(), at: *at }
        }
    };
    let mut x = local_draft(cfg, &r.doc_type, r.date, format!("E-invoice {}", r.document));
    x.tax_events = vec![event];
    Ok(x)
}

// ---------------------------------------------------------------- job work

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobWorkAction {
    /// Goods sent to a job worker under challan, without tax.
    Out {
        challan: String,
        material: String,
        quantity: Decimal,
        value: Decimal,
        #[serde(default)]
        capital: bool,
    },
    /// Goods received back.
    Back { challan: String, quantity: Decimal },
    /// Not returned in time: deemed supply on the day sent, output tax on the outstanding value.
    Deemed {
        challan: String,
        code: String,
        offset_account: String,
        #[serde(default)]
        business_place: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobWork {
    pub date: Date,
    pub doc_type: String,
    pub action: JobWorkAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobWorkDue {
    pub challan: String,
    pub outstanding: Decimal,
    pub value: Decimal,
    pub due: Date,
}

fn job_due_date(cfg: &Config, j: &JobWorkState) -> Date {
    let (inputs, capital) = cfg.tax.job_work_days.unwrap_or((365, 1095));
    j.date.add_days(if j.capital { capital } else { inputs })
}

/// Challans with goods still at the job worker past the legal time (TAX-183, report).
pub fn job_work_due(cfg: &Config, st: &State, date: Date) -> Vec<JobWorkDue> {
    st.tax
        .job_work
        .iter()
        .filter(|(_, j)| j.deemed.is_none() && j.returned < j.quantity && job_due_date(cfg, j) < date)
        .map(|(c, j)| JobWorkDue {
            challan: c.clone(),
            outstanding: j.quantity - j.returned,
            // Out refuses values whose product overflows; the full value bounds the rest.
            value: outstanding_value(j).unwrap_or(j.value),
            due: job_due_date(cfg, j),
        })
        .collect()
}

/// Value of the goods still at the job worker: value x outstanding / quantity, checked.
fn outstanding_value(j: &JobWorkState) -> R<Decimal> {
    if j.quantity.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let out = j.quantity.checked_sub(j.returned).ok_or(Rejection::Overflow)?;
    div(mul(j.value, out)?, j.quantity)
}

pub(crate) fn job_work(cfg: &Config, st: &State, r: &JobWork) -> R<Draft> {
    let mut d = local_draft(cfg, &r.doc_type, r.date, "Job work".into());
    match &r.action {
        JobWorkAction::Out { challan, material, quantity, value, capital } => {
            if st.tax.job_work.contains_key(challan) {
                return refuse(TaxRefusal::AlreadyDone(format!("challan {challan} exists")));
            }
            if *quantity <= Decimal::ZERO || *value < Decimal::ZERO {
                return Err(Rejection::NotPositive("quantity"));
            }
            // The outstanding value is value x quantity left / quantity: it must be computable.
            mul(*value, *quantity)?;
            d.tax_events = vec![TaxEvent::JobWorkOut {
                challan: challan.clone(),
                material: material.clone(),
                quantity: *quantity,
                value: *value,
                date: r.date,
                capital: *capital,
            }];
        }
        JobWorkAction::Back { challan, quantity } => {
            let j = st.tax.job_work.get(challan).ok_or_else(|| Rejection::Tax(TaxRefusal::NotFound(format!("challan {challan}"))))?;
            if *quantity <= Decimal::ZERO || j.returned + *quantity > j.quantity || j.deemed.is_some() {
                return Err(Rejection::NotPositive("quantity returned"));
            }
            d.tax_events = vec![TaxEvent::JobWorkBack { challan: challan.clone(), quantity: *quantity }];
        }
        JobWorkAction::Deemed { challan, code, offset_account, business_place } => {
            let due = job_work_due(cfg, st, r.date);
            if !due.iter().any(|x| x.challan == *challan) {
                return refuse(TaxRefusal::Pending(format!("challan {challan} is not overdue")));
            }
            let j = st.tax.job_work.get(challan).ok_or_else(|| Rejection::Tax(TaxRefusal::NotFound(format!("challan {challan}"))))?;
            let value = outstanding_value(j)?;
            let c = tax_code(cfg, code)?;
            if c.kind != TaxKind::Output {
                return refuse(TaxRefusal::CodeNotAllowed {
                    account: offset_account.clone(),
                    code: code.clone(),
                    reason: "deemed supply takes an output code",
                });
            }
            check_tax_period(cfg, r.date)?;
            let dl = decimals(cfg, &cfg.local_currency)?;
            let bp = business_place.clone().or_else(|| cfg.tax.default_business_place.clone());
            let base = round_to(value, dl);
            // Section 143(3)/(4): supplied on the day the goods were sent out: tax date and
            // rate of that day; the posting is dated the run.
            let (mut lines, items) = post_code_at(cfg, code, -base, (r.date, j.date), bp.as_deref(), Decimal::ONE, ItemKind::Normal)?;
            let tax: Decimal = lines.iter().map(|l| l.local).sum();
            lines.push(local_line(cfg, LineRole::Entered, offset_account, -tax, r.date)?);
            d.lines = lines;
            d.tax_items = items;
            d.tax_events = vec![TaxEvent::JobWorkDeemed { challan: challan.clone() }];
            d.text = format!("Deemed supply of job work challan {challan}");
        }
    }
    Ok(d)
}

// ---------------------------------------------------------------- rate change on advances

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateChange {
    pub date: Date,
    pub doc_type: String,
    /// The open taxed advance.
    pub advance: String,
    pub new_code: String,
}

/// Tax on an open advance recalculated with a new code (TAX-085): the advance stays gross,
/// its tax so far is reversed and the new tax posted; the final invoice later reverses both.
pub(crate) fn rate_change(cfg: &Config, st: &State, r: &RateChange) -> R<Draft> {
    let adv = st.documents.get(&r.advance).ok_or_else(|| Rejection::DocumentNotFound(r.advance.clone()))?;
    let (mut lines, mut items) = advance_reversal(cfg, st, &r.advance, r.date)?;
    for it in &mut items {
        it.item = ItemKind::RateChange;
    }
    let mut work = adv.lines.iter().filter(|l| l.tax_code.is_some() && l.role != LineRole::Tax).cloned().collect::<Vec<Line>>();
    for l in &mut work {
        l.tax_code = Some(r.new_code.clone());
    }
    let rt = crate::engine::rt_for(cfg, &adv.doc_type).to_string();
    let bp = adv.tax_data.as_ref().and_then(|t| t.business_place.clone());
    let ctx = TaxContext {
        currency: &adv.currency,
        rt: &rt,
        translation_date: adv.date,
        tax_date: r.date,
        rate_date: r.date,
        tax_factor: None,
        business_place: bp,
        doc_kind: None,
        down_payment: true,
        discount_pct: None,
    };
    let res = apply_to_lines(cfg, &ctx, &mut work, &[], &[], &[])?;
    lines.extend(res.lines);
    for mut it in res.items {
        it.item = ItemKind::RateChange;
        it.advance = Some(r.advance.clone());
        items.push(it);
    }
    let mut d = Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: adv.currency.clone(),
        text: format!("Tax rate change on advance {} to {}", r.advance, r.new_code),
        ..Draft::default()
    };
    // The run posts in the advance's currency; group amounts follow the lines.
    for l in &mut lines {
        if l.group.is_zero() && !l.local.is_zero() {
            l.group = to_group(cfg, &rt, l.doc, l.local, &adv.currency, r.date)?;
        }
    }
    d.lines = lines;
    d.tax_items = items;
    Ok(d)
}

// ---------------------------------------------------------------- reports

/// Tax contained in open partner items at a date (TAX-128): item and its tax share in
/// company currency.
pub fn open_item_tax(cfg: &Config, st: &State) -> R<Vec<(ItemRef, Decimal)>> {
    let mut out = Vec::new();
    for r in &st.open {
        let Some(d) = st.documents.get(&r.document) else { continue };
        let Some(l) = d.lines.iter().find(|l| l.no == r.line) else { continue };
        if d.tax_items.is_empty() || l.partner.is_none() {
            continue;
        }
        let net = crate::tax::item_net(cfg, st, r, l)?;
        let dl = decimals(cfg, &cfg.local_currency)?;
        let share = if l.doc.is_zero() { Decimal::ZERO } else { round_to(div(mul(l.local, l.doc - net)?, l.doc)?, dl) };
        out.push((r.clone(), share));
    }
    Ok(out)
}
