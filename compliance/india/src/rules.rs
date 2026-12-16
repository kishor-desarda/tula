//! India's law-driven values for the kernel's generic, configurable mechanisms. The kernel
//! holds no country's values: a company that uses this pack takes them from here, a company
//! elsewhere configures its own.
//!
//! * Used capital goods (CGST Act s.18(6), CGST Rules 40(2) and 44(6)): the input tax credit
//!   taken is reduced by 5 percentage points per quarter or part of a quarter
//!   ([`used_goods_rule`], [`configure_used_goods`]).
//! * Interest on goods and services tax paid late (CGST Act s.50(1)): 18 % a year
//!   ([`GST_LATE_INTEREST_PCT`], [`with_gst_interest`]).
//! * Micro and small suppliers (MSMED Act 2006 ss.15, 16): payment within 45 days at most;
//!   interest at three times the bank rate, compounded with monthly rests
//!   ([`msme_interest_terms`], [`configure_msme`]).
//! * Cheques are valid for three months from their date (Reserve Bank of India)
//!   ([`CHEQUE_VALIDITY_DAYS`], [`configure_banking`]).

use ledger_kernel::assets::gst::UsedGoodsRule;
use ledger_kernel::tax_pay::TaxPaymentToAuthority;
use ledger_kernel::{AccountKind, Compounding, Config, Date, DayCount, InterestTerms};
use rust_decimal::Decimal;

/// Percentage points the credit on used capital goods is reduced by per period.
pub const USED_GOODS_REDUCTION_PCT: i64 = 5;
/// Length of that period in months (a quarter); a part of a quarter counts as a whole one.
pub const USED_GOODS_PERIOD_MONTHS: u32 = 3;
/// Interest on tax paid after its due date, % a year.
pub const GST_LATE_INTEREST_PCT: i64 = 18;
/// Longest payment period that may be agreed with a micro or small supplier (days).
pub const MSME_MAX_DAYS: i64 = 45;
/// Interest owed to a micro or small supplier: this multiple of the bank rate.
pub const MSME_BANK_RATE_MULTIPLE: i64 = 3;
/// Days a cheque can be presented.
pub const CHEQUE_VALIDITY_DAYS: i64 = 90;

/// Reduction of the credit taken on used capital goods: 5 points per quarter or part.
pub fn used_goods_rule() -> UsedGoodsRule {
    UsedGoodsRule { reduction_pct: Decimal::from(USED_GOODS_REDUCTION_PCT), period_months: USED_GOODS_PERIOD_MONTHS, part_counts: true }
}

/// Set the used-goods rule of the company's asset settings to India's.
pub fn configure_used_goods(cfg: &mut Config) {
    cfg.assets.used_goods_rule = Some(used_goods_rule());
}

/// A payment of tax to the authority with India's interest rate when the request names none.
pub fn with_gst_interest(mut r: TaxPaymentToAuthority) -> TaxPaymentToAuthority {
    if r.interest_pct.is_none() {
        r.interest_pct = Some(Decimal::from(GST_LATE_INTEREST_PCT));
    }
    r
}

/// Interest terms owed to micro and small suppliers: three times the bank rate (valid from
/// `from`), actual days over 365, compounded with monthly rests, on the supplier's invoices.
pub fn msme_interest_terms(bank_rate: Decimal, from: Date) -> InterestTerms {
    InterestTerms {
        day_count: DayCount::Actual365,
        rates: vec![(from, bank_rate * Decimal::from(MSME_BANK_RATE_MULTIPLE))],
        tolerance_days: 0,
        minimum_amount: None,
        only_debit_items: true,
        compounding: Some(Compounding::MonthlyRests),
    }
}

/// India's rules for micro and small suppliers: payment terms at most 45 days for suppliers
/// flagged in the payment data, and the interest terms `code` ([`msme_interest_terms`])
/// given to every vendor the payment rules cover (micro or small, not a trader).
pub fn configure_msme(cfg: &mut Config, code: &str, bank_rate: Decimal, from: Date) {
    cfg.banking.msme_max_days = Some(MSME_MAX_DAYS);
    cfg.interest_terms.insert(code.to_string(), msme_interest_terms(bank_rate, from));
    let covered: Vec<String> = cfg
        .partners
        .iter()
        .filter(|(id, p)| p.kind == AccountKind::Vendor && ledger_kernel::statutory::msme::covered(cfg, id).is_some())
        .map(|(id, _)| id.clone())
        .collect();
    for id in covered {
        if let Some(p) = cfg.partners.get_mut(&id) {
            p.interest = Some(code.to_string());
        }
    }
}

/// India's cheque validity (three months, as 90 days).
pub fn configure_banking(cfg: &mut Config) {
    cfg.banking.cheque_validity_days = Some(CHEQUE_VALIDITY_DAYS);
}
