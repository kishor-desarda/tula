//! Clearing of open items (payment, offset, residual, partial, on account) and change
//! documents for open items (payment blocks, baseline date). Rules CL1-CL30 and RB4-RB6 in
//! wave 2 of the rules research.

use crate::engine::{
    account, check_scale, decimals, determine, determine_side, div, minor, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft,
};
use crate::model::*;
use crate::state::State;
use crate::terms;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

fn min_opt(a: Option<Decimal>, b: Option<Decimal>) -> Option<Decimal> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

/// The user's group (the caller says which; "" when none is given) and the partner's group
/// ("" when the partner has none). Both must exist: a missing group refuses rather than
/// assuming zero or unlimited (CL4).
pub fn tolerance_groups<'a>(cfg: &'a Config, partner: Option<&str>, user_group: Option<&str>) -> R<(&'a ToleranceGroup, &'a ToleranceGroup)> {
    let u = user_group.unwrap_or("");
    let ug = cfg.user_tolerances.get(u).ok_or_else(|| Rejection::NoToleranceGroup(format!("user group '{u}'")))?;
    let pgname = partner.and_then(|p| cfg.partners.get(p)).and_then(|p| p.tolerance_group.clone()).unwrap_or_default();
    let pg = cfg
        .partner_tolerances
        .get(&pgname)
        .or_else(|| cfg.partner_tolerances.get(""))
        .ok_or_else(|| Rejection::NoToleranceGroup(format!("partner group '{pgname}'")))?;
    Ok((ug, pg))
}

fn partner_role(kind: AccountKind) -> LineRole {
    match kind {
        AccountKind::Customer => LineRole::Customer,
        AccountKind::Vendor => LineRole::Vendor,
        AccountKind::Gl => LineRole::Entered,
    }
}

struct Money<'a> {
    cfg: &'a Config,
    rt: &'a str,
    cur: &'a str,
    date: Date,
    /// Rate typed on the payment (1 document currency = rate company currency).
    rate: Option<Decimal>,
}

impl Money<'_> {
    fn local(&self, a: Decimal) -> R<Decimal> {
        if let Some(r) = self.rate {
            return Ok(round_to(mul(a, r)?, decimals(self.cfg, &self.cfg.local_currency)?));
        }
        translate_rt(self.cfg, self.rt, a, self.cur, &self.cfg.local_currency, self.date)
    }
    fn group(&self, a: Decimal) -> R<Decimal> {
        to_group(self.cfg, self.rt, a, self.local(a)?, self.cur, self.date)
    }
    /// A company-currency limit in document currency (CL5).
    fn limit(&self, a: Decimal) -> R<Decimal> {
        translate_rt(self.cfg, self.rt, a, &self.cfg.local_currency, self.cur, self.date)
    }
    fn fill(&self, l: &mut Line, doc: Decimal) -> R<()> {
        l.doc = doc;
        l.local = self.local(doc)?;
        l.group = self.group(doc)?;
        Ok(())
    }
}

/// Use one discount calculation for the proposal, clearing and payment advice.
pub(crate) fn cash_discount(cfg: &Config, st: &State, it: &ItemRef, l: &Line, amount: Decimal, pct: Decimal, dp: u32) -> R<Decimal> {
    if pct.is_zero() {
        return Ok(Decimal::ZERO);
    }
    if l.ext.as_ref().is_some_and(|e| e.discount_amount.is_some() || e.discount_base.is_some()) {
        return crate::settle::item_discount(l, amount, pct, dp);
    }
    let basis = match l.discount_base {
        Some(b) => b,
        None => crate::tax::discount_basis(cfg, st, it, l)?,
    };
    if basis == l.doc {
        return crate::settle::item_discount(l, amount, pct, dp);
    }
    let mut line = l.clone();
    line.ext.get_or_insert_with(Default::default).discount_base = Some(basis);
    crate::settle::item_discount(&line, amount, pct, dp)
}

pub(crate) fn clearing(cfg: &Config, st: &State, r: &Clearing) -> R<Draft> {
    clearing_with(cfg, st, r, &crate::settle::ClearingExtra::default())
}

/// Clearing with the extensions of `ClearingExtra` (items of linked accounts and other
/// currencies, typed rate, several reasons, extra lines, payee); see `settle`.
pub(crate) fn clearing_with(cfg: &Config, st: &State, r: &Clearing, x: &crate::settle::ClearingExtra) -> R<Draft> {
    clearing_checked(cfg, st, r, x, false)
}

/// A clearing whose charged-off differences were already decided by their own workflow (a
/// resolved dispute case, an accepted deduction): in a residual clearing those write-offs are
/// not measured against the user's payment tolerance again. A full clearing still is.
pub(crate) fn clearing_approved(cfg: &Config, st: &State, r: &Clearing, x: &crate::settle::ClearingExtra) -> R<Draft> {
    clearing_checked(cfg, st, r, x, true)
}

fn clearing_checked(cfg: &Config, st: &State, r: &Clearing, x: &crate::settle::ClearingExtra, approved: bool) -> R<Draft> {
    let acc = account(cfg, &r.account)?;
    let kind = acc.kind;
    if kind == AccountKind::Gl && !acc.open_items {
        return Err(Rejection::NotOpenItemAccount(r.account.clone()));
    }
    let partner = r.partner.clone().filter(|p| !p.is_empty());
    if kind != AccountKind::Gl && partner.is_none() {
        return Err(Rejection::PartnerRequired(r.account.clone()));
    }
    let reason = match &r.reason {
        Some(code) => Some(cfg.difference_reasons.get(code).ok_or_else(|| Rejection::UnknownReason(code.clone()))?),
        None => None,
    };
    let cur = r.currency.as_str();
    let dd = decimals(cfg, cur)?;
    let m = Money { cfg, rt: rt_for(cfg, &r.doc_type), cur, date: r.date, rate: x.rate };
    let mut messages = Vec::new();
    if let Some(rate) = x.rate {
        crate::settle::check_typed_rate(cfg, m.rt, cur, r.date, rate, &mut messages)?;
    }
    let (ug, pg) = tolerance_groups(cfg, partner.as_deref(), r.user_group.as_deref())?;
    // An open-item G/L account with its own tolerance profile uses it instead of the partner
    // group (GL-135).
    let pg = crate::gl::glclear::gl_tolerance(cfg, acc)?.unwrap_or(pg);

    // The items: open, on this account, partner and currency; listed once.
    let mut seen = BTreeSet::new();
    let mut items = Vec::with_capacity(r.items.len());
    for it in &r.items {
        if !seen.insert(it.clone()) {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "listed twice" });
        }
        if !st.open.contains(it) {
            return Err(match st.cleared.get(it) {
                Some((by, _)) => Rejection::ItemCleared { item: it.clone(), by: by.clone() },
                None => Rejection::ItemNotOpen(it.clone()),
            });
        }
        let (d, l) = terms::item_line(st, it)?;
        if l.noted.is_some() {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "noted item: settled by its own transaction" });
        }
        // Items of a linked account (customer/vendor netting, branches of a head office)
        // clear together when the partner master allows it (APAR-059, APAR-060).
        let linked = crate::partners::clears_with(cfg, &r.account, partner.as_deref(), l);
        if l.account != r.account && !linked {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other account" });
        }
        if l.partner.clone().filter(|p| !p.is_empty()) != partner && !linked {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other partner" });
        }
        let item_currency = d.line_currency(l);
        if item_currency != cur && !x.other_currency {
            return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other currency" });
        }
        if r.bank.is_some() && l.local < Decimal::ZERO && crate::partners::payment_blocked(cfg, l.partner.as_deref()) {
            return Err(Rejection::PaymentBlocked(it.clone()));
        }
        // Our payment blocks also block manual payment (PY9): a block set because of a price
        // or quantity difference must not be bypassed by paying by hand. It stops money we pay
        // out; a block on a receivable (a dispute) stops dunning, not the customer's payment.
        if r.bank.is_some() && l.local < Decimal::ZERO && !st.blocks_of(it).is_empty() {
            return Err(Rejection::PaymentBlocked(it.clone()));
        }
        if let Some(max) = ug.max_per_item {
            if l.local.abs() > max {
                return Err(Rejection::AmountAboveUserLimit { amount: l.local.abs(), max });
            }
        }
        // The item in the clearing currency (an item of another currency is translated).
        let dv = if item_currency == cur { l.doc } else { crate::settle::in_clearing_currency(cfg, x, item_currency, cur, l, r.date)? };
        items.push((it, d, l, dv));
    }
    let sd: Decimal = items.iter().map(|(_, _, _, dv)| *dv).sum();

    // Bank line: money in from customers, out to vendors; open-item G/L accounts by the sign
    // of the items.
    let mut lines = Vec::new();
    if let Some((bank, amount)) = &r.bank {
        if *amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("payment amount"));
        }
        check_scale(cfg, cur, *amount)?;
        // With items the money follows their net side: a vendor debit (refund owed to us)
        // brings money in, a customer credit (refund we owe) sends it out.
        let inflow = match kind {
            _ if !items.is_empty() && !sd.is_zero() => sd > Decimal::ZERO,
            AccountKind::Customer => true,
            AccountKind::Vendor => false,
            AccountKind::Gl => sd >= Decimal::ZERO,
        };
        let mut b = new_line(LineRole::Payment, bank.clone());
        m.fill(&mut b, if inflow { *amount } else { -*amount })?;
        b.text = Some(r.text.clone()).filter(|t| !t.is_empty());
        b.assignment = r.assignment.clone().filter(|t| !t.is_empty());
        if let Some(p) = &x.payee {
            crate::partners::check_payee(cfg, partner.as_deref(), p)?;
            b.ext = Some(crate::items::ItemExtra { payee: Some(p.clone()), ..Default::default() });
        }
        lines.push(b);
    }
    let bank_doc = lines.first().map_or(Decimal::ZERO, |b| b.doc);
    // A refund (money back from a vendor, or to a customer) earns no cash discount.
    let refund = match (kind, lines.first()) {
        (AccountKind::Vendor, Some(b)) => b.doc > Decimal::ZERO,
        (AccountKind::Customer, Some(b)) => b.doc < Decimal::ZERO,
        _ => false,
    };
    let mk_partner_line = |doc: Decimal| -> R<Line> {
        let mut p = new_line(partner_role(kind), r.account.clone());
        p.partner = partner.clone();
        p.reason = r.reason.clone();
        m.fill(&mut p, doc)?;
        Ok(p)
    };
    let first = r.items.first().cloned();
    let date = r.date;
    let mut draft = Draft {
        doc_type: r.doc_type.clone(),
        date,
        currency: r.currency.clone(),
        text: if r.text.is_empty() { format!("Clearing {} {}", r.account, partner.clone().unwrap_or_default()) } else { r.text.clone() },
        reference: r.reference.clone(),
        payment: true,
        messages,
        ..Draft::default()
    };

    match r.mode {
        // Partial payment (CL16) and payment on account (CL20): nothing is cleared; the
        // payment is an open item of its own (referring to the invoice when partial).
        ClearingMode::Partial | ClearingMode::OnAccount => {
            if r.bank.is_none() {
                return Err(Rejection::NotPositive("payment amount"));
            }
            if r.mode == ClearingMode::Partial && first.is_none() {
                return Err(Rejection::NothingToClear);
            }
            if r.mode == ClearingMode::OnAccount && !r.items.is_empty() {
                return Err(Rejection::ItemMismatch {
                    item: r.items.first().cloned().unwrap_or(ItemRef { document: String::new(), line: 0 }),
                    reason: "a payment on account clears no items",
                });
            }
            let mut p = mk_partner_line(-bank_doc)?;
            if let Some(b) = lines.first() {
                (p.local, p.group) = (-b.local, -b.group);
            }
            p.invoice_ref = if r.mode == ClearingMode::Partial { first } else { None };
            if r.mode == ClearingMode::OnAccount {
                p.baseline = Some(date);
            }
            lines.push(p);
            draft.lines = lines;
            return Ok(draft);
        }
        ClearingMode::Full | ClearingMode::Residual => {}
    }
    if items.is_empty() {
        return Err(Rejection::NothingToClear);
    }

    // Partner line that settles the items at their historical amounts; born cleared. Items
    // of linked accounts get a clearing line of their own account and partner.
    type Group = ((String, Option<String>), (Decimal, Decimal, Decimal));
    let mut groups: Vec<Group> = vec![((r.account.clone(), partner.clone()), Default::default())];
    for (_, _, l, dv) in &items {
        let key = (l.account.clone(), l.partner.clone().filter(|p| !p.is_empty()));
        let pos = match groups.iter().position(|(k, _)| *k == key) {
            Some(p) => p,
            None => {
                groups.push((key, Default::default()));
                groups.len() - 1
            }
        };
        if let Some((_, t)) = groups.get_mut(pos) {
            (t.0, t.1, t.2) = (t.0 + *dv, t.1 + l.local, t.2 + l.group);
        }
    }
    let mut clearing_indexes = Vec::new();
    for ((account, p), (gd, gl, gg)) in groups {
        let mut c = new_line(LineRole::Clearing, account);
        c.partner = p;
        (c.doc, c.local, c.group) = (-gd, -gl, -gg);
        clearing_indexes.push(lines.len());
        lines.push(c);
    }

    // Cash discount (gross method) by the tier reached on the clearing date plus grace days
    // (PT10); none on G/L accounts (CL4) or on residual clearings (see wave2-status).
    let mut disc = Decimal::ZERO;
    if r.mode == ClearingMode::Full && kind != AccountKind::Gl && !refund {
        for (it, _, l, dv) in &items {
            let pct = match r.discount_override.iter().find(|(x, _)| x == *it) {
                Some((_, p)) => *p,
                None => terms::item_discount_pct(cfg, st, it, date, pg.grace_days)?,
            };
            if pct < Decimal::ZERO {
                return Err(Rejection::NotPositive("discount percent"));
            }
            if let Some(max) = ug.max_discount_pct {
                if pct > max {
                    return Err(Rejection::DiscountTooHigh { pct, max });
                }
            }
            disc += cash_discount(cfg, st, it, l, *dv, pct, dd)?;
        }
    }
    // Extra lines posted with the clearing (post with clearing, APAR-085).
    let mut extra_doc = Decimal::ZERO;
    for j in &x.extra_lines {
        let mut e = crate::settle::extra_line(cfg, j)?;
        check_scale(cfg, cur, j.amount)?;
        m.fill(&mut e, j.amount)?;
        extra_doc += j.amount;
        lines.push(e);
    }
    // The line that would balance the document: debit = loss, credit = gain (CL6).
    let mut diff = sd - bank_doc - disc - extra_doc;
    // Differences split over reason codes (APAR-077): signed like the difference line (debit =
    // the partner paid less). A reason with an account charges its part off there; a reason
    // without one leaves it open as an item of its own (disputed if the reason says so).
    let mut written_off = Decimal::ZERO;
    for (code, amount) in &x.differences {
        let rs = cfg.difference_reasons.get(code).ok_or_else(|| Rejection::UnknownReason(code.clone()))?;
        check_scale(cfg, cur, *amount)?;
        if amount.is_zero() {
            return Err(Rejection::NotPositive("difference amount"));
        }
        diff -= *amount;
        match &rs.account {
            Some(a) => {
                written_off += *amount;
                let mut l = new_line(LineRole::PaymentDifference, a.clone());
                m.fill(&mut l, *amount)?;
                l.reason = Some(code.clone());
                l.text = Some(rs.text.clone());
                lines.push(l);
            }
            None => {
                let mut p = mk_partner_line(*amount)?;
                p.reason = Some(code.clone());
                p.invoice_ref = first.clone();
                p.text = Some(rs.text.clone());
                if let Some((it, _, l, _)) = items.first() {
                    p.terms = l.terms.clone();
                    p.baseline = st.baselines.get(*it).copied().or(l.baseline);
                }
                lines.push(p);
            }
        }
    }

    // Tolerance applies to everything written off: the charged-off reasons and, in a full
    // clearing, the rest. In every other mode the rest stays open, but a charged-off reason is
    // still a write-off and needs the user's tolerance (a residual clearing is no way around it).
    let tol = match r.mode {
        ClearingMode::Full => diff + written_off,
        _ if approved => Decimal::ZERO,
        _ => written_off,
    };
    if !tol.is_zero() {
        let loss = tol > Decimal::ZERO;
        let (abs, pct) = if loss {
            (min_opt(ug.loss_abs, pg.loss_abs), min_opt(ug.loss_pct, pg.loss_pct))
        } else {
            (min_opt(ug.gain_abs, pg.gain_abs), min_opt(ug.gain_pct, pg.gain_pct))
        };
        if let Some(a) = abs {
            let lim = m.limit(a)?;
            if tol.abs() > lim {
                return Err(Rejection::OutsideTolerance { difference: tol, limit: lim });
            }
        }
        if let Some(p) = pct {
            // Base: the larger of the debit and credit totals of the items (CL7).
            let (dr, cr) = items.iter().fold(
                (Decimal::ZERO, Decimal::ZERO),
                |a, (_, _, _, dv)| {
                    if *dv > Decimal::ZERO {
                        (a.0 + *dv, a.1)
                    } else {
                        (a.0, a.1 - *dv)
                    }
                },
            );
            let base = dr.max(cr);
            if !base.is_zero() && div(mul(tol.abs(), Decimal::ONE_HUNDRED)?, base)? > p {
                return Err(Rejection::OutsideTolerance { difference: tol, limit: p });
            }
        }
        // Absorb a small difference into the discount, if the discount is larger than the
        // difference in every currency (CL10). Only a full clearing writes the rest off.
        let adjust = if diff > Decimal::ZERO { pg.discount_adjust_loss } else { pg.discount_adjust_gain };
        if let (ClearingMode::Full, Some(a)) = (r.mode, adjust) {
            let fits = !disc.is_zero()
                && diff.abs() <= m.limit(a)?
                && disc.abs() > diff.abs()
                && m.local(disc)?.abs() > m.local(diff)?.abs()
                && m.group(disc)?.abs() > m.group(diff)?.abs();
            if fits {
                disc += diff;
                diff = Decimal::ZERO;
            }
        }
    }
    if !disc.is_zero() {
        let key = if kind == AccountKind::Customer { AutoKey::DiscountGranted } else { AutoKey::DiscountReceived };
        let mut l = new_line(LineRole::Discount, determine(cfg, key, None)?);
        m.fill(&mut l, disc)?;
        lines.push(l);
    }
    if !diff.is_zero() {
        match r.mode {
            ClearingMode::Residual => {
                // The rest stays owed as a new item referring to the invoice (CL17): the
                // tolerance profile's terms, else the invoice's terms and baseline.
                let mut p = mk_partner_line(diff)?;
                p.invoice_ref = first.clone();
                match &pg.residual_terms {
                    Some(t) => p.terms = Some(t.clone()),
                    None => {
                        if let Some((it, _, l, _)) = items.first() {
                            p.terms = l.terms.clone();
                            p.baseline = st.baselines.get(*it).copied().or(l.baseline);
                        }
                    }
                }
                p.text = reason.map(|x| x.text.clone());
                lines.push(p);
            }
            _ => {
                let acc = match reason.and_then(|x| x.account.clone()) {
                    Some(a) => a,
                    None => determine_side(cfg, AutoKey::PaymentDifference, None, diff < Decimal::ZERO)?,
                };
                let mut l = new_line(LineRole::PaymentDifference, acc);
                m.fill(&mut l, diff)?;
                l.reason = r.reason.clone();
                l.text = reason.map(|x| x.text.clone());
                lines.push(l);
            }
        }
    }

    // Realised exchange difference: what is left in company and group currency (CL22). A
    // line has one side, so opposite signs give two lines (CL15, CL25).
    let mut il = -lines.iter().map(|l| l.local).sum::<Decimal>();
    let mut ig = -lines.iter().map(|l| l.group).sum::<Decimal>();
    // In a company-currency document a group remainder of a minor unit per line is
    // translation rounding, not an exchange result: it moves onto a new line (CL25).
    let dg = decimals(cfg, &cfg.group_currency)?;
    if cur == cfg.local_currency && il.is_zero() && !ig.is_zero() && ig.abs() <= minor(dg) * Decimal::from(lines.len()) {
        if let Some(l) = lines.iter_mut().find(|l| matches!(l.role, LineRole::Payment | LineRole::Discount | LineRole::PaymentDifference)) {
            l.group += ig;
            ig = Decimal::ZERO;
        }
    }
    // Payment-run setting of the paying company: leave the exchange difference of a payment
    // to the bank account's own valuation instead of realising it. Manual payments always
    // realise it (APAR-091).
    let defer = r.payment_run && cfg.apar.fx_on_payments == crate::items::FxOnPayments::Defer && cur != cfg.local_currency;
    if defer && (!il.is_zero() || !ig.is_zero()) {
        if let Some(b) = lines.iter_mut().find(|l| l.role == LineRole::Payment) {
            b.local += il;
            b.group += ig;
            (il, ig) = (Decimal::ZERO, Decimal::ZERO);
        }
    }
    let fx = |local: Decimal, group: Decimal| -> R<Line> {
        let credit = local < Decimal::ZERO || (local.is_zero() && group < Decimal::ZERO);
        // Realised difference accounts of the cleared account (GL-191); a group-only
        // remainder may go to the translation-difference accounts (GL-098).
        let acct = match crate::gl::glclear::realised_account(cfg, &r.account, cur, credit, local.is_zero()) {
            Some(a) => a,
            None => determine_side(cfg, AutoKey::RealisedExchange, None, credit)?,
        };
        let mut l = new_line(LineRole::ExchangeRealised, acct);
        (l.local, l.group) = (local, group);
        Ok(l)
    };
    if cfg.gl.translation_difference.is_some() && (!il.is_zero() || !ig.is_zero()) {
        // The realised line carries the group value of the local difference; what is left in
        // group currency is a translation difference on its own accounts (GL-098).
        let rg = if il.is_zero() { Decimal::ZERO } else { translate_rt(cfg, m.rt, il, &cfg.local_currency, &cfg.group_currency, date)? };
        if !il.is_zero() || !rg.is_zero() {
            lines.push(fx(il, rg)?);
        }
        if !(ig - rg).is_zero() {
            lines.push(fx(Decimal::ZERO, ig - rg)?);
        }
    } else if !il.is_zero() || !ig.is_zero() {
        if il.is_zero() || ig.is_zero() || (il > Decimal::ZERO) == (ig > Decimal::ZERO) {
            lines.push(fx(il, ig)?);
        } else {
            lines.push(fx(il, Decimal::ZERO)?);
            lines.push(fx(Decimal::ZERO, ig)?);
        }
    }

    // User limit per clearing document, on the debit total in company currency (CL2).
    if let Some(max) = ug.max_per_document {
        let total: Decimal = lines.iter().map(|l| l.local).filter(|x| *x > Decimal::ZERO).sum();
        if total > max {
            return Err(Rejection::AmountAboveUserLimit { amount: total, max });
        }
    }

    // A pure grouping (items net to zero, nothing else) has no lines at all. A zero clearing
    // line is left out; the items are cleared by reference.
    let zero = |l: &Line| l.doc.is_zero() && l.local.is_zero() && l.group.is_zero() && l.noted.is_none();
    let mut kept = Vec::with_capacity(lines.len());
    let mut own = Vec::new();
    for (i, l) in lines.into_iter().enumerate() {
        if zero(&l) {
            continue;
        }
        if clearing_indexes.contains(&i) {
            own.push(kept.len());
        }
        kept.push(l);
    }
    // Clearing date: the latest posting date of the clearing and the items (CL21).
    let clearing_date = items.iter().map(|(_, d, _, _)| d.date).fold(date, Date::max);
    draft.lines = kept;
    draft.clears = r.items.clone();
    draft.clears_own = own;
    draft.clearing_date = Some(clearing_date);
    Ok(draft)
}

/// Change the payment blocks or the baseline of an open item (RB4-RB6). Records who did it;
/// moves no value. Only a manual block can be set by hand; difference blocks come from the
/// invoice check and go when released (by a person or by automatic release).
pub(crate) fn change_item(_cfg: &Config, st: &State, r: &ChangeItem) -> R<Draft> {
    if !st.open.contains(&r.item) {
        return Err(match st.cleared.get(&r.item) {
            Some((by, _)) => Rejection::ItemCleared { item: r.item.clone(), by: by.clone() },
            None => Rejection::ItemNotOpen(r.item.clone()),
        });
    }
    if r.user.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "user" });
    }
    if r.release.is_empty() && r.block.is_empty() && r.baseline.is_none() {
        return Err(Rejection::NothingToChange);
    }
    let (d, _) = terms::item_line(st, &r.item)?;
    let mut blocks = st.blocks_of(&r.item).to_vec();
    for b in &r.release {
        let Some(pos) = blocks.iter().position(|x| x == b) else {
            return Err(Rejection::ItemMismatch { item: r.item.clone(), reason: "block not set" });
        };
        blocks.remove(pos);
    }
    for b in &r.block {
        if *b != BlockReason::Manual {
            return Err(Rejection::ItemMismatch { item: r.item.clone(), reason: "only a manual block can be set by hand" });
        }
        if !blocks.contains(b) {
            blocks.push(*b);
        }
    }
    blocks.sort();
    Ok(Draft {
        doc_type: DOC_CHANGE.to_string(),
        date: r.date,
        currency: d.currency.clone(),
        text: format!("Change of item {}/{}", r.item.document, r.item.line),
        changes: vec![ItemChange { item: r.item.clone(), payment_block: blocks, baseline: r.baseline, user: r.user.clone() }],
        ..Draft::default()
    })
}
