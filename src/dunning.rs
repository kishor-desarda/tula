//! Dunning and interest posting (the payables and receivables spec WP9): dunning procedures with levels,
//! interval, grace days, charges and interest; partner and item blocks, dunning keys and areas,
//! legal dunning, vendors with debit balances, head office grouping, netting with the linked
//! vendor, payments received but not yet cleared; the notice records the levels reached and
//! posts charges and interest only when the procedure says so. Interest on arrears is posted
//! with references to the items and the date it was calculated to is kept, so no item is
//! charged twice; balance interest on account balances.

use crate::engine::{account, decimals, mul, new_line, round_to, Draft};
use crate::interest::{self, ReferenceDate, RunOptions};
use crate::items::{self, ItemRecord};
use crate::model::*;
use crate::partners;
use crate::special::partner_role;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Dunning data of a partner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerDunning {
    pub procedure: String,
    /// Dunning block reason: no letters.
    #[serde(default)]
    pub block: Option<String>,
    /// Account handed to a lawyer on this date: only notification letters, no new levels.
    #[serde(default)]
    pub legal_since: Option<Date>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunningLevel {
    /// Item reaches this level from this many days in arrears.
    pub days_in_arrears: i64,
    /// Interest on the items is shown (and posted, if the procedure posts interest).
    #[serde(default)]
    pub interest: bool,
    #[serde(default)]
    pub payment_deadline_days: i64,
    /// The letter lists every open item, not only the overdue ones.
    #[serde(default)]
    pub print_all_items: bool,
    /// A letter at this level is sent even when no item changed level.
    #[serde(default)]
    pub always_send: bool,
    /// Fixed charge per letter.
    #[serde(default)]
    pub charge: Decimal,
    /// Charge in % of the dunned amount; when set it replaces the fixed `charge` (APAR-166).
    #[serde(default)]
    pub charge_pct: Decimal,
    /// When the items at this level total less than this, they drop one level and are checked
    /// again there; no letter when level 1's minimum is not reached.
    #[serde(default)]
    pub min_amount: Decimal,
    /// Like `min_amount`, as a % of the open items of the letter (debits less credits): below
    /// it the items drop one level (APAR-166).
    #[serde(default)]
    pub min_pct: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunningProcedure {
    /// Days between two letters to the same partner and area.
    pub interval_days: i64,
    /// A letter only when an item is more than this many days in arrears.
    #[serde(default)]
    pub min_days_in_arrears: i64,
    /// Items within these grace days do not trigger a letter.
    #[serde(default)]
    pub grace_days: i64,
    /// Levels 1, 2, ... in ascending days.
    pub levels: Vec<DunningLevel>,
    /// Special-ledger indicators dunned with the normal items.
    #[serde(default)]
    pub special_indicators: Vec<String>,
    /// Post the charges to the partner (else they are only printed).
    #[serde(default)]
    pub post_charges: bool,
    #[serde(default)]
    pub charge_account: Option<String>,
    /// Post the dunning interest to the partner.
    #[serde(default)]
    pub post_interest: bool,
    #[serde(default)]
    pub interest_account: Option<String>,
    /// Interest terms for dunning interest (default: the partner's).
    #[serde(default)]
    pub interest_terms: Option<String>,
    /// Document type of posted charges and interest.
    #[serde(default)]
    pub doc_type: Option<String>,
}

/// Dunning key on an item: highest level it may reach; dunned on a letter of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunningKey {
    #[serde(default)]
    pub max_level: Option<u32>,
    #[serde(default)]
    pub separate: bool,
}

/// Interest posting rule per interest terms code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestRule {
    pub doc_type: String,
    /// Interest charged to customers.
    pub income_account: String,
    /// Interest we owe (vendors, early payment credit).
    pub expense_account: String,
    #[serde(default)]
    pub reference: ReferenceDate,
    /// Credit interest for items paid before their net due date (APAR-174).
    #[serde(default)]
    pub credit_early_payment: bool,
}

/// Company-currency amount with its group amount.
fn local_amounts(cfg: &Config, date: Date, a: Decimal) -> R<(Decimal, Decimal, Decimal)> {
    crate::special::amounts(cfg, "", &cfg.local_currency, date, None, a)
}

// ---------------------------------------------------------------- dunning proposal

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunnedItem {
    pub item: ItemRef,
    pub days_in_arrears: i64,
    /// Level before this letter and level reached.
    pub previous: u32,
    pub level: u32,
    /// Amount in company currency (positive = owed to us).
    pub amount: Decimal,
    pub interest: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunningLetter {
    /// Partner the letter goes to (head office of central branches).
    pub partner: String,
    pub area: Option<String>,
    /// The item of a letter of its own (dunning key "separate").
    pub separate: Option<ItemRef>,
    pub level: u32,
    pub legal: bool,
    pub items: Vec<DunnedItem>,
    /// Items listed but not dunned (print all items, credits).
    pub listed: Vec<ItemRef>,
    /// Overdue amount, less open credits and the linked vendor's open credit.
    pub amount: Decimal,
    /// Open credit of the netting partner taken into account (APAR-062).
    pub netted: Decimal,
    pub charge: Decimal,
    pub interest: Decimal,
    pub payment_deadline: Date,
}

/// Partners left out, with the reason.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DunningProposal {
    pub letters: Vec<DunningLetter>,
    pub skipped: Vec<(String, &'static str)>,
}

fn procedure_of<'a>(cfg: &'a Config, partner: &str) -> R<Option<(&'a PartnerDunning, &'a DunningProcedure)>> {
    let Some(pd) = items::control(cfg, Some(partner)).and_then(|c| c.dunning.as_ref()) else { return Ok(None) };
    let p = cfg.apar.dunning_procedures.get(&pd.procedure).ok_or_else(|| Rejection::UnknownDunningProcedure(pd.procedure.clone()))?;
    Ok(Some((pd, p)))
}

fn level_of(p: &DunningProcedure, level: u32) -> Option<&DunningLevel> {
    p.levels.get(usize::try_from(level.checked_sub(1)?).ok()?)
}

fn level_for(p: &DunningProcedure, days: i64) -> u32 {
    u32::try_from(p.levels.iter().take_while(|l| days >= l.days_in_arrears).count()).unwrap_or(u32::MAX)
}

/// Dunning proposal on `date` for the given partners (all partners with dunning data when
/// empty). Pure: nothing is recorded until the notices are posted.
pub fn proposal(cfg: &Config, st: &State, date: Date, only: &[String]) -> R<DunningProposal> {
    let mut out = DunningProposal::default();
    let mut heads: Vec<String> = Vec::new();
    for p in cfg.apar.partner_controls.keys() {
        let head = partners::managing_partner(cfg, p);
        if (only.is_empty() || only.contains(&head)) && !heads.contains(&head) {
            heads.push(head);
        }
    }
    for head in heads {
        let Some((pd, proc_)) = procedure_of(cfg, &head)? else { continue };
        if pd.block.is_some() {
            out.skipped.push((head, "dunning block"));
            continue;
        }
        let members = partners::managed_partners(cfg, &head);
        // A payment on the bank clearing account tagged with the partner is not yet applied:
        // do not dun someone who has paid (APAR-155).
        let pending = st.open.iter().any(|it| {
            crate::terms::item_line(st, it).is_ok_and(|(_, l)| {
                cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Gl) && l.partner.as_ref().is_some_and(|p| members.contains(p))
            })
        });
        if pending {
            out.skipped.push((head, "payment received, not yet cleared"));
            continue;
        }
        letters_for(cfg, st, date, &head, &members, pd, proc_, &mut out)?;
    }
    Ok(out)
}

type GroupKey = (Option<String>, Option<ItemRef>);

#[allow(clippy::too_many_arguments)]
fn letters_for(
    cfg: &Config,
    st: &State,
    date: Date,
    head: &str,
    members: &[String],
    pd: &PartnerDunning,
    p: &DunningProcedure,
    out: &mut DunningProposal,
) -> R<()> {
    let legal = pd.legal_since.is_some_and(|d| d <= date);
    let dl = decimals(cfg, &cfg.local_currency)?;
    let terms = match p.interest_terms.clone().or_else(|| cfg.partners.get(head).and_then(|x| x.interest.clone())) {
        Some(code) => Some(cfg.interest_terms.get(&code).ok_or(Rejection::UnknownTerms(code))?),
        None => None,
    };
    // (area, separate item) -> (overdue items, listed items, credits)
    let mut groups: BTreeMap<GroupKey, (Vec<DunnedItem>, Vec<ItemRef>, Decimal)> = BTreeMap::new();
    // Balance of all open items per group: the base of the minimum percentage.
    let mut totals: BTreeMap<GroupKey, Decimal> = BTreeMap::new();
    for it in &st.open {
        let (d, l) = crate::terms::item_line(st, it)?;
        let Some(lp) = l.partner.as_deref() else { continue };
        if !members.iter().any(|m| m == lp) {
            continue;
        }
        let Some(acc) = cfg.accounts.get(&l.account) else { continue };
        if acc.kind == AccountKind::Gl {
            continue;
        }
        if let Some(ind) = &l.special {
            if !p.special_indicators.contains(ind) {
                continue;
            }
        }
        // Posted dunning charges are not dunned again.
        if d.lines.iter().any(|x| x.role == LineRole::DunningCharge) {
            continue;
        }
        let (_, amount, _) = items::value(l);
        let area = l.ext.as_ref().and_then(|e| e.dunning_area.clone());
        let key = items::dunning_key_of(st, it, l).and_then(|k| cfg.apar.dunning_keys.get(&k));
        let gk: GroupKey = (area, key.filter(|k| k.separate).map(|_| it.clone()));
        let total = totals.entry(gk.clone()).or_default();
        *total = total.checked_add(amount).ok_or(Rejection::Overflow)?;
        let g = groups.entry(gk).or_default();
        // Credits (payments on account, credit memos) reduce what is dunned.
        if amount <= Decimal::ZERO {
            g.2 += amount;
            g.1.push(it.clone());
            continue;
        }
        // Disputed items and blocked items are not dunned (APAR-078, APAR-168).
        let disputed = l.reason.as_ref().is_some_and(|r| cfg.difference_reasons.get(r).is_some_and(|x| x.disputed));
        if disputed || items::dunning_block_of(st, it, l).is_some() {
            continue;
        }
        let due = crate::terms::item_due(cfg, st, it)?.net;
        let days = due.days_until(date);
        if days <= 0 {
            g.1.push(it.clone());
            continue;
        }
        let previous = st.apar.dunning.get(it).map_or(0, |x| x.0);
        let mut level = level_for(p, days);
        if let Some(m) = key.and_then(|k| k.max_level) {
            level = level.min(m);
        }
        if legal {
            level = previous;
        }
        level = level.max(previous);
        if level == 0 {
            g.1.push(it.clone());
            continue;
        }
        let Some(lv) = level_of(p, level) else { continue };
        let int = match terms {
            Some(t) if lv.interest => round_to(interest::interest(t, amount, due, date)?, dl),
            _ => Decimal::ZERO,
        };
        g.0.push(DunnedItem { item: it.clone(), days_in_arrears: days, previous, level, amount, interest: int });
    }
    // Open credits of the linked vendor reduce the dunned amount (APAR-062).
    let mut netted = Decimal::ZERO;
    if let Some(np) = partners::netting_partner(cfg, head) {
        for it in &st.open {
            let (_, l) = crate::terms::item_line(st, it)?;
            if l.partner.as_deref() == Some(np.as_str()) && l.special.is_none() && l.local < Decimal::ZERO {
                netted += l.local;
            }
        }
    }
    // The netting credit is taken into account once over the partner's overdue items: the
    // normal letter first, then the dunning areas by name, each using at most its own amount
    // (letters held back, e.g. by the interval, use their share too).
    let mut netting_left = netted;
    for (gk, (mut dunned, listed, credits)) in groups {
        let total = totals.get(&gk).copied().unwrap_or_default();
        let (area, separate) = gk;
        if dunned.is_empty() {
            continue;
        }
        let overdue: Decimal = dunned.iter().map(|x| x.amount).sum();
        let own = overdue + credits;
        let used = if separate.is_none() && own > Decimal::ZERO { netting_left.max(-own) } else { Decimal::ZERO };
        netting_left -= used;
        // Below a level's minimum amount the items at that level drop one level and the check
        // repeats at the lower level; below level 1's minimum there is no letter.
        let mut level = dunned.iter().map(|x| x.level).max().unwrap_or(0);
        let lv = loop {
            let Some(lv) = level_of(p, level) else { break None };
            let at_level: Decimal = dunned.iter().filter(|x| x.level == level).map(|x| x.amount).sum();
            // The minimum percentage of the open items is checked like the minimum amount
            // (APAR-166).
            let min_by_pct = if lv.min_pct.is_zero() { Decimal::ZERO } else { mul(total, lv.min_pct)? / Decimal::ONE_HUNDRED };
            if at_level >= lv.min_amount && at_level >= min_by_pct {
                break Some(lv);
            }
            let Some(lower) = level.checked_sub(1).filter(|l| *l >= 1) else { break None };
            let lower_lv = level_of(p, lower);
            for x in dunned.iter_mut().filter(|x| x.level == level) {
                x.level = lower;
                if !lower_lv.is_some_and(|l| l.interest) {
                    x.interest = Decimal::ZERO;
                } else if x.interest.is_zero() {
                    if let Some(t) = terms {
                        let due = crate::terms::item_due(cfg, st, &x.item)?.net;
                        x.interest = round_to(interest::interest(t, x.amount, due, date)?, dl);
                    }
                }
            }
            level = lower;
        };
        let Some(lv) = lv else { continue };
        // A letter of its own (separate dunning key) keeps its own interval.
        let last = match &separate {
            Some(item) => st.apar.separate_letters.get(item),
            None => st.apar.letters.get(&(head.to_string(), area.clone().unwrap_or_default())),
        };
        if last.is_some_and(|(d, _)| d.add_days(p.interval_days) > date) {
            continue; // interval not reached
        }
        if !dunned.iter().any(|x| x.days_in_arrears > p.grace_days && x.days_in_arrears > p.min_days_in_arrears) {
            continue;
        }
        let changed = dunned.iter().any(|x| x.level > x.previous);
        if !changed && !lv.always_send && !legal {
            continue;
        }
        let amount = own + used;
        if amount <= Decimal::ZERO {
            continue;
        }
        // A percentage replaces the fixed charge (APAR-166).
        let charge = if legal {
            Decimal::ZERO
        } else if lv.charge_pct.is_zero() {
            lv.charge
        } else {
            round_to(mul(overdue, lv.charge_pct)? / Decimal::ONE_HUNDRED, dl)
        };
        let interest = dunned.iter().map(|x| x.interest).sum();
        let mut listed = if lv.print_all_items { listed } else { Vec::new() };
        listed.sort();
        out.letters.push(DunningLetter {
            partner: head.to_string(),
            area,
            separate,
            level,
            legal,
            items: dunned,
            listed,
            amount,
            netted: used,
            charge,
            interest,
            payment_deadline: date.add_days(lv.payment_deadline_days),
        });
    }
    Ok(())
}

/// Post a dunning notice: the letter the proposal gives for this partner and area on this date
/// is recorded (levels per item, letter per partner and area) and its charges and interest are
/// posted to the partner when the procedure says so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DunningNotice {
    pub date: Date,
    pub partner: String,
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub separate: Option<ItemRef>,
}

pub(crate) fn notice(cfg: &Config, st: &State, r: &DunningNotice) -> R<Draft> {
    let (_, p) = procedure_of(cfg, &r.partner)?.ok_or_else(|| Rejection::UnknownDunningProcedure(r.partner.clone()))?;
    let prop = proposal(cfg, st, r.date, std::slice::from_ref(&r.partner))?;
    let letter =
        prop.letters.into_iter().find(|x| x.partner == r.partner && x.area == r.area && x.separate == r.separate).ok_or(Rejection::NothingToPost)?;
    let mut records: Vec<ItemRecord> = letter.items.iter().map(|x| ItemRecord::Dunned { item: x.item.clone(), level: x.level }).collect();
    records.push(ItemRecord::Letter {
        partner: letter.partner.clone(),
        area: letter.area.clone(),
        level: letter.level,
        legal: letter.legal,
        separate: letter.separate.clone(),
    });
    let mut lines = Vec::new();
    let first = letter.items.first().map(|x| x.item.clone()).ok_or(Rejection::NothingToPost)?;
    let (_, fl) = crate::terms::item_line(st, &first)?;
    let normal = items::normal_account(cfg, fl);
    let kind = account(cfg, &normal)?.kind;
    let mut push = |amount: Decimal, role: LineRole, acc: Option<&String>, text: &str| -> R<()> {
        if amount.is_zero() {
            return Ok(());
        }
        let acc = acc.ok_or(Rejection::HeaderFieldRequired { field: "dunning posting account" })?;
        let mut pl = new_line(partner_role(kind), normal.clone());
        pl.partner = Some(letter.partner.clone());
        (pl.doc, pl.local, pl.group) = local_amounts(cfg, r.date, amount)?;
        pl.baseline = Some(r.date);
        pl.text = Some(text.to_string());
        let mut il = new_line(role, acc.clone());
        (il.doc, il.local, il.group) = (-pl.doc, -pl.local, -pl.group);
        lines.push(pl);
        lines.push(il);
        Ok(())
    };
    if p.post_charges {
        push(letter.charge, LineRole::DunningCharge, p.charge_account.as_ref(), "Dunning charges")?;
    }
    if p.post_interest {
        push(letter.interest, LineRole::Interest, p.interest_account.as_ref(), "Dunning interest")?;
    }
    let doc_type = if lines.is_empty() {
        DOC_CHANGE.to_string()
    } else {
        p.doc_type.clone().ok_or(Rejection::HeaderFieldRequired { field: "dunning document type" })?
    };
    Ok(Draft {
        doc_type,
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Dunning level {} {}", letter.level, letter.partner),
        lines,
        records,
        payment: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- interest posting

/// Interest on arrears of one partner up to `key_date`, posted with a line per item referring
/// to it; the date each item was calculated to is kept (APAR-173, 174, 175, 177).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestPosting {
    pub date: Date,
    pub partner: String,
    pub key_date: Date,
}

/// Interest lines of a partner: (item, from, to, amount in company currency; positive = the
/// partner owes us).
pub fn interest_plan(cfg: &Config, st: &State, partner: &str, key_date: Date) -> R<Vec<(ItemRef, Date, Date, Decimal)>> {
    let p = cfg.partners.get(partner).ok_or_else(|| Rejection::PartnerRequired(partner.to_string()))?;
    let code = p.interest.clone().ok_or_else(|| Rejection::UnknownTerms(String::new()))?;
    let rule = cfg.apar.interest_rules.get(&code).ok_or_else(|| Rejection::UnknownTerms(code.clone()))?;
    let t = cfg.interest_terms.get(&code).ok_or_else(|| Rejection::UnknownTerms(code.clone()))?;
    let last: BTreeMap<ItemRef, Date> = st.apar.interest.keys().filter_map(|k| st.apar.interest_to(k).map(|d| (k.clone(), d))).collect();
    let run = interest::run_with(cfg, st, partner, key_date, &last, &RunOptions { reference: rule.reference })?;
    if let Some((_, e)) = run.errors.into_iter().next() {
        return Err(e);
    }
    let sign = if p.kind == AccountKind::Vendor { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    let mut out: Vec<(ItemRef, Date, Date, Decimal)> = run.items.into_iter().map(|x| (x.item, x.from, x.to, sign * x.amount)).collect();
    if rule.credit_early_payment {
        // Items paid before their net due date earn credit interest from payment to due date.
        let dl = decimals(cfg, &cfg.local_currency)?;
        for (it, (by, cdate)) in &st.cleared {
            let (d, l) = crate::terms::item_line(st, it)?;
            if l.partner.as_deref() != Some(partner) || l.special.is_some() || last.contains_key(it) || *cdate > key_date {
                continue;
            }
            let invoice = if p.kind == AccountKind::Vendor { l.local < Decimal::ZERO } else { l.local > Decimal::ZERO };
            let Some(c) = st.documents.get(by) else { continue };
            if !invoice
                || d.reverses.is_some()
                || st.reversed.contains(&d.number)
                || c.reverses.is_some()
                || c.lines.iter().any(|x| x.role == LineRole::Discount)
            {
                continue;
            }
            let due = crate::terms::item_due(cfg, st, it)?.net;
            if *cdate >= due {
                continue;
            }
            let a = round_to(interest::interest(t, l.local.abs(), *cdate, due)?, dl);
            if !a.is_zero() {
                out.push((it.clone(), *cdate, due, -sign * a));
            }
        }
    }
    Ok(out)
}

pub(crate) fn interest_posting(cfg: &Config, st: &State, r: &InterestPosting) -> R<Draft> {
    let plan = interest_plan(cfg, st, &r.partner, r.key_date)?;
    if plan.is_empty() {
        return Err(Rejection::NothingToPost);
    }
    let p = cfg.partners.get(&r.partner).ok_or_else(|| Rejection::PartnerRequired(r.partner.clone()))?;
    let code = p.interest.clone().unwrap_or_default();
    let rule = cfg.apar.interest_rules.get(&code).ok_or_else(|| Rejection::UnknownTerms(code.clone()))?;
    let mut lines = Vec::new();
    let mut records = Vec::new();
    for (it, from, to, amount) in &plan {
        let (_, l) = crate::terms::item_line(st, it)?;
        let normal = items::normal_account(cfg, l);
        let mut pl = new_line(partner_role(p.kind), normal);
        pl.partner = Some(r.partner.clone());
        (pl.doc, pl.local, pl.group) = local_amounts(cfg, r.date, *amount)?;
        pl.invoice_ref = Some(it.clone());
        pl.baseline = Some(r.date);
        pl.text = Some(format!("Interest {from} - {to}"));
        lines.push(pl);
        records.push(ItemRecord::InterestTo { item: it.clone(), to: *to });
    }
    // Income for interest charged, expense for interest owed.
    let mut by_acc: BTreeMap<&String, Decimal> = BTreeMap::new();
    for (_, _, _, a) in &plan {
        let acc = if *a > Decimal::ZERO { &rule.income_account } else { &rule.expense_account };
        *by_acc.entry(acc).or_default() += *a;
    }
    for (acc, a) in by_acc {
        let mut il = new_line(LineRole::Interest, acc.clone());
        (il.doc, il.local, il.group) = local_amounts(cfg, r.date, -a)?;
        lines.push(il);
    }
    Ok(Draft {
        doc_type: rule.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Interest on arrears to {}", r.key_date),
        lines,
        records,
        payment: true,
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- balance interest

/// Date a posting earns balance interest from (GL-169): the line's value date (default; the
/// posting date when the line has none), the document date or the posting date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterestDateBasis {
    #[default]
    ValueDate,
    DocumentDate,
    PostingDate,
}

/// Interest on the daily balance of a G/L account (GL-169) or partner (APAR-176) for (from, to]:
/// debit balances at `debit_rate`, credit balances at `credit_rate`, % per year. Each posting
/// counts from its date under `basis`. Postings entered after the last run for the account
/// (and partner) whose date lies before `from` are back values: the run recalculates from the
/// oldest of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceInterestPosting {
    pub date: Date,
    pub doc_type: String,
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    pub from: Date,
    pub to: Date,
    pub debit_rate: Decimal,
    pub credit_rate: Decimal,
    #[serde(default)]
    pub day_count: DayCount,
    pub income_account: String,
    pub expense_account: String,
    #[serde(default)]
    pub basis: InterestDateBasis,
}

/// Postings of the account (and partner) before `to` by basis date: (position in the posting
/// order, basis date, company-currency amount).
fn balance_moves(st: &State, r: &BalanceInterestPosting) -> Vec<(usize, Date, Decimal)> {
    let mut out = Vec::new();
    for (i, n) in st.order.iter().enumerate() {
        let Some(d) = st.documents.get(n) else { continue };
        for l in &d.lines {
            if l.account != r.account || (r.partner.is_some() && l.partner != r.partner) || l.local.is_zero() {
                continue;
            }
            let day = match r.basis {
                InterestDateBasis::ValueDate => l.ext.as_ref().and_then(|e| e.value_date).unwrap_or(d.date),
                InterestDateBasis::DocumentDate => d.ext.as_ref().and_then(|e| e.document_date).unwrap_or(d.date),
                InterestDateBasis::PostingDate => d.date,
            };
            if day < r.to {
                out.push((i, day, l.local));
            }
        }
    }
    out
}

/// Position of the last balance-interest run for the account (and partner) that is not reversed.
fn last_run(st: &State, r: &BalanceInterestPosting) -> Option<usize> {
    st.order.iter().enumerate().rev().find_map(|(i, n)| {
        let d = st.documents.get(n)?;
        let ran = d.reverses.is_none()
            && !st.reversed.contains(n)
            && d.records
                .iter()
                .any(|x| matches!(x, ItemRecord::BalanceInterestTo { account, partner, .. } if *account == r.account && *partner == r.partner));
        ran.then_some(i)
    })
}

/// Balance segments of (from, to] with their interest (unrounded).
fn balance_segments<'a>(
    r: &BalanceInterestPosting,
    moves: impl Iterator<Item = &'a (usize, Date, Decimal)>,
    from: Date,
    to: Date,
) -> R<Vec<(Date, Date, Decimal, Decimal)>> {
    let mut daily: BTreeMap<Date, Decimal> = BTreeMap::new();
    for (_, day, amount) in moves {
        let x = daily.entry(*day).or_default();
        *x = x.checked_add(*amount).ok_or(Rejection::Overflow)?;
    }
    let mut out = Vec::new();
    let mut bal = Decimal::ZERO;
    let mut a = from;
    let terms = |rate: Decimal| InterestTerms {
        day_count: r.day_count,
        rates: vec![(from, rate)],
        tolerance_days: 0,
        minimum_amount: None,
        only_debit_items: false,
        compounding: None,
    };
    // A movement on day x changes the balance at the end of day x: up to and including x the
    // old balance earns interest. Movements through "from" form the opening balance; days
    // whose movements net to zero do not split the period.
    let changes = daily.into_iter().filter(|(day, mv)| !mv.is_zero() && *day < to);
    for (day, mv) in changes.chain(std::iter::once((to, Decimal::ZERO))) {
        if day > a {
            if !bal.is_zero() {
                let rate = if bal > Decimal::ZERO { r.debit_rate } else { r.credit_rate };
                out.push((a, day, bal, interest::interest(&terms(rate), bal, a, day)?));
            }
            a = day;
        }
        bal = bal.checked_add(mv).ok_or(Rejection::Overflow)?;
    }
    Ok(out)
}

/// Interest per balance segment: (from, to, balance, interest unrounded). With back values the
/// earlier calculation from the oldest back value to `from` comes first with its interest
/// negated (taken back), then the calculation from that date to `to` with all postings.
pub fn balance_interest(cfg: &Config, st: &State, r: &BalanceInterestPosting) -> R<Vec<(Date, Date, Decimal, Decimal)>> {
    account(cfg, &r.account)?;
    if !r.from.valid() {
        return Err(Rejection::BadDate(r.from));
    }
    if !r.to.valid() || r.to < r.from {
        return Err(Rejection::BadDate(r.to));
    }
    if r.to == r.from {
        return Ok(Vec::new());
    }
    let moves = balance_moves(st, r);
    let last = last_run(st, r);
    let oldest = last.and_then(|run| moves.iter().filter(|(i, day, _)| *i > run && *day < r.from).map(|(_, day, _)| *day).min());
    match (last, oldest) {
        (Some(run), Some(oldest)) => {
            let mut out: Vec<_> = balance_segments(r, moves.iter().filter(|(i, _, _)| *i <= run), oldest, r.from)?
                .into_iter()
                .map(|(a, b, bal, x)| (a, b, bal, -x))
                .collect();
            out.extend(balance_segments(r, moves.iter(), oldest, r.to)?);
            Ok(out)
        }
        _ => balance_segments(r, moves.iter(), r.from, r.to),
    }
}

pub(crate) fn balance_interest_posting(cfg: &Config, st: &State, r: &BalanceInterestPosting) -> R<Draft> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let accrued = balance_interest(cfg, st, r)?
        .into_iter()
        .try_fold(Decimal::ZERO, |sum, (_, _, _, amount)| sum.checked_add(amount).ok_or(Rejection::Overflow))?;
    let total = round_to(accrued, dl);
    if total.is_zero() {
        return Err(Rejection::NothingToPost);
    }
    let kind = account(cfg, &r.account)?.kind;
    let mut pl = new_line(partner_role(kind), r.account.clone());
    pl.partner = r.partner.clone();
    (pl.doc, pl.local, pl.group) = local_amounts(cfg, r.date, total)?;
    pl.baseline = Some(r.date);
    pl.text = Some(format!("Balance interest {} - {}", r.from, r.to));
    let acc = if total > Decimal::ZERO { &r.income_account } else { &r.expense_account };
    let mut il = new_line(LineRole::Interest, acc.clone());
    (il.doc, il.local, il.group) = local_amounts(cfg, r.date, -total)?;
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Balance interest {}", r.account),
        lines: vec![pl, il],
        records: vec![ItemRecord::BalanceInterestTo { account: r.account.clone(), partner: r.partner.clone(), to: r.to }],
        payment: true,
        ..Draft::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_table() {
        let p = DunningProcedure {
            interval_days: 15,
            levels: vec![
                DunningLevel { days_in_arrears: 1, ..Default::default() },
                DunningLevel { days_in_arrears: 16, ..Default::default() },
                DunningLevel { days_in_arrears: 31, ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(level_for(&p, 0), 0);
        assert_eq!(level_for(&p, 1), 1);
        assert_eq!(level_for(&p, 16), 2);
        assert_eq!(level_for(&p, 31), 3);
        assert_eq!(level_for(&p, 99), 3);
    }
}
