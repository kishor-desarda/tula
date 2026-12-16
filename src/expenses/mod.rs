//! Employee expenses (the expenses spec): advances to employees, expense claims with
//! receipts by expense type, flat-rate allowances, corporate card statements, settlement of
//! advances, recovery from the employee, and reversal or correction of a posted claim.
//!
//! Country neutral: expense types, tax codes, allowance rates (per region, validity date and
//! duration), the taxable part of an allowance and every account are configuration. The area is
//! off unless `Config.expenses` is set.
//!
//! Model:
//! * An employee is a payables partner (`Config.partners`, kind vendor) with a reconciliation
//!   account; `ExpenseConfig.employees` adds the default cost centre. What the company owes the
//!   employee is a credit item on that account, so the ordinary payment run pays it.
//! * An advance is a debit item on the advance account (a special-ledger account of the
//!   employee's reconciliation account, or the reconciliation account itself), assigned to the
//!   trip. A claim clears the employee's open advances of its trip in full (an advance in
//!   another currency at its own or the claim date's rate, `AdvanceRate`), or, as an option,
//!   only up to what it owes, the rest staying open; the employee line is the balance
//!   (payable, or receivable when the advances were larger).
//! * A corporate card statement credits the card company and debits the card clearing account
//!   per transaction. A receipt paid by card credits the clearing account instead of the
//!   employee; private card use is debited to the employee. Statement and claim match per
//!   transaction in either order (open items assigned to the transaction). A programme may
//!   bill in another currency than the claim: the claim clears the card item at its own
//!   company-currency amounts and the difference is an exchange difference.
//! * Allowances per day are reduced for meals or lodging provided (percentage or amount per
//!   item); allowances per unit may have distance tiers, counted over the fiscal year.
//! * A claim is posted once and then changed only by a correction (negates the claim's net
//!   value lines and posts the new version: the employee line is the difference) or a reversal
//!   (a correction to nothing). Both work on settled claims; the ordinary reversal of a claim
//!   or statement document is refused.

use crate::engine::{account, check_scale, decimals, determine_side, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------- configuration

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpenseConfig {
    /// Document type of expense documents.
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    /// Employees by partner id (the partner is a vendor-kind partner with a reconciliation
    /// account).
    #[serde(default)]
    pub employees: BTreeMap<String, Employee>,
    #[serde(default)]
    pub expense_types: BTreeMap<String, ExpenseType>,
    /// Flat-rate allowance types (per diem, lodging flat rate, mileage).
    #[serde(default)]
    pub allowances: BTreeMap<String, Allowance>,
    /// Allowance rates per allowance type, region and validity date.
    #[serde(default)]
    pub rates: Vec<AllowanceRate>,
    /// Corporate card programmes by id.
    #[serde(default)]
    pub cards: BTreeMap<String, CardProgram>,
    /// Account of advances to employees (vendor kind); none = the employee's reconciliation
    /// account. A special-ledger account keeps advances out of the payment run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_account: Option<String>,
    /// Rate at which an advance in another currency than the claim counts in the claim.
    #[serde(default)]
    pub advance_rate: AdvanceRate,
}

/// Value of an advance in another currency than the claim.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdvanceRate {
    /// At the rate of the advance (its company-currency amount): no exchange difference
    /// against the employee.
    #[default]
    Advance,
    /// At the table rate of the claim date: the difference to the advance's book value is a
    /// realised exchange difference.
    ClaimDate,
}

/// How a claim settles the open advances of its trip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdvanceSettlement {
    /// Every open advance in full; the employee line is the balance.
    #[default]
    Full,
    /// Only up to what the claim owes the employee; the rest of an advance stays open as a
    /// residual advance of the trip (advances in the claim currency only).
    UpToClaim,
}

/// Reduction of an allowance for something provided (a meal, lodging): a percentage of the
/// base rate, a fixed amount (rate currency), or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reduction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub base: ReductionBase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReductionBase {
    /// The day's own rate (its duration tier).
    #[default]
    DayRate,
    /// The full-day rate (the highest tier).
    FullDayRate,
}

/// Something provided on one day of an allowance (day 1 = the first entry of `days`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provided {
    pub day: u32,
    /// Key of the allowance's `reductions` (e.g. "BREAKFAST", "LODGING").
    pub item: String,
}

impl Default for ExpenseConfig {
    fn default() -> Self {
        Self {
            doc_type: default_doc_type(),
            employees: BTreeMap::new(),
            expense_types: BTreeMap::new(),
            allowances: BTreeMap::new(),
            rates: Vec::new(),
            cards: BTreeMap::new(),
            advance_account: None,
            advance_rate: AdvanceRate::Advance,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Employee {
    /// Cost centre of a receipt or allowance without its own assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
}

/// Expense type: account and tax code determination of a receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpenseType {
    pub account: String,
    /// Input tax code of a receipt that qualifies (amounts are gross; the tax engine extracts
    /// the tax). None: no tax.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    /// Input tax of this type is recoverable. False: the gross amount is the cost.
    #[serde(default = "yes")]
    pub recoverable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    /// Expense account of the allowance (up to the tax-free amount).
    pub account: String,
    /// Account of the part above the tax-free amount (taxable for the employee).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excess_account: Option<String>,
    /// Paid per unit (kilometre, night) instead of per day by duration.
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub per_unit: bool,
    /// Reductions for what is provided, by item.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reductions: BTreeMap<String, Reduction>,
    /// Per-unit tiers count the units of the employee's earlier claims in the fiscal year.
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub cumulate: bool,
}

/// Rates of an allowance type for a region from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowanceRate {
    pub allowance: String,
    pub region: String,
    pub valid_from: Date,
    /// Currency of the amounts.
    pub currency: String,
    /// Per day: the tier with the largest `min_hours` not above the day's hours applies. Per
    /// unit: the first tier, or with `from_units` the tier of each band of units.
    pub tiers: Vec<Tier>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier {
    #[serde(default)]
    pub min_hours: u32,
    /// Amount paid per day (or per unit).
    pub amount: Decimal,
    /// Part of the amount that is tax free; none = all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_free: Option<Decimal>,
    /// Per unit with distance tiers: the tier applies from this many units on (the first tier
    /// from 0). None on every tier: the first tier applies to all units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_units: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardProgram {
    /// Card company: a vendor-kind partner with a reconciliation account.
    pub company: String,
    /// Open-item account of card transactions between statement and claim.
    pub clearing_account: String,
    /// Billing currency of the statements.
    pub currency: String,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpenseRequest {
    /// Advance paid to an employee from a bank or cash account.
    Advance(Advance),
    /// A new expense claim.
    Claim(Claim),
    /// A posted (possibly settled) claim replaced by a new version: the difference is posted.
    Correct(Claim),
    /// A posted (possibly settled) claim cancelled.
    Reverse(ClaimReversal),
    CardStatement(CardStatement),
    /// Open debit items of an employee (unused advance, private card use, a reversed claim)
    /// recovered: refunded to a bank account or deducted through a payroll clearing account.
    Recover(Recovery),
}

impl ExpenseRequest {
    pub fn transaction(&self) -> &'static str {
        "Expenses"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advance {
    pub employee: String,
    pub date: Date,
    pub amount: Decimal,
    /// Default: company currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip: Option<String>,
    /// Bank or cash account paid from.
    pub account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub id: String,
    pub employee: String,
    pub date: Date,
    /// Claim (trip) currency; default company currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Trip: open advances of the same trip are settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip: Option<String>,
    #[serde(default)]
    pub receipts: Vec<Receipt>,
    #[serde(default)]
    pub allowances: Vec<AllowanceClaim>,
    /// Card transactions that were private: recovered from the employee.
    #[serde(default)]
    pub private_card: Vec<CardUse>,
    #[serde(default)]
    pub advance_settlement: AdvanceSettlement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub expense_type: String,
    pub date: Date,
    /// Gross amount of the receipt in its currency.
    pub amount: Decimal,
    /// Receipt currency; default the claim currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Exchange rate on the receipt: 1 receipt currency = rate claim currency. None: the table
    /// rate of the receipt date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<Decimal>,
    /// Paid with the corporate card: the billed amount is the claim amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardUse>,
    /// The receipt is not a valid tax invoice: no input tax.
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub no_tax_invoice: bool,
    /// Cost assignment; empty = the employee's cost centre.
    #[serde(default)]
    pub assign: Vec<CostShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowanceClaim {
    pub allowance: String,
    pub region: String,
    /// Date whose rates apply (start of the trip).
    pub date: Date,
    /// Hours away per day (1 to 24), for allowances per day.
    #[serde(default)]
    pub days: Vec<u32>,
    /// Units (kilometres, nights) for allowances per unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<Decimal>,
    #[serde(default)]
    pub assign: Vec<CostShare>,
    /// Meals or lodging provided: the allowance is reduced.
    #[serde(default)]
    pub provided: Vec<Provided>,
}

/// One cost object and its share (percent) of an amount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostShare {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    /// Order or project (project element).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlling: Option<crate::controlling::ControllingAssign>,
    pub percent: Decimal,
}

/// A card transaction used in a claim. Programme and billed amount come from the statement
/// when it is posted; before it, they are given here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardUse {
    pub txn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billed: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimReversal {
    pub claim: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardStatement {
    pub program: String,
    pub date: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub transactions: Vec<CardTransaction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardTransaction {
    pub id: String,
    pub employee: String,
    pub date: Date,
    /// Billed amount in the programme's currency.
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    pub employee: String,
    pub date: Date,
    /// Bank, cash or payroll clearing account debited.
    pub account: String,
    pub items: Vec<ItemRef>,
}

// ---------------------------------------------------------------- records and state

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpenseRecord {
    pub events: Vec<ExpenseEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClaimKind {
    Original,
    Correction,
    Reversal,
}

/// A card transaction as claimed (business or private).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardCharge {
    pub txn: String,
    pub program: String,
    pub billed: Decimal,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub private: bool,
    /// Amount in the claim currency when the programme bills in another currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Decimal>,
}

impl CardCharge {
    /// Amount of the charge in the claim currency.
    pub fn claim_value(&self) -> Decimal {
        self.value.unwrap_or(self.billed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpenseEvent {
    Advance {
        employee: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trip: Option<String>,
    },
    /// A version of a claim (its card charges as of this version).
    Claim {
        claim: String,
        employee: String,
        currency: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trip: Option<String>,
        kind: ClaimKind,
        #[serde(default)]
        card: Vec<CardCharge>,
        /// Units per per-unit allowance of this version (tiers that cumulate).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        units: BTreeMap<String, Decimal>,
    },
    Statement {
        program: String,
        transactions: Vec<CardTransaction>,
    },
    Recovery {
        employee: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimState {
    pub employee: String,
    pub currency: String,
    pub trip: Option<String>,
    /// Documents of the claim (original, corrections, reversal) in posting order.
    pub documents: Vec<String>,
    /// Card charges of the current version.
    pub card: Vec<CardCharge>,
    pub reversed: bool,
    /// Date of the current version.
    pub date: Date,
    /// Units per per-unit allowance of the current version.
    pub units: BTreeMap<String, Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardTxnState {
    pub program: String,
    pub employee: String,
    pub amount: Decimal,
    pub statement: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpenseState {
    pub claims: BTreeMap<String, ClaimState>,
    /// Card transactions from statements.
    pub cards: BTreeMap<String, CardTxnState>,
}

impl ExpenseState {
    pub fn apply(&mut self, d: &Document) {
        let Some(rec) = &d.expenses else { return };
        for e in &rec.events {
            match e {
                ExpenseEvent::Claim { claim, employee, currency, trip, kind, card, units } => {
                    let c = self.claims.entry(claim.clone()).or_insert_with(|| ClaimState {
                        employee: employee.clone(),
                        currency: currency.clone(),
                        trip: trip.clone(),
                        documents: Vec::new(),
                        card: Vec::new(),
                        reversed: false,
                        date: d.date,
                        units: BTreeMap::new(),
                    });
                    c.documents.push(d.number.clone());
                    c.card = card.clone();
                    c.date = d.date;
                    c.units = units.clone();
                    c.reversed = *kind == ClaimKind::Reversal;
                }
                ExpenseEvent::Statement { program, transactions } => {
                    for t in transactions {
                        self.cards.insert(
                            t.id.clone(),
                            CardTxnState { program: program.clone(), employee: t.employee.clone(), amount: t.amount, statement: d.number.clone() },
                        );
                    }
                }
                ExpenseEvent::Advance { .. } | ExpenseEvent::Recovery { .. } => {}
            }
        }
    }

    /// The live claim that holds a card transaction.
    pub fn claim_of_txn(&self, txn: &str) -> Option<&str> {
        self.claims.iter().find(|(_, c)| !c.reversed && c.card.iter().any(|x| x.txn == txn)).map(|(id, _)| id.as_str())
    }
}

/// Claim and statement documents are changed only by `Correct` and `Reverse`.
pub fn check_reversal(orig: &Document) -> R<()> {
    let Some(rec) = &orig.expenses else { return Ok(()) };
    if rec.events.iter().any(|e| matches!(e, ExpenseEvent::Claim { .. } | ExpenseEvent::Statement { .. })) {
        return Err(Rejection::ReversalBlocked {
            document: orig.number.clone(),
            reason: "an expense claim or card statement is corrected or reversed with the expense requests",
        });
    }
    Ok(())
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = ExpenseState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.expenses {
        return Err("employee-expense state differs from the documents".into());
    }
    let Some(x) = cfg.expenses.as_deref() else { return Ok(()) };
    let mut held: BTreeSet<&str> = BTreeSet::new();
    for (id, c) in &s.claims {
        // A card transaction belongs to one live claim at most.
        if !c.reversed {
            for ch in &c.card {
                if !held.insert(ch.txn.as_str()) {
                    return Err(format!("card transaction {} is in two claims", ch.txn));
                }
            }
        }
        // A reversed claim leaves no cost: its value lines net to zero per account.
        if c.reversed {
            let mut net: BTreeMap<&str, (Decimal, Decimal)> = BTreeMap::new();
            for n in &c.documents {
                let d = st.documents.get(n).ok_or_else(|| format!("claim {id}: document {n} missing"))?;
                for l in d.lines.iter().filter(|l| is_value_line(cfg, x, l)) {
                    let e = net.entry(l.account.as_str()).or_default();
                    e.0 += l.doc;
                    e.1 += l.local;
                }
            }
            if let Some((a, v)) = net.iter().find(|(_, v)| !v.0.is_zero() || !v.1.is_zero()) {
                return Err(format!("reversed claim {id} leaves {v:?} on {a}"));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- reports

/// One item of an employee's account (employee ledger).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerRow {
    pub item: ItemRef,
    pub date: Date,
    pub account: String,
    pub currency: String,
    pub amount: Decimal,
    pub local: Decimal,
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Items of an employee on the reconciliation and advance accounts, in posting order.
pub fn employee_ledger(cfg: &Config, st: &State, employee: &str) -> R<Vec<LedgerRow>> {
    let x = conf(cfg)?;
    let recon = recon_account(cfg, x, employee)?;
    let adv = advance_account(x, &recon);
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in d.lines.iter().filter(|l| l.open_item && l.partner.as_deref() == Some(employee) && (l.account == recon || l.account == adv)) {
            let item = ItemRef { document: d.number.clone(), line: l.no };
            out.push(LedgerRow {
                open: st.open.contains(&item),
                item,
                date: d.date,
                account: l.account.clone(),
                currency: d.line_currency(l).to_string(),
                amount: l.doc,
                local: l.local,
                text: l.text.clone(),
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- helpers

fn invalid(s: String) -> Rejection {
    Rejection::ExpenseInvalid(s)
}

fn conf(cfg: &Config) -> R<&ExpenseConfig> {
    cfg.expenses.as_deref().ok_or_else(|| invalid("employee expenses are not configured".into()))
}

fn neg(v: Decimal) -> Decimal {
    let mut n = -v;
    if n.is_zero() {
        n.set_sign_positive(true);
    }
    n
}

/// Reconciliation account of a vendor-kind partner.
fn partner_account(cfg: &Config, partner: &str, what: &str) -> R<String> {
    let p = cfg.partners.get(partner).ok_or_else(|| invalid(format!("{what} {partner} is not a partner")))?;
    let acc = p.account.clone().ok_or_else(|| invalid(format!("{what} {partner} has no reconciliation account")))?;
    if p.kind != AccountKind::Vendor || account(cfg, &acc)?.kind != AccountKind::Vendor {
        return Err(invalid(format!("{what} {partner} is not a payables partner")));
    }
    Ok(acc)
}

fn recon_account(cfg: &Config, x: &ExpenseConfig, employee: &str) -> R<String> {
    if !x.employees.contains_key(employee) {
        return Err(invalid(format!("unknown employee {employee}")));
    }
    partner_account(cfg, employee, "employee")
}

fn advance_account(x: &ExpenseConfig, recon: &str) -> String {
    x.advance_account.clone().unwrap_or_else(|| recon.to_string())
}

fn gl_account(cfg: &Config, no: &str) -> R<()> {
    if account(cfg, no)?.kind != AccountKind::Gl {
        return Err(invalid(format!("account {no} is not a general-ledger account")));
    }
    Ok(())
}

/// A line of the expense document, translated at the document date.
fn line(cfg: &Config, x: &ExpenseConfig, role: LineRole, account: &str, cur: &str, doc: Decimal, date: Date) -> R<Line> {
    let rt = rt_for(cfg, &x.doc_type);
    let doc = round_to(doc, decimals(cfg, cur)?);
    let local = translate_rt(cfg, rt, doc, cur, &cfg.local_currency, date)?;
    let group = to_group(cfg, rt, doc, local, cur, date)?;
    let mut l = new_line(role, account.to_string());
    (l.doc, l.local, l.group) = (doc, local, group);
    Ok(l)
}

/// A line clearing an open item with its own amounts (historical rates).
fn clearing_line(st: &State, r: &ItemRef, text: &str) -> R<Line> {
    let (_, o) = crate::terms::item_line(st, r)?;
    let mut l = new_line(LineRole::Clearing, o.account.clone());
    l.partner = o.partner.clone();
    l.special = o.special.clone();
    l.assignment = o.assignment.clone();
    (l.doc, l.local, l.group) = (neg(o.doc), neg(o.local), neg(o.group));
    l.text = Some(text.to_string());
    Ok(l)
}

fn push_clearing(st: &State, d: &mut Draft, r: &ItemRef, text: &str) -> R<()> {
    let l = clearing_line(st, r, text)?;
    d.clears.push(r.clone());
    d.clears_own.push(d.lines.len());
    d.lines.push(l);
    Ok(())
}

/// Open items on an account (any currency).
fn open_on<'a>(st: &'a State, account: &'a str) -> impl Iterator<Item = &'a ItemRef> + 'a {
    st.open_by_account.range((account.to_string(), String::new())..).take_while(move |((a, _), _)| a == account).flat_map(|(_, set)| set.iter())
}

/// Lines that carry a claim's value: expense, allowance and tax lines.
fn is_value_line(cfg: &Config, x: &ExpenseConfig, l: &Line) -> bool {
    matches!(l.role, LineRole::Entered | LineRole::Tax)
        && cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Gl)
        && !x.cards.values().any(|p| p.clearing_account == l.account)
}

/// Realised exchange difference of lines cleared at their own (historical) amounts.
fn exchange_difference(cfg: &Config, d: &mut Draft, text: &str) -> R<()> {
    let sl: Decimal = d.lines.iter().map(|l| l.local).sum();
    let sg: Decimal = d.lines.iter().map(|l| l.group).sum();
    if sl.is_zero() && sg.is_zero() {
        return Ok(());
    }
    let (local, group) = (neg(sl), neg(sg));
    let credit = local < Decimal::ZERO || (local.is_zero() && group < Decimal::ZERO);
    let acc = determine_side(cfg, AutoKey::RealisedExchange, None, credit)?;
    let mut l = new_line(LineRole::ExchangeRealised, acc);
    l.doc = round_to(Decimal::ZERO, decimals(cfg, &d.currency)?);
    (l.local, l.group) = (local, group);
    l.text = Some(text.to_string());
    d.lines.push(l);
    Ok(())
}

fn base(x: &ExpenseConfig, date: Date, cur: &str, text: String) -> Draft {
    Draft { doc_type: x.doc_type.clone(), date, currency: cur.to_string(), text, ..Draft::default() }
}

// ---------------------------------------------------------------- posting

pub(crate) fn post(cfg: &Config, st: &State, r: &ExpenseRequest) -> R<Draft> {
    let x = conf(cfg)?;
    match r {
        ExpenseRequest::Advance(a) => advance(cfg, x, a),
        ExpenseRequest::Claim(c) => {
            if st.expenses.claims.contains_key(&c.id) {
                return Err(invalid(format!("claim {} exists: correct or reverse it", c.id)));
            }
            if c.receipts.is_empty() && c.allowances.is_empty() && c.private_card.is_empty() {
                return Err(invalid(format!("claim {} has nothing to claim", c.id)));
            }
            claim(cfg, st, x, c, ClaimKind::Original)
        }
        ExpenseRequest::Correct(c) => {
            live_claim(st, &c.id)?;
            claim(cfg, st, x, c, ClaimKind::Correction)
        }
        ExpenseRequest::Reverse(v) => {
            let old = live_claim(st, &v.claim)?;
            let empty = Claim {
                id: v.claim.clone(),
                employee: old.employee.clone(),
                date: v.date,
                currency: Some(old.currency.clone()),
                trip: old.trip.clone(),
                receipts: Vec::new(),
                allowances: Vec::new(),
                private_card: Vec::new(),
                advance_settlement: AdvanceSettlement::Full,
            };
            claim(cfg, st, x, &empty, ClaimKind::Reversal)
        }
        ExpenseRequest::CardStatement(s) => statement(cfg, st, x, s),
        ExpenseRequest::Recover(v) => recover(cfg, st, x, v),
    }
}

fn live_claim<'a>(st: &'a State, id: &str) -> R<&'a ClaimState> {
    let c = st.expenses.claims.get(id).ok_or_else(|| invalid(format!("unknown claim {id}")))?;
    if c.reversed {
        return Err(invalid(format!("claim {id} is reversed")));
    }
    Ok(c)
}

fn advance(cfg: &Config, x: &ExpenseConfig, a: &Advance) -> R<Draft> {
    let recon = recon_account(cfg, x, &a.employee)?;
    let adv = advance_account(x, &recon);
    if account(cfg, &adv)?.kind != AccountKind::Vendor {
        return Err(invalid(format!("advance account {adv} is not a payables account")));
    }
    gl_account(cfg, &a.account)?;
    let cur = a.currency.clone().unwrap_or_else(|| cfg.local_currency.clone());
    if a.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("advance"));
    }
    check_scale(cfg, &cur, a.amount)?;
    let text = format!("Advance to {}", a.employee);
    let mut d = base(x, a.date, &cur, text.clone());
    d.payment = true;
    let mut e = line(cfg, x, LineRole::Vendor, &adv, &cur, a.amount, a.date)?;
    e.partner = Some(a.employee.clone());
    e.assignment = a.trip.clone();
    e.text = Some(text.clone());
    let mut b = line(cfg, x, LineRole::Entered, &a.account, &cur, neg(a.amount), a.date)?;
    b.text = Some(text);
    d.lines = vec![e, b];
    d.expenses = Some(ExpenseRecord { events: vec![ExpenseEvent::Advance { employee: a.employee.clone(), trip: a.trip.clone() }] });
    Ok(d)
}

/// Amounts split over cost objects by percent; the last share takes the remainder.
/// An amount on one cost object: (amount, cost centre, order or project).
type Share = (Decimal, Option<String>, Option<crate::controlling::ControllingAssign>);

fn split(amount: Decimal, assign: &[CostShare], default_cc: Option<&String>, dp: u32) -> R<Vec<Share>> {
    if assign.is_empty() {
        return Ok(vec![(amount, default_cc.cloned(), None)]);
    }
    let total: Decimal = assign.iter().map(|s| s.percent).sum();
    if total != Decimal::ONE_HUNDRED || assign.iter().any(|s| s.percent <= Decimal::ZERO) {
        return Err(invalid(format!("cost shares add up to {total} %, not 100 %")));
    }
    let mut out = Vec::with_capacity(assign.len());
    let mut used = Decimal::ZERO;
    for (i, s) in assign.iter().enumerate() {
        let v = if i + 1 == assign.len() { amount - used } else { round_to(mul(amount, s.percent)? / Decimal::ONE_HUNDRED, dp) };
        used += v;
        let cc = s.cost_center.clone().filter(|c| !c.is_empty());
        let co = s.controlling.clone().filter(|c| !c.is_empty());
        if !v.is_zero() {
            out.push((v, cc, co));
        }
    }
    Ok(out)
}

/// A card transaction of a claim, resolved against the statement when there is one, with the
/// billing currency of its programme.
fn resolve_card(st: &State, x: &ExpenseConfig, c: &Claim, u: &CardUse, private: bool) -> R<(CardCharge, String)> {
    let (program, billed) = match st.expenses.cards.get(&u.txn) {
        Some(t) => {
            if t.employee != c.employee {
                return Err(invalid(format!("card transaction {} belongs to {}", u.txn, t.employee)));
            }
            if u.billed.is_some_and(|b| b != t.amount) || u.program.as_ref().is_some_and(|p| *p != t.program) {
                return Err(invalid(format!("card transaction {} differs from the statement", u.txn)));
            }
            (t.program.clone(), t.amount)
        }
        None => {
            let p = u.program.clone().ok_or_else(|| invalid(format!("card transaction {} is not on a statement: give its programme", u.txn)))?;
            let b = u.billed.ok_or_else(|| invalid(format!("card transaction {} is not on a statement: give the billed amount", u.txn)))?;
            (p, b)
        }
    };
    let p = x.cards.get(&program).ok_or_else(|| invalid(format!("unknown card programme {program}")))?;
    if billed <= Decimal::ZERO {
        return Err(Rejection::NotPositive("billed amount"));
    }
    if let Some(other) = st.expenses.claim_of_txn(&u.txn).filter(|o| *o != c.id) {
        return Err(invalid(format!("card transaction {} is claimed in {other}", u.txn)));
    }
    Ok((CardCharge { txn: u.txn.clone(), program, billed, private, value: None }, p.currency.clone()))
}

/// Move a card transaction on the clearing account: `amount` (signed) in the programme
/// currency, `value` (signed) in the document currency. The open item of the opposite side is
/// cleared (in another currency: at its own company-currency amounts), else an open item is
/// posted in the document currency.
#[allow(clippy::too_many_arguments)]
fn card_move(
    cfg: &Config,
    st: &State,
    x: &ExpenseConfig,
    d: &mut Draft,
    program: &str,
    txn: &str,
    amount: Decimal,
    value: Decimal,
    text: &str,
) -> R<()> {
    let p = x.cards.get(program).ok_or_else(|| invalid(format!("unknown card programme {program}")))?;
    let mut open: Vec<(ItemRef, String, Decimal)> = Vec::new();
    for r in open_on(st, &p.clearing_account) {
        let (doc, l) = crate::terms::item_line(st, r)?;
        if l.assignment.as_deref() == Some(txn) {
            open.push((r.clone(), doc.line_currency(l).to_string(), l.doc));
        }
    }
    let opposite = |(_, c, v): &&(ItemRef, String, Decimal)| {
        if *c == d.currency {
            *v == -value
        } else if *c == p.currency {
            *v == -amount
        } else {
            (*v > Decimal::ZERO) != (amount > Decimal::ZERO)
        }
    };
    if let Some((r, c, _)) = open.iter().find(opposite) {
        if *c == d.currency {
            return push_clearing(st, d, r, text);
        }
        let mut l = clearing_line(st, r, text)?;
        l.doc = round_to(value, decimals(cfg, &d.currency)?);
        d.clears.push(r.clone());
        d.clears_own.push(d.lines.len());
        d.lines.push(l);
        return Ok(());
    }
    if !open.is_empty() {
        return Err(invalid(format!("card transaction {txn}: the open amount differs or it is already matched")));
    }
    let mut l = line(cfg, x, LineRole::Entered, &p.clearing_account, &d.currency, value, d.date)?;
    l.assignment = Some(txn.to_string());
    l.text = Some(text.to_string());
    d.lines.push(l);
    Ok(())
}

fn conv(cfg: &Config, x: &ExpenseConfig, amount: Decimal, from: &str, to: &str, date: Date) -> R<Decimal> {
    if from == to {
        return Ok(round_to(amount, decimals(cfg, to)?));
    }
    translate_rt(cfg, rt_for(cfg, &x.doc_type), amount, from, to, date)
}

/// Units of per-unit allowances of an employee's other live claims in a fiscal year.
fn prior_units(cfg: &Config, st: &State, c: &Claim, allowance: &str, year: i32) -> R<Decimal> {
    let mut sum = Decimal::ZERO;
    for (id, o) in &st.expenses.claims {
        if *id == c.id || o.reversed || o.employee != c.employee {
            continue;
        }
        if let Some(u) = o.units.get(allowance) {
            if crate::engine::fiscal(cfg, o.date)?.0 == year {
                sum = sum.checked_add(*u).ok_or(Rejection::Overflow)?;
            }
        }
    }
    Ok(sum)
}

/// Amount and tax-free part of `units` per-unit allowance units starting after `prior` units.
fn per_unit_amount(tiers: &[Tier], prior: Decimal, units: Decimal) -> R<(Decimal, Decimal)> {
    let first = tiers.first().ok_or_else(|| invalid("an allowance rate without tiers".into()))?;
    if tiers.iter().all(|t| t.from_units.is_none()) {
        return Ok((mul(units, first.amount)?, mul(units, first.tax_free.unwrap_or(first.amount))?));
    }
    let mut bands: Vec<(Decimal, &Tier)> = tiers.iter().map(|t| (t.from_units.unwrap_or(Decimal::ZERO), t)).collect();
    bands.sort_by_key(|b| b.0);
    if bands.windows(2).any(|w| w.first().map(|a| a.0) == w.get(1).map(|b| b.0)) {
        return Err(invalid("two distance tiers start at the same number of units".into()));
    }
    let end = prior.checked_add(units).ok_or(Rejection::Overflow)?;
    let (mut total, mut free) = (Decimal::ZERO, Decimal::ZERO);
    for (i, (lo, t)) in bands.iter().enumerate() {
        let hi = bands.get(i + 1).map(|b| b.0);
        let from = (*lo).max(prior);
        let to = hi.map_or(end, |h| h.min(end));
        if to <= from {
            continue;
        }
        let n = to - from;
        total = total.checked_add(mul(n, t.amount)?).ok_or(Rejection::Overflow)?;
        free = free.checked_add(mul(n, t.tax_free.unwrap_or(t.amount))?).ok_or(Rejection::Overflow)?;
    }
    Ok((total, free))
}

/// Amount and tax-free part of an allowance per day, reduced for what was provided.
fn per_day_amount(cfg: &Config, a: &AllowanceClaim, al: &Allowance, rate: &AllowanceRate) -> R<(Decimal, Decimal)> {
    if a.days.is_empty() {
        return Err(invalid(format!("allowance {} is paid per day: give the days", a.allowance)));
    }
    let dp = decimals(cfg, &rate.currency)?;
    let mut seen = BTreeSet::new();
    for p in &a.provided {
        if p.day == 0 || p.day as usize > a.days.len() {
            return Err(invalid(format!("allowance {}: day {} is not a day of the claim", a.allowance, p.day)));
        }
        let r = al.reductions.get(&p.item).ok_or_else(|| invalid(format!("allowance {} has no reduction for {}", a.allowance, p.item)))?;
        if r.percent.is_none() && r.amount.is_none() {
            return Err(invalid(format!("reduction {} of allowance {} has neither a percentage nor an amount", p.item, a.allowance)));
        }
        if r.percent.is_some_and(|q| q < Decimal::ZERO || q > Decimal::ONE_HUNDRED) || r.amount.is_some_and(|v| v < Decimal::ZERO) {
            return Err(invalid(format!("reduction {} of allowance {} is negative or above 100 %", p.item, a.allowance)));
        }
        if !seen.insert((p.day, p.item.as_str())) {
            return Err(invalid(format!("allowance {}: {} is given twice for day {}", a.allowance, p.item, p.day)));
        }
    }
    let full = rate.tiers.iter().max_by_key(|t| t.min_hours).map_or(Decimal::ZERO, |t| t.amount);
    let (mut total, mut free) = (Decimal::ZERO, Decimal::ZERO);
    for (i, h) in a.days.iter().enumerate() {
        if !(1..=24).contains(h) {
            return Err(invalid(format!("{h} hours is not a day of 1 to 24 hours")));
        }
        let Some(t) = rate.tiers.iter().filter(|t| t.min_hours <= *h).max_by_key(|t| t.min_hours) else { continue };
        let mut cut = Decimal::ZERO;
        for p in a.provided.iter().filter(|p| p.day as usize == i + 1) {
            let Some(r) = al.reductions.get(&p.item) else { continue };
            let base = match r.base {
                ReductionBase::DayRate => t.amount,
                ReductionBase::FullDayRate => full,
            };
            let pct = match r.percent {
                Some(q) => round_to(mul(base, q)? / Decimal::ONE_HUNDRED, dp),
                None => Decimal::ZERO,
            };
            cut = cut.checked_add(pct).and_then(|v| v.checked_add(r.amount.unwrap_or(Decimal::ZERO))).ok_or(Rejection::Overflow)?;
        }
        let paid = (t.amount - cut).max(Decimal::ZERO);
        let tax_free = (t.tax_free.unwrap_or(t.amount) - cut).max(Decimal::ZERO).min(paid);
        total = total.checked_add(paid).ok_or(Rejection::Overflow)?;
        free = free.checked_add(tax_free).ok_or(Rejection::Overflow)?;
    }
    Ok((total, free))
}

/// Value lines, card charges and per-unit units (of allowances that cumulate) of a claim.
type ClaimValue = (Vec<JournalLine>, Vec<CardCharge>, BTreeMap<String, Decimal>);

/// Gross value lines of a claim (receipts and allowances) as journal lines in claim currency,
/// its card charges, and the units of allowances whose tiers cumulate.
fn value_lines(cfg: &Config, st: &State, x: &ExpenseConfig, c: &Claim, cur: &str) -> R<ClaimValue> {
    let dd = decimals(cfg, cur)?;
    let emp = x.employees.get(&c.employee).ok_or_else(|| invalid(format!("unknown employee {}", c.employee)))?;
    let mut out = Vec::new();
    let mut cards: Vec<CardCharge> = Vec::new();
    let mut units: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut push = |account: &str, amount: Decimal, assign: &[CostShare], code: Option<&String>, text: &str| -> R<()> {
        for (v, cc, co) in split(amount, assign, emp.cost_center.as_ref(), dd)? {
            out.push(JournalLine {
                account: account.to_string(),
                amount: v,
                cost_center: cc,
                controlling: co,
                tax: code.map(|k| crate::tax::LineTax::code(k.as_str())),
                text: Some(text.to_string()),
                ..JournalLine::default()
            });
        }
        Ok(())
    };
    for r in &c.receipts {
        let t = x.expense_types.get(&r.expense_type).ok_or_else(|| invalid(format!("unknown expense type {}", r.expense_type)))?;
        if r.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("receipt amount"));
        }
        let rcur = r.currency.clone().unwrap_or_else(|| cur.to_string());
        check_scale(cfg, &rcur, r.amount)?;
        let converted = || -> R<Decimal> {
            if rcur == cur {
                return Ok(r.amount);
            }
            match r.rate {
                Some(q) if q <= Decimal::ZERO => Err(Rejection::NotPositive("receipt rate")),
                Some(q) => Ok(round_to(mul(r.amount, q)?, dd)),
                None => conv(cfg, x, r.amount, &rcur, cur, r.date),
            }
        };
        let amount = match &r.card {
            Some(u) => {
                let (mut ch, pcur) = resolve_card(st, x, c, u, false)?;
                let v = if pcur == cur {
                    ch.billed
                } else {
                    // Billed in another currency: the receipt in the claim currency, or the
                    // billed amount translated when the receipt is in the billing currency.
                    let v = if rcur != cur && rcur == pcur { conv(cfg, x, ch.billed, &pcur, cur, r.date)? } else { converted()? };
                    ch.value = Some(v);
                    v
                };
                cards.push(ch);
                v
            }
            None => converted()?,
        };
        if amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("receipt amount"));
        }
        let code = t.tax_code.as_ref().filter(|_| t.recoverable && !r.no_tax_invoice);
        let text = r.text.clone().unwrap_or_else(|| r.expense_type.clone());
        push(&t.account, amount, &r.assign, code, &text)?;
    }
    for a in &c.allowances {
        let al = x.allowances.get(&a.allowance).ok_or_else(|| invalid(format!("unknown allowance {}", a.allowance)))?;
        let rate = x
            .rates
            .iter()
            .filter(|q| q.allowance == a.allowance && q.region == a.region && q.valid_from <= a.date)
            .max_by_key(|q| q.valid_from)
            .ok_or_else(|| invalid(format!("no rate for allowance {} in {} on {}", a.allowance, a.region, a.date)))?;
        let (total, free) = if al.per_unit {
            if !a.provided.is_empty() {
                return Err(invalid(format!("allowance {} is paid per unit: it has no reductions per day", a.allowance)));
            }
            let u = a.units.ok_or_else(|| invalid(format!("allowance {} is paid per unit: give the units", a.allowance)))?;
            if u <= Decimal::ZERO {
                return Err(Rejection::NotPositive("units"));
            }
            let mut prior = units.get(&a.allowance).copied().unwrap_or(Decimal::ZERO);
            if al.cumulate {
                let year = crate::engine::fiscal(cfg, c.date)?.0;
                prior = prior.checked_add(prior_units(cfg, st, c, &a.allowance, year)?).ok_or(Rejection::Overflow)?;
                let e = units.entry(a.allowance.clone()).or_default();
                *e = e.checked_add(u).ok_or(Rejection::Overflow)?;
            }
            per_unit_amount(&rate.tiers, prior, u)?
        } else {
            per_day_amount(cfg, a, al, rate)?
        };
        let excess = (total - free).max(Decimal::ZERO);
        let total_c = conv(cfg, x, total, &rate.currency, cur, a.date)?;
        let excess_c = conv(cfg, x, excess, &rate.currency, cur, a.date)?;
        let main = total_c - excess_c;
        if !main.is_zero() {
            push(&al.account, main, &a.assign, None, &a.allowance)?;
        }
        if !excess_c.is_zero() {
            let acc =
                al.excess_account.as_ref().ok_or_else(|| invalid(format!("allowance {} has a taxable excess but no account for it", a.allowance)))?;
            push(acc, excess_c, &a.assign, None, &format!("{} (taxable excess)", a.allowance))?;
        }
    }
    for u in &c.private_card {
        let (mut ch, pcur) = resolve_card(st, x, c, u, true)?;
        if pcur != cur {
            ch.value = Some(conv(cfg, x, ch.billed, &pcur, cur, c.date)?);
        }
        cards.push(ch);
    }
    let mut seen = BTreeSet::new();
    if let Some(ch) = cards.iter().find(|ch| !seen.insert(ch.txn.as_str())) {
        return Err(invalid(format!("card transaction {} is used twice in the claim", ch.txn)));
    }
    Ok((out, cards, units))
}

/// Net value lines and tax items of a claim's documents, negated (for a correction or reversal).
fn negated_value(cfg: &Config, st: &State, x: &ExpenseConfig, old: &ClaimState, date: Date, d: &mut Draft) -> R<()> {
    let mut net: BTreeMap<String, Line> = BTreeMap::new();
    for n in &old.documents {
        let doc = st.documents.get(n).ok_or_else(|| Rejection::DocumentNotFound(n.clone()))?;
        for l in doc.lines.iter().filter(|l| is_value_line(cfg, x, l)) {
            let co = serde_json::to_string(&l.controlling).unwrap_or_default();
            let key = format!(
                "{:?}|{}|{:?}|{co}|{:?}|{:?}|{:?}|{:?}|{:?}",
                l.role, l.account, l.cost_center, l.tax_code, l.profit_center, l.segment, l.functional_area, l.text
            );
            match net.get_mut(&key) {
                Some(e) => {
                    e.doc += l.doc;
                    e.local += l.local;
                    e.group += l.group;
                }
                None => {
                    net.insert(key, l.clone());
                }
            }
        }
        for t in &doc.tax_items {
            let mut t = t.clone();
            for v in [&mut t.base_doc, &mut t.base_local, &mut t.base_group, &mut t.tax_doc, &mut t.tax_local, &mut t.tax_group] {
                *v = neg(*v);
            }
            t.tax_date = date;
            d.tax_items.push(t);
        }
    }
    for l in net.into_values() {
        if l.doc.is_zero() && l.local.is_zero() && l.group.is_zero() {
            continue;
        }
        let mut n = l;
        (n.doc, n.local, n.group) = (neg(n.doc), neg(n.local), neg(n.group));
        n.no = 0;
        n.open_item = false;
        n.split = Vec::new();
        n.extra = Vec::new();
        d.lines.push(n);
    }
    Ok(())
}

fn claim(cfg: &Config, st: &State, x: &ExpenseConfig, c: &Claim, kind: ClaimKind) -> R<Draft> {
    let recon = recon_account(cfg, x, &c.employee)?;
    let cur = c.currency.clone().unwrap_or_else(|| cfg.local_currency.clone());
    decimals(cfg, &cur)?;
    let old = match kind {
        ClaimKind::Original => None,
        _ => {
            let o = live_claim(st, &c.id)?;
            if o.employee != c.employee || o.currency != cur {
                return Err(invalid(format!("claim {}: employee and currency cannot change", c.id)));
            }
            Some(o)
        }
    };
    let (vl, cards, units) = value_lines(cfg, st, x, c, &cur)?;
    let what = match kind {
        ClaimKind::Original => "Expense claim",
        ClaimKind::Correction => "Correction of expense claim",
        ClaimKind::Reversal => "Reversal of expense claim",
    };
    let text = format!("{what} {}", c.id);
    let mut d = if vl.is_empty() {
        base(x, c.date, &cur, text.clone())
    } else {
        // The value lines through the journal (tax determination on gross receipts) against a
        // provisional employee line, which is replaced by the balance below.
        let total: Decimal = vl.iter().map(|l| l.amount).sum();
        let n = vl.len();
        let mut lines = vl;
        lines.push(JournalLine { account: recon.clone(), partner: Some(c.employee.clone()), amount: neg(total), ..JournalLine::default() });
        let j = Journal {
            doc_type: x.doc_type.clone(),
            date: c.date,
            currency: cur.clone(),
            text: text.clone(),
            lines,
            import: false,
            reference: Some(c.id.clone()),
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        };
        let mut d = if crate::tax::routes_journal(cfg, &j) {
            crate::tax::journal(cfg, st, &j, &crate::tax::TaxHeader { gross: true, ..Default::default() })?
        } else {
            crate::engine::journal_draft(cfg, &j)?
        };
        match d.lines.get(n) {
            Some(l) if l.account == recon && l.partner.as_deref() == Some(c.employee.as_str()) => {
                d.lines.remove(n);
            }
            _ => return Err(Rejection::Internal("expense claim: provisional employee line not found".into())),
        }
        d
    };
    d.reference = Some(c.id.clone());
    if let Some(o) = old {
        negated_value(cfg, st, x, o, c.date, &mut d)?;
    }
    // Card transactions: what this version adds or drops against the previous one.
    let before: BTreeMap<&str, &CardCharge> = old.map(|o| o.card.iter().map(|ch| (ch.txn.as_str(), ch)).collect()).unwrap_or_default();
    let after: BTreeMap<&str, &CardCharge> = cards.iter().map(|ch| (ch.txn.as_str(), ch)).collect();
    let mut historical = false;
    for (txn, ch) in &after {
        if !before.contains_key(txn) {
            let n = d.lines.len();
            card_move(cfg, st, x, &mut d, &ch.program, txn, neg(ch.billed), neg(ch.claim_value()), &format!("Card {txn}"))?;
            historical |= d.lines.get(n).is_some_and(|l| l.role == LineRole::Clearing);
        }
    }
    for (txn, ch) in &before {
        if !after.contains_key(txn) {
            let n = d.lines.len();
            card_move(cfg, st, x, &mut d, &ch.program, txn, ch.billed, ch.claim_value(), &format!("Card {txn} no longer claimed"))?;
            historical |= d.lines.get(n).is_some_and(|l| l.role == LineRole::Clearing);
        }
    }
    // Open advances of the trip (any currency) are settled: in full, or up to what the claim
    // owes the employee (the rest of an advance in the claim currency stays open).
    let mut residual = false;
    if kind != ClaimKind::Reversal {
        let adv = advance_account(x, &recon);
        let mut items: Vec<(ItemRef, String)> = Vec::new();
        for r in open_on(st, &adv) {
            let (doc, l) = crate::terms::item_line(st, r)?;
            let is_advance = doc.expenses.as_ref().is_some_and(|e| e.events.iter().any(|v| matches!(v, ExpenseEvent::Advance { .. })));
            if is_advance && l.partner.as_deref() == Some(c.employee.as_str()) && l.assignment == c.trip && l.doc > Decimal::ZERO {
                items.push((r.clone(), doc.line_currency(l).to_string()));
            }
        }
        let mut owed: Decimal = d.lines.iter().map(|l| l.doc).sum();
        let up_to = c.advance_settlement == AdvanceSettlement::UpToClaim;
        let label = format!("Advance settled by claim {}", c.id);
        for (r, icur) in &items {
            let (_, o) = crate::terms::item_line(st, r)?;
            let value = if *icur == cur {
                o.doc
            } else {
                match x.advance_rate {
                    AdvanceRate::Advance => conv(cfg, x, o.local, &cfg.local_currency, &cur, c.date)?,
                    AdvanceRate::ClaimDate => conv(cfg, x, o.doc, icur, &cur, c.date)?,
                }
            };
            if up_to && (owed <= Decimal::ZERO || (value > owed && *icur != cur)) {
                continue;
            }
            if *icur == cur {
                push_clearing(st, &mut d, r, &label)?;
            } else {
                let mut l = clearing_line(st, r, &label)?;
                l.doc = neg(value);
                d.clears.push(r.clone());
                d.clears_own.push(d.lines.len());
                d.lines.push(l);
            }
            historical = true;
            if up_to && value > owed {
                // The part of the advance the claim does not use stays open.
                let rest = value - owed;
                let mut l = new_line(LineRole::Vendor, o.account.clone());
                l.partner = o.partner.clone();
                l.special = o.special.clone();
                l.assignment = o.assignment.clone();
                l.doc = rest;
                l.local = round_to(mul(o.local, rest)? / o.doc, decimals(cfg, &cfg.local_currency)?);
                l.group = round_to(mul(o.group, rest)? / o.doc, decimals(cfg, &cfg.group_currency)?);
                l.text = Some(format!("Advance remaining after claim {}", c.id));
                d.lines.push(l);
                residual = true;
                owed = Decimal::ZERO;
            } else {
                owed -= value;
            }
        }
    }
    // The employee line is the balance: payable (credit) or to be recovered (debit).
    let balance: Decimal = d.lines.iter().map(|l| l.doc).sum();
    if !balance.is_zero() {
        let mut e = line(cfg, x, LineRole::Vendor, &recon, &cur, neg(balance), c.date)?;
        e.partner = Some(c.employee.clone());
        e.assignment = c.trip.clone();
        e.text = Some(text.clone());
        d.lines.push(e);
    }
    if historical {
        exchange_difference(cfg, &mut d, &format!("Exchange difference, claim {}", c.id))?;
    }
    if d.lines.is_empty() {
        return Err(invalid(format!("claim {}: nothing changes", c.id)));
    }
    d.expenses = Some(ExpenseRecord {
        events: vec![ExpenseEvent::Claim {
            claim: c.id.clone(),
            employee: c.employee.clone(),
            currency: cur,
            trip: c.trip.clone(),
            kind,
            card: cards,
            units,
        }],
    });
    if residual {
        if let Some(r) = d.expenses.as_mut() {
            r.events.push(ExpenseEvent::Advance { employee: c.employee.clone(), trip: c.trip.clone() });
        }
    }
    Ok(d)
}

fn statement(cfg: &Config, st: &State, x: &ExpenseConfig, s: &CardStatement) -> R<Draft> {
    let p = x.cards.get(&s.program).ok_or_else(|| invalid(format!("unknown card programme {}", s.program)))?;
    let company = partner_account(cfg, &p.company, "card company")?;
    gl_account(cfg, &p.clearing_account)?;
    if !account(cfg, &p.clearing_account)?.open_items {
        return Err(invalid(format!("card clearing account {} is not managed by open items", p.clearing_account)));
    }
    if s.transactions.is_empty() {
        return Err(invalid("a card statement without transactions".into()));
    }
    let cur = p.currency.clone();
    let text = format!("Card statement {}", s.reference.clone().unwrap_or_else(|| s.program.clone()));
    let mut d = base(x, s.date, &cur, text.clone());
    d.reference = s.reference.clone();
    let mut seen = BTreeSet::new();
    let mut total = Decimal::ZERO;
    let mut historical = false;
    for t in &s.transactions {
        if !seen.insert(t.id.as_str()) || st.expenses.cards.contains_key(&t.id) {
            return Err(invalid(format!("card transaction {} is already on a statement", t.id)));
        }
        if !x.employees.contains_key(&t.employee) {
            return Err(invalid(format!("unknown employee {}", t.employee)));
        }
        if t.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("card transaction"));
        }
        check_scale(cfg, &cur, t.amount)?;
        if let Some(claim) = st.expenses.claim_of_txn(&t.id) {
            let c = st.expenses.claims.get(claim).ok_or_else(|| Rejection::Internal("claim index".into()))?;
            let ch = c.card.iter().find(|ch| ch.txn == t.id).ok_or_else(|| Rejection::Internal("claim index".into()))?;
            if c.employee != t.employee || ch.program != s.program || ch.billed != t.amount {
                return Err(invalid(format!("card transaction {} differs from claim {claim}", t.id)));
            }
        }
        let label = t.text.clone().unwrap_or_else(|| format!("Card {} ({})", t.id, t.employee));
        let n = d.lines.len();
        card_move(cfg, st, x, &mut d, &s.program, &t.id, t.amount, t.amount, &label)?;
        historical |= d.lines.get(n).is_some_and(|l| l.role == LineRole::Clearing);
        total = total.checked_add(t.amount).ok_or(Rejection::Overflow)?;
    }
    let mut v = line(cfg, x, LineRole::Vendor, &company, &cur, neg(total), s.date)?;
    v.partner = Some(p.company.clone());
    v.text = Some(text);
    d.lines.push(v);
    if historical {
        exchange_difference(cfg, &mut d, "Exchange difference, card statement")?;
    }
    d.expenses = Some(ExpenseRecord { events: vec![ExpenseEvent::Statement { program: s.program.clone(), transactions: s.transactions.clone() }] });
    Ok(d)
}

fn recover(cfg: &Config, st: &State, x: &ExpenseConfig, v: &Recovery) -> R<Draft> {
    let recon = recon_account(cfg, x, &v.employee)?;
    let adv = advance_account(x, &recon);
    gl_account(cfg, &v.account)?;
    if v.items.is_empty() {
        return Err(invalid("a recovery needs the items it recovers".into()));
    }
    let mut cur: Option<String> = None;
    let mut seen = BTreeSet::new();
    for r in &v.items {
        if !seen.insert(r) || !st.open.contains(r) {
            return Err(invalid(format!("item {}/{} is not open", r.document, r.line)));
        }
        let (doc, l) = crate::terms::item_line(st, r)?;
        if l.partner.as_deref() != Some(v.employee.as_str()) || (l.account != recon && l.account != adv) || l.doc <= Decimal::ZERO {
            return Err(invalid(format!("item {}/{} is not an amount the employee owes", r.document, r.line)));
        }
        let c = doc.line_currency(l).to_string();
        if cur.as_ref().is_some_and(|x| *x != c) {
            return Err(invalid("the items of a recovery are in one currency".into()));
        }
        cur = Some(c);
    }
    let cur = cur.unwrap_or_else(|| cfg.local_currency.clone());
    let text = format!("Recovery from {}", v.employee);
    let mut d = base(x, v.date, &cur, text.clone());
    d.payment = true;
    for r in &v.items {
        push_clearing(st, &mut d, r, &text)?;
    }
    let total: Decimal = d.lines.iter().map(|l| l.doc).sum();
    let mut b = line(cfg, x, LineRole::Entered, &v.account, &cur, neg(total), v.date)?;
    b.text = Some(text.clone());
    d.lines.push(b);
    exchange_difference(cfg, &mut d, &format!("Exchange difference, {text}"))?;
    d.expenses = Some(ExpenseRecord { events: vec![ExpenseEvent::Recovery { employee: v.employee.clone() }] });
    Ok(d)
}
