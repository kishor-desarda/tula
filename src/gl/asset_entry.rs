//! Fixed-asset lines inside a G/L document (GL-006): one journal posts the asset register and
//! the ledger. Each assigned line goes through the asset logic: a debit or credit memo is an
//! acquisition of the line's amount; a retirement line is a sale whose revenue is the line's
//! credit amount (cost and accumulated depreciation leave the asset, the gain or loss is
//! posted). The other journal lines (bank, vendor, customer, ...) carry the other side.

use crate::assets::{self, Acquisition, AssetKey, Offset, Proceeds, RetireItem, Retirement, RevenueSplit, Share};
use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// What an asset line does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetLineKind {
    /// Acquisition (debit) or acquisition credit memo (credit).
    #[default]
    Acquisition,
    /// Retirement with revenue: the line's credit amount is the revenue.
    Retirement,
}

/// Which journal line (1-based) is an asset line, and for what.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetAssign {
    pub line: u32,
    pub asset: String,
    #[serde(default)]
    pub kind: AssetLineKind,
    /// Asset transaction type; none = the default of the kind.
    #[serde(default)]
    pub ttype: Option<String>,
    /// Retirement only: the part that leaves; none = the whole asset.
    #[serde(default)]
    pub share: Option<Share>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetEntry {
    pub journal: Journal,
    pub assets: Vec<AssetAssign>,
}

pub(crate) fn asset_entry(cfg: &Config, st: &State, r: &AssetEntry) -> R<Draft> {
    if r.assets.is_empty() {
        return Err(Rejection::GlInvalid("an asset entry needs at least one asset line".into()));
    }
    if r.journal.currency != cfg.local_currency {
        return Err(Rejection::GlInvalid("asset lines need a company-currency document".into()));
    }
    let n = r.journal.lines.len();
    for (i, a) in r.assets.iter().enumerate() {
        let no = usize::try_from(a.line).map_err(|_| Rejection::Overflow)?;
        if no == 0 || no > n || r.assets.iter().skip(i + 1).any(|x| x.line == a.line) {
            return Err(Rejection::GlInvalid(format!("asset line {} is not a single line of the journal", a.line)));
        }
    }
    let assign = |i: usize| r.assets.iter().find(|a| usize::try_from(a.line).ok() == Some(i + 1));
    // The account of an asset line comes from the asset (its class accounts are posted
    // automatically only); the typed account is ignored. The plain journal checks run with a
    // G/L account of the entry in its place.
    let stand_in = r
        .journal
        .lines
        .iter()
        .enumerate()
        .filter(|(i, _)| assign(*i).is_none())
        .map(|(_, l)| &l.account)
        .find(|a| cfg.accounts.get(*a).is_some_and(|x| x.kind == AccountKind::Gl && !x.automatic_only))
        .ok_or_else(|| Rejection::GlInvalid("an asset entry needs a G/L line besides its asset lines".into()))?
        .clone();
    let mut j = r.journal.clone();
    for (i, l) in j.lines.iter_mut().enumerate() {
        if assign(i).is_some() {
            if l.partner.as_deref().is_some_and(|p| !p.is_empty()) {
                return Err(Rejection::GlInvalid(format!("asset line {} cannot carry a partner", i + 1)));
            }
            l.account = stand_in.clone();
        }
    }
    let mut d = crate::engine::journal_draft(cfg, &j)?;
    let mut out: Vec<Line> = Vec::with_capacity(d.lines.len() + 4 * r.assets.len());
    let mut posting = assets::AssetPosting::default();
    for (i, l) in std::mem::take(&mut d.lines).into_iter().enumerate() {
        let Some(a) = (if i < n { assign(i) } else { None }) else {
            out.push(l);
            continue;
        };
        let (lines, values, messages) = asset_line(cfg, st, &d, &l, i + 1, a, &stand_in)?;
        d.messages.extend(messages);
        // The asset side must replace the journal line exactly, or the document would no
        // longer balance (an area that does not post to the ledger, for example).
        let sum = lines.iter().try_fold(Decimal::ZERO, |s, x| s.checked_add(x.local).ok_or(Rejection::Overflow))?;
        if sum != l.local {
            return Err(Rejection::GlInvalid(format!("asset line {} does not post {} to the ledger", i + 1, l.local)));
        }
        out.extend(lines);
        posting.values.extend(values.values);
        posting.grir.extend(values.grir);
    }
    d.lines = out;
    d.assets = Some(posting);
    Ok(d)
}

/// The ledger lines and register values of one asset line (journal line `no`).
#[allow(clippy::too_many_arguments)]
fn asset_line(
    cfg: &Config,
    st: &State,
    d: &Draft,
    l: &Line,
    no: usize,
    a: &AssetAssign,
    stand_in: &str,
) -> R<(Vec<Line>, assets::AssetPosting, Vec<crate::rules::Message>)> {
    let m = assets::master(cfg, &a.asset)?;
    let (draft, offset_account, offset_amount) = match a.kind {
        AssetLineKind::Acquisition => {
            if a.share.is_some() {
                return Err(Rejection::GlInvalid(format!("asset line {} is an acquisition and takes no share", no)));
            }
            let acq = Acquisition {
                asset: a.asset.clone(),
                date: d.date,
                value_date: None,
                ttype: a.ttype.clone(),
                currency: d.currency.clone(),
                amount: l.doc,
                offset: Offset::Account(stand_in.to_string()),
                quantity: None,
                area_amounts: Default::default(),
                accumulated: None,
                orig_date: None,
                tax: Vec::new(),
                reason: None,
                reference: None,
                text: String::new(),
            };
            (assets::post::acquisition(cfg, st, &acq)?, stand_in.to_string(), -l.local)
        }
        AssetLineKind::Retirement => {
            let revenue = -l.local;
            if revenue <= Decimal::ZERO {
                return Err(Rejection::GlInvalid(format!("retirement line {} must be a credit (the revenue)", no)));
            }
            let ret = Retirement {
                items: vec![RetireItem { asset: a.asset.clone(), share: a.share.unwrap_or(Share::Full) }],
                date: d.date,
                value_date: None,
                ttype: a.ttype.clone(),
                proceeds: Proceeds::Clearing(revenue),
                split: RevenueSplit::ByCost,
                reason: None,
                text: String::new(),
                used_goods_gst: None,
                output_tax: None,
            };
            let clearing = assets::account(cfg, m, &cfg.assets.leading_area, AssetKey::RetirementClearing)?;
            (assets::post::retirement(cfg, st, &ret)?, clearing, revenue)
        }
    };
    // Drop the asset logic's own offsetting line: the journal's other lines take its place.
    let mut lines = draft.lines;
    let at = lines
        .iter()
        .position(|x| x.account == offset_account && x.local == offset_amount && x.partner.is_none())
        .ok_or_else(|| Rejection::GlInvalid(format!("asset line {} does not post to the ledger", no)))?;
    lines.remove(at);
    Ok((lines, draft.assets.unwrap_or_default(), draft.messages))
}
