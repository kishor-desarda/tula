//! Payment run proposal (PY1-PY16), automatic release of blocked invoices (RB1-RB3, RB6) and
//! automatic clearing (AC1-AC4, AC7). All three are pure: they read configuration and state and
//! return requests for the caller to execute (and to show first, as a test run).
//!
//! The run pays vendors and, when asked, collects from customers (direct debit) and pays out
//! credit balances in both directions (APAR-118, 119); it chooses methods by direction, partner
//! and method controls (APAR-120, 121), keeps company minimum amounts (APAR-122), splits
//! payments by item, due date or amount (APAR-123), chooses the house bank by ranking and
//! available amounts (APAR-124), can be edited with re-validation (APAR-116), and gives a
//! format-neutral payment medium with advice notes (APAR-130).

use crate::clearing::cash_discount;
use crate::model::*;
use crate::state::State;
use crate::terms;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentRun {
    /// Posting date of the payments.
    pub date: Date,
    /// Date of the next run: an item is paid now if waiting would miss a deadline (PY1).
    pub next_date: Date,
    /// Payment methods in order of preference (PY14).
    pub methods: Vec<String>,
    pub doc_type: String,
    /// Vendor accounts to pay (empty = all vendor accounts).
    #[serde(default)]
    pub accounts: Vec<String>,
    #[serde(default)]
    pub user_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedPayment {
    pub account: String,
    pub partner: Option<String>,
    pub currency: String,
    pub method: Option<String>,
    pub items: Vec<(ItemRef, Decimal)>,
    /// Amount paid (0 = the items offset each other, PY12).
    pub amount: Decimal,
    pub discount: Decimal,
    /// House bank account paid from or into (bank selection, APAR-124).
    #[serde(default)]
    pub bank: Option<String>,
    /// Value date at that bank.
    #[serde(default)]
    pub value_date: Option<Date>,
    /// Alternative payee (payee in the document, else the master's alternative payee) when the
    /// money goes to someone other than the partner (APAR-127).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    /// One-time account: the one document's name, address and bank (APAR-128).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_time: Option<crate::items::OneTime>,
    /// Withholding tax the payment deducts (TAX-162, APAR-134): the bank pays `amount -
    /// withholding`; the payment posts the withholding.
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub withholding: Decimal,
}

impl ProposedPayment {
    /// What the bank pays or receives (after withholding).
    pub fn paid(&self) -> Decimal {
        if self.amount > Decimal::ZERO {
            self.amount - self.withholding
        } else {
            self.amount
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ExceptionReason {
    /// Due, but blocked for payment (PY10); `discount_lost` says what waiting costs.
    Blocked { discount_lost: bool },
    /// No payment method in the run fits (PY7, PY15).
    NoMethod,
    /// The fixed method of the item is not in the run (PY14).
    MethodNotInRun,
    /// The partner owes us on balance (PY13).
    Receivable,
    /// Due, but a disputed difference reason holds it (APAR-129).
    Disputed,
    /// Below the company's minimum amount for payments (APAR-122).
    BelowMinimum,
    /// The only fitting method needs the partner's bank details, which are missing.
    NoBankDetails,
    /// The only fitting method needs a direct-debit mandate, which is missing.
    NoMandate,
    /// No ranked house bank has enough money available (APAR-124).
    NoBankFunds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentException {
    pub account: String,
    pub partner: Option<String>,
    pub items: Vec<ItemRef>,
    pub reason: ExceptionReason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub payments: Vec<ProposedPayment>,
    pub exceptions: Vec<PaymentException>,
}

/// When and with what discount an item should be paid in this run (PY2, PY3, PY5, PY6).
/// None = not yet: the next run is still in time.
pub fn due_in_run(cfg: &Config, dates: &terms::DueDates, run: &PaymentRun) -> Option<Decimal> {
    let tol = cfg.payment_tolerance_days;
    let tiers: Vec<(Date, Decimal)> = [dates.discount1, dates.discount2].into_iter().flatten().filter(|(_, p)| *p > Decimal::ZERO).collect();
    let first_reachable = if cfg.always_max_discount {
        tiers.first().copied().filter(|(d, _)| d.add_days(tol) >= run.date)
    } else {
        tiers.iter().copied().find(|(d, _)| d.add_days(tol) >= run.date)
    };
    if let Some((d, p)) = first_reachable {
        let worth = cfg.always_max_discount || cfg.min_discount_pct.is_none_or(|m| p >= m);
        if worth {
            return (d.add_days(tol) < run.next_date).then_some(p);
        }
    }
    (dates.net.add_days(tol) < run.next_date).then_some(Decimal::ZERO)
}

/// Why a method does not fit a payment; the most telling one becomes the exception.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Misfit {
    Other,
    BankDetails,
    Mandate,
}

/// `bank_known`: the bank details come with the document (one-time account).
fn method_check_with(
    cfg: &Config,
    m: &PaymentMethod,
    currency: &str,
    partner: Option<&str>,
    amount: Decimal,
    fixed: bool,
    bank_known: bool,
) -> Result<(), Misfit> {
    if !m.currencies.is_empty() && !m.currencies.iter().any(|c| c == currency) {
        return Err(Misfit::Other);
    }
    // Amount bands are a selection aid only; a method fixed on the item is a deliberate
    // choice and is not checked against them (PY16).
    if !fixed && (m.min_amount.is_some_and(|x| amount < x) || m.max_amount.is_some_and(|x| amount > x)) {
        return Err(Misfit::Other);
    }
    if !cfg.accounts.contains_key(&m.bank_account) {
        return Err(Misfit::Other);
    }
    if let Some(c) = cfg.banking.controls(&m.code) {
        let pp = partner.and_then(|p| cfg.banking.partner(p));
        let home = cfg.banking.country.as_deref();
        // Unknown country = domestic.
        let foreign = |x: Option<&String>| matches!((home, x), (Some(h), Some(x)) if h != x.as_str());
        if (!c.foreign_currency && currency != cfg.local_currency)
            || (!c.foreign_partner && foreign(pp.and_then(|p| p.country.as_ref())))
            || (!c.bank_abroad && foreign(pp.and_then(|p| p.bank_country.as_ref())))
            || (c.needs_address && pp.and_then(|p| p.address.as_ref()).is_none())
        {
            return Err(Misfit::Other);
        }
        if c.needs_mandate && pp.and_then(|p| p.mandate.as_ref()).is_none() {
            return Err(Misfit::Mandate);
        }
    }
    if m.needs_bank_details && !bank_known && partner.and_then(|p| cfg.partners.get(p)).and_then(|p| p.bank_account.as_ref()).is_none() {
        return Err(Misfit::BankDetails);
    }
    Ok(())
}

fn is_incoming(cfg: &Config, method: &str) -> bool {
    cfg.banking.controls(method).is_some_and(|c| c.incoming)
}

/// What the run may take beyond `PaymentRun` (the plain `proposal` uses the defaults).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOptions {
    /// Account kinds the run pays and collects (empty = vendors only).
    #[serde(default)]
    pub kinds: Vec<AccountKind>,
    /// Amounts available per house bank account for this run (override the configuration).
    #[serde(default)]
    pub available: BTreeMap<String, Decimal>,
    /// Also pay the special-ledger items of the run's indicators (down-payment requests and
    /// down payments, APAR-126) through `special::run_requests`.
    #[serde(default)]
    pub special: bool,
}

/// Every request of a run: the proposal's payments and, with `opt.special`, the special-ledger
/// items (APAR-126). Pure.
pub fn run_requests(cfg: &Config, st: &State, run: &PaymentRun, opt: &RunOptions) -> R<(Proposal, Vec<Request>)> {
    let p = proposal_with(cfg, st, run, opt)?;
    let mut out = payment_requests(cfg, run, &p);
    if opt.special {
        out.extend(crate::special::run_requests(cfg, st, run)?);
    }
    Ok((p, out))
}

/// Payment proposal for vendor items. Pure: execute `payment_requests` to pay.
pub fn proposal(cfg: &Config, st: &State, run: &PaymentRun) -> R<Proposal> {
    proposal_with(cfg, st, run, &RunOptions::default())
}

#[derive(Clone)]
struct Cand {
    it: ItemRef,
    doc: Decimal,
    disc: Decimal,
    pct: Decimal,
    net: Date,
}

/// Payment (> 0, we pay) or collection (< 0, we receive) of a set of items.
fn amount_of(items: &[Cand]) -> Decimal {
    -items.iter().map(|c| c.doc - c.disc).sum::<Decimal>()
}

fn pcts(items: &[Cand]) -> Vec<(ItemRef, Decimal)> {
    items.iter().map(|c| (c.it.clone(), c.pct)).collect()
}

/// One payment per item (partner flag), per due date or above an amount (method controls).
/// Items running against the payment (credit memos) go with the first part; a split that
/// would turn a part around is not made.
fn split(cfg: &Config, method: &str, partner: Option<&str>, items: Vec<Cand>) -> Vec<Vec<Cand>> {
    let individual = partner.and_then(|p| cfg.banking.partner(p)).is_some_and(|p| p.individual_payment);
    let c = cfg.banking.controls(method);
    let per_day = c.is_some_and(|c| c.per_due_day);
    let limit = c.and_then(|c| c.split_above);
    if !individual && !per_day && limit.is_none() {
        return vec![items];
    }
    let total = amount_of(&items);
    let (main, other): (Vec<Cand>, Vec<Cand>) = items.iter().cloned().partition(|c| ((c.disc - c.doc) > Decimal::ZERO) == (total > Decimal::ZERO));
    let mut chunks: Vec<Vec<Cand>> = if individual {
        main.into_iter().map(|c| vec![c]).collect()
    } else if per_day {
        let mut by: BTreeMap<Date, Vec<Cand>> = BTreeMap::new();
        for c in main {
            by.entry(c.net).or_default().push(c);
        }
        by.into_values().collect()
    } else {
        vec![main]
    };
    if let Some(lim) = limit {
        chunks = chunks
            .into_iter()
            .flat_map(|ch| {
                let mut out: Vec<Vec<Cand>> = vec![];
                let mut cur: Vec<Cand> = vec![];
                for c in ch {
                    if !cur.is_empty() && (amount_of(&cur) + (c.disc - c.doc)).abs() > lim {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur.push(c);
                }
                if !cur.is_empty() {
                    out.push(cur);
                }
                out
            })
            .collect();
    }
    if let Some(first) = chunks.first_mut() {
        first.extend(other);
    }
    if chunks.is_empty() || chunks.iter().any(|ch| (amount_of(ch) > Decimal::ZERO) != (total > Decimal::ZERO) || amount_of(ch).is_zero()) {
        return vec![items];
    }
    chunks
}

/// House banks for a method and currency: the ranking, else the method's own account.
fn house_banks(cfg: &Config, m: &PaymentMethod, currency: &str) -> Vec<crate::banking::HouseBank> {
    cfg.banking
        .ranking
        .iter()
        .find(|r| r.method == m.code && r.currency == currency)
        .map(|r| r.banks.clone())
        .unwrap_or_else(|| vec![crate::banking::HouseBank { account: m.bank_account.clone(), value_days: 0, charges: None }])
}

// Recompute from the remaining invoices after every edit. Payment-time
// withholding belongs to the items, not to the original batch.
fn payment_withholding(cfg: &Config, st: &State, date: Date, items: &[(ItemRef, Decimal)]) -> R<Decimal> {
    let mut total = Decimal::ZERO;
    for (it, _) in items {
        let (_, line) = terms::item_line(st, it)?;
        let Some(partner) = line.partner.as_deref() else { continue };
        if cfg.tax.partners.get(partner).is_some_and(|t| !t.wht.is_empty()) {
            let amount = crate::withholding::at_payment_preview(cfg, st, partner, it, date)?;
            total = total.checked_add(amount).ok_or(Rejection::Overflow)?;
        }
    }
    Ok(total)
}

/// Payment proposal over the account kinds of `opt` (vendors by default). Pure.
pub fn proposal_with(cfg: &Config, st: &State, run: &PaymentRun, opt: &RunOptions) -> R<Proposal> {
    let kinds = if opt.kinds.is_empty() { vec![AccountKind::Vendor] } else { opt.kinds.clone() };
    // Account, managing partner (head office), currency, fixed method, payee, one-time document.
    type Key = (String, Option<String>, String, Option<String>, Option<String>, Option<String>);
    let mut groups: BTreeMap<Key, Vec<Cand>> = BTreeMap::new();
    type Blocked = BTreeMap<(String, Option<String>), Vec<(ItemRef, bool)>>;
    let mut blocked: Blocked = BTreeMap::new();
    let mut disputed: BTreeMap<(String, Option<String>), Vec<ItemRef>> = BTreeMap::new();
    for it in &st.open {
        let (d, l) = terms::item_line(st, it)?;
        let Some(acc) = cfg.accounts.get(&l.account) else { continue };
        if !kinds.contains(&acc.kind) || (!run.accounts.is_empty() && !run.accounts.contains(&l.account)) {
            continue;
        }
        if l.special.is_some() || l.noted.is_some() {
            continue; // special-ledger items: crate::special::run_requests
        }
        let dates = terms::item_due(cfg, st, it)?;
        let Some(pct) = due_in_run(cfg, &dates, run) else { continue };
        if l.reason.as_ref().and_then(|r| cfg.difference_reasons.get(r)).is_some_and(|r| r.disputed) {
            disputed.entry((l.account.clone(), l.partner.clone())).or_default().push(it.clone());
            continue;
        }
        if !st.blocks_of(it).is_empty() {
            let lost = dates.discount1.is_some_and(|(dd, p)| p > Decimal::ZERO && dd >= run.date);
            blocked.entry((l.account.clone(), l.partner.clone())).or_default().push((it.clone(), lost));
            continue;
        }
        let dp = crate::engine::decimals(cfg, &d.currency)?;
        let disc = cash_discount(cfg, st, it, l, l.doc, pct, dp)?;
        // Branch items are paid by the head office; an alternative payee and each one-time
        // document get a payment of their own (APAR-127, APAR-128).
        let partner = l.partner.as_deref().map(|p| crate::partners::managing_partner(cfg, p));
        let payee = crate::partners::payee_for(cfg, st, it)?.filter(|p| Some(p) != l.partner.as_ref() && Some(p) != partner.as_ref());
        let one_time = crate::partners::one_time_of(st, it).map(|_| it.document.clone());
        let key = (l.account.clone(), partner, d.currency.clone(), l.payment_method.clone(), payee, one_time);
        groups.entry(key).or_default().push(Cand { it: it.clone(), doc: l.doc, disc, pct, net: dates.net });
    }
    // Netting (APAR-061): due customer items of a vendor's netting partner join the vendor's
    // payment, so the run pays the net amount and clears both sides.
    if !kinds.contains(&AccountKind::Customer) {
        let mut taken: std::collections::BTreeSet<ItemRef> = Default::default();
        let keys: Vec<Key> = groups.keys().filter(|k| k.4.is_none() && k.5.is_none()).cloned().collect();
        for key in keys {
            let Some(customer) = key.1.as_deref().and_then(|v| crate::partners::netting_partner(cfg, v)) else { continue };
            let mut extra = Vec::new();
            for it in &st.open {
                let (d, l) = terms::item_line(st, it)?;
                let customer_item = cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer);
                if !customer_item || l.partner.as_deref() != Some(customer.as_str()) || d.currency != key.2 {
                    continue;
                }
                if l.special.is_some() || l.noted.is_some() || !st.blocks_of(it).is_empty() || taken.contains(it) {
                    continue;
                }
                if l.reason.as_ref().and_then(|r| cfg.difference_reasons.get(r)).is_some_and(|r| r.disputed) {
                    continue;
                }
                let dates = terms::item_due(cfg, st, it)?;
                let Some(pct) = due_in_run(cfg, &dates, run) else { continue };
                let dp = crate::engine::decimals(cfg, &d.currency)?;
                let disc = cash_discount(cfg, st, it, l, l.doc, pct, dp)?;
                taken.insert(it.clone());
                extra.push(Cand { it: it.clone(), doc: l.doc, disc, pct, net: dates.net });
            }
            if let Some(g) = groups.get_mut(&key) {
                g.extend(extra);
            }
        }
    }
    let mut out = Proposal::default();
    for ((account, partner), items) in blocked {
        out.exceptions.push(PaymentException {
            account,
            partner,
            items: items.iter().map(|x| x.0.clone()).collect(),
            reason: ExceptionReason::Blocked { discount_lost: items.iter().any(|x| x.1) },
        });
    }
    for ((account, partner), items) in disputed {
        out.exceptions.push(PaymentException { account, partner, items, reason: ExceptionReason::Disputed });
    }
    let mut avail = cfg.banking.available.clone();
    avail.extend(opt.available.clone());
    for ((account, partner, currency, fixed, payee, one_time_doc), items) in groups {
        let one_time = one_time_doc.as_ref().and_then(|_| items.first()).and_then(|c| crate::partners::one_time_of(st, &c.it));
        let recipient = payee.clone().or_else(|| partner.clone());
        let amount = amount_of(&items);
        let refs: Vec<ItemRef> = items.iter().map(|x| x.it.clone()).collect();
        let exception = |reason, items: Vec<ItemRef>| PaymentException { account: account.clone(), partner: partner.clone(), items, reason };
        if amount.is_zero() {
            // The items offset each other: cleared without money (PY12).
            let discount = items.iter().map(|x| x.disc).sum();
            out.payments.push(ProposedPayment {
                account,
                partner,
                currency,
                method: None,
                items: pcts(&items),
                amount,
                discount,
                bank: None,
                value_date: None,
                payee,
                one_time,
                withholding: Decimal::ZERO,
            });
            continue;
        }
        let incoming = amount < Decimal::ZERO;
        let kind = cfg.accounts.get(&account).map_or(AccountKind::Gl, |a| a.kind);
        let candidates: Vec<&String> = match &fixed {
            Some(f) if !run.methods.contains(f) => {
                out.exceptions.push(exception(ExceptionReason::MethodNotInRun, refs));
                continue;
            }
            Some(f) => vec![f],
            None => run.methods.iter().collect(),
        };
        let allowed = recipient.as_deref().and_then(|p| cfg.banking.partner(p)).map(|p| p.methods.clone()).unwrap_or_default();
        let candidates: Vec<&String> =
            candidates.into_iter().filter(|c| allowed.is_empty() || allowed.contains(c)).filter(|c| is_incoming(cfg, c) == incoming).collect();
        if candidates.is_empty() {
            // A vendor that owes us and no collection method: the partner owes us (PY13).
            let reason = if incoming && kind == AccountKind::Vendor { ExceptionReason::Receivable } else { ExceptionReason::NoMethod };
            out.exceptions.push(exception(reason, refs));
            continue;
        }
        let mut worst: Option<Misfit> = None;
        let mut found = None;
        for code in candidates {
            match cfg.payment_methods.iter().find(|m| &m.code == code) {
                None => worst = worst.max(Some(Misfit::Other)),
                Some(m) => match method_check_with(
                    cfg,
                    m,
                    &currency,
                    recipient.as_deref(),
                    amount.abs(),
                    fixed.is_some(),
                    one_time.as_ref().is_some_and(|o| o.bank_account.is_some()),
                ) {
                    Ok(()) => {
                        found = Some(m);
                        break;
                    }
                    Err(e) => worst = worst.max(Some(e)),
                },
            }
        }
        let Some(m) = found else {
            let reason = match worst {
                Some(Misfit::BankDetails) => ExceptionReason::NoBankDetails,
                Some(Misfit::Mandate) => ExceptionReason::NoMandate,
                _ => ExceptionReason::NoMethod,
            };
            out.exceptions.push(exception(reason, refs));
            continue;
        };
        let banks = house_banks(cfg, m, &currency);
        for chunk in split(cfg, &m.code, partner.as_deref(), items) {
            let amt = amount_of(&chunk);
            let crefs: Vec<ItemRef> = chunk.iter().map(|x| x.it.clone()).collect();
            let local = crate::engine::translate(cfg, amt.abs(), &currency, &cfg.local_currency, run.date)?;
            let min = if incoming { cfg.banking.min_incoming } else { cfg.banking.min_outgoing };
            if min.is_some_and(|x| local < x) {
                out.exceptions.push(exception(ExceptionReason::BelowMinimum, crefs));
                continue;
            }
            // First ranked bank with enough money available; collections are not limited.
            let Some(hb) = banks.iter().find(|b| incoming || avail.get(&b.account).is_none_or(|a| *a >= amt)) else {
                out.exceptions.push(exception(ExceptionReason::NoBankFunds, crefs));
                continue;
            };
            if !incoming {
                if let Some(a) = avail.get_mut(&hb.account) {
                    *a -= amt;
                }
            }
            // Withholding at payment shown in the proposal (TAX-162): vendors with payment-time
            // withholding types.
            let payment_items = pcts(&chunk);
            let withholding = if !incoming && kind == AccountKind::Vendor {
                payment_withholding(cfg, st, run.date, &payment_items)?
            } else {
                Decimal::ZERO
            };
            out.payments.push(ProposedPayment {
                account: account.clone(),
                partner: partner.clone(),
                currency: currency.clone(),
                method: Some(m.code.clone()),
                items: payment_items,
                amount: amt,
                discount: chunk.iter().map(|x| x.disc).sum(),
                bank: Some(hb.account.clone()),
                value_date: Some(run.date.add_days(hb.value_days)),
                payee: payee.clone(),
                one_time: one_time.clone(),
                withholding,
            });
        }
    }
    Ok(out)
}

/// The clearing requests that carry out a proposal. The discount tier chosen by the run is
/// passed on, so the clearing takes exactly what the proposal showed. A cheque method gives a
/// payment with cheque (the number is drawn from the house bank's lot when it posts).
pub fn payment_requests(cfg: &Config, run: &PaymentRun, p: &Proposal) -> Vec<Request> {
    p.payments
        .iter()
        .map(|x| {
            let method = x.method.as_ref().and_then(|code| cfg.payment_methods.iter().find(|m| &m.code == code));
            let bank = method.map(|m| (x.bank.clone().unwrap_or_else(|| m.bank_account.clone()), x.amount.abs()));
            let c = Clearing {
                date: run.date,
                doc_type: run.doc_type.clone(),
                currency: x.currency.clone(),
                account: x.account.clone(),
                partner: x.partner.clone(),
                items: x.items.iter().map(|i| i.0.clone()).collect(),
                bank,
                mode: ClearingMode::Full,
                user_group: run.user_group.clone(),
                reason: None,
                text: format!("Payment run {}", run.date),
                reference: None,
                assignment: None,
                discount_override: x.items.clone(),
                payment_run: true,
            };
            let cheque = method.is_some_and(|m| cfg.banking.controls(&m.code).is_some_and(|c| c.cheque)) && x.amount > Decimal::ZERO;
            if cheque {
                // The cheque is written for the amount after the payment-time withholding (TAX-162).
                Request::Cheque(crate::cheques::ChequeRequest::Pay { clearing: c, lot: None, number: None, withholding: !x.withholding.is_zero() })
            } else if !x.withholding.is_zero() {
                // The payment deducts the partner's payment-time withholding (TAX-141, TAX-162).
                Request::Tax(crate::tax::TaxRequest::Payment(Box::new(crate::tax::TaxPayment {
                    clearing: c,
                    charges: vec![],
                    withholding: true,
                    wht_base: None,
                    customer_wht: vec![],
                })))
            } else {
                Request::Clearing(c)
            }
        })
        .collect()
}

/// A change to a proposal before it is paid (APAR-116).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProposalEdit {
    /// Do not pay this item now.
    RemoveItem(ItemRef),
    /// Do not pay it and block it for payment (a change document is returned to post).
    Block(ItemRef),
    /// Pay the partner's payments with another method of the run.
    ChangeMethod { account: String, partner: Option<String>, method: String },
    /// Pay the partner's payments from another ranked house bank.
    ChangeBank { account: String, partner: Option<String>, bank: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditLog {
    pub user: String,
    pub date: Date,
    pub edit: ProposalEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedProposal {
    pub proposal: Proposal,
    pub log: Vec<EditLog>,
    /// Payment blocks to post (change documents).
    pub blocks: Vec<Request>,
}

/// Apply edits to a proposal, then check it again against the current state: every item
/// still open, unblocked and in one payment only, amounts re-computed, the method in the run,
/// of the right direction and fitting, the bank ranked for it with money available.
/// Available amounts are the configuration's; a run made with `RunOptions` is edited with
/// `edit_proposal_with`.
pub fn edit_proposal(cfg: &Config, st: &State, run: &PaymentRun, p: &Proposal, edits: &[ProposalEdit], user: &str) -> R<EditedProposal> {
    edit_proposal_with(cfg, st, run, &RunOptions::default(), p, edits, user)
}

/// `edit_proposal` for a proposal made by `proposal_with`: re-validated against the same
/// available amounts (the run's override the configuration's, issue #161).
pub fn edit_proposal_with(
    cfg: &Config,
    st: &State,
    run: &PaymentRun,
    opt: &RunOptions,
    p: &Proposal,
    edits: &[ProposalEdit],
    user: &str,
) -> R<EditedProposal> {
    let inv = Rejection::ProposalInvalid;
    let mut prop = p.clone();
    let mut log = Vec::with_capacity(edits.len());
    let mut blocks = Vec::new();
    let mine = |x: &ProposedPayment, a: &str, pa: &Option<String>| x.account == a && &x.partner == pa;
    for e in edits {
        match e {
            ProposalEdit::RemoveItem(it) | ProposalEdit::Block(it) => {
                let x = prop
                    .payments
                    .iter_mut()
                    .find(|x| x.items.iter().any(|i| &i.0 == it))
                    .ok_or_else(|| inv(format!("item {}/{} is not in the proposal", it.document, it.line)))?;
                x.items.retain(|i| &i.0 != it);
                if let ProposalEdit::Block(_) = e {
                    let lost = terms::item_due(cfg, st, it)?.discount1.is_some_and(|(d, p)| p > Decimal::ZERO && d >= run.date);
                    prop.exceptions.push(PaymentException {
                        account: x.account.clone(),
                        partner: x.partner.clone(),
                        items: vec![it.clone()],
                        reason: ExceptionReason::Blocked { discount_lost: lost },
                    });
                    blocks.push(Request::ChangeItem(ChangeItem {
                        date: run.date,
                        item: it.clone(),
                        release: vec![],
                        block: vec![BlockReason::Manual],
                        baseline: None,
                        user: user.to_string(),
                    }));
                }
            }
            ProposalEdit::ChangeMethod { account, partner, method } => {
                if !run.methods.contains(method) {
                    return Err(inv(format!("method {method} is not in the run")));
                }
                let mut n = 0;
                for x in prop.payments.iter_mut().filter(|x| mine(x, account, partner)) {
                    x.method = Some(method.clone());
                    x.bank = None;
                    n += 1;
                }
                if n == 0 {
                    return Err(inv(format!("no payment for {account} {partner:?}")));
                }
            }
            ProposalEdit::ChangeBank { account, partner, bank } => {
                let mut n = 0;
                for x in prop.payments.iter_mut().filter(|x| mine(x, account, partner)) {
                    x.bank = Some(bank.clone());
                    n += 1;
                }
                if n == 0 {
                    return Err(inv(format!("no payment for {account} {partner:?}")));
                }
            }
        }
        log.push(EditLog { user: user.to_string(), date: run.date, edit: e.clone() });
    }
    prop.payments.retain(|x| !x.items.is_empty());
    let mut seen = std::collections::BTreeSet::new();
    let mut avail = cfg.banking.available.clone();
    avail.extend(opt.available.clone());
    for x in &mut prop.payments {
        let dp = crate::engine::decimals(cfg, &x.currency)?;
        let (mut sum, mut disc) = (Decimal::ZERO, Decimal::ZERO);
        let mut fixed = false;
        for (it, pct) in &x.items {
            if !seen.insert(it.clone()) {
                return Err(inv(format!("item {}/{} is in two payments", it.document, it.line)));
            }
            if !st.open.contains(it) {
                return Err(match st.cleared.get(it) {
                    Some((by, _)) => Rejection::ItemCleared { item: it.clone(), by: by.clone() },
                    None => Rejection::ItemNotOpen(it.clone()),
                });
            }
            if !st.blocks_of(it).is_empty() {
                return Err(Rejection::PaymentBlocked(it.clone()));
            }
            let (d, l) = terms::item_line(st, it)?;
            // Branch items are paid by their head office, as the proposal groups them (issue #160).
            let managing = l.partner.as_deref().map(|p| crate::partners::managing_partner(cfg, p));
            if l.account != x.account || managing != x.partner || d.currency != x.currency {
                return Err(Rejection::ItemMismatch { item: it.clone(), reason: "other account, partner or currency" });
            }
            fixed |= l.payment_method.is_some() && l.payment_method == x.method;
            sum += l.doc;
            disc += cash_discount(cfg, st, it, l, l.doc, *pct, dp)?;
        }
        x.amount = -(sum - disc);
        x.discount = disc;
        x.withholding = if x.amount > Decimal::ZERO && cfg.accounts.get(&x.account).is_some_and(|a| a.kind == AccountKind::Vendor) {
            payment_withholding(cfg, st, run.date, &x.items)?
        } else {
            Decimal::ZERO
        };
        if x.amount.is_zero() {
            x.method = None;
            x.bank = None;
            x.value_date = None;
            continue;
        }
        let incoming = x.amount < Decimal::ZERO;
        let code = x.method.clone().ok_or_else(|| inv(format!("payment of {} {:?} has no method", x.account, x.partner)))?;
        if !run.methods.contains(&code) {
            return Err(inv(format!("method {code} is not in the run")));
        }
        let m = cfg.payment_methods.iter().find(|m| m.code == code).ok_or_else(|| inv(format!("unknown method {code}")))?;
        if is_incoming(cfg, &code) != incoming {
            return Err(inv(format!("method {code} goes the other way")));
        }
        // The recipient (alternative payee, else the partner) and a one-time document's own
        // bank, as in the proposal (issue #161).
        let recipient = x.payee.clone().or_else(|| x.partner.clone());
        let allowed = recipient.as_deref().and_then(|p| cfg.banking.partner(p)).map(|p| p.methods.clone()).unwrap_or_default();
        if !allowed.is_empty() && !allowed.contains(&code) {
            return Err(inv(format!("method {code} not allowed for the partner")));
        }
        let bank_known = x.one_time.as_ref().is_some_and(|o| o.bank_account.is_some());
        if method_check_with(cfg, m, &x.currency, recipient.as_deref(), x.amount.abs(), fixed, bank_known).is_err() {
            return Err(inv(format!("method {code} does not fit the payment of {} {:?}", x.account, x.partner)));
        }
        let banks = house_banks(cfg, m, &x.currency);
        let hb = match &x.bank {
            Some(b) => banks.iter().find(|h| &h.account == b).ok_or_else(|| inv(format!("bank {b} is not ranked for {code}")))?,
            None => banks
                .iter()
                .find(|b| incoming || avail.get(&b.account).is_none_or(|a| *a >= x.amount))
                .ok_or_else(|| inv(format!("no bank has {} available", x.amount)))?,
        };
        if !incoming {
            if let Some(a) = avail.get_mut(&hb.account) {
                if *a < x.amount {
                    return Err(inv(format!("bank {} has only {a} available", hb.account)));
                }
                *a -= x.amount;
            }
        }
        x.bank = Some(hb.account.clone());
        x.value_date = Some(run.date.add_days(hb.value_days));
    }
    Ok(EditedProposal { proposal: prop, log, blocks })
}

/// One item on a payment advice: gross, discount and net as the partner sees them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdviceItem {
    pub item: ItemRef,
    pub date: Date,
    pub reference: Option<String>,
    pub gross: Decimal,
    pub discount: Decimal,
    pub net: Decimal,
}

/// One payment order for the bank (format-neutral payment medium, APAR-130).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentRecord {
    pub method: String,
    pub incoming: bool,
    pub house_bank: String,
    pub value_date: Date,
    pub currency: String,
    /// Always positive; `incoming` gives the direction.
    pub amount: Decimal,
    pub account: String,
    pub partner: Option<String>,
    pub name: Option<String>,
    pub partner_bank: Option<String>,
    /// Alternative payee the money goes to (name and bank are the payee's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    pub address: Option<String>,
    pub mandate: Option<String>,
    pub charges: Option<String>,
    /// Payment document, once posted.
    pub document: Option<String>,
    pub cheque: Option<String>,
    pub items: Vec<AdviceItem>,
    /// The items go on a separate payment advice note.
    pub separate_advice: bool,
}

/// Produce bank records only for a fully posted run. Unlike the preview call,
/// an empty document slice cannot stand in for missing payments.
pub fn posted_payment_medium(cfg: &Config, st: &State, run: &PaymentRun, p: &Proposal, posted: &[Document]) -> R<Vec<PaymentRecord>> {
    if posted.is_empty() && !p.payments.is_empty() {
        return Err(Rejection::ProposalInvalid("missing payment postings".into()));
    }
    payment_medium(cfg, st, run, p, posted)
}

/// A bank instruction must represent the live posting and its actual signed
/// bank movement, including withholding. Match items even for equal amounts.
fn check_posted(cfg: &Config, st: &State, run: &PaymentRun, p: &Proposal, posted: &[Document]) -> R<()> {
    if posted.len() != p.payments.len() {
        return Err(Rejection::ProposalInvalid("posted payment count differs from the proposal".into()));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (x, d) in p.payments.iter().zip(posted) {
        let invalid = || Rejection::ProposalInvalid(format!("payment {} does not match its posting", d.number));
        if !seen.insert(&d.number) || st.documents.get(&d.number) != Some(d) || st.reversed.contains(&d.number) {
            return Err(invalid());
        }
        if d.company != cfg.company || d.currency != x.currency || d.date != run.date || d.doc_type != run.doc_type {
            return Err(invalid());
        }
        let mut remaining: std::collections::BTreeSet<_> = d.clears.iter().filter(|it| it.document != d.number).collect();
        if remaining.is_empty() || remaining.len() != x.items.len() {
            return Err(invalid());
        }
        let mut primary = false;
        let mut gross = Decimal::ZERO;
        let mut discount = Decimal::ZERO;
        let dp = crate::engine::decimals(cfg, &x.currency)?;
        for (it, pct) in &x.items {
            if !remaining.remove(it) || st.cleared.get(it).is_none_or(|(by, _)| by != &d.number) {
                return Err(invalid());
            }
            let (source, l) = terms::item_line(st, it)?;
            if source.company != cfg.company || source.currency != x.currency {
                return Err(invalid());
            }
            gross += l.doc;
            discount += cash_discount(cfg, st, it, l, l.doc, *pct, dp)?;
            // A netted customer's item contributes to the total. Only the primary
            // partner's items identify the recipient, including one-time bank details.
            if l.account != x.account {
                if !crate::partners::clears_with(cfg, &x.account, x.partner.as_deref(), l) {
                    return Err(invalid());
                }
                continue;
            }
            primary = true;
            let partner = l.partner.as_deref().map(|p| crate::partners::managing_partner(cfg, p));
            let payee = crate::partners::payee_for(cfg, st, it)?.filter(|p| Some(p) != l.partner.as_ref() && Some(p) != partner.as_ref());
            if partner != x.partner || payee != x.payee || crate::partners::one_time_of(st, it) != x.one_time {
                return Err(invalid());
            }
        }
        if !primary || discount != x.discount || discount - gross != x.amount {
            return Err(invalid());
        }
        let mut bank_lines = d.lines.iter().filter(|l| l.role == LineRole::Payment);
        let Some(method) = &x.method else {
            if !x.amount.is_zero() || bank_lines.next().is_some() {
                return Err(invalid());
            }
            continue;
        };
        let bank = cfg.payment_methods.iter().find(|m| m.code == *method).ok_or_else(invalid)?;
        if !run.methods.contains(method) || is_incoming(cfg, method) != (x.amount < Decimal::ZERO) {
            return Err(invalid());
        }
        let account = x.bank.as_ref().unwrap_or(&bank.bank_account);
        let line = bank_lines.next().ok_or_else(invalid)?;
        if bank_lines.next().is_some() || &line.account != account || d.line_currency(line) != x.currency || line.doc != -x.paid() {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Payment medium records of a proposal; `posted` are the documents of `payment_requests`
/// in the same order (may be empty for a preview). Zero payments carry no money: no record.
pub fn payment_medium(cfg: &Config, st: &State, run: &PaymentRun, p: &Proposal, posted: &[Document]) -> R<Vec<PaymentRecord>> {
    if !posted.is_empty() {
        check_posted(cfg, st, run, p, posted)?;
    }
    let mut out = Vec::new();
    for (i, x) in p.payments.iter().enumerate() {
        let Some(code) = &x.method else { continue };
        let m = cfg.payment_methods.iter().find(|m| &m.code == code).ok_or_else(|| Rejection::ProposalInvalid(format!("unknown method {code}")))?;
        let incoming = x.amount < Decimal::ZERO;
        let f = if incoming { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
        let dp = crate::engine::decimals(cfg, &x.currency)?;
        let mut items = Vec::with_capacity(x.items.len());
        for (it, pct) in &x.items {
            let (d, l) = terms::item_line(st, it)?;
            let disc = cash_discount(cfg, st, it, l, l.doc, *pct, dp)?;
            items.push(AdviceItem {
                item: it.clone(),
                date: d.date,
                reference: d.reference.clone(),
                gross: f * l.doc,
                discount: f * disc,
                net: f * (l.doc - disc),
            });
        }
        let house_bank = x.bank.clone().unwrap_or_else(|| m.bank_account.clone());
        let charges = house_banks(cfg, m, &x.currency).into_iter().find(|h| h.account == house_bank).and_then(|h| h.charges);
        // The money goes to the payee when there is one (APAR-127).
        let to = x.payee.as_deref().or(x.partner.as_deref());
        let pm = to.and_then(|q| cfg.partners.get(q));
        let pp = to.and_then(|q| cfg.banking.partner(q));
        let c = cfg.banking.controls(code);
        let document = posted.get(i).map(|d| d.number.clone());
        let cheque = document.as_ref().and_then(|d| st.register.by_payment.get(d)).map(|k| k.number.clone());
        let separate_advice = c.is_some_and(|c| c.advice_always) || items.len() > c.and_then(|c| c.items_per_form).unwrap_or(10);
        out.push(PaymentRecord {
            method: code.clone(),
            incoming,
            house_bank,
            value_date: x.value_date.unwrap_or(run.date),
            currency: x.currency.clone(),
            amount: x.paid().abs(),
            account: x.account.clone(),
            partner: x.partner.clone(),
            // A one-time document carries its own name, address and bank (APAR-128).
            name: x.one_time.as_ref().map(|o| o.name.clone()).or_else(|| pm.map(|q| q.name.clone())),
            partner_bank: x.one_time.as_ref().map_or_else(|| pm.and_then(|q| q.bank_account.clone()), |o| o.bank_account.clone()),
            address: x.one_time.as_ref().map(|o| o.address.clone()).or_else(|| pp.and_then(|q| q.address.clone())),
            payee: x.payee.clone(),
            mandate: pp.and_then(|q| q.mandate.clone()),
            charges,
            document,
            cheque,
            items,
            separate_advice,
        });
    }
    Ok(out)
}

/// The records that need a separate payment advice note.
pub fn advice_notes(records: &[PaymentRecord]) -> Vec<&PaymentRecord> {
    records.iter().filter(|r| r.separate_advice).collect()
}

/// Automatic release (RB2): a quantity block goes when the goods have now arrived (nothing
/// is invoiced beyond what was received for the order). Price blocks need the current order
/// price, which the kernel does not hold yet, so they stay; manual blocks never go by
/// themselves (RB1, RB3). `shift_baseline` moves the baseline to the release date (RB6).
pub fn auto_release(st: &State, date: Date, shift_baseline: bool) -> R<Vec<Request>> {
    let mut out = Vec::new();
    for (it, blocks) in &st.blocks {
        if !st.open.contains(it) || !blocks.contains(&BlockReason::Quantity) {
            continue;
        }
        let (_, l) = terms::item_line(st, it)?;
        let Some(po) = &l.po else { continue };
        let covered = st.open_receipts.get(po).is_none_or(|o| o.quantity >= Decimal::ZERO);
        if covered {
            out.push(Request::ChangeItem(ChangeItem {
                date,
                item: it.clone(),
                release: vec![BlockReason::Quantity],
                block: vec![],
                baseline: (shift_baseline && blocks.len() == 1).then_some(date),
                user: "auto-release".to_string(),
            }));
        }
    }
    Ok(out)
}

/// Which line field groups items for automatic clearing (AC1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Criterion {
    Assignment,
    Reference,
    PurchaseOrder,
    InvoiceRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoClearRule {
    pub from_account: String,
    pub to_account: String,
    pub criteria: Vec<Criterion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoClear {
    pub doc_type: String,
    /// Clearing date; default: the latest posting date in the group (AC4).
    #[serde(default)]
    pub date: Option<Date>,
    /// Also propose groups that do not net to zero (cleared within tolerance, AC3).
    #[serde(default)]
    pub with_tolerance: bool,
    pub rules: Vec<AutoClearRule>,
}

/// Automatic clearing: groups of open items per account, partner, currency and the rule's
/// criteria that net to zero become clearings without payment (AC1-AC4). Accounts with open
/// items but no rule are returned as skipped.
pub fn auto_clear(st: &State, a: &AutoClear) -> R<(Vec<Request>, Vec<String>)> {
    type Key = (String, Option<String>, String, Vec<String>);
    let mut groups: BTreeMap<Key, Vec<(ItemRef, Decimal, Date)>> = BTreeMap::new();
    let mut skipped = std::collections::BTreeSet::new();
    for it in &st.open {
        let (d, l) = terms::item_line(st, it)?;
        if l.noted.is_some() {
            continue; // noted items are settled by their own transactions
        }
        let Some(rule) = a.rules.iter().find(|r| r.from_account <= l.account && l.account <= r.to_account) else {
            skipped.insert(l.account.clone());
            continue;
        };
        let values = rule
            .criteria
            .iter()
            .map(|c| match c {
                Criterion::Assignment => l.assignment.clone().unwrap_or_default(),
                Criterion::Reference => d.reference.clone().unwrap_or_default(),
                Criterion::PurchaseOrder => l.po.clone().unwrap_or_default(),
                Criterion::InvoiceRef => {
                    l.invoice_ref.as_ref().map_or_else(|| format!("{}/{}", it.document, it.line), |r| format!("{}/{}", r.document, r.line))
                }
            })
            .collect();
        groups.entry((l.account.clone(), l.partner.clone(), d.currency.clone(), values)).or_default().push((it.clone(), l.doc, d.date));
    }
    let mut out = Vec::new();
    for ((account, partner, currency, _), items) in groups {
        let sum: Decimal = items.iter().map(|x| x.1).sum();
        let nonzero = items.iter().filter(|x| !x.1.is_zero()).count();
        if items.len() < 2 || (!sum.is_zero() && !(a.with_tolerance && nonzero > 1)) {
            continue;
        }
        let latest = items.iter().map(|x| x.2).max().unwrap_or_default();
        out.push(Request::Clearing(Clearing {
            date: a.date.unwrap_or(latest),
            doc_type: a.doc_type.clone(),
            currency,
            account,
            partner,
            // No cash discount is taken by an automatic offset.
            discount_override: items.iter().map(|x| (x.0.clone(), Decimal::ZERO)).collect(),
            payment_run: false,
            items: items.into_iter().map(|x| x.0).collect(),
            bank: None,
            mode: ClearingMode::Full,
            user_group: None,
            reason: None,
            text: "Automatic clearing".to_string(),
            reference: None,
            assignment: None,
        }));
    }
    Ok((out, skipped.into_iter().collect()))
}
