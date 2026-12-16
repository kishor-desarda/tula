//! Agency business: the company arranges a supply between a supplier and a customer and never
//! owns the goods, so the settled volume is neither its revenue nor its cost (unlike an agent
//! item of a revenue contract, `revenue::agent`, where the company itself bills the customer).
//!
//! A settlement document (`AgencySettlement`) records one supply:
//! * central payment: the customer owes the company the volume (Dr customer) and the company
//!   owes the supplier the volume (Cr supplier); the customer pays the company and the company
//!   pays the supplier (payment on behalf, through the ordinary payment and clearing requests).
//!   With del credere the company also guarantees the customer's payment and earns a del
//!   credere commission for it.
//! * commission only: supplier and customer settle between them; the company only earns its
//!   commission.
//!
//! Commission and del credere commission are percentages of the volume. They are either
//! deducted from what the company owes the supplier (central payment only) or accrued (Dr
//! commission receivable) and billed to the supplier periodically by a remuneration list
//! (`RemunerationList`: Dr supplier / Cr commission receivable, at the settlements' own
//! company and group amounts). `posting_list` and `open_commissions` are the lists of the
//! settlements and of what a remuneration list would bill.

use super::*;
use crate::engine::round_to;
use std::collections::{BTreeMap, BTreeSet};

/// Accounts of the agency business.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgencyConfig {
    /// Commission income.
    pub commission_income: String,
    /// Del credere commission income; none = the commission income account.
    pub del_credere_income: Option<String>,
    /// Commissions earned and not yet billed to the supplier.
    pub commission_receivable: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgencyMode {
    /// The company collects from the customer and pays the supplier.
    #[default]
    CentralPayment,
    /// Supplier and customer settle between them; the company earns its commission only.
    CommissionOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommissionHandling {
    /// Accrued and billed to the supplier by a remuneration list.
    #[default]
    Listed,
    /// Deducted from the amount owed to the supplier (central payment only).
    Deducted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgencySettlement {
    /// Settlement number (one document per number).
    pub settlement: String,
    pub doc_type: String,
    pub date: Date,
    pub currency: String,
    pub supplier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_account: Option<String>,
    /// Customer the goods were supplied to (required for central payment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_account: Option<String>,
    #[serde(default)]
    pub mode: AgencyMode,
    /// Settled volume (the supplier's invoice value) in the document currency.
    pub volume: Decimal,
    /// Commission in % of the volume.
    pub commission_pct: Decimal,
    /// Del credere commission in % of the volume (central payment only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub del_credere_pct: Option<Decimal>,
    #[serde(default)]
    pub handling: CommissionHandling,
    /// The supplier's invoice number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemunerationList {
    /// List number.
    pub list: String,
    pub doc_type: String,
    pub date: Date,
    pub supplier: String,
    /// Settlements in this currency up to this date are billed.
    pub currency: String,
    pub through: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgencyRecord {
    pub settlement: String,
    pub supplier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<String>,
    pub mode: AgencyMode,
    pub handling: CommissionHandling,
    pub currency: String,
    pub volume: Decimal,
    pub commission: Decimal,
    pub del_credere: Decimal,
    /// Commission receivable accrued (listed handling): document, company, group currency.
    pub receivable: (Decimal, Decimal, Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListRecord {
    pub list: String,
    pub supplier: String,
    pub currency: String,
    pub through: Date,
    pub settlements: Vec<String>,
    pub total: Decimal,
}

/// One row of the posting list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostingListRow {
    pub document: String,
    pub date: Date,
    pub settlement: String,
    pub supplier: String,
    pub customer: Option<String>,
    pub currency: String,
    pub volume: Decimal,
    pub commission: Decimal,
    pub del_credere: Decimal,
    /// Remuneration list that billed the commission (listed handling).
    pub list: Option<String>,
}

#[derive(Default)]
pub struct Register<'a> {
    pub settlements: BTreeMap<String, (&'a Document, &'a AgencyRecord)>,
    pub lists: BTreeMap<String, (&'a Document, &'a ListRecord)>,
    /// Settlement -> remuneration list that billed it.
    pub listed: BTreeMap<String, String>,
}

pub fn register(st: &State) -> Register<'_> {
    let mut r = Register::default();
    for d in live(st) {
        match d.commerce.as_deref() {
            Some(CommerceRecord::AgencySettlement(a)) => {
                r.settlements.insert(a.settlement.clone(), (d, a));
            }
            Some(CommerceRecord::RemunerationList(l)) => {
                for s in &l.settlements {
                    r.listed.insert(s.clone(), l.list.clone());
                }
                r.lists.insert(l.list.clone(), (d, l));
            }
            _ => {}
        }
    }
    r
}

/// Settlements dated from `from` through `to`, in posting order.
pub fn posting_list(st: &State, from: Date, to: Date) -> Vec<PostingListRow> {
    let r = register(st);
    let mut out: Vec<PostingListRow> = r
        .settlements
        .values()
        .filter(|(d, _)| d.date >= from && d.date <= to)
        .map(|(d, a)| PostingListRow {
            document: d.number.clone(),
            date: d.date,
            settlement: a.settlement.clone(),
            supplier: a.supplier.clone(),
            customer: a.customer.clone(),
            currency: a.currency.clone(),
            volume: a.volume,
            commission: a.commission,
            del_credere: a.del_credere,
            list: r.listed.get(&a.settlement).cloned(),
        })
        .collect();
    let pos: BTreeMap<&str, usize> = st.order.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    out.sort_by_key(|row| pos.get(row.document.as_str()).copied().unwrap_or(usize::MAX));
    out
}

/// Accrued commissions of a supplier in a currency through a date not yet billed:
/// settlement -> (document, commission receivable in document currency).
pub fn open_commissions(st: &State, supplier: &str, currency: &str, through: Date) -> BTreeMap<String, (String, Decimal)> {
    let r = register(st);
    r.settlements
        .iter()
        .filter(|(id, (d, a))| {
            a.supplier == supplier
                && a.currency == currency
                && a.handling == CommissionHandling::Listed
                && d.date <= through
                && !a.receivable.0.is_zero()
                && !r.listed.contains_key(*id)
        })
        .map(|(id, (d, a))| (id.clone(), (d.number.clone(), a.receivable.0)))
        .collect()
}

fn settings(c: &CommerceConfig) -> R<&AgencyConfig> {
    c.agency.as_ref().ok_or_else(|| Rejection::CommerceInvalid("agency business is not configured (setting commerce.agency)".into()))
}

pub(crate) fn settlement(cfg: &Config, c: &CommerceConfig, st: &State, r: &AgencySettlement) -> R<Draft> {
    let ac = settings(c)?;
    let dc_pct = r.del_credere_pct.unwrap_or_default();
    bounded(&[r.volume, r.commission_pct, dc_pct])?;
    let dd = scale(cfg, &r.currency, &[r.volume])?;
    if r.settlement.trim().is_empty() {
        return invalid("settlement number missing");
    }
    if register(st).settlements.contains_key(&r.settlement) {
        return invalid(format!("agency settlement {} is already posted", r.settlement));
    }
    if r.volume <= Decimal::ZERO {
        return Err(Rejection::NotPositive("volume"));
    }
    let hundred = Decimal::ONE_HUNDRED;
    if r.commission_pct < Decimal::ZERO || dc_pct < Decimal::ZERO || add(r.commission_pct, dc_pct)? > hundred {
        return invalid("commission percentages must be from 0 to 100 in all");
    }
    if r.mode == AgencyMode::CommissionOnly && (!dc_pct.is_zero() || r.handling == CommissionHandling::Deducted) {
        return invalid("del credere and deducted commission need central payment");
    }
    let supplier = super::partner_account(cfg, &r.supplier, r.supplier_account.as_deref(), AccountKind::Vendor)?;
    let commission = round_to(crate::engine::mul(r.volume, r.commission_pct)? / hundred, dd);
    let del_credere = round_to(crate::engine::mul(r.volume, dc_pct)? / hundred, dd);
    let fee = add(commission, del_credere)?;
    crate::engine::account(cfg, &ac.commission_income)?;
    let dc_account = ac.del_credere_income.clone().unwrap_or_else(|| ac.commission_income.clone());
    crate::engine::account(cfg, &dc_account)?;
    let ln = |role: LineRole, account: &str, amount: Decimal| line(cfg, &r.doc_type, &r.currency, r.date, role, account, amount);
    let mut lines = Vec::new();
    let mut receivable = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    if r.mode == AgencyMode::CentralPayment {
        let cust = r.customer.as_deref().ok_or_else(|| Rejection::CommerceInvalid("central payment needs the customer".into()))?;
        let customer = super::partner_account(cfg, cust, r.customer_account.as_deref(), AccountKind::Customer)?;
        let mut l = ln(LineRole::Customer, &customer, r.volume)?;
        l.partner = Some(cust.to_string());
        l.text = Some(format!("Agency settlement {}", r.settlement));
        lines.push(l);
        let owed = if r.handling == CommissionHandling::Deducted { sub(r.volume, fee)? } else { r.volume };
        if !owed.is_zero() {
            let mut l = ln(LineRole::Vendor, &supplier, -owed)?;
            l.partner = Some(r.supplier.clone());
            l.text = Some(format!("Agency settlement {}", r.settlement));
            lines.push(l);
        }
    }
    if r.handling == CommissionHandling::Listed && !fee.is_zero() {
        let mut l = ln(LineRole::Entered, &ac.commission_receivable, fee)?;
        l.assignment = Some(r.settlement.clone());
        l.text = Some(format!("Commission {} to bill to {}", r.settlement, r.supplier));
        receivable = (l.doc, l.local, l.group);
        lines.push(l);
    }
    for (account, amount, text) in [(&ac.commission_income, commission, "Commission"), (&dc_account, del_credere, "Del credere commission")] {
        if !amount.is_zero() {
            let mut l = ln(LineRole::Entered, account, -amount)?;
            l.text = Some(format!("{text} {}", r.settlement));
            lines.push(l);
        }
    }
    if lines.len() < 2 {
        return invalid(format!("agency settlement {}: nothing to post (commission only with no commission)", r.settlement));
    }
    let rec = AgencyRecord {
        settlement: r.settlement.clone(),
        supplier: r.supplier.clone(),
        customer: r.customer.clone(),
        mode: r.mode,
        handling: r.handling,
        currency: r.currency.clone(),
        volume: r.volume,
        commission,
        del_credere,
        receivable,
    };
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: format!("Agency settlement {}", r.settlement),
        reference: r.reference.clone().or_else(|| Some(r.settlement.clone())),
        lines,
        commerce: Some(CommerceRecord::AgencySettlement(rec)),
        ..Draft::default()
    })
}

pub(crate) fn remuneration_list(cfg: &Config, c: &CommerceConfig, st: &State, r: &RemunerationList) -> R<Draft> {
    let ac = settings(c)?;
    if r.list.trim().is_empty() {
        return invalid("list number missing");
    }
    let reg = register(st);
    if reg.lists.contains_key(&r.list) {
        return invalid(format!("remuneration list {} is already posted", r.list));
    }
    let supplier = super::partner_account(cfg, &r.supplier, r.supplier_account.as_deref(), AccountKind::Vendor)?;
    let open = open_commissions(st, &r.supplier, &r.currency, r.through);
    if open.is_empty() {
        return invalid(format!("no commissions of {} in {} to bill through {}", r.supplier, r.currency, r.through));
    }
    let mut lines = Vec::new();
    let (mut d, mut l, mut g) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for id in open.keys() {
        let Some((_, a)) = reg.settlements.get(id) else { continue };
        let (rd, rl, rg) = a.receivable;
        let mut x = line_with(LineRole::Entered, &ac.commission_receivable, -rd, -rl, -rg);
        x.assignment = Some(id.clone());
        x.text = Some(format!("Commission {id} billed"));
        lines.push(x);
        d = add(d, rd)?;
        l = add(l, rl)?;
        g = add(g, rg)?;
    }
    let mut v = line_with(LineRole::Vendor, &supplier, d, l, g);
    v.partner = Some(r.supplier.clone());
    v.text = Some(format!("Remuneration list {}", r.list));
    lines.insert(0, v);
    let rec = ListRecord {
        list: r.list.clone(),
        supplier: r.supplier.clone(),
        currency: r.currency.clone(),
        through: r.through,
        settlements: open.keys().cloned().collect(),
        total: d,
    };
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: format!("Remuneration list {} {}", r.list, r.supplier),
        reference: Some(r.list.clone()),
        lines,
        commerce: Some(CommerceRecord::RemunerationList(rec)),
        ..Draft::default()
    })
}

/// Settlements and lists unique; a list bills only listed settlements of its supplier and
/// currency that count, each once, and its supplier line is their total; a settlement's
/// commission and receivable agree with its lines.
pub(crate) fn audit(st: &State) -> Result<(), String> {
    let mut settlements: BTreeMap<String, AgencyRecord> = BTreeMap::new();
    let mut lists = BTreeSet::new();
    let mut billed = BTreeSet::new();
    for d in live(st) {
        match d.commerce.as_deref() {
            Some(CommerceRecord::AgencySettlement(a)) => {
                if settlements.insert(a.settlement.clone(), a.clone()).is_some() {
                    return Err(format!("agency settlement {} posted twice", a.settlement));
                }
                let open: Decimal = d
                    .lines
                    .iter()
                    .filter(|l| l.assignment.as_deref() == Some(a.settlement.as_str()) && l.role == LineRole::Entered)
                    .map(|l| l.doc)
                    .sum();
                if open != a.receivable.0 {
                    return Err(format!("{}: commission receivable {open} differs from the record {}", d.number, a.receivable.0));
                }
            }
            Some(CommerceRecord::RemunerationList(l)) => {
                if !lists.insert(l.list.clone()) {
                    return Err(format!("remuneration list {} posted twice", l.list));
                }
                let mut total = Decimal::ZERO;
                for s in &l.settlements {
                    let Some(a) = settlements.get(s) else { return Err(format!("{}: settlement {s} not found before the list", d.number)) };
                    if a.supplier != l.supplier || a.currency != l.currency || a.handling != CommissionHandling::Listed {
                        return Err(format!("{}: settlement {s} does not belong on the list", d.number));
                    }
                    if !billed.insert(s.clone()) {
                        return Err(format!("{}: settlement {s} billed twice", d.number));
                    }
                    total = total.saturating_add(a.receivable.0);
                }
                let vendor: Decimal = d.lines.iter().filter(|x| x.role == LineRole::Vendor).map(|x| x.doc).sum();
                if total != l.total || vendor != total {
                    return Err(format!("{}: list total {} differs from its settlements {total}", d.number, l.total));
                }
            }
            _ => {}
        }
    }
    Ok(())
}
