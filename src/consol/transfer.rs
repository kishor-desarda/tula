//! Transfer of the shares of a subsidiary from one group unit to another (CON-081).
//!
//! The unit is configured with its new holder (`Unit.held_by`, none = the parent) and its
//! original acquisition: goodwill and the first consolidation are carried over unchanged. The
//! sale is inside the group: the seller's gain is eliminated and the buyer's price is
//! eliminated against the seller's carrying amount. The holding chain, and so the group share
//! and the NCI, follow the new holder from the start of the year of the transfer. What the
//! NCIs of the seller and the buyer gain or give up is a transaction with owners (Ind AS
//! 110.23): the seller's NCI keeps its share of the gain, but not as profit of the group, and
//! the buyer's NCI does not get a share of the price paid above the eliminated carrying amount.

use super::*;
use serde::{Deserialize, Serialize};

/// The whole holding in a unit sold by one group unit to another (CON-081).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareTransfer {
    /// Unit that held the shares before (the seller).
    pub from: String,
    /// Price the new holder paid (group currency), on its investment item.
    pub price: Decimal,
    /// The seller's carrying amount of the holding sold (group currency); default the
    /// investment eliminated for the unit (consideration, previous interest, stake changes and
    /// capital subscriptions).
    #[serde(default)]
    pub cost: Option<Decimal>,
    /// Profit and loss item of the seller that carries its gain or loss on the sale.
    pub gain_item: String,
    /// Investment item of the new holder; default the acquisition's investment item.
    #[serde(default)]
    pub investment_item: Option<String>,
    /// Date of the transfer; none = the start of the fiscal year of the key date. A transfer in
    /// an earlier year finds the seller's gain in its retained earnings.
    #[serde(default)]
    pub date: Option<Date>,
    /// Partial transfer (CON-086): the direct share (% of the unit) the new holder bought; the
    /// seller keeps the rest of `Unit.share`, so the unit is held by both. None = the whole
    /// holding. `cost` is then the carrying amount of the part sold (default the investment
    /// eliminated pro rata).
    #[serde(default)]
    pub share: Option<Decimal>,
}

/// Seller and share moved of a partial transfer (CON-086).
pub(crate) fn partial_share(u: &Unit) -> Option<(String, Decimal)> {
    let t = u.acquisition.as_ref()?.transfer.as_ref()?;
    t.share.map(|s| (t.from.clone(), s))
}

/// The seller's direct share of a unit held by two group units after a partial transfer
/// (CON-086), at the start (after the transfer) and after each stake or capital change, in
/// the order of `capital::timeline`. The transfer counts first; a change named for the seller
/// (`holder`) moves the seller's share, a capital change with `seller_share` sets it, any other
/// change is the new holder's.
pub(crate) fn seller_path(u: &Unit, fy_start: Date) -> Option<(String, Decimal, Vec<Decimal>)> {
    let (seller, moved) = partial_share(u)?;
    let acq = u.acquisition.as_ref()?;
    let start = u.share.checked_sub(moved).unwrap_or_default();
    let (mut total, mut kept) = (u.share, start);
    let mut out = Vec::new();
    for ev in capital::timeline(acq, fy_start) {
        let after = ev.share_after(total);
        let delta = after.checked_sub(total).unwrap_or_default();
        let by_seller = ev.holder() == Some(seller.as_str());
        kept = match ev {
            capital::ShareEvent::Capital(c) if c.seller_share.is_some() => c.seller_share.unwrap_or(kept),
            _ if by_seller => kept.checked_add(delta).unwrap_or_default(),
            _ => kept,
        };
        total = after;
        out.push(kept);
    }
    Some((seller, start, out))
}

/// The seller's direct share now (after all changes) of a unit with two holders (CON-086).
pub(crate) fn seller_share_now(u: &Unit, fy_start: Date) -> Option<(String, Decimal)> {
    let (seller, start, path) = seller_path(u, fy_start)?;
    Some((seller, path.last().copied().unwrap_or(start)))
}

impl Work<'_> {
    /// The investment eliminated for a unit in total (group currency).
    pub(super) fn investment_eliminated(acq: &Acquisition) -> Decimal {
        acq.consideration
            + acq.previous.as_ref().map_or(Decimal::ZERO, |p| p.cost)
            + acq.changes.iter().map(|c| c.consideration).sum::<Decimal>()
            + Self::capital_subscriptions(acq)
    }

    /// Carrying amount of the holding sold and the seller's investment kept (partial transfer)
    /// of a transfer (CON-081, CON-086). A partial transfer sells part of the original
    /// investment (consideration and previous interest); the holders' later stake and capital
    /// changes are eliminated on their own investments by their own entries.
    pub(super) fn transfer_cost(&self, u: &UnitInfo, acq: &Acquisition, t: &ShareTransfer) -> (Decimal, Decimal) {
        match t.share {
            Some(moved) => {
                let base = acq.consideration + acq.previous.as_ref().map_or(Decimal::ZERO, |p| p.cost);
                let cost = match t.cost {
                    Some(c) => c,
                    None if u.unit.share > Decimal::ZERO => base.checked_mul(moved).map_or(Decimal::ZERO, |x| self.round(x / u.unit.share)),
                    None => base,
                };
                (cost, base - cost)
            }
            None => (t.cost.unwrap_or_else(|| Self::investment_eliminated(acq)), Decimal::ZERO),
        }
    }

    /// The consolidation entry of an intra-group transfer of a unit's shares (CON-081).
    pub(super) fn share_transfer(&mut self, u: &UnitInfo, acq: &Acquisition, buyer: &str) {
        let Some(t) = &acq.transfer else { return };
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        let unit = u.unit.company.as_str();
        let seller = t.from.as_str();
        // A partial transfer sells part of the holding; the seller's rest stays its investment.
        let (cost, kept) = self.transfer_cost(u, acq, t);
        let gain = t.price - cost;
        let this_year = t.date.is_none_or(|d| d >= u.fy_start);
        let inv_b = t.investment_item.clone().unwrap_or_else(|| acq.investment_item.clone());
        let n_seller = self.units.get(seller).map_or(Decimal::ZERO, UnitInfo::nci_pct);
        let n_buyer = self.units.get(buyer).map_or(Decimal::ZERO, UnitInfo::nci_pct);
        let gain_target = if this_year { t.gain_item.clone() } else { sp.retained_earnings.clone() };
        let mut lines = vec![
            Self::line(buyer, &inv_b, -t.price),
            Self::line(buyer, &acq.investment_item, cost + kept),
            Self::line(seller, &acq.investment_item, -kept),
            Self::line(seller, &gain_target, gain),
        ];
        if this_year {
            // The seller's NCI shares the gain through the seller's profit; for the group the
            // gain is not profit, so that share is a movement with owners.
            let x = self.pct(gain, n_seller);
            lines.push(Self::line(seller, &sp.nci_profit, -x));
            lines.push(Self::line(&parent, &sp.retained_earnings, x));
        }
        // The buyer's NCI holds the price in the buyer's equity; only the eliminated carrying
        // amount stands for the unit's net assets and goodwill.
        let y = self.pct(gain, n_buyer);
        lines.push(Self::line(buyer, &sp.nci, y));
        lines.push(Self::line(&parent, &sp.retained_earnings, -y));
        let what = match t.share {
            Some(s) => format!("transfer of {s} % of the shares in {unit} from {seller} to {buyer}"),
            None => format!("transfer of the shares in {unit} from {seller} to {buyer}"),
        };
        self.entry(Level::Investment, what, lines);
    }

    /// Investment items the consolidation eliminated for a unit, per holder, to restore at its
    /// deconsolidation (CON-059): the original investment on the holder, each stake and capital
    /// change on the unit that made it, and a transfer inside the group (CON-081, CON-086): the
    /// new holder's price on its investment item instead of the carrying amount moved to it, the
    /// seller's investment kept back on the seller.
    pub(super) fn investment_restore(&self, u: &UnitInfo, acq: &Acquisition, holder: &str) -> Vec<EntryLine> {
        let mut by: BTreeMap<(String, String), Decimal> = BTreeMap::new();
        let inv = acq.investment_item.clone();
        let mut add = |unit: &str, item: &str, x: Decimal| *by.entry((unit.to_string(), item.to_string())).or_default() += x;
        add(holder, &inv, acq.consideration + acq.previous.as_ref().map_or(Decimal::ZERO, |p| p.cost));
        for c in &acq.changes {
            add(c.holder.as_deref().unwrap_or(holder), &inv, c.consideration);
        }
        for c in &acq.capital {
            add(c.holder.as_deref().unwrap_or(holder), &inv, c.subscription);
        }
        if let Some(t) = &acq.transfer {
            let (cost, kept) = self.transfer_cost(u, acq, t);
            add(holder, t.investment_item.as_deref().unwrap_or(&inv), t.price);
            add(holder, &inv, -(cost + kept));
            add(&t.from, &inv, kept);
        }
        by.into_iter().map(|((unit, item), x)| Self::line(&unit, &item, x)).collect()
    }

    /// Validation of a share transfer (CON-081).
    pub(super) fn validate_transfer(&mut self, u: &UnitInfo) {
        let Some(t) = u.unit.acquisition.as_ref().and_then(|a| a.transfer.as_ref()) else { return };
        let n = &u.unit.company;
        let buyer = u.unit.held_by.clone().or_else(|| self.parent()).unwrap_or_default();
        if u.unit.method != Method::Full {
            self.problem(format!("unit {n}: a transfer of shares inside the group is modelled for subsidiaries only"));
        }
        if !self.units.get(&t.from).is_some_and(|x| matches!(x.unit.method, Method::Parent | Method::Full)) {
            self.problem(format!("unit {n}: the seller {} of its shares is not a subsidiary or the parent of the consolidation", t.from));
        }
        if t.from == buyer || t.from == *n {
            self.problem(format!("unit {n}: the seller of its shares must be another unit than the new holder and the unit itself"));
        }
        if !self.kind(&t.gain_item).is_some_and(ItemKind::is_pl) {
            self.problem(format!("unit {n}: transfer gain item {} is not a profit and loss item of the group chart", t.gain_item));
        }
        if let Some(i) = &t.investment_item {
            if self.kind(i).is_none() {
                self.problem(format!("unit {n}: transfer investment item {i} is not in the group chart"));
            }
        }
        let limit = Decimal::from(1_000_000_000_000_000_000_i64);
        if t.price.abs() > limit || t.cost.is_some_and(|c| c.abs() > limit) {
            self.problem(format!("unit {n}: transfer amount beyond 10^18"));
        }
        if let Some(s) = t.share {
            if s <= Decimal::ZERO || s > u.unit.share {
                self.problem(format!("unit {n}: the share transferred must be above 0 and at most the unit's share"));
            }
            // Stake and capital changes of either holder (CON-086 with CON-057, CON-080): each
            // holder's share stays between 0 and the unit's whole share.
            if let Some((_, start, path)) = seller_path(&u.unit, u.fy_start) {
                let acq = u.unit.acquisition.as_ref();
                let totals: Vec<Decimal> = acq
                    .map(|a| {
                        let mut t = u.unit.share;
                        capital::timeline(a, u.fy_start)
                            .into_iter()
                            .map(|e| {
                                t = e.share_after(t);
                                t
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let bad = std::iter::once((start, u.unit.share)).chain(path.into_iter().zip(totals)).any(|(k, t)| k < Decimal::ZERO || k > t);
                if bad {
                    self.problem(format!("unit {n}: after a change each of its two holders must hold between 0 and the unit's whole share"));
                }
            }
        }
        if let Some(d) = t.date {
            if !d.valid() || d > u.key {
                self.problem(format!("unit {n}: the transfer date must not be after the reporting date"));
            } else if d > u.fy_start {
                self.warnings.push(format!("unit {n}: the holding after the transfer on {d} applies to the whole year's profit"));
            }
        }
    }
}
