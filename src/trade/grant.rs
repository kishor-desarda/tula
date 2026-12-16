//! Duty saved under the capital-goods scheme accounted as a government grant (TRD-038,
//! Ind AS 20, owner option T-D2; the default stays disclosure as a contingent liability).
//!
//! The grant is the customs duty that would have been cost of the asset (basic duty,
//! surcharge, other duties; IGST would have been input credit and is no grant). It is
//! recognised gross (asset debited, deferred income credited) and released to income in the
//! proportion of the export obligation met. A redeemed licence releases the rest; a default
//! releases the share met and reverses the unmet share against the asset, whose duty is then
//! paid and capitalised (TRD-037).
//!
//! The run posts the difference between what the licence calls for at its date and what
//! earlier runs posted, so it can be repeated after every export.

use super::*;
use crate::engine::{decimals, div, mul, round_to, Draft};
use crate::trade::customs::local_line;

/// Accounts of the grant accounting; none = the option is not chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrantAccounts {
    /// Deferred grant income (liability).
    pub deferred: String,
    /// Grant income released.
    pub income: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalGrant {
    pub doc_type: String,
    pub date: Date,
    pub licence: String,
    /// The asset (or capital work in progress) account the imported goods were capitalised on.
    pub asset_account: String,
}

/// What a grant run posted (company currency, positive).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRecord {
    pub licence: String,
    pub recognised: Decimal,
    pub released: Decimal,
    /// Unmet share reversed against the asset after a default.
    pub reversed: Decimal,
}

/// Grant of a licence: cost duties foregone on its bills of entry.
pub fn grant_of(st: &State, licence: &str) -> Decimal {
    report::register(st)
        .boes
        .values()
        .flat_map(|(_, b)| b.items.iter())
        .filter(|i| i.foregone && i.licence.as_deref() == Some(licence))
        .map(BoeItemRecord::cost_duty)
        .fold(Decimal::ZERO, Decimal::saturating_add)
}

/// Totals posted so far for a licence: (recognised, released, reversed).
pub fn posted(st: &State, licence: &str) -> (Decimal, Decimal, Decimal) {
    let mut t = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for d in live(st) {
        if let Some(TradeRecord::Grant(g)) = d.trade.as_deref() {
            if g.licence == licence {
                t.0 = t.0.saturating_add(g.recognised);
                t.1 = t.1.saturating_add(g.released);
                t.2 = t.2.saturating_add(g.reversed);
            }
        }
    }
    t
}

pub(crate) fn capital_grant(cfg: &Config, st: &State, r: &CapitalGrant) -> R<Draft> {
    let Some(acc) = cfg.trade.grant.as_ref() else {
        return invalid("grant accounting of duty saved is not chosen (trade setting grant)");
    };
    let lic = cfg.trade.licences.get(&r.licence).ok_or_else(|| Rejection::TradeInvalid(format!("licence {} not found", r.licence)))?;
    if lic.scheme != Scheme::CapitalGoods {
        return invalid(format!("licence {} is not a capital-goods licence", r.licence));
    }
    crate::engine::account(cfg, &r.asset_account)?;
    crate::engine::account(cfg, &acc.deferred)?;
    crate::engine::account(cfg, &acc.income)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let status = report::licence_status(cfg, st, &r.licence, r.date)?;
    let grant = grant_of(st, &r.licence);
    let met_share = if status.redeemed || status.obligation <= Decimal::ZERO {
        Decimal::ONE
    } else {
        div(status.fulfilled, status.obligation)?.min(Decimal::ONE)
    };
    let release_target = round_to(mul(grant, met_share)?, dl);
    let sub = |a: Decimal, b: Decimal| a.checked_sub(b).ok_or(Rejection::Overflow);
    let reverse_target = if status.defaulted { sub(grant, release_target)? } else { Decimal::ZERO };
    let (recognised, released, reversed) = posted(st, &r.licence);
    let rec = GrantRecord {
        licence: r.licence.clone(),
        recognised: sub(grant, recognised)?,
        released: sub(release_target, released)?,
        reversed: sub(reverse_target, reversed)?,
    };
    if rec.recognised < Decimal::ZERO || rec.released < Decimal::ZERO || rec.reversed < Decimal::ZERO {
        return invalid(format!("licence {}: grant postings exceed what the licence calls for", r.licence));
    }
    let mut lines = Vec::new();
    let mut pair = |dr: &str, cr: &str, amount: Decimal, text: &str| -> R<()> {
        if amount.is_zero() {
            return Ok(());
        }
        for (a, x) in [(dr, amount), (cr, -amount)] {
            let mut l = local_line(cfg, &r.doc_type, r.date, LineRole::Entered, a, x)?;
            l.text = Some(format!("{text}, licence {}", r.licence));
            lines.push(l);
        }
        Ok(())
    };
    pair(&r.asset_account, &acc.deferred, rec.recognised, "Duty saved recognised as grant")?;
    pair(&acc.deferred, &acc.income, rec.released, "Grant released as the export obligation is met")?;
    pair(&acc.deferred, &r.asset_account, rec.reversed, "Grant of the unmet obligation reversed")?;
    if lines.is_empty() {
        return invalid(format!("licence {}: nothing to post", r.licence));
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Capital-goods grant, licence {}", r.licence),
        lines,
        reference: Some(r.licence.clone()),
        trade: Some(TradeRecord::Grant(rec)),
        ..Draft::default()
    })
}
