//! Partner master variants and the checks on partner items when they are posted
//! (the payables and receivables spec WP3, WP4, WP10): head office and branches, customer/vendor netting,
//! alternative payee/payer, one-time accounts, posting and payment blocks, duplicate invoices,
//! document date, discount base, credit check at posting and the open down payment warning.

use crate::engine::{account, decimals, div, engine_message, mul, round_to, Draft};
use crate::items::{self, SpecialClass};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// The partner that manages an item of `partner`: its head office, unless the branch is
/// decentralised (APAR-059).
pub fn managing_partner(cfg: &Config, partner: &str) -> String {
    match items::control(cfg, Some(partner)) {
        Some(c) if !c.decentral => c.head_office.clone().unwrap_or_else(|| partner.to_string()),
        _ => partner.to_string(),
    }
}

/// Partners managed by `partner`: itself and its (central) branches.
pub fn managed_partners(cfg: &Config, partner: &str) -> Vec<String> {
    let mut out = vec![partner.to_string()];
    for (p, c) in &cfg.apar.partner_controls {
        if c.head_office.as_deref() == Some(partner) && !c.decentral && p != partner {
            out.push(p.clone());
        }
    }
    out
}

/// The linked partner (customer <-> vendor) when both allow netting (APAR-060).
pub fn netting_partner(cfg: &Config, partner: &str) -> Option<String> {
    let c = items::control(cfg, Some(partner))?;
    let other = c.linked_partner.as_deref()?;
    let o = items::control(cfg, Some(other))?;
    (c.net_with && o.net_with && o.linked_partner.as_deref() == Some(partner)).then(|| other.to_string())
}

/// May the item `l` be cleared in a clearing of `account`/`partner` although its account or
/// partner differs: a branch item at its head office, an item of the netting partner, or an
/// "other" special-ledger item (deposit) of the same partner.
pub fn clears_with(cfg: &Config, account: &str, partner: Option<&str>, l: &Line) -> bool {
    let Some(p) = partner else { return false };
    let Some(lp) = l.partner.as_deref() else { return false };
    if lp == p {
        // The same partner on a special account of this reconciliation account: only
        // "other" special items (deposits) clear directly; down payments, bills and requests
        // have their own transactions.
        return items::class_of(cfg, l) == Some(SpecialClass::Other) && items::normal_account(cfg, l) == account;
    }
    let normal = items::ledger_of(cfg, l).is_none();
    if normal && managing_partner(cfg, lp) == p {
        return true;
    }
    normal && netting_partner(cfg, p).as_deref() == Some(lp)
}

pub fn payment_blocked(cfg: &Config, partner: Option<&str>) -> bool {
    items::control(cfg, partner).is_some_and(|c| c.payment_block)
}

/// A payee (money out) or payer (money in) other than the partner: the master's alternative
/// payee, or one of the permitted payees when the master allows entering one (APAR-056-058).
pub fn check_payee(cfg: &Config, partner: Option<&str>, payee: &str) -> R<()> {
    if partner == Some(payee) {
        return Ok(());
    }
    let ok = items::control(cfg, partner)
        .is_some_and(|c| c.alt_payee.as_deref() == Some(payee) || (c.payee_in_document && c.permitted_payees.iter().any(|x| x == payee)));
    if !ok || !cfg.partners.contains_key(payee) {
        return Err(Rejection::PayeeNotAllowed(payee.to_string()));
    }
    Ok(())
}

/// Who receives a payment for an item of `partner`: the payee on the item, else the master's
/// alternative payee, else the partner (for the payment run, APAR-127).
pub fn payee_for(cfg: &Config, st: &State, item: &ItemRef) -> R<Option<String>> {
    let (_, l) = crate::terms::item_line(st, item)?;
    Ok(items::payee_of(st, item, l)
        .or_else(|| items::control(cfg, l.partner.as_deref()).and_then(|c| c.alt_payee.clone()))
        .or_else(|| l.partner.clone()))
}

/// One-time data of an item (the run pays each one-time document separately, APAR-128).
pub fn one_time_of(st: &State, item: &ItemRef) -> Option<items::OneTime> {
    crate::terms::item_line(st, item).ok().and_then(|(_, l)| l.ext.as_ref().and_then(|e| e.one_time.clone()))
}

fn partner_kind(cfg: &Config, l: &Line) -> Option<AccountKind> {
    cfg.accounts.get(&l.account).map(|a| a.kind).filter(|k| *k != AccountKind::Gl)
}

/// An invoice-like line: a customer debit or vendor credit entered on a normal account in a
/// document that is not a payment.
fn invoice_side(cfg: &Config, d: &Draft, l: &Line) -> bool {
    if d.payment || d.statistical || l.special.is_some() || !matches!(l.role, LineRole::Entered | LineRole::Customer | LineRole::Vendor) {
        return false;
    }
    match partner_kind(cfg, l) {
        Some(AccountKind::Customer) => l.doc > Decimal::ZERO,
        Some(AccountKind::Vendor) => l.doc < Decimal::ZERO,
        _ => false,
    }
}

/// Partner lines whose discount base is net of the document's tax (`discount_on_net`): the
/// customer and vendor lines of a document that is not a payment on the side opposite to its
/// tax, so a credit memo is reduced by its tax like an invoice. Without tax, the invoice-side
/// lines.
fn net_base_side(cfg: &Config, d: &Draft, l: &Line, tax: Decimal) -> bool {
    if tax.is_zero() {
        return invoice_side(cfg, d, l);
    }
    if d.payment || d.statistical || l.special.is_some() || !matches!(l.role, LineRole::Entered | LineRole::Customer | LineRole::Vendor) {
        return false;
    }
    partner_kind(cfg, l).is_some() && !l.doc.is_zero() && (l.doc > Decimal::ZERO) != (tax > Decimal::ZERO)
}

/// Posting block of a partner: no document may post to it (APAR-063).
pub(crate) fn check_blocks(cfg: &Config, d: &Draft, reversal: bool) -> R<()> {
    if reversal {
        return Ok(());
    }
    for l in &d.lines {
        if let Some(p) = l.partner.as_deref() {
            if items::control(cfg, Some(p)).is_some_and(|c| c.posting_block) && partner_kind(cfg, l).is_some() {
                return Err(Rejection::PartnerBlocked(p.to_string()));
            }
        }
    }
    Ok(())
}

/// Data of each partner line: one-time data, payee, partner bank, house bank, payment block on
/// entry, baseline from the document date, discount base net of tax.
pub(crate) fn check_lines(cfg: &Config, _st: &State, d: &mut Draft) -> R<()> {
    let tax: Decimal = d.lines.iter().filter(|l| cfg.apar.tax_accounts.contains(&l.account)).map(|l| l.doc).sum();
    let invoice_total: Decimal = d.lines.iter().filter(|l| net_base_side(cfg, d, l, tax)).map(|l| l.doc).sum();
    let dd = decimals(cfg, &d.currency)?;
    let flags: Vec<(bool, bool)> = d.lines.iter().map(|l| (invoice_side(cfg, d, l), net_base_side(cfg, d, l, tax))).collect();
    for (l, (inv, net)) in d.lines.iter_mut().zip(flags) {
        if partner_kind(cfg, l).is_none() {
            continue;
        }
        let partner = l.partner.clone().unwrap_or_default();
        let ctl = items::control(cfg, Some(&partner));
        let one_time = ctl.is_some_and(|c| c.one_time);
        let data = l.ext.as_ref().and_then(|e| e.one_time.as_ref());
        match (one_time, data) {
            (true, None) if inv => {
                return Err(Rejection::OneTimeData { partner, reason: "a one-time account needs the partner's name and address on the item" })
            }
            (true, Some(o)) if o.name.trim().is_empty() => return Err(Rejection::OneTimeData { partner, reason: "name missing" }),
            (false, Some(_)) => return Err(Rejection::OneTimeData { partner, reason: "not a one-time account" }),
            _ => {}
        }
        let Some(e) = l.ext.clone() else {
            if net && cfg.apar.discount_on_net && !invoice_total.is_zero() {
                let base = l.doc + round_to(div(mul(tax, l.doc)?, invoice_total)?, dd);
                l.ext = Some(items::ItemExtra { discount_base: Some(base), ..Default::default() });
            }
            continue;
        };
        if let Some(p) = &e.payee {
            check_payee(cfg, Some(&partner), p)?;
        }
        if let Some(b) = &e.partner_bank {
            let master = cfg.partners.get(&partner).and_then(|p| p.bank_account.as_ref()) == Some(b);
            if !master && !ctl.is_some_and(|c| c.banks.contains(b)) {
                return Err(Rejection::PayeeNotAllowed(format!("bank account {b} of {partner}")));
            }
        }
        if let Some(h) = &e.house_bank {
            account(cfg, h)?;
        }
        if e.payment_block && !l.payment_block.contains(&BlockReason::Manual) {
            l.payment_block.push(BlockReason::Manual);
        }
        if let (Some(dd8), None) = (e.document_date, l.baseline) {
            let terms = l.terms.clone().or_else(|| cfg.partners.get(&partner).and_then(|p| p.payment_terms.clone()));
            let rule = match &terms {
                Some(t) => crate::terms::term(cfg, t)?.baseline,
                None => BaselineRule::DocumentDate,
            };
            if rule == BaselineRule::DocumentDate {
                l.baseline = Some(dd8);
            }
        }
        if net && cfg.apar.discount_on_net && e.discount_base.is_none() && !invoice_total.is_zero() {
            let base = l.doc + round_to(div(mul(tax, l.doc)?, invoice_total)?, dd);
            if let Some(x) = l.ext.as_mut() {
                x.discount_base = Some(base);
            }
        }
    }
    Ok(())
}

/// Document checks: duplicate invoice (APAR-012), credit check at posting (APAR-179), warning
/// when invoicing a partner with open down payments (APAR-034).
pub(crate) fn check_document(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let invoice_lines: Vec<(String, AccountKind, Decimal, Decimal, Date)> = d
        .lines
        .iter()
        .filter(|l| invoice_side(cfg, d, l))
        .filter_map(|l| {
            let kind = partner_kind(cfg, l)?;
            let date = l.ext.as_ref().and_then(|e| e.document_date).unwrap_or(d.date);
            Some((l.partner.clone().unwrap_or_default(), kind, l.doc, l.local, date))
        })
        .collect();
    if invoice_lines.is_empty() {
        return Ok(());
    }
    // Duplicate invoice: same partner, reference, document date, currency and amount.
    if cfg.apar.duplicate_check != items::DuplicateCheck::Off {
        if let Some(reference) = d.reference.clone().filter(|r| !r.trim().is_empty()) {
            for (p, _, amount, _, date) in &invoice_lines {
                if !items::control(cfg, Some(p)).is_some_and(|c| c.check_duplicates) {
                    continue;
                }
                let dup = st.documents.values().find(|o| {
                    o.reverses.is_none()
                        && !st.reversed.contains(&o.number)
                        && o.currency == d.currency
                        && o.reference.as_deref() == Some(reference.as_str())
                        && o.lines.iter().any(|x| {
                            x.partner.as_deref() == Some(p.as_str())
                                && x.doc == *amount
                                && x.ext.as_ref().and_then(|e| e.document_date).unwrap_or(o.date) == *date
                        })
                });
                if let Some(o) = dup {
                    if cfg.apar.duplicate_check == items::DuplicateCheck::Refuse {
                        return Err(Rejection::DuplicateInvoice(o.number.clone()));
                    }
                    d.messages
                        .push(engine_message("APAR-012", format!("possible duplicate of {} (same partner, reference, date and amount)", o.number)));
                }
            }
        }
    }
    // Credit check of customer invoices of the listed document types, at the head office.
    if cfg.apar.credit_check_doc_types.contains(&d.doc_type) {
        let mut per: std::collections::BTreeMap<String, Decimal> = Default::default();
        for (p, kind, _, local, _) in &invoice_lines {
            if *kind == AccountKind::Customer {
                *per.entry(managing_partner(cfg, p)).or_default() += *local;
            }
        }
        for (p, amount) in per {
            let msgs = crate::credit::check(cfg, st, &p, amount, d.date)?;
            // A risk category that refuses turns the messages into errors: the posting stops.
            let (errors, rest): (Vec<_>, Vec<_>) = msgs.into_iter().partition(|m| m.severity == crate::rules::Severity::Error);
            if !errors.is_empty() {
                return Err(Rejection::Validation(errors));
            }
            d.messages.extend(rest);
        }
    }
    // Open down payments of the partner should be set off against the invoice.
    let mut warned = std::collections::BTreeSet::new();
    for (p, kind, _, _, _) in &invoice_lines {
        if !warned.insert(p.clone()) {
            continue;
        }
        let open =
            cfg.apar.special_ledger.iter().filter(|s| s.kind == *kind && s.class == SpecialClass::DownPayment).flat_map(|s| s.accounts.values()).any(
                |acc| {
                    st.open_by_account
                        .range((acc.clone(), String::new())..)
                        .take_while(|((a, _), _)| a == acc)
                        .flat_map(|(_, set)| set.iter())
                        .any(|r| crate::terms::item_line(st, r).is_ok_and(|(_, l)| l.partner.as_deref() == Some(p.as_str())))
                },
            );
        if open {
            d.messages.push(engine_message("APAR-034", format!("partner {p} has open down payments: clear them against this invoice")));
        }
    }
    Ok(())
}

/// Credit exposure of a customer (CR3, APAR-052, APAR-059): open items of the customer and
/// its central branches; special-ledger items only when their indicator is credit relevant
/// (a noted item then counts with its noted value).
pub fn exposure(cfg: &Config, st: &State, customer: &str) -> R<Decimal> {
    let who = managed_partners(cfg, customer);
    let mut sum = Decimal::ZERO;
    for r in &st.open {
        let (_, l) = crate::terms::item_line(st, r)?;
        let Some(p) = l.partner.as_deref() else { continue };
        if !who.iter().any(|w| w == p) || !cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer) {
            continue;
        }
        match items::ledger_of(cfg, l) {
            None => sum += l.local,
            Some(s) if s.credit_relevant => sum += items::value(l).1,
            Some(_) => {}
        }
    }
    Ok(sum)
}
