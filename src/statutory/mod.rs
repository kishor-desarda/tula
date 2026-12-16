//! Indian statutory reporting (the statutory spec): pure functions over the kernel
//! state that give the data and checks of the statutory returns and disclosures. Nothing is
//! filed and nothing is posted here.
//!
//! * `gst`: outward statement tables, summary return, their reconciliation, supplier
//!   statement matching at invoice level, input-credit reconciliation, interest.
//! * `einv`: e-invoice and e-way bill completeness and validity.
//! * `tds`: deposit due dates (per section and recipient type, holidays), interest, return
//!   due dates and late fee, certificate due dates, return defects, expense disallowance.
//! * `sch3`: Schedule III (Division II) layout, balance check, presentation rounding,
//!   ageing schedules of trade receivables and payables, ratios.
//! * `msme`: section 43B(h) disallowance, MSMED disclosure, half-yearly MSME return.
//! * `caro`: statutory dues outstanding, section 43B dues, related-party register.
//! * `amend`: amendments of reported invoices; `annual`: annual return and turnover
//!   reconciliation.
//! * `statements`: Division II profit and loss with OCI and EPS, cash flow headings.
//! * `registers`: MSME classification, disputed dues, count discrepancies, statements to
//!   banks, loans and guarantees given, defaults in repayment of borrowings.
//! * `fixed_assets`: fixed-asset register, physical verification, title deeds.
//! * `tds_return`: deductee rows with reasons, challan-wise return layout, lower-deduction
//!   certificate use, withholding payable reconciliation, specified-person rate.

pub mod amend;
pub mod annual;
pub mod caro;
pub mod einv;
pub mod fixed_assets;
pub mod gst;
pub mod msme;
pub mod registers;
pub mod sch3;
pub mod statements;
pub mod tds;
pub mod tds_return;

use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// MSMED Act category of a supplier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MsmeCategory {
    #[default]
    Micro,
    Small,
    Medium,
}

/// MSME data of a supplier (STA-080).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MsmeData {
    pub category: MsmeCategory,
    /// Registration (Udyam) number.
    pub registration: Option<String>,
    /// Registered as a trader: outside the payment rules.
    pub trader: bool,
    /// Days agreed in writing; none = no written agreement (15 days).
    pub agreed_days: Option<i64>,
}

/// Classification of a trade receivable for the ageing schedule (STA-064).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CreditClass {
    #[default]
    Good,
    SignificantIncrease,
    Impaired,
}

/// An account that holds statutory dues (CARO 3(vii), section 43B).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DuesAccount {
    pub account: String,
    pub name: String,
    /// Day of the following month on which an amount booked in a month is due (e.g. 7 for
    /// TDS, 15 for provident fund, 20 for GST); none = due on the posting date.
    pub due_day: Option<u32>,
    /// The due is a tax, contribution, bonus or leave payment deductible only on payment
    /// (section 43B).
    pub section_43b: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatutoryConfig {
    /// Supplier -> MSME data; a supplier with only the payment-program MSME flag counts as a
    /// micro enterprise without written agreement.
    pub msme: BTreeMap<String, MsmeData>,
    /// Bank rate of the central bank (% a year) for MSMED interest (three times it).
    pub msme_bank_rate: Option<Decimal>,
    /// Invoice value above which an inter-state supply to an unregistered person is
    /// reported invoice-wise (default 1,00,000).
    pub b2cl_limit: Option<Decimal>,
    /// E-invoice applies (aggregate turnover above the threshold) and the 30-day limit
    /// applies (large taxpayers).
    pub einvoice: bool,
    pub einvoice_30_days: bool,
    /// Check the item data of the e-invoice too: quantity of goods items and the export
    /// details (shipping bill, port) of exports of goods (STA-032).
    pub einvoice_item_data: bool,
    /// Consignment value above which an e-way bill is required (default 50,000).
    pub eway_limit: Option<Decimal>,
    /// HSN digits required in the summary (4 or 6; default 6).
    pub hsn_digits: Option<usize>,
    /// TDS interest months counted date to date instead of by calendar month.
    pub tds_interest_date_to_date: bool,
    /// Deposit due-date rules of tax deducted or collected per section and recipient type,
    /// first match wins; none matching = the law (STA-042).
    pub deposit_rules: Vec<tds::DepositRule>,
    /// The company deducts tax on virtual digital assets as a specified person (deposit
    /// within 30 days from the month end).
    pub deductor_vda_specified_person: bool,
    /// Days on which tax cannot be deposited: a deposit due date on one moves to the next
    /// working day (list weekends too if they count).
    pub holidays: BTreeSet<Date>,
    pub dues: Vec<DuesAccount>,
    pub receivable_class: BTreeMap<String, CreditClass>,
    /// Partners that are related parties (Ind AS 24) and partners struck off the register.
    pub related_parties: BTreeSet<String>,
    pub struck_off: BTreeSet<String>,
    /// Disputed dues (STA-091).
    pub disputes: Vec<registers::Dispute>,
    /// Count discrepancy per class of inventory reported from this % (default 10; STA-093).
    pub inventory_discrepancy_pct: Option<Decimal>,
    /// Quarterly statements to banks and the stock accounts they are compared with (STA-094).
    pub bank_statements: Vec<registers::BankStatement>,
    pub stock_accounts: BTreeSet<String>,
    /// Accounts of loans and advances given (partner lines) and guarantees given (STA-095).
    pub loan_accounts: BTreeSet<String>,
    pub guarantees: Vec<registers::GuaranteeGiven>,
    /// Repayment schedule of borrowings (STA-096).
    pub instalments: Vec<registers::Instalment>,
    /// Fixed-asset register settings, physical verification results and title deeds
    /// (STA-069, STA-092).
    pub fixed_assets: fixed_assets::FixedAssetRegisterConfig,
}

/// Documents that count: neither reversed nor reversals.
pub(crate) fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// Fiscal year (April to March by the company setting) of a date: the year it starts in.
pub(crate) fn fy_start(cfg: &Config, date: Date) -> Date {
    let m = cfg.fiscal_year_start_month.clamp(1, 12);
    let y = if date.m >= m { date.y } else { date.y - 1 };
    Date::new(y, m, 1)
}

/// Due date of an open item: from its terms and baseline, else the baseline or posting date.
pub(crate) fn due_of(cfg: &Config, st: &State, d: &Document, l: &Line) -> Date {
    let it = ItemRef { document: d.number.clone(), line: l.no };
    let baseline = st.baselines.get(&it).copied().or(l.baseline).unwrap_or(d.date);
    match &l.terms {
        Some(t) => crate::terms::due_dates(cfg, t, baseline).map_or(baseline, |x| x.net),
        None => baseline,
    }
}

/// Clearing date of an item, unless it was cleared by its own reversal.
pub(crate) fn paid_on(st: &State, it: &ItemRef) -> Option<Date> {
    let (by, on) = st.cleared.get(it)?;
    if st.documents.get(by).is_some_and(|d| d.reverses.as_deref() == Some(it.document.as_str())) {
        return None;
    }
    Some(*on)
}

/// Whole calendar months from the month of `from` to the month of `to`, both counted.
pub(crate) fn calendar_months(from: Date, to: Date) -> i64 {
    if to < from {
        return 0;
    }
    (i64::from(to.y) * 12 + i64::from(to.m)) - (i64::from(from.y) * 12 + i64::from(from.m)) + 1
}

/// Months from `from` to `to` date to date, a started month counting as a month.
pub(crate) fn started_months(from: Date, to: Date) -> i64 {
    if to <= from {
        return 0;
    }
    let mut n: i64 = 0;
    while from.add_months(u32::try_from(n).unwrap_or(u32::MAX), None) < to {
        n += 1;
        if n > 1200 {
            break;
        }
    }
    n
}
