//! Foreign-exchange periods for exports and imports, dated by the regulations in force
//! (the trade spec, decision T-D3).
//!
//! * Up to 13 November 2025: export proceeds within nine months, shipment against an export
//!   advance within one year, import payment within six months of shipment, import within six
//!   months of an advance paid abroad (three years for capital goods).
//! * From 14 November 2025 (export regulations as amended 13 November 2025): export proceeds
//!   within fifteen months, shipment against an advance within three years.
//! * From 5 June 2026 (amendment of that date): export proceeds again within nine months; the
//!   three years for advances stay.
//! * From 1 October 2026 (export and import regulations of 2026, as amended 22 September
//!   2026): export proceeds within nine months of shipment (goods) or invoice (services),
//!   twelve months when invoiced or settled in rupees; no period for shipment against an
//!   advance; import payments and imports against advances as the contract says.
//!
//! The rule in force at the date the period starts (shipment, invoice, advance) applies.
//! A period set in `TradeConfig` replaces these defaults for every date.

use crate::model::Date;

/// Export regulations as amended on 13 November 2025, in force on publication.
pub const RELIEF_2025: Date = Date::new(2025, 11, 14);
/// Amendment of 5 June 2026: export proceeds back to nine months.
pub const REVERT_2026: Date = Date::new(2026, 6, 5);
/// Export and import regulations of 2026 in force.
pub const EXIM_2026: Date = Date::new(2026, 10, 1);

/// Months to realise export proceeds for an export shipped (goods) or invoiced (services) on
/// `start`; `rupee` = invoiced or settled in rupees.
pub fn realisation_months(start: Date, rupee: bool) -> u32 {
    if start >= EXIM_2026 {
        if rupee {
            12
        } else {
            9
        }
    } else if (RELIEF_2025..REVERT_2026).contains(&start) {
        15
    } else {
        9
    }
}

/// Months to ship against an export advance received on `start`; none = no period in the
/// regulations (the contract governs).
pub fn export_advance_months(start: Date) -> Option<u32> {
    if start >= EXIM_2026 {
        None
    } else if start >= RELIEF_2025 {
        Some(36)
    } else {
        Some(12)
    }
}

/// Months from shipment to pay for an import shipped on `start`; none = the contract.
pub fn import_payment_months(start: Date) -> Option<u32> {
    (start < EXIM_2026).then_some(6)
}

/// Months from an advance paid abroad on `start` to the import; none = the contract.
pub fn import_advance_months(start: Date, capital: bool) -> Option<u32> {
    (start < EXIM_2026).then_some(if capital { 36 } else { 6 })
}
