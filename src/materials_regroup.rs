//! GR/IR regrouping at a key date with expected input tax and foreign-currency valuation
//! (the materials spec MAT-152, MAT-153).
//!
//! Standard practice: the regrouping run presents received-not-invoiced and
//! invoiced-not-received balances on their own balance-sheet accounts (`GrirRegroup`, as the
//! plain request). Optionally:
//! - expected input tax: on goods received and not yet invoiced the liability is shown gross;
//!   the tax the order line's tax code will bring (deductible components) is debited to an
//!   "input tax not yet invoiced" account and added to the liability. The amounts come from
//!   the one implementation of the tax settings (`tax_gaps::grir_expected_tax_on`, TAX-033);
//!   a run asking for it while `tax.grir_expected_tax` is set is refused (it would post twice);
//! - foreign-currency valuation: the open balance of a receipt in foreign currency is valued at
//!   the key-date rate; the difference to its book value goes to unrealised exchange loss or
//!   gain against the target account (received: liability; invoiced: asset).
//!
//! Everything is reversed on the next day, like the plain regrouping. The open document amounts
//! are the current ones, so the run belongs at the key date before later postings.

use crate::engine::{decimals, new_line, round_to, translate, Draft};
use crate::logistics::R;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Accounts of the extended regrouping (`mm.regroup`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegroupSettings {
    /// Input tax not yet invoiced (expected input tax), asset.
    #[serde(default)]
    pub expected_tax_account: Option<String>,
    /// Unrealised exchange loss and gain of the foreign-currency valuation.
    #[serde(default)]
    pub fx_loss_account: Option<String>,
    #[serde(default)]
    pub fx_gain_account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirRegroupRun {
    pub date: Date,
    #[serde(default)]
    pub expected_tax: bool,
    #[serde(default)]
    pub fx_valuation: bool,
}

fn line(cfg: &Config, acc: &str, local: Decimal, date: Date) -> R<Line> {
    let mut x = new_line(LineRole::Entered, acc.to_string());
    let group = if cfg.group_currency == cfg.local_currency {
        local
    } else {
        round_to(translate(cfg, local, &cfg.local_currency, &cfg.group_currency, date)?, decimals(cfg, &cfg.group_currency)?)
    };
    (x.doc, x.local, x.group) = (local, local, group);
    Ok(x)
}

fn need<'a>(x: &'a Option<String>, field: &'static str) -> R<&'a str> {
    x.as_deref().filter(|a| !a.is_empty()).ok_or(Rejection::HeaderFieldRequired { field })
}

pub(crate) fn run(cfg: &Config, st: &State, r: &GrirRegroupRun) -> R<Draft> {
    let g = cfg.grir_regroup.as_ref().ok_or(Rejection::NothingToClear)?;
    let set = cfg.inventory.regroup.clone().unwrap_or_default();
    // The regrouping already shows the expected input tax when the tax settings ask for it:
    // asking the run for it as well would post it twice (the ledger spec decision 39).
    if r.expected_tax && cfg.tax.grir_expected_tax.is_some() {
        return Err(Rejection::StockRule {
            key: "GR/IR regrouping".to_string(),
            reason: "expected input tax is set in the tax settings and on the run: set it in one place only",
        });
    }
    let mut d = match crate::materials::grir_regroup(cfg, st, r.date) {
        Ok(d) => d,
        Err(Rejection::NothingToClear) if cfg.grir_regroup.is_some() => Draft {
            doc_type: g.doc_type.clone(),
            date: r.date,
            currency: cfg.local_currency.clone(),
            reverse_on: Some(r.date.add_days(1)),
            ..Draft::default()
        },
        Err(e) => return Err(e),
    };
    d.text = format!("GR/IR regrouping at {} (extended)", r.date);
    let dl = decimals(cfg, &cfg.local_currency)?;
    let book = crate::materials::grir_as_of(st, r.date);
    let mut extra = Vec::new();
    for (po, (local, _)) in &book {
        if local.is_zero() {
            continue;
        }
        let received = *local > Decimal::ZERO;
        let target = if received { &g.received_target } else { &g.invoiced_target };
        if r.fx_valuation {
            let Some(o) = st.open_receipts.get(po) else { continue };
            if o.currency == cfg.local_currency || o.doc.is_zero() {
                continue;
            }
            let valued = round_to(translate(cfg, o.doc, &o.currency, &cfg.local_currency, r.date)?, dl);
            // Positive balances are credits (liability): a higher valuation is a loss.
            let diff = valued - *local;
            if diff.is_zero() {
                continue;
            }
            let (pl, amount) = if diff > Decimal::ZERO {
                (need(&set.fx_loss_account, "exchange loss account")?, diff)
            } else {
                (need(&set.fx_gain_account, "exchange gain account")?, diff)
            };
            extra.push(line(cfg, pl, amount, r.date)?);
            extra.push(line(cfg, target, -amount, r.date)?);
        }
    }
    d.lines.extend(extra);
    if r.expected_tax {
        // One implementation of the expected input tax: the tax settings' (TAX-033), here on
        // the account of the extended run.
        let acc = need(&set.expected_tax_account, "expected input tax account")?;
        d.lines.extend(crate::tax_gaps::grir_expected_tax_on(cfg, st, r.date, &g.received_target, acc)?);
    }
    if d.lines.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    Ok(d)
}
