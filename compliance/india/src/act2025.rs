//! Income-tax Act 2025 (STA-055): from the tax year starting 1 April 2026 deduction and
//! collection at source are charged under the new Act's sections and reported on its forms.
//! The withholding types of a company keep the 1961 Act section numbers they were set up
//! with; this module gives the number and form that apply on a date:
//!
//! * deductions dated before 1 April 2026: the 1961 Act numbers and forms, unchanged;
//! * from 1 April 2026: the new Act's numbers by default (392 for salary and the old 192 and
//!   192A; 393 for the other deductions: 393(1) payments to residents, 393(2) non-residents,
//!   the old 195, 393(3) payments to any person; 394 collection at source); forms 138 salary,
//!   140 residents, 144 non-residents, 143 collection at source (Income-tax Rules 2026, CBDT
//!   Notification 22/2026, G.S.R. 198(E) of 20 March 2026, in force 1 April 2026).
//!
//! A company overrides any default with company attributes (`Config.localization.company`):
//! `in.section.<1961 section>` and `in.form.<1961 form>` give the number to use from
//! 1 April 2026 (e.g. a sub-section or table item of section 393). Sections without a default
//! (and without an attribute) keep their 1961 number.
//!
//! The posting hook ([`crate::India`]) records on every document with withholding items the
//! Act in force (`in.act`, "1961" or "2025") and per withholding type the section that
//! applies (`in.section.<type>`).

use ledger_kernel::withholding::WhtItem;
use ledger_kernel::{Config, Date};

/// First day of the first tax year under the Income-tax Act 2025.
pub const FROM: Date = Date::new(2026, 4, 1);

/// "194-IA", "194 ia" -> "194IA".
pub fn norm(section: &str) -> String {
    section.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_uppercase).collect()
}

/// The Act in force for a deduction or collection dated `date`: "1961" or "2025".
pub fn act_on(date: Date) -> &'static str {
    if date < FROM {
        "1961"
    } else {
        "2025"
    }
}

fn default_section(old: &str) -> Option<&'static str> {
    match old {
        "192" | "192A" => Some("392"),
        s if s.starts_with("206C") => Some("394"),
        s if s.starts_with("193") || s.starts_with("194") || s.starts_with("195") || s.starts_with("196") => Some("393"),
        _ => None,
    }
}

fn default_form(old: &str) -> Option<&'static str> {
    match old {
        "24Q" => Some("138"),
        "26Q" => Some("140"),
        "27Q" => Some("144"),
        "27EQ" => Some("143"),
        _ => None,
    }
}

/// Section of a deduction under a 1961 Act section `old` dated `date`.
pub fn section(cfg: &Config, old: &str, date: Date) -> String {
    let n = norm(old);
    if date < FROM {
        return old.to_string();
    }
    if let Some(v) = cfg.localization.company.get(&format!("in.section.{n}")) {
        return v.clone();
    }
    default_section(&n).map_or_else(|| old.to_string(), str::to_string)
}

/// Return form for a 1961 Act form `old` (24Q, 26Q, 27Q, 27EQ) for deductions dated `date`.
pub fn form(cfg: &Config, old: &str, date: Date) -> String {
    let n = norm(old);
    if date < FROM {
        return old.to_string();
    }
    if let Some(v) = cfg.localization.company.get(&format!("in.form.{n}")) {
        return v.clone();
    }
    default_form(&n).map_or_else(|| old.to_string(), str::to_string)
}

/// Return form of a withholding item: the kernel's form (the type's, else by kind and
/// partner) mapped to the Act in force at the item's date.
pub fn return_form(cfg: &Config, w: &WhtItem) -> String {
    form(cfg, &ledger_kernel::withholding::form_of(cfg, w), w.date)
}
