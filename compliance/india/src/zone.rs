//! Own unit in a special economic zone or an export-oriented unit (TRD-040): bonded
//! procurement as a regime of its own. The unit imports duty free under its bond-cum-legal
//! undertaking (SEZ Act 2005 s.26, SEZ Rules 2006 r.22; Foreign Trade Policy chapter 6): the
//! duties are assessed but foregone, recorded against the unit's authorisation, and the duty
//! foregone may not exceed the amount of the bond. The unit's export obligation is its net
//! foreign exchange, which the kernel already reports (`trade::regime::net_foreign_exchange`).
//!
//! Set-up ([`configure`]): the unit's authorisation is a kernel licence without an export
//! obligation in value ([`authorisation`]); the company attributes `in.zone.licence` and
//! `in.zone.bond` name it and the bond amount. The posting hook ([`crate::India`]) then
//! refuses a bill of entry of the unit with an item not imported under the authorisation, and
//! one whose duty foregone would take the total under the authorisation above the bond.

use ledger_kernel::locale::refuse;
use ledger_kernel::state::State;
use ledger_kernel::trade::{Licence, Scheme, TradeRequest};
use ledger_kernel::{Config, Date, Rejection, Request};
use rust_decimal::Decimal;

/// Company attribute: the licence id of the unit's authorisation.
pub const LICENCE: &str = "in.zone.licence";
/// Company attribute: amount of the unit's bond (company currency).
pub const BOND: &str = "in.zone.bond";

/// The unit's authorisation as a kernel licence: duty-free imports, no import entitlement and
/// no export obligation in value, valid from `issued` to `valid_until`.
pub fn authorisation(issued: Date, valid_until: Date) -> Licence {
    Licence { scheme: Scheme::AdvanceAuthorisation, issued, valid_until: Some(valid_until), ..Licence::default() }
}

/// Make the company a zone unit: its authorisation `licence` and its bond.
pub fn configure(cfg: &mut Config, licence: &str, auth: Licence, bond: Decimal) {
    cfg.trade.licences.insert(licence.to_string(), auth);
    cfg.localization.company.insert(LICENCE.to_string(), licence.to_string());
    cfg.localization.company.insert(BOND.to_string(), bond.normalize().to_string());
}

/// The unit's authorisation and bond, when the company is a zone unit.
pub fn unit(cfg: &Config) -> Result<Option<(String, Decimal)>, Rejection> {
    let Some(lic) = cfg.localization.company.get(LICENCE) else { return Ok(None) };
    let bond = match cfg.localization.company.get(BOND) {
        Some(b) => b.parse::<Decimal>().map_err(|_| refuse(crate::ID, format!("zone unit bond {b} is not an amount")))?,
        None => return Err(refuse(crate::ID, "zone unit without a bond amount (in.zone.bond)")),
    };
    Ok(Some((lic.clone(), bond)))
}

/// Duty foregone under the unit's authorisation up to `date`.
pub fn duty_foregone(cfg: &Config, st: &State, date: Date) -> Result<Decimal, Rejection> {
    match unit(cfg)? {
        Some((lic, _)) => Ok(ledger_kernel::trade::report::licence_status(cfg, st, &lic, date)?.duty_saved),
        None => Ok(Decimal::ZERO),
    }
}

/// The hook's check of a request of a zone unit.
pub(crate) fn check(cfg: &Config, st: &State, req: &Request) -> Result<(), Rejection> {
    let Request::Trade(t) = req else { return Ok(()) };
    let TradeRequest::BillOfEntry(b) = t.as_ref() else { return Ok(()) };
    let Some((lic, bond)) = unit(cfg)? else { return Ok(()) };
    if let Some(it) = b.items.iter().find(|i| i.licence.as_deref() != Some(lic.as_str())) {
        return Err(refuse(
            crate::ID,
            format!("bill of entry {}: item {} of a zone unit is not procured under its bond (licence {lic})", b.number, it.description),
        ));
    }
    // Preview the bill (the kernel is pure) and count its duty foregone with the earlier ones.
    let preview = ledger_kernel::post(cfg, st, req)?;
    let mut after = st.clone();
    after.apply(preview)?;
    let total = ledger_kernel::trade::report::licence_status(cfg, &after, &lic, b.be_date)?.duty_saved;
    if total > bond {
        return Err(refuse(crate::ID, format!("bill of entry {}: duty foregone {total} would exceed the unit's bond of {bond}", b.number)));
    }
    Ok(())
}
