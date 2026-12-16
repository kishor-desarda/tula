//! Bank statement interpretation (BS1-BS8, APAR-139, 147-155). Pure: returns, per statement
//! line, the bank posting (area 1: bank -> bank clearing account) and, when the partner side
//! can be found, the clearing (area 2: bank clearing account -> customer/vendor). The caller
//! executes them. Outgoing cheques, our payment documents and assignments on a clearing
//! account are cleared directly by the bank posting (bank -> clearing account item). Also:
//! payment advices, lockbox files, post-processing of lines, dunning blocks for customers
//! whose money is on the statement, and the bank reconciliation statement.

use crate::engine::post;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementLine {
    /// Bank transaction code (without sign).
    pub code: String,
    /// Positive = money in, negative = money out (what the bank account moved).
    pub amount: Decimal,
    #[serde(default)]
    pub note: String,
    /// Payer's / payee's bank account (number/IFSC).
    #[serde(default)]
    pub partner_bank: Option<String>,
    /// Charges the bank took inside this line (positive): `amount` is the payment net of
    /// them (APAR-150).
    #[serde(default)]
    pub charges: Decimal,
    /// The amount in the currency the partner paid, when it is not the statement's (APAR-151).
    #[serde(default)]
    pub original: Option<(String, Decimal)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statement {
    /// Statement id (bank + number), used as assignment to pair the bank clearing lines.
    pub id: String,
    /// Bank G/L account.
    pub bank_account: String,
    pub currency: String,
    pub date: Date,
    pub opening: Decimal,
    pub closing: Decimal,
    pub lines: Vec<StatementLine>,
    #[serde(default)]
    pub user_group: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Match {
    /// Our document number in the note.
    Document,
    /// A partner reference (their invoice number) in the note.
    Reference,
    /// Partner by bank account, item by exact amount.
    PartnerAmount,
    /// Partner known but nothing clearable: payment on account (BS7).
    OnAccount,
    /// Nothing found: only the bank side is posted; the line waits for a person.
    None,
    /// Our outgoing cheque cashed (APAR-139).
    Cheque,
    /// Our payment document's clearing-account line (APAR-147).
    Payment,
    /// Items of the clearing account by assignment (APAR-148).
    Assignment,
    /// A returned payment: the partner is debited again (APAR-154).
    Returned,
    /// A payment advice in the note (APAR-149).
    Advice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interpreted {
    pub line: usize,
    pub bank_posting: Request,
    pub clearing: Option<Request>,
    pub matched: Match,
}

/// Remittance advice: which items a payment settles and what the partner deducted
/// (APAR-100). Kept by the caller like a statement; consumed by `advice_clearing`, statement
/// interpretation and lockbox files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentAdvice {
    pub id: String,
    pub account: String,
    pub partner: String,
    pub currency: String,
    pub lines: Vec<AdviceLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdviceLine {
    /// Our document number.
    #[serde(default)]
    pub document: Option<String>,
    /// The partner's reference (our invoice reference as they know it).
    #[serde(default)]
    pub reference: Option<String>,
    /// Amount paid for this document.
    #[serde(default)]
    pub amount: Decimal,
    /// Amount deducted, with its reason.
    #[serde(default)]
    pub deduction: Decimal,
    #[serde(default)]
    pub reason: Option<String>,
}

/// An open item with its account and partner.
type Candidate = (ItemRef, String, Option<String>);

fn rule_key(l: &StatementLine) -> String {
    format!("{}{}", l.code, if l.amount < Decimal::ZERO { "-" } else { "+" })
}

fn tokens(note: &str) -> Vec<&str> {
    note.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect()
}

/// Words of a note, keeping '-', '/', '_' inside (assignments such as "DEP-7").
fn words(note: &str) -> Vec<&str> {
    note.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '/' | '_'))).filter(|t| !t.is_empty()).collect()
}

/// Open items of one document on customer/vendor accounts, grouped as one clearing.
fn doc_items(cfg: &Config, st: &State, doc: &str, kind: AccountKind, used: &BTreeSet<ItemRef>) -> Vec<Candidate> {
    let Some(d) = st.documents.get(doc) else { return vec![] };
    d.lines
        .iter()
        .filter(|l| l.open_item && cfg.accounts.get(&l.account).is_some_and(|a| a.kind == kind))
        .map(|l| (ItemRef { document: d.number.clone(), line: l.no }, l.account.clone(), l.partner.clone()))
        .filter(|(r, _, _)| st.open.contains(r) && !used.contains(r))
        .collect()
}

/// Account that takes bank charges: the account of the configured charges reason.
fn charges_account(cfg: &Config, line: usize) -> R<(String, String)> {
    let code = cfg.banking.charges_reason.clone().ok_or(Rejection::BankLine { line, reason: "no charges reason configured" })?;
    let r = cfg.difference_reasons.get(&code).ok_or_else(|| Rejection::UnknownReason(code.clone()))?;
    let acc = r.account.clone().ok_or(Rejection::BankLine { line, reason: "charges reason without account" })?;
    Ok((code, acc))
}

pub fn interpret(cfg: &Config, st: &State, s: &Statement, previous_closing: Option<Decimal>) -> R<Vec<Interpreted>> {
    interpret_with(cfg, st, s, previous_closing, &[])
}

/// Items of the clearing account found by the rule's own-payment algorithms.
fn own_items(st: &State, rule: &BankRule, l: &StatementLine, currency: &str, used: &BTreeSet<ItemRef>) -> Vec<ItemRef> {
    let acc = rule.clearing_account.as_str();
    let open_on = |r: &ItemRef| -> bool {
        !used.contains(r)
            && st.open.contains(r)
            && st.documents.get(&r.document).is_some_and(|d| d.currency == currency && d.lines.iter().any(|x| x.no == r.line && x.account == acc))
    };
    match rule.interpretation {
        Interpretation::ChequeNumber => {
            for t in tokens(&l.note) {
                let found: Vec<ItemRef> = st
                    .register
                    .by_number(t)
                    .into_iter()
                    .filter_map(|c| crate::cheques::payment_line(st, c.payment.as_deref()?))
                    .filter(|r| open_on(r))
                    .collect();
                if found.len() == 1 {
                    return found;
                }
            }
            vec![]
        }
        Interpretation::PaymentDocument => {
            for t in tokens(&l.note) {
                let Some(d) = st.documents.get(t) else { continue };
                let found: Vec<ItemRef> = d.lines.iter().map(|x| ItemRef { document: d.number.clone(), line: x.no }).filter(|r| open_on(r)).collect();
                if !found.is_empty() {
                    return found;
                }
            }
            vec![]
        }
        Interpretation::Assignment => {
            let Some(set) = st.open_by_account.get(&(acc.to_string(), currency.to_string())) else { return vec![] };
            for w in words(&l.note) {
                let found: Vec<ItemRef> = set
                    .iter()
                    .filter(|r| !used.contains(*r))
                    .filter(|r| crate::terms::item_line(st, r).is_ok_and(|(_, x)| x.assignment.as_deref() == Some(w)))
                    .cloned()
                    .collect();
                if !found.is_empty() {
                    return found;
                }
            }
            vec![]
        }
        _ => vec![],
    }
}

/// The payment a returned line takes back: our document number or a deposited cheque number
/// in the note. Partner line and the first item it had cleared on that account.
fn returned(cfg: &Config, st: &State, l: &StatementLine) -> Option<(Line, Option<ItemRef>)> {
    let partner_line = |d: &Document| -> Option<Line> {
        d.lines.iter().find(|x| x.partner.is_some() && cfg.accounts.get(&x.account).is_some_and(|a| a.kind != AccountKind::Gl)).cloned()
    };
    for t in tokens(&l.note) {
        let doc = match st.documents.get(t) {
            Some(d) => Some(d),
            None => st.register.received.get(t).and_then(|v| v.last()).and_then(|n| st.documents.get(n)),
        };
        let Some(d) = doc.filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number)) else { continue };
        let Some(p) = partner_line(d) else { continue };
        let inv =
            d.clears.iter().find(|r| r.document != d.number && crate::terms::item_line(st, r).is_ok_and(|(_, x)| x.account == p.account)).cloned();
        return Some((p, inv));
    }
    None
}

pub fn interpret_with(cfg: &Config, st: &State, s: &Statement, previous_closing: Option<Decimal>, advices: &[PaymentAdvice]) -> R<Vec<Interpreted>> {
    // BS8: the statement must follow the previous one and add up.
    if let Some(p) = previous_closing {
        if p != s.opening {
            return Err(Rejection::StatementMismatch { expected: p, got: s.opening });
        }
    }
    let total = s.opening + s.lines.iter().map(|l| l.amount).sum::<Decimal>();
    if total != s.closing {
        return Err(Rejection::StatementMismatch { expected: s.closing, got: total });
    }
    // BS1: every code must be mapped, else nothing is posted.
    let unmapped: BTreeSet<String> = s.lines.iter().map(rule_key).filter(|k| !cfg.bank_rules.contains_key(k)).collect();
    if !unmapped.is_empty() {
        return Err(Rejection::UnmappedBankCodes(unmapped.into_iter().collect()));
    }
    let mut used = BTreeSet::new();
    let mut out = Vec::with_capacity(s.lines.len());
    for (i, l) in s.lines.iter().enumerate() {
        let n = i + 1;
        let rule = cfg.bank_rules.get(&rule_key(l)).ok_or_else(|| Rejection::UnmappedBankCodes(vec![rule_key(l)]))?;
        if l.amount.is_zero() {
            return Err(Rejection::ZeroAmount { line: n });
        }
        if l.charges < Decimal::ZERO {
            return Err(Rejection::BankLine { line: n, reason: "charges are given as a positive amount" });
        }
        // What the partner paid or was paid, before the bank's charges.
        let gross = l.amount + l.charges;
        if gross.is_zero() {
            return Err(Rejection::BankLine { line: n, reason: "nothing left after charges" });
        }
        let charges = if l.charges.is_zero() { None } else { Some(charges_account(cfg, n)?) };
        // Partner side in the currency paid (APAR-151): posted in that currency at the rate
        // the bank applied, so the bank account moves exactly the statement amount.
        let foreign = l.original.as_ref().filter(|(c, _)| *c != s.currency);
        if foreign.is_some() && charges.is_some() {
            return Err(Rejection::BankLine { line: n, reason: "charges and a foreign amount on one line" });
        }
        let (ccur, camt) = match foreign {
            Some((c, a)) if !a.is_zero() => (c.clone(), if gross > Decimal::ZERO { a.abs() } else { -a.abs() }),
            Some(_) => return Err(Rejection::BankLine { line: n, reason: "foreign amount is zero" }),
            None => (s.currency.clone(), gross),
        };
        let assignment = format!("{}/{}", s.id, n);
        let text = format!("Bank statement {} line {}", s.id, n);
        let jl = |account: &str, amount: Decimal| JournalLine {
            account: account.to_string(),
            amount,
            assignment: Some(assignment.clone()),
            text: Some(l.note.clone()).filter(|t| !t.is_empty()),
            ..Default::default()
        };
        let journal = |currency: &str, lines: Vec<JournalLine>, rate: Option<Decimal>| {
            Request::Journal(Journal {
                doc_type: rule.doc_type.clone(),
                date: s.date,
                currency: currency.to_string(),
                text: text.clone(),
                lines,
                import: false,
                reference: None,
                special_period: None,
                translation_date: None,
                rate,
                number: None,
            })
        };
        let bank_posting = if foreign.is_some() {
            let rate = crate::engine::div(l.amount.abs(), camt.abs())?.round_dp(9);
            journal(&ccur, vec![jl(&s.bank_account, camt), jl(&rule.clearing_account, -camt)], Some(rate))
        } else {
            let mut lines = vec![jl(&s.bank_account, l.amount)];
            if let Some((_, acc)) = &charges {
                lines.push(jl(acc, l.charges));
            }
            lines.push(jl(&rule.clearing_account, -gross));
            journal(&s.currency, lines, None)
        };

        // Own payments and clearing-account items: the bank posting clears them (bank ->
        // clearing account item); charges go to the charges reason's account.
        if matches!(rule.interpretation, Interpretation::ChequeNumber | Interpretation::PaymentDocument | Interpretation::Assignment) {
            let items = own_items(st, rule, l, &ccur, &used);
            if !items.is_empty() {
                let clr = Clearing {
                    date: s.date,
                    doc_type: rule.doc_type.clone(),
                    currency: ccur.clone(),
                    account: rule.clearing_account.clone(),
                    partner: None,
                    items: items.clone(),
                    bank: Some((s.bank_account.clone(), if foreign.is_some() { camt.abs() } else { l.amount.abs() })),
                    mode: ClearingMode::Full,
                    user_group: s.user_group.clone(),
                    reason: charges.as_ref().map(|c| c.0.clone()),
                    text: text.clone(),
                    reference: None,
                    assignment: Some(assignment.clone()),
                    discount_override: vec![],
                    payment_run: false,
                };
                // A foreign amount moves the bank account at the bank's rate, as the journal
                // above does, so the bank account matches the statement (issue #159); the
                // difference to the items' book value is realised by the clearing.
                let req = if foreign.is_some() {
                    let rate = crate::engine::div(l.amount.abs(), camt.abs())?.round_dp(9);
                    Request::Items(crate::items::ItemRequest::ClearingEx(crate::settle::ClearingEx {
                        clearing: clr,
                        extra: crate::settle::ClearingExtra { rate: Some(rate), ..Default::default() },
                    }))
                } else {
                    Request::Clearing(clr)
                };
                if post(cfg, st, &req).is_ok() {
                    used.extend(items);
                    let matched = match rule.interpretation {
                        Interpretation::ChequeNumber => Match::Cheque,
                        Interpretation::PaymentDocument => Match::Payment,
                        _ => Match::Assignment,
                    };
                    out.push(Interpreted { line: n, bank_posting: req, clearing: None, matched });
                    continue;
                }
            }
            out.push(Interpreted { line: n, bank_posting, clearing: None, matched: Match::None });
            continue;
        }

        // Returned payment: the partner owes (or is owed) the amount again, due as the item it
        // had paid; the bank's charges go to the partner or stay with us (APAR-154).
        if rule.interpretation == Interpretation::Return {
            if let (Some((p, inv)), None) = (returned(cfg, st, l), foreign) {
                let (terms, baseline) = match inv.as_ref().map(|r| (r, crate::terms::item_line(st, r))) {
                    Some((r, Ok((d, x)))) => (x.terms.clone(), st.baselines.get(r).copied().or(x.baseline).or(Some(d.date))),
                    _ => (None, None),
                };
                let mut pl = JournalLine { partner: p.partner.clone(), invoice_ref: inv.clone(), terms, baseline, ..jl(&p.account, -gross) };
                pl.text = Some(format!("Returned: {}", l.note));
                let mut lines = vec![jl(&s.bank_account, l.amount), pl];
                if let Some((_, acc)) = &charges {
                    if cfg.banking.return_charges_to_partner {
                        lines.push(JournalLine { partner: p.partner.clone(), ..jl(&p.account, l.charges) });
                    } else {
                        lines.push(jl(acc, l.charges));
                    }
                }
                out.push(Interpreted { line: n, bank_posting: journal(&s.currency, lines, None), clearing: None, matched: Match::Returned });
                continue;
            }
            out.push(Interpreted { line: n, bank_posting, clearing: None, matched: Match::None });
            continue;
        }

        let incoming = gross > Decimal::ZERO;
        let clearing_of = |items: Vec<ItemRef>, account: String, partner: Option<String>, mode: ClearingMode| {
            Request::Clearing(Clearing {
                date: s.date,
                doc_type: rule.doc_type.clone(),
                currency: ccur.clone(),
                account,
                partner,
                items,
                bank: Some((rule.clearing_account.clone(), camt.abs())),
                mode,
                user_group: s.user_group.clone(),
                reason: None,
                text: text.clone(),
                reference: None,
                assignment: Some(assignment.clone()),
                discount_override: vec![],
                payment_run: false,
            })
        };
        // A payment advice named in the note settles its items, deductions included.
        if rule.interpretation == Interpretation::Standard {
            if let Some(a) = advices.iter().find(|a| !a.id.is_empty() && l.note.contains(a.id.as_str()) && a.currency == ccur) {
                let req = advice_clearing(
                    cfg,
                    st,
                    a,
                    s.date,
                    &rule.doc_type,
                    (rule.clearing_account.clone(), camt.abs()),
                    s.user_group.clone(),
                    Some(assignment.clone()),
                );
                let (clearing, matched) = match req {
                    Ok(r) if post(cfg, st, &r).is_ok() => {
                        if let Request::Clearing(c) = &r {
                            used.extend(c.items.iter().cloned());
                        }
                        (Some(r), Match::Advice)
                    }
                    _ => (Some(clearing_of(vec![], a.account.clone(), Some(a.partner.clone()), ClearingMode::OnAccount)), Match::OnAccount),
                };
                out.push(Interpreted { line: n, bank_posting, clearing, matched });
                continue;
            }
        }
        // Money in: customers first; money out: vendors first (BS6).
        let kinds = if incoming { [AccountKind::Customer, AccountKind::Vendor] } else { [AccountKind::Vendor, AccountKind::Customer] };
        let mut found: Option<(Vec<Candidate>, Match)> = None;
        if rule.interpretation == Interpretation::Standard {
            let tokens = tokens(&l.note);
            'outer: for kind in kinds {
                // Our document numbers first (a number that is not one of ours, such as a PIN
                // code, simply matches nothing), then the partners' references (BS5).
                for t in &tokens {
                    let items = doc_items(cfg, st, t, kind, &used);
                    if !items.is_empty() {
                        found = Some((items, Match::Document));
                        break 'outer;
                    }
                }
                for t in &tokens {
                    let docs: Vec<&String> = st.documents.values().filter(|d| d.reference.as_deref() == Some(*t)).map(|d| &d.number).collect();
                    let items: Vec<_> = docs.into_iter().flat_map(|d| doc_items(cfg, st, d, kind, &used)).collect();
                    if !items.is_empty() {
                        found = Some((items, Match::Reference));
                        break 'outer;
                    }
                }
            }
        }
        // Partner by bank account, then a single item of exactly the amount (BS6).
        let partner = l
            .partner_bank
            .as_ref()
            .and_then(|b| kinds.iter().find_map(|k| cfg.partners.iter().find(|(_, p)| p.kind == *k && p.bank_account.as_ref() == Some(b))));
        if found.is_none() {
            if let Some((pid, _)) = partner {
                let exact: Vec<_> = st
                    .open
                    .iter()
                    .filter(|r| !used.contains(*r))
                    .filter_map(|r| {
                        let d = st.documents.get(&r.document)?;
                        let ln = d.lines.iter().find(|x| x.no == r.line)?;
                        (ln.partner.as_deref() == Some(pid.as_str()) && d.currency == ccur && ln.doc.abs() == camt.abs())
                            .then(|| (r.clone(), ln.account.clone(), ln.partner.clone()))
                    })
                    .collect();
                if exact.len() == 1 {
                    found = Some((exact, Match::PartnerAmount));
                }
            }
        }
        let mut clearing = None;
        let mut matched = Match::None;
        if let Some((items, how)) = found {
            // One account and partner per clearing: the first item's.
            let (acc, par) = items.first().map(|x| (x.1.clone(), x.2.clone())).unwrap_or_default();
            let refs: Vec<ItemRef> = items.iter().filter(|x| x.1 == acc && x.2 == par).map(|x| x.0.clone()).collect();
            let req = clearing_of(refs.clone(), acc.clone(), par.clone(), ClearingMode::Full);
            // Can it be cleared (within tolerance, BS7)? The engine is pure, so just try.
            if post(cfg, st, &req).is_ok() {
                used.extend(refs);
                clearing = Some(req);
                matched = how;
            } else if let Some(p) = par {
                clearing = Some(clearing_of(vec![], acc, Some(p), ClearingMode::OnAccount));
                matched = Match::OnAccount;
            }
        } else if let Some((pid, p)) = partner {
            if let Some(acc) = &p.account {
                clearing = Some(clearing_of(vec![], acc.clone(), Some(pid.clone()), ClearingMode::OnAccount));
                matched = Match::OnAccount;
            }
        }
        out.push(Interpreted { line: n, bank_posting, clearing, matched });
    }
    Ok(out)
}

/// Open items an advice names (by our document number or the partner's reference).
pub fn advice_items(st: &State, a: &PaymentAdvice) -> R<Vec<ItemRef>> {
    let mut out: Vec<ItemRef> = Vec::new();
    for x in &a.lines {
        let docs: Vec<&Document> = match (&x.document, &x.reference) {
            (Some(d), _) => st.documents.get(d).into_iter().collect(),
            (None, Some(r)) => st.documents.values().filter(|d| d.reference.as_deref() == Some(r.as_str())).collect(),
            (None, None) => continue,
        };
        let items: Vec<ItemRef> = docs
            .iter()
            .filter(|d| d.currency == a.currency)
            .flat_map(|d| {
                d.lines
                    .iter()
                    .filter(|l| l.account == a.account && l.partner.as_deref() == Some(a.partner.as_str()))
                    .map(|l| ItemRef { document: d.number.clone(), line: l.no })
            })
            .filter(|r| st.open.contains(r) && !out.contains(r))
            .collect();
        if items.is_empty() {
            return Err(Rejection::DocumentNotFound(x.document.clone().or_else(|| x.reference.clone()).unwrap_or_default()));
        }
        out.extend(items);
    }
    if out.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    Ok(out)
}

/// The clearing an advice proposes: its items against the money received. Deductions with
/// one reason that is not disputed are written off within tolerance (the reason's account);
/// disputed or mixed deductions, or a write-off beyond tolerance, stay open as a residual
/// item with the (first) reason.
#[allow(clippy::too_many_arguments)]
pub fn advice_clearing(
    cfg: &Config,
    st: &State,
    a: &PaymentAdvice,
    date: Date,
    doc_type: &str,
    bank: (String, Decimal),
    user_group: Option<String>,
    assignment: Option<String>,
) -> R<Request> {
    let items = advice_items(st, a)?;
    let mut reasons: Vec<String> = a.lines.iter().filter(|x| !x.deduction.is_zero()).filter_map(|x| x.reason.clone()).collect();
    reasons.dedup();
    let disputed = reasons.iter().any(|r| cfg.difference_reasons.get(r).is_some_and(|x| x.disputed));
    let req = |mode: ClearingMode| {
        Request::Clearing(Clearing {
            date,
            doc_type: doc_type.to_string(),
            currency: a.currency.clone(),
            account: a.account.clone(),
            partner: Some(a.partner.clone()),
            items: items.clone(),
            bank: Some(bank.clone()),
            mode,
            user_group: user_group.clone(),
            reason: reasons.first().cloned(),
            text: format!("Payment advice {}", a.id),
            reference: Some(a.id.clone()),
            assignment: assignment.clone(),
            discount_override: vec![],
            payment_run: false,
        })
    };
    if reasons.len() <= 1 && !disputed {
        let full = req(ClearingMode::Full);
        if post(cfg, st, &full).is_ok() {
            return Ok(full);
        }
    }
    Ok(req(ClearingMode::Residual))
}

/// Bank collection (lockbox) file: per payer the amount and the invoices it pays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockboxFile {
    pub id: String,
    /// Bank transaction code of the credits (mapped like a statement code).
    pub code: String,
    pub bank_account: String,
    pub currency: String,
    pub date: Date,
    pub lines: Vec<LockboxLine>,
    #[serde(default)]
    pub user_group: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockboxLine {
    pub amount: Decimal,
    #[serde(default)]
    pub cheque: Option<String>,
    #[serde(default)]
    pub partner_bank: Option<String>,
    /// Payer (customer id), e.g. from a virtual account number.
    #[serde(default)]
    pub partner: Option<String>,
    #[serde(default)]
    pub invoices: Vec<AdviceLine>,
}

/// A lockbox file is a statement whose lines come with advices (APAR-158): each line posts
/// bank -> clearing account; its invoice list settles the items (or the payer gets a payment
/// on account).
pub fn lockbox(cfg: &Config, st: &State, f: &LockboxFile) -> R<Vec<Interpreted>> {
    let mut lines = Vec::with_capacity(f.lines.len());
    let mut advices = Vec::new();
    for (i, x) in f.lines.iter().enumerate() {
        let id = format!("{}#{}", f.id, i + 1);
        let partner = x.partner.clone().or_else(|| {
            let b = x.partner_bank.as_ref()?;
            cfg.partners.iter().find(|(_, p)| p.kind == AccountKind::Customer && p.bank_account.as_ref() == Some(b)).map(|(k, _)| k.clone())
        });
        if let (Some(p), false) = (&partner, x.invoices.is_empty()) {
            if let Some(acc) = cfg.partners.get(p).and_then(|q| q.account.clone()) {
                advices.push(PaymentAdvice {
                    id: id.clone(),
                    account: acc,
                    partner: p.clone(),
                    currency: f.currency.clone(),
                    lines: x.invoices.clone(),
                });
            }
        }
        let bank = x.partner_bank.clone().or_else(|| partner.as_ref().and_then(|p| cfg.partners.get(p)).and_then(|q| q.bank_account.clone()));
        lines.push(StatementLine {
            code: f.code.clone(),
            amount: x.amount,
            note: format!("{id} {}", x.cheque.clone().unwrap_or_default()).trim().to_string(),
            partner_bank: bank,
            ..Default::default()
        });
    }
    let total: Decimal = lines.iter().map(|l| l.amount).sum();
    let s = Statement {
        id: f.id.clone(),
        bank_account: f.bank_account.clone(),
        currency: f.currency.clone(),
        date: f.date,
        opening: Decimal::ZERO,
        closing: total,
        lines,
        user_group: f.user_group.clone(),
    };
    interpret_with(cfg, st, &s, None, &advices)
}

/// Post-processing of a statement line left on the clearing account (APAR-152): the person
/// names the partner items; the clearing takes the money from the clearing account with the
/// line's assignment, so automatic clearing by assignment empties the clearing account.
#[allow(clippy::too_many_arguments)]
pub fn process_line(
    st: &State,
    statement: &str,
    line: usize,
    account: &str,
    partner: Option<&str>,
    items: Vec<ItemRef>,
    mode: ClearingMode,
    doc_type: &str,
    date: Date,
    user_group: Option<String>,
) -> R<Request> {
    let a = format!("{statement}/{line}");
    let (cur, amount, acc) = st
        .open
        .iter()
        .find_map(|r| {
            let (d, l) = crate::terms::item_line(st, r).ok()?;
            (l.assignment.as_deref() == Some(a.as_str()) && l.partner.is_none() && l.role == LineRole::Entered)
                .then(|| (d.currency.clone(), l.doc, l.account.clone()))
        })
        .ok_or(Rejection::BankLine { line, reason: "no open statement line with this assignment" })?;
    Ok(Request::Clearing(Clearing {
        date,
        doc_type: doc_type.to_string(),
        currency: cur,
        account: account.to_string(),
        partner: partner.map(str::to_string),
        items,
        bank: Some((acc, amount.abs())),
        mode,
        user_group,
        reason: None,
        text: format!("Bank statement {statement} line {line}, post-processed"),
        reference: None,
        assignment: Some(a),
        discount_override: vec![],
        payment_run: false,
    }))
}

/// Customers whose money is on the statement but only on account (not yet cleared): keep
/// them out of dunning until this date (APAR-155; the dunning run reads it).
pub fn dunning_blocks(cfg: &Config, date: Date, out: &[Interpreted]) -> Vec<(String, Date)> {
    let until = date.add_days(cfg.banking.dunning_block_days.unwrap_or(14));
    let mut v: Vec<(String, Date)> = out
        .iter()
        .filter_map(|x| match &x.clearing {
            Some(Request::Clearing(c)) if c.mode == ClearingMode::OnAccount => {
                let customer = cfg.accounts.get(&c.account).is_some_and(|a| a.kind == AccountKind::Customer);
                c.partner.clone().filter(|_| customer).map(|p| (p, until))
            }
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconItem {
    pub item: ItemRef,
    pub account: String,
    pub date: Date,
    pub amount: Decimal,
    pub text: Option<String>,
    pub assignment: Option<String>,
}

/// Bank reconciliation statement at a date (APAR-161): the book (bank account plus its
/// clearing accounts) against the bank's balance, explained by the clearing-account items
/// open at that date: our payments and deposits the bank has not shown yet, and statement
/// lines we have not yet assigned to a partner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciliation {
    pub bank_account: String,
    pub currency: String,
    pub date: Date,
    /// Bank G/L account (moved only by statements).
    pub bank_book: Decimal,
    /// Clearing accounts (payments, deposits and statement lines in transit).
    pub clearing_book: Decimal,
    /// Cheques issued not presented (negative), deposits not credited (positive), transfers.
    pub not_in_bank: Vec<ReconItem>,
    /// Statement lines on the clearing accounts not yet applied to a partner.
    pub not_in_book: Vec<ReconItem>,
    /// Book balance adjusted by both lists: what the bank should show.
    pub per_bank: Decimal,
    pub statement: Decimal,
    /// Statement balance minus `per_bank` (zero when reconciled).
    pub difference: Decimal,
}

pub fn reconciliation(
    st: &State,
    bank_account: &str,
    clearing_accounts: &[String],
    currency: &str,
    date: Date,
    statement: Decimal,
) -> R<Reconciliation> {
    let bal = |acc: &str| -> Decimal {
        st.daily.get(&(acc.to_string(), currency.to_string())).map_or(Decimal::ZERO, |m| m.range(..=date).map(|(_, t)| t.0).sum())
    };
    let bank_book = bal(bank_account);
    let mut clearing_book = Decimal::ZERO;
    let (mut not_in_bank, mut not_in_book) = (Vec::new(), Vec::new());
    for acc in clearing_accounts {
        clearing_book += bal(acc);
        let key = (acc.clone(), currency.to_string());
        let mut items: BTreeSet<ItemRef> = st.open_by_account.get(&key).cloned().unwrap_or_default();
        for ((a, c, on), set) in &st.cleared_on {
            if a == acc && c == currency && *on > date {
                items.extend(set.iter().cloned());
            }
        }
        for r in items {
            let (d, l) = crate::terms::item_line(st, &r)?;
            if d.date > date {
                continue;
            }
            let row = ReconItem {
                item: r.clone(),
                account: acc.clone(),
                date: d.date,
                amount: l.doc,
                text: l.text.clone(),
                assignment: l.assignment.clone(),
            };
            if d.lines.iter().any(|x| x.account == bank_account) && l.role == LineRole::Entered {
                not_in_book.push(row);
            } else {
                not_in_bank.push(row);
            }
        }
    }
    let s1: Decimal = not_in_bank.iter().map(|x| x.amount).sum();
    let s2: Decimal = not_in_book.iter().map(|x| x.amount).sum();
    let per_bank = bank_book + clearing_book - s1 - s2;
    Ok(Reconciliation {
        bank_account: bank_account.to_string(),
        currency: currency.to_string(),
        date,
        bank_book,
        clearing_book,
        not_in_bank,
        not_in_book,
        per_bank,
        statement,
        difference: statement - per_bank,
    })
}
