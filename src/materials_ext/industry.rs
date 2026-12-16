//! Industry variants of valuation (MAT-009), each an option, off by default.
//!
//! * Purchase-account management (`materials_options.purchase_account`): every purchase of
//!   stock is also shown at its purchase value on a purchase account, against a purchase
//!   offset account, in the same document. A goods receipt or return posts the value it puts
//!   on (takes off) stock and price differences; an invoice, credit memo or subsequent
//!   debit / credit posts the difference it adds. Planned delivery costs of a receipt, and
//!   documents that only settle delivery costs, go to the freight purchase account and its
//!   offset when those are set (else with the goods).
//! * Sales-price valuation (retail method, `materials_options.sales_price_valuation`): the
//!   listed materials have standard price control with the sales price as their price, so
//!   stock is held at sales value. The difference to cost (price differences, revaluations of
//!   a sales-price change) goes to a margin account held against stock. An outflow that is not
//!   a purchase document (issue, delivery, scrapping) releases the record's margin in
//!   proportion to the sales value taken: the consumption is then at cost. A transfer to
//!   another record of the material moves the margin with the goods.
//! * Value-only articles (retail inventory kept at value only, e.g. per merchandise category)
//!   need no code of their own: a material whose base unit is one currency unit of sales value
//!   (sales price 1) under sales-price valuation; receipts and sales name the sales value as
//!   the quantity.

use crate::engine::{decimals, new_line, share, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseAccounts {
    pub purchase_account: String,
    pub offset_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freight_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freight_offset_account: Option<String>,
    /// Post the purchase-account lines in a second document (`MaterialsRequest::PurchaseAccount`)
    /// instead of the purchase document itself (reference default: the same document).
    #[serde(default)]
    pub second_document: bool,
}

/// Purchase-account lines of a purchase document still to be posted in a second document
/// (amounts in the document's currency, company and group currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPurchase {
    pub currency: String,
    pub lines: Vec<PendingLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingLine {
    pub account: String,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    pub text: String,
}

/// Second document of purchase-account management: the purchase-account lines of `document`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseAccountPosting {
    pub document: String,
    pub date: Date,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesPriceValuation {
    /// Materials valued at their sales price (standard price control).
    pub materials: Vec<String>,
    /// Margin held against stock (difference between sales value and cost).
    pub margin_account: String,
}

type Amt3 = (Decimal, Decimal, Decimal);

fn z(x: Decimal) -> Decimal {
    if x.is_zero() {
        Decimal::ZERO
    } else {
        x
    }
}

fn line(role: LineRole, acc: &str, a: Amt3, text: &str) -> Line {
    let mut l = new_line(role, acc.to_string());
    (l.doc, l.local, l.group) = (z(a.0), z(a.1), z(a.2));
    l.text = Some(text.to_string());
    l
}

fn sum(lines: &[Line], f: impl Fn(&Line) -> bool) -> Amt3 {
    lines.iter().filter(|l| f(l)).fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group))
}

fn is_zero(a: Amt3) -> bool {
    a.0.is_zero() && a.1.is_zero() && a.2.is_zero()
}

fn pair(lines: &mut Vec<Line>, debit: &str, credit: &str, a: Amt3, text: &str) {
    if is_zero(a) {
        return;
    }
    lines.push(line(LineRole::Entered, debit, a, text));
    lines.push(line(LineRole::Entered, credit, (-a.0, -a.1, -a.2), text));
}

/// Purchase-account postings of a purchase document (MAT-009).
pub(crate) fn purchase_account(cfg: &Config, d: &mut Draft) -> R<()> {
    let Some(pa) = &cfg.materials_options.purchase_account else { return Ok(()) };
    let purchase = d.lines.iter().any(|l| l.role == LineRole::GrIr);
    let freight_doc = !purchase && d.lines.iter().any(|l| l.role == LineRole::DeliveryCost);
    if !purchase && !freight_doc {
        return Ok(());
    }
    let value = sum(&d.lines, |l| matches!(l.role, LineRole::Stock | LineRole::PriceDifference));
    let freight_accounts = pa.freight_account.as_deref().zip(pa.freight_offset_account.as_deref());
    let freight = match freight_accounts {
        None => (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
        Some(_) if freight_doc => value,
        // Planned delivery costs credited to their clearing accounts on a receipt.
        Some(_) => {
            let f = sum(&d.lines, |l| l.role == LineRole::DeliveryCost);
            (-f.0, -f.1, -f.2)
        }
    };
    let goods = (value.0 - freight.0, value.1 - freight.1, value.2 - freight.2);
    let mut add = Vec::new();
    pair(&mut add, &pa.purchase_account, &pa.offset_account, goods, "Purchase account");
    if let Some((fa, fo)) = freight_accounts {
        pair(&mut add, fa, fo, freight, "Freight purchase account");
    }
    if pa.second_document {
        if !add.is_empty() {
            let lines = add
                .into_iter()
                .map(|l| PendingLine { account: l.account, doc: l.doc, local: l.local, group: l.group, text: l.text.unwrap_or_default() })
                .collect();
            d.materials.get_or_insert_with(Box::default).purchase_pending = Some(PendingPurchase { currency: d.currency.clone(), lines });
        }
        return Ok(());
    }
    d.lines.extend(add);
    Ok(())
}

/// The second document that posted the purchase-account lines of `doc`, if any.
pub(crate) fn posted_by(st: &State, doc: &str) -> Option<String> {
    super::standing(st).find(|d| d.materials.as_deref().is_some_and(|m| m.purchase_account_of.as_deref() == Some(doc))).map(|d| d.number.clone())
}

/// Purchase documents whose purchase-account lines still wait for their second document.
pub fn pending_purchase_documents(st: &State) -> Vec<String> {
    super::standing(st)
        .filter(|d| d.materials.as_deref().is_some_and(|m| m.purchase_pending.is_some()))
        .filter(|d| posted_by(st, &d.number).is_none())
        .map(|d| d.number.clone())
        .collect()
}

/// Second document of purchase-account management (MAT-009, two-document variant).
pub(crate) fn second_document(cfg: &Config, st: &State, r: &PurchaseAccountPosting) -> R<Draft> {
    if cfg.materials_options.purchase_account.as_ref().is_none_or(|p| !p.second_document) {
        return Err(Rejection::HeaderFieldRequired { field: "purchase-account management in a second document" });
    }
    let orig = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    if st.reversed.contains(&orig.number) {
        return Err(Rejection::StockRule { key: r.document.clone(), reason: "purchase-account management: the purchase document is reversed" });
    }
    let Some(p) = orig.materials.as_deref().and_then(|m| m.purchase_pending.as_ref()) else { return Err(Rejection::NothingToChange) };
    if posted_by(st, &r.document).is_some() {
        return Err(Rejection::NothingToChange);
    }
    if r.date < orig.date {
        return Err(Rejection::StockRule {
            key: r.document.clone(),
            reason: "purchase-account management: the second document is dated before the purchase",
        });
    }
    let lines = p.lines.iter().map(|x| line(LineRole::Entered, &x.account, (x.doc, x.local, x.group), &x.text)).collect();
    Ok(Draft {
        doc_type: orig.doc_type.clone(),
        date: r.date,
        currency: p.currency.clone(),
        text: format!("Purchase account of {}", r.document),
        lines,
        materials: Some(Box::new(super::MaterialsRecord { purchase_account_of: Some(r.document.clone()), ..super::MaterialsRecord::default() })),
        ..Draft::default()
    })
}

/// Margin held for a record: credit balance of its lines on the margin account.
pub fn margin(st: &State, s: &SalesPriceValuation, mat: &str, key: &str) -> (Decimal, Decimal) {
    st.documents
        .values()
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.account == s.margin_account && l.material.as_deref() == Some(mat) && l.plant.as_deref() == Some(key))
        .fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 - l.local, a.1 - l.group))
}

/// Sales-price valuation (MAT-009): differences to the margin account, margin released with
/// outflows.
pub(crate) fn sales_price(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(sv) = &cfg.materials_options.sales_price_valuation else { return Ok(()) };
    let listed = |m: &Option<String>| m.as_ref().is_some_and(|m| sv.materials.contains(m));
    // Differences to cost and sales-price revaluations go to the margin account.
    for l in d.lines.iter_mut().filter(|l| matches!(l.role, LineRole::PriceDifference | LineRole::Revaluation) && listed(&l.material)) {
        l.role = LineRole::WriteDownAllowance;
        l.account = sv.margin_account.clone();
    }
    if d.lines.iter().any(|l| l.role == LineRole::GrIr) {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut out: BTreeMap<(String, String), (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for x in d.stock.iter().filter(|x| sv.materials.contains(&x.material)) {
        let e = out.entry((x.material.clone(), x.plant.clone())).or_default();
        e.0 += x.quantity;
        e.1 += x.local;
        e.2 += x.group;
    }
    let mut add = Vec::new();
    let mut moved: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for ((mat, key), (q, _, _)) in out.iter().filter(|(_, t)| t.0 < Decimal::ZERO) {
        let have = st.stock_of(mat, key);
        let m = margin(st, sv, mat, key);
        if have.quantity <= Decimal::ZERO || (m.0.is_zero() && m.1.is_zero()) {
            continue;
        }
        let rel = if -*q >= have.quantity { m } else { (share(m.0, -*q, have.quantity, dl)?, share(m.1, -*q, have.quantity, dg)?) };
        let mut x = line(LineRole::WriteDownAllowance, &sv.margin_account, (rel.0, rel.0, rel.1), "Margin released");
        x.material = Some(mat.clone());
        x.plant = Some(key.clone());
        add.push(x);
        let e = moved.entry(mat.clone()).or_default();
        e.0 += rel.0;
        e.1 += rel.1;
    }
    for (mat, rel) in moved {
        // A receiving record of the material takes the margin; else the outflow's offsetting
        // line (consumption, cost of sales, scrapping) is reduced to cost.
        let to = out.iter().find(|((m, _), t)| *m == mat && t.0 > Decimal::ZERO).map(|((_, k), _)| k.clone());
        let mut x = match to {
            Some(k) => {
                let mut x = line(LineRole::WriteDownAllowance, &sv.margin_account, (-rel.0, -rel.0, -rel.1), "Margin received");
                x.material = Some(mat.clone());
                x.plant = Some(k);
                x
            }
            None => {
                let off = d
                    .lines
                    .iter()
                    .find(|l| matches!(l.role, LineRole::Offsetting | LineRole::Consumption | LineRole::Sales) && l.local > Decimal::ZERO)
                    .ok_or_else(|| Rejection::StockRule {
                        key: mat.clone(),
                        reason: "sales-price valuation: no consumption line to release the margin against",
                    })?;
                let mut x = off.clone();
                x.role = LineRole::Offsetting;
                (x.doc, x.local, x.group) = (z(-rel.0), z(-rel.0), z(-rel.1));
                x.text = Some("Margin released".to_string());
                x.quantity = None;
                x
            }
        };
        if d.currency != cfg.local_currency {
            x.doc = Decimal::ZERO;
        }
        add.push(x);
    }
    if d.currency != cfg.local_currency {
        for x in &mut add {
            x.doc = Decimal::ZERO;
        }
    }
    d.lines.extend(add);
    Ok(())
}
