//! Write-off of an unrealised export bill (TRD-065). Under the foreign-exchange regulations
//! (Master Direction on Export of Goods and Services) an outstanding export bill may be
//! written off by the exporter itself up to 5 % of the export proceeds realised in the
//! previous calendar year (10 % for a status holder), by the authorised dealer bank up to
//! 10 %; beyond that only with the approval of the Reserve Bank. The percentages are the
//! defaults of [`Limits`] and can be set per company.
//!
//! [`request`] checks the limit and the approval and builds the kernel request: a clearing of
//! the customer item in its own currency with one extra line of the same amount to the
//! write-off account, so the item is cleared at its book value and nothing else is posted.
//! The recovery of export incentives that follows a write-off is TRD-060 (kernel request
//! `IncentiveRecovery`).

use ledger_kernel::items::ItemRequest;
use ledger_kernel::locale::refuse;
use ledger_kernel::settle::{ClearingEx, ClearingExtra};
use ledger_kernel::state::State;
use ledger_kernel::{AccountKind, Clearing, ClearingMode, Config, Date, ItemRef, JournalLine, Rejection, Request};
use rust_decimal::Decimal;

/// Who approved the write-off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    /// The exporter itself (self write-off).
    Exporter,
    /// The authorised dealer bank, with its reference.
    Bank(String),
    /// The Reserve Bank, with its reference (no limit).
    Reserve(String),
}

/// Write-off limits in % of the export proceeds realised in the previous calendar year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub exporter_pct: Decimal,
    pub status_holder_pct: Decimal,
    pub bank_pct: Decimal,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { exporter_pct: Decimal::from(5), status_holder_pct: Decimal::from(10), bank_pct: Decimal::from(10) }
    }
}

/// A write-off of one export bill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteOff {
    pub date: Date,
    pub doc_type: String,
    /// The open customer item of the export bill.
    pub item: ItemRef,
    /// Expense account the bill is written off to.
    pub account: String,
    pub approval: Approval,
    /// The exporter holds a status (export house) recognised by the trade policy.
    pub status_holder: bool,
    /// Export proceeds realised in the previous calendar year (company currency).
    pub realised_previous_year: Decimal,
    /// Bills already written off in this calendar year under the same approval route
    /// (company currency).
    pub written_off_before: Decimal,
}

/// The kernel request that writes the bill off, after the checks of the regulations.
pub fn request(cfg: &Config, st: &State, w: &WriteOff, limits: &Limits) -> Result<Request, Rejection> {
    let id = crate::ID;
    if !st.open.contains(&w.item) {
        return Err(refuse(id, format!("export bill {}/{} is not open", w.item.document, w.item.line)));
    }
    let (doc, line) = ledger_kernel::terms::item_line(st, &w.item)?;
    let partner = line.partner.clone().ok_or_else(|| refuse(id, "the item has no customer"))?;
    if cfg.partners.get(&partner).map(|p| p.kind) != Some(AccountKind::Customer) || line.doc <= Decimal::ZERO {
        return Err(refuse(id, "only an open customer invoice can be written off as an export bill"));
    }
    if doc.currency == cfg.local_currency {
        return Err(refuse(id, "an export bill is in foreign currency"));
    }
    let pct = match &w.approval {
        Approval::Exporter if w.status_holder => Some(limits.status_holder_pct),
        Approval::Exporter => Some(limits.exporter_pct),
        Approval::Bank(r) | Approval::Reserve(r) if r.trim().is_empty() => return Err(refuse(id, "the approval needs a reference")),
        Approval::Bank(_) => Some(limits.bank_pct),
        Approval::Reserve(_) => None,
    };
    if let Some(pct) = pct {
        let limit = (w.realised_previous_year * pct / Decimal::ONE_HUNDRED).round_dp(2);
        let total = w.written_off_before.checked_add(line.local).ok_or(Rejection::Overflow)?;
        if total > limit {
            return Err(refuse(id, format!("write-off of {total} is more than the limit of {limit} ({pct} % of {})", w.realised_previous_year)));
        }
    }
    let reference = match &w.approval {
        Approval::Exporter => None,
        Approval::Bank(r) | Approval::Reserve(r) => Some(r.clone()),
    };
    let clearing = Clearing {
        date: w.date,
        doc_type: w.doc_type.clone(),
        currency: doc.currency.clone(),
        account: line.account.clone(),
        partner: Some(partner),
        items: vec![w.item.clone()],
        bank: None,
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: format!("Export bill {} written off", doc.number),
        reference,
        assignment: None,
        discount_override: vec![(w.item.clone(), Decimal::ZERO)],
        payment_run: false,
    };
    let write_off = JournalLine {
        account: w.account.clone(),
        partner: None,
        amount: line.doc,
        text: Some(format!("Write-off of export bill {}", doc.number)),
        ..Default::default()
    };
    let extra = ClearingExtra { extra_lines: vec![write_off], ..ClearingExtra::default() };
    Ok(Request::Items(ItemRequest::ClearingEx(ClearingEx { clearing, extra })))
}
