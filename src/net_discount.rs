//! Net method for vendor cash discount (APAR-022). An invoice of a net-method document type
//! posts the expense net of the best cash discount its terms offer; the discount waits on a
//! discount clearing account. The payment releases the clearing account: a discount taken
//! goes there instead of to discount income, and the part not taken is posted as discount
//! lost (a cost). Gross-method companies are unchanged.

use crate::engine::{account, decimals, div, mul, new_line, round_to, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// Accounts and document types of the net method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetMethod {
    /// Vendor invoice document types posted net.
    pub doc_types: Vec<String>,
    /// Discount clearing account (balance sheet).
    pub clearing_account: String,
    /// Discount lost (expense).
    pub lost_account: String,
}

fn is_vendor(cfg: &Config, l: &Line) -> bool {
    cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor)
}

/// Best discount rate of the line's terms at its baseline (first tier), if any.
fn best_rate(cfg: &Config, l: &Line, date: Date) -> R<Option<Decimal>> {
    let Some(code) = &l.terms else { return Ok(None) };
    let due = crate::terms::due_dates(cfg, code, l.baseline.unwrap_or(date))?;
    Ok(due.discount1.map(|(_, p)| p).filter(|p| *p > Decimal::ZERO))
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

/// Amounts in document, company and group currency.
#[derive(Clone, Copy, Default)]
struct Three(Decimal, Decimal, Decimal);

impl Three {
    fn of(l: &Line) -> Self {
        Three(l.doc, l.local, l.group)
    }
    fn plus(self, o: Self) -> R<Self> {
        Ok(Three(add(self.0, o.0)?, add(self.1, o.1)?, add(self.2, o.2)?))
    }
    fn minus(self, o: Self) -> R<Self> {
        Ok(Three(sub(self.0, o.0)?, sub(self.1, o.1)?, sub(self.2, o.2)?))
    }
    fn times(self, f: Decimal) -> R<Self> {
        Ok(Three(mul(self.0, f)?, mul(self.1, f)?, mul(self.2, f)?))
    }
    fn negated(self) -> Self {
        Three(-self.0, -self.1, -self.2)
    }
    fn round(self, dd: u32, dl: u32, dg: u32) -> Self {
        Three(round_to(self.0, dd), round_to(self.1, dl), round_to(self.2, dg))
    }
    fn is_zero(self) -> bool {
        self.0.is_zero() && self.1.is_zero() && self.2.is_zero()
    }
    fn set(self, l: &mut Line) {
        (l.doc, l.local, l.group) = (self.0, self.1, self.2);
    }
}

/// Invoice posting: take the discount out of the expense lines into the clearing account.
pub(crate) fn invoice(cfg: &Config, d: &mut Draft) -> R<()> {
    let Some(nm) = &cfg.apar.net_method else { return Ok(()) };
    if !nm.doc_types.contains(&d.doc_type) || d.reverses.is_some() || d.payment || !d.clears.is_empty() || d.logistics.is_some() {
        return Ok(());
    }
    let dd = decimals(cfg, &d.currency)?;
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    // Discount of the vendor invoice lines (credit side), from the first tier of their terms.
    let mut disc = Three::default();
    for l in d.lines.iter().filter(|l| is_vendor(cfg, l) && l.local < Decimal::ZERO && l.special.is_none() && l.noted.is_none()) {
        let Some(p) = best_rate(cfg, l, d.date)? else { continue };
        let share = div(p, Decimal::ONE_HUNDRED)?;
        // The discount base in proportion of the line (gross unless a base is given).
        let part = match l.discount_base {
            Some(b) if !l.doc.is_zero() => div(-b.abs(), l.doc)?,
            _ => Decimal::ONE,
        };
        disc = disc.plus(Three::of(l).times(mul(part, share)?)?.round(dd, dl, dg))?;
    }
    if disc.is_zero() {
        return Ok(());
    }
    // Expense lines: profit-and-loss G/L debit lines that are not tax lines, reduced in
    // proportion, the largest taking the rounding rest.
    let expense: Vec<usize> = d
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Gl && a.pl_type.is_some())
                && !cfg.apar.tax_accounts.contains(&l.account)
                && l.local > Decimal::ZERO
        })
        .map(|(i, _)| i)
        .collect();
    let mut total_d = Decimal::ZERO;
    for i in &expense {
        total_d = add(total_d, d.lines.get(*i).map(|l| l.doc).unwrap_or_default())?;
    }
    if total_d.is_zero() {
        return Err(Rejection::GlInvalid("net method: the invoice has no expense line to post net".into()));
    }
    let largest = expense.iter().copied().max_by_key(|i| d.lines.get(*i).map(|l| l.doc).unwrap_or_default());
    // `disc` is negative (credit side); the expense lines go down by its amount.
    let mut rest = disc.negated();
    for i in &expense {
        if Some(*i) == largest {
            continue;
        }
        let Some(l) = d.lines.get_mut(*i) else { continue };
        let x = disc.negated().times(div(l.doc, total_d)?)?.round(dd, dl, dg);
        Three::of(l).minus(x)?.set(l);
        rest = rest.minus(x)?;
    }
    if let Some(l) = largest.and_then(|i| d.lines.get_mut(i)) {
        Three::of(l).minus(rest)?.set(l);
    }
    account(cfg, &nm.clearing_account)?;
    let mut c = new_line(LineRole::DiscountClearing, nm.clearing_account.clone());
    disc.negated().set(&mut c);
    c.text = Some("Cash discount expected (net method)".into());
    d.lines.push(c);
    Ok(())
}

/// Discount still waiting on the clearing account for a cleared vendor item: the invoice's
/// clearing-account lines in proportion of this item to the invoice's vendor items.
fn reserved(cfg: &Config, nm: &NetMethod, st: &State, it: &ItemRef) -> R<Option<Three>> {
    let Some(doc) = st.documents.get(&it.document) else { return Ok(None) };
    // Order invoices keep their own net method (logistics records).
    if !nm.doc_types.contains(&doc.doc_type) || doc.reverses.is_some() || doc.logistics.is_some() {
        return Ok(None);
    }
    let Some(item) = doc.lines.iter().find(|l| l.no == it.line && is_vendor(cfg, l)) else { return Ok(None) };
    let mut vendor_total = Decimal::ZERO;
    for l in doc.lines.iter().filter(|l| is_vendor(cfg, l) && l.local < Decimal::ZERO) {
        vendor_total = add(vendor_total, l.local)?;
    }
    let mut held = Three::default();
    let mut any = false;
    for l in doc.lines.iter().filter(|l| l.account == nm.clearing_account && l.role == LineRole::DiscountClearing) {
        held = held.plus(Three::of(l))?;
        any = true;
    }
    if !any || vendor_total.is_zero() {
        return Ok(None);
    }
    Ok(Some(held.times(div(item.local, vendor_total)?)?))
}

/// Payment or clearing: release the clearing account for net-method items cleared.
pub(crate) fn clearing(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    let Some(nm) = &cfg.apar.net_method else { return Ok(()) };
    if d.clears.is_empty() || d.reverses.is_some() {
        return Ok(());
    }
    let dd = decimals(cfg, &d.currency)?;
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut held = Three::default();
    let mut net_items: Vec<ItemRef> = Vec::new();
    let mut other_items = false;
    for it in &d.clears {
        match reserved(cfg, nm, st, it)? {
            Some(x) => {
                held = held.plus(x)?;
                net_items.push(it.clone());
            }
            None => other_items = true,
        }
    }
    if net_items.is_empty() {
        return Ok(());
    }
    let held = held.round(dd, dl, dg);
    // Discount taken on the net-method items goes to the clearing account. When only such
    // items are cleared, that is every discount line; when other items (gross-method vendor
    // items, customer items of a netting partner) are cleared too, only the net items' share
    // (their discount percentage on the clearing date) moves, capped by the discount posted.
    let mut taken = Three::default();
    if !other_items {
        for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Discount) {
            l.account = nm.clearing_account.clone();
            taken = taken.minus(Three::of(l))?;
        }
    } else {
        let mut want = Decimal::ZERO;
        for it in &net_items {
            let (_, l) = crate::terms::item_line(st, it)?;
            let (_, pg) = crate::clearing::tolerance_groups(cfg, l.partner.as_deref(), None)?;
            let pct = crate::terms::item_discount_pct(cfg, st, it, d.date, pg.grace_days)?;
            // Vendor items are credits: their discount is a credit too (negative).
            want = add(want, round_to(div(mul(l.doc, pct)?, Decimal::ONE_HUNDRED)?, dd))?;
        }
        // The clearing posts one discount line for all its items (netted by sign); the net
        // items' part moves to the clearing account, the rest (a customer's discount, a gross
        // item's discount) stays where the clearing put it.
        let line_pos = d.lines.iter().position(|l| l.role == LineRole::Discount);
        if let (Some(pos), false) = (line_pos, want.is_zero()) {
            if let Some(l) = d.lines.get(pos) {
                let line = Three::of(l);
                let factor = if line.0.is_zero() { Decimal::ZERO } else { div(want, line.0)? };
                let moved = line.times(factor)?.round(dd, dl, dg);
                let moved = Three(want, moved.1, moved.2);
                let left = line.minus(moved)?;
                let mut c = l.clone();
                c.account = nm.clearing_account.clone();
                moved.set(&mut c);
                if let Some(orig) = d.lines.get_mut(pos) {
                    left.set(orig);
                }
                if left.is_zero() {
                    d.lines.remove(pos);
                }
                d.lines.push(c);
                taken = moved.negated();
            }
        }
    }
    // The rest of the expected discount was lost.
    let lost = held.minus(taken)?;
    if !lost.is_zero() {
        account(cfg, &nm.lost_account)?;
        let mut l = new_line(LineRole::DiscountLost, nm.lost_account.clone());
        lost.set(&mut l);
        l.text = Some("Cash discount lost (net method)".into());
        let mut rel = new_line(LineRole::DiscountClearing, nm.clearing_account.clone());
        lost.negated().set(&mut rel);
        d.lines.push(l);
        d.lines.push(rel);
    }
    Ok(())
}
