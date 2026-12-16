//! Capital changes in a subsidiary after its acquisition (CON-080) and the holder's own gain on
//! a sale of shares without loss of control, moved from profit or loss to equity (CON-058).
//!
//! A capital increase or reduction of a subsidiary changes its equity and the holder's
//! investment. The group's share of the change is eliminated against the holder's subscription;
//! a subscription that is not proportional changes the holder's share, so the NCI of the first
//! consolidation moves pro rata (as for a purchase of shares, Ind AS 110 B96) and the difference
//! is an equity transaction with the owners (Ind AS 110.23). The NCI's share of the new equity
//! follows from the NCI step, which measures all post-acquisition equity at the current share.

use super::*;
use serde::{Deserialize, Serialize};

/// Capital increase (or reduction) of a subsidiary after its acquisition (CON-080).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalChange {
    /// Change of the unit's equity per item (unit currency, credit negative: new share capital
    /// and premium are negative, a repayment of capital is positive).
    pub equity: BTreeMap<String, Decimal>,
    /// The holder's payment on its investment item (group currency): + subscribed, - capital
    /// repaid to it.
    pub subscription: Decimal,
    /// The holder's direct share after the change (%); none = unchanged (the holder subscribed
    /// in proportion to its share).
    #[serde(default)]
    pub share: Option<Decimal>,
    /// Rate unit currency -> group currency on the day of the change; none = the rate the run
    /// translates the unit's equity movement at (no currency difference).
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// Date of the change; none = the start of the fiscal year of the key date.
    #[serde(default)]
    pub date: Option<Date>,
    /// Group unit that subscribed or was repaid (its investment item changes); none = the
    /// unit's holder. After a partial transfer (CON-086) the seller of the transfer may be named.
    #[serde(default)]
    pub holder: Option<String>,
    /// After a partial transfer (CON-086): the seller's direct share after the change (%); none
    /// = unchanged, or, when the seller is `holder`, the change of the share is the seller's.
    /// `share` stays the direct share of both holders together.
    #[serde(default)]
    pub seller_share: Option<Decimal>,
}

/// The holder's own gain (or loss) on a sale of shares without loss of control (CON-058). The
/// holder booked it in profit or loss; for the group it is an equity transaction, so the run
/// moves it to retained earnings (Ind AS 110.23). A sale in an earlier year is already in the
/// holder's retained earnings and needs no entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaleGain {
    /// Profit and loss item of the holder that carries the gain or loss.
    pub item: String,
    /// Gain booked by the holder (group currency; + gain, - loss).
    pub amount: Decimal,
}

/// A change of the holder's share or of the unit's capital, in the order they happened.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ShareEvent<'a> {
    Stake(&'a StakeChange),
    Capital(&'a CapitalChange),
}

impl<'a> ShareEvent<'a> {
    /// Direct share after the event, given the share before it.
    pub fn share_after(self, before: Decimal) -> Decimal {
        match self {
            ShareEvent::Stake(c) => c.share,
            ShareEvent::Capital(c) => c.share.unwrap_or(before),
        }
    }

    /// Group unit named as buying, selling or subscribing (none = the unit's holder).
    pub fn holder(self) -> Option<&'a str> {
        match self {
            ShareEvent::Stake(c) => c.holder.as_deref(),
            ShareEvent::Capital(c) => c.holder.as_deref(),
        }
    }
}

/// Stake changes and capital changes in date order; an undated change counts at `fy_start`.
/// Each list keeps its own order; on the same date the stake change comes first. Without
/// capital changes this is the list of stake changes as given.
pub(crate) fn timeline(acq: &Acquisition, fy_start: Date) -> Vec<ShareEvent<'_>> {
    let at = |d: Option<Date>| d.unwrap_or(fy_start);
    let mut stakes = acq.changes.iter().peekable();
    let mut capital = acq.capital.iter().peekable();
    let mut out = Vec::with_capacity(acq.changes.len() + acq.capital.len());
    loop {
        let take_capital = match (stakes.peek(), capital.peek()) {
            (Some(s), Some(c)) => at(c.date) < at(s.date),
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (None, None) => break,
        };
        let next = if take_capital { capital.next().map(ShareEvent::Capital) } else { stakes.next().map(ShareEvent::Stake) };
        match next {
            Some(e) => out.push(e),
            None => break,
        }
    }
    out
}

/// Direct share after all changes (%).
pub(crate) fn current_share(unit: &Unit, fy_start: Date) -> Decimal {
    let Some(acq) = &unit.acquisition else { return unit.share };
    timeline(acq, fy_start).into_iter().fold(unit.share, |s, e| e.share_after(s))
}

/// Direct share before the latest stake change (%) (the change a split inside the year is for).
pub(crate) fn share_before_last_stake(unit: &Unit, fy_start: Date) -> Decimal {
    let Some(acq) = &unit.acquisition else { return unit.share };
    let events = timeline(acq, fy_start);
    let last = events.iter().rposition(|e| matches!(e, ShareEvent::Stake(_)));
    let upto = last.unwrap_or(0);
    events.into_iter().take(upto).fold(unit.share, |s, e| e.share_after(s))
}

impl Work<'_> {
    /// Entries of the stake changes and capital changes of a unit, in their order (CON-057,
    /// CON-058, CON-080). `nci` and `net_assets` are those of the first consolidation.
    pub(super) fn share_changes(&mut self, u: &UnitInfo, acq: &Acquisition, nci: Decimal, net_assets: Decimal, holder: &str) {
        let unit = u.unit.company.as_str();
        let proportional = u.unit.method == Method::Proportional;
        let minority = Decimal::ONE_HUNDRED - u.unit.share;
        let mut before = u.unit.share;
        // Two holders after a partial transfer (CON-086): the seller's share after each change.
        let two = super::transfer::seller_path(&u.unit, u.fy_start);
        for (i, ev) in timeline(acq, u.fy_start).into_iter().enumerate() {
            let after = ev.share_after(before);
            let acting = ev.holder().unwrap_or(holder).to_string();
            // NCI of the first consolidation moved pro rata (Ind AS 110 B96).
            let moved = if proportional {
                match ev {
                    ShareEvent::Stake(ch) => self.pct(ch.net_assets, after - before),
                    ShareEvent::Capital(_) => Decimal::ZERO,
                }
            } else if minority > Decimal::ZERO {
                match nci.checked_mul(after - before) {
                    Some(x) => self.round(x / minority),
                    None => {
                        self.problem(format!("unit {unit}: NCI moved by a stake change overflows"));
                        Decimal::ZERO
                    }
                }
            } else {
                self.pct(net_assets, after - before)
            };
            match ev {
                ShareEvent::Stake(ch) => self.stake_change(unit, acq, ch, &acting, before, moved),
                ShareEvent::Capital(ch) => {
                    // Effective share after the change through both holders.
                    let eff = two.as_ref().and_then(|(seller, _, path)| path.get(i).map(|k| (seller.clone(), *k))).map(|(seller, kept)| {
                        let e = |w: &Self, h: &str| w.units.get(h).map_or(Decimal::ONE_HUNDRED, |x| x.effective);
                        let (eb, es) = (e(self, holder), e(self, &seller));
                        let moved_now = after.checked_sub(kept).unwrap_or_default();
                        moved_now.checked_mul(eb).and_then(|a| kept.checked_mul(es).and_then(|b| a.checked_add(b))).map(|x| x / Decimal::ONE_HUNDRED)
                    });
                    match eff {
                        Some(None) => self.problem(format!("unit {unit}: share after a capital change overflows")),
                        Some(Some(x)) => self.capital_change(u, acq, ch, &acting, after, moved, Some(x)),
                        None => self.capital_change(u, acq, ch, &acting, after, moved, None),
                    }
                }
            }
            before = after;
        }
    }

    /// A purchase or sale of shares without change of control (CON-057, CON-058).
    fn stake_change(&mut self, unit: &str, acq: &Acquisition, ch: &StakeChange, holder: &str, before: Decimal, moved: Decimal) {
        let sp = self.cfg.special.clone();
        self.entry(
            Level::Investment,
            format!("change of stake in {unit} from {before} % to {} %", ch.share),
            vec![
                Self::line(unit, &sp.nci, moved),
                Self::line(holder, &acq.investment_item, -ch.consideration),
                Self::line(holder, &sp.retained_earnings, ch.consideration - moved),
            ],
        );
        // The holder's own gain on the sale is an equity transaction for the group (CON-058).
        if let Some(g) = &ch.gain {
            let this_year = ch.date.is_none_or(|d| d >= self.units.get(unit).map_or(d, |x| x.fy_start));
            if this_year {
                self.entry(
                    Level::Investment,
                    format!("gain on the sale of shares in {unit} moved to equity"),
                    vec![Self::line(holder, &g.item, g.amount), Self::line(holder, &sp.retained_earnings, -g.amount)],
                );
            }
        }
    }

    /// Rate the run translated the movement of `item` of the unit at (CON-080): the
    /// presentation currency 1; else the item's historical rate; else the acquisition rate for
    /// a change before the current year and the average rate for one in it.
    fn capital_rate(&self, u: &UnitInfo, acq: &Acquisition, ch: &CapitalChange, item: &str) -> Option<Decimal> {
        let earlier = ch.date.is_some_and(|d| d < u.fy_start);
        // Hyperinflationary unit (CON-087): the run restates the item by the price index (the
        // year's movements from their index, earlier balances from the item's index) and
        // translates it at the closing rate.
        if let Some(h) = &u.unit.hyperinflation {
            let index = if earlier { h.indices.get(item) } else { h.movement_indices.get(item).or_else(|| h.indices.get(item)) };
            let factor = match index {
                Some(i) if !i.is_zero() => h.closing_index.checked_div(*i)?,
                _ => Decimal::ONE,
            };
            let closing = if u.currency == self.cfg.currency { Decimal::ONE } else { u.closing };
            return factor.checked_mul(closing);
        }
        if u.currency == self.cfg.currency {
            return Some(Decimal::ONE);
        }
        if u.unit.translation == Translation::GroupLedger {
            return ch.rate;
        }
        Some(u.unit.historical.get(item).copied().unwrap_or(if earlier { acq.rate } else { u.average }))
    }

    /// Capital increase or reduction of a subsidiary (CON-080). The group's share of the new
    /// equity (as translated) is eliminated against the holder's subscription; under an
    /// indirect holding the holder's NCI keeps its share through the holder, so the unit's NCI
    /// step takes back that part; a currency difference between the day of the change and the
    /// translation goes to the translation reserve; the rest is an equity transaction.
    #[allow(clippy::too_many_arguments)]
    fn capital_change(
        &mut self,
        u: &UnitInfo,
        acq: &Acquisition,
        ch: &CapitalChange,
        holder: &str,
        after: Decimal,
        moved: Decimal,
        eff: Option<Decimal>,
    ) {
        let sp = self.cfg.special.clone();
        let unit = u.unit.company.as_str();
        let holder_eff = self.units.get(holder).map_or(Decimal::ONE_HUNDRED, |h| h.effective);
        let eff_after = match eff.or_else(|| after.checked_mul(holder_eff).map(|x| x / Decimal::ONE_HUNDRED)) {
            Some(x) => x,
            None => {
                self.problem(format!("unit {unit}: share after a capital change overflows"));
                return;
            }
        };
        let mut lines = Vec::new();
        let (mut total, mut currency) = (Decimal::ZERO, Decimal::ZERO);
        for (item, x) in &ch.equity {
            let Some(r) = self.capital_rate(u, acq, ch, item) else {
                self.problem(format!("unit {unit}: a capital change of a unit reporting from its group-currency ledger needs a rate"));
                return;
            };
            let translated = self.mul(-*x, r);
            lines.push(Self::line(unit, item, self.pct(translated, eff_after)));
            total += translated;
            if let Some(rc) = ch.rate {
                let at_day = self.mul(-*x, rc);
                currency += at_day - translated;
            }
        }
        lines.push(Self::line(unit, &sp.nci, self.pct(total, after - eff_after)));
        lines.push(Self::line(unit, &sp.translation_reserve, self.pct(currency, after)));
        lines.push(Self::line(unit, &sp.nci, moved));
        lines.push(Self::line(holder, &acq.investment_item, -ch.subscription));
        let balance = -lines.iter().map(|l| l.amount).sum::<Decimal>();
        if u.unit.method == Method::Proportional {
            // Joint operation (CON-087): no owners' transaction; a price above the share of the
            // new equity is goodwill, below it a capital reserve, as at the first consolidation.
            if balance >= Decimal::ZERO {
                lines.push(Self::line(unit, &sp.goodwill, balance));
            } else {
                lines.push(Self::line(holder, &sp.capital_reserve, balance));
            }
        } else {
            lines.push(Self::line(holder, &sp.retained_earnings, balance));
        }
        let what = if ch.equity.values().copied().sum::<Decimal>() <= Decimal::ZERO { "capital increase" } else { "capital reduction" };
        self.entry(Level::Investment, format!("{what} in {unit} ({after} % held)"), lines);
    }

    /// Capital changes of an associate or joint venture (CON-087). The translated equity of
    /// each change is returned to be added to the equity at acquisition, so the equity method
    /// does not take it as a post-acquisition change (the holder's subscription is already in
    /// its investment). The holder's share of the unit's net assets after a change, less the
    /// share before it and the subscription, is a gain or loss on dilution (deemed disposal,
    /// Ind AS 28.22, 28.25) or a bargain (Ind AS 28.32(b)) in profit or loss (retained earnings
    /// for an earlier year); a price above the share of the net assets with a share that did
    /// not fall is goodwill and stays in the carrying amount. Net assets before a change are
    /// those at acquisition plus earlier capital changes, as for subsidiaries the new share
    /// applies to all post-acquisition profit.
    pub(super) fn associate_capital(&mut self, u: &UnitInfo, acq: &Acquisition, net_assets: Decimal) -> (BTreeMap<String, Decimal>, Vec<EntryLine>) {
        let mut equity: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut lines = Vec::new();
        if acq.capital.is_empty() {
            return (equity, lines);
        }
        let sp = self.cfg.special.clone();
        let unit = u.unit.company.as_str();
        let Some(ap) = sp.associates_profit.clone() else { return (equity, lines) };
        let mut before = u.unit.share;
        let mut base = net_assets;
        for ev in timeline(acq, u.fy_start) {
            let after = ev.share_after(before);
            let ShareEvent::Capital(ch) = ev else {
                before = after;
                continue;
            };
            let mut total = Decimal::ZERO;
            for (item, x) in &ch.equity {
                let Some(r) = self.capital_rate(u, acq, ch, item) else {
                    self.problem(format!("unit {unit}: a capital change of a unit reporting from its group-currency ledger needs a rate"));
                    return (equity, lines);
                };
                let translated = self.mul(-*x, r);
                *equity.entry(item.clone()).or_default() += translated;
                total += translated;
            }
            let gain = self.pct(total, after) + self.pct(base, after - before) - ch.subscription;
            base += total;
            let goodwill = gain < Decimal::ZERO && after >= before;
            if !goodwill {
                let target = if ch.date.is_some_and(|d| d < u.fy_start) { sp.retained_earnings.clone() } else { ap.clone() };
                lines.push(Self::line(unit, &acq.investment_item, gain));
                lines.push(Self::line(unit, &target, -gain));
            }
            before = after;
        }
        (equity, lines)
    }

    /// Other comprehensive income of an associate on a dilution in the year (Ind AS 28.25, IAS
    /// 28.25): the investor's share given up, (share before - share after) x the associate's
    /// post-acquisition OCI (`post`, debit positive, as the equity method measures it), is
    /// reclassified to profit or loss; for OCI never reclassified (`Item.not_reclassified`) it
    /// moves to retained earnings. The equity method already measures all post-acquisition
    /// equity at the share after the change and the dilution gain on the net assets without
    /// it, so the share given up sits in the dilution result: these lines take it out of the
    /// share of profit of associates and show it as the reclassification (a transfer to
    /// retained earnings for OCI never reclassified). Dilutions of earlier years: in retained
    /// earnings already, no entry.
    pub(super) fn associate_oci_on_dilution(&mut self, u: &UnitInfo, acq: &Acquisition, post: &[(String, Decimal)]) -> Vec<EntryLine> {
        let mut lines = Vec::new();
        let sp = self.cfg.special.clone();
        let Some(ap) = sp.associates_profit.clone() else { return lines };
        let unit = u.unit.company.as_str();
        let mut before = u.unit.share;
        let mut fall = Decimal::ZERO;
        for ev in timeline(acq, u.fy_start) {
            let after = ev.share_after(before);
            if let ShareEvent::Capital(ch) = ev {
                if after < before && ch.date.is_none_or(|d| d >= u.fy_start) {
                    fall += before - after;
                }
            }
            before = after;
        }
        if fall <= Decimal::ZERO {
            return lines;
        }
        for (item, a) in post {
            let Some(it) = self.cfg.items.get(item) else { continue };
            if !it.oci {
                continue;
            }
            let not_reclassified = it.not_reclassified;
            let g = self.pct(-*a, fall);
            if g.is_zero() {
                continue;
            }
            let target = if not_reclassified {
                sp.retained_earnings.clone()
            } else if let Some(r) = sp.reclassification.clone() {
                r
            } else {
                self.problem(format!("unit {unit}: reclassifying its other comprehensive income on a dilution needs a reclassification item"));
                return Vec::new();
            };
            lines.push(Self::line(unit, &ap, g));
            lines.push(Self::line(unit, &target, -g));
        }
        lines
    }

    /// Validation of capital changes and sale gains (CON-080, CON-058).
    pub(super) fn validate_capital(&mut self, u: &UnitInfo) {
        let Some(acq) = &u.unit.acquisition else { return };
        let n = &u.unit.company;
        // A change is made by the unit's holder, or after a partial transfer by its seller (CON-086).
        let holder = u.unit.held_by.clone().or_else(|| self.parent()).unwrap_or_default();
        let seller = super::transfer::partial_share(&u.unit).map(|(s, _)| s);
        let named = acq.changes.iter().filter_map(|c| c.holder.clone()).chain(acq.capital.iter().filter_map(|c| c.holder.clone()));
        for h in named.collect::<Vec<_>>() {
            if h != holder && seller.as_deref() != Some(h.as_str()) {
                self.problem(format!(
                    "unit {n}: a stake or capital change is made by its holder {holder}, or after a partial transfer by the seller, not by {h}"
                ));
            }
        }
        if seller.is_none() && acq.capital.iter().any(|c| c.seller_share.is_some()) {
            self.problem(format!("unit {n}: a seller's share after a capital change needs a partial transfer of the unit"));
        }
        let limit = Decimal::from(1_000_000_000_000_000_000_i64);
        for g in acq.changes.iter().filter_map(|c| c.gain.as_ref()) {
            if g.amount.abs() > limit {
                self.problem(format!("unit {n}: gain on a sale of shares beyond 10^18"));
            }
            if !self.kind(&g.item).is_some_and(ItemKind::is_pl) {
                self.problem(format!("unit {n}: gain on a sale of shares: {} is not a profit and loss item of the group chart", g.item));
            }
        }
        if acq.capital.is_empty() {
            return;
        }
        match u.unit.method {
            Method::Full | Method::Equity => {}
            Method::Proportional => {
                if acq.capital.iter().any(|c| c.share.is_some_and(|s| s != u.unit.share)) {
                    self.problem(format!(
                        "unit {n}: a joint operation's lines are taken at its share; give the new share as the unit's share instead of a capital change with a new share"
                    ));
                }
            }
            _ => self.problem(format!("unit {n}: capital changes are modelled for subsidiaries, joint operations and associates only")),
        }
        if u.unit.hyperinflation.is_some() && acq.capital.iter().any(|c| c.rate.is_none()) {
            self.problem(format!(
                "unit {n}: a capital change of a hyperinflationary unit needs the rate of its day (the restated amount is eliminated at that rate)"
            ));
        }
        for c in &acq.capital {
            if c.subscription.abs() > limit || c.equity.values().any(|x| x.abs() > limit) {
                self.problem(format!("unit {n}: capital change beyond 10^18"));
            }
            if let Some(s) = c.share {
                if s <= Decimal::ZERO || s > Decimal::ONE_HUNDRED {
                    self.problem(format!("unit {n}: share after a capital change must be above 0 and at most 100"));
                }
            }
            if let Some(r) = c.rate {
                if r <= Decimal::ZERO || r > Decimal::from(1_000_000) {
                    self.problem(format!("unit {n}: rate of a capital change must be above 0 and at most 10^6"));
                }
            }
            if let Some(d) = c.date {
                if !d.valid() || d < acq.date || d > u.key {
                    self.problem(format!("unit {n}: a capital change must be dated after the acquisition and not after the reporting date"));
                }
            }
            for item in c.equity.keys() {
                if self.kind(item) != Some(ItemKind::Equity) {
                    self.problem(format!("unit {n}: capital change on {item}, which is not an equity item of the group chart"));
                }
            }
            let changes_share = c.share.is_some();
            if changes_share && u.split.is_some() {
                self.problem(format!("unit {n}: a capital change with a new share cannot be combined with a stake change inside the year"));
            }
            if changes_share && c.date.is_some_and(|d| d > u.fy_start) {
                self.warnings.push(format!(
                    "unit {n}: the share after the capital change on {} applies to the whole year's profit",
                    c.date.map(|d| d.to_string()).unwrap_or_default()
                ));
            }
        }
    }

    /// Subscriptions of the holder in capital changes (part of its investment, CON-059).
    pub(super) fn capital_subscriptions(acq: &Acquisition) -> Decimal {
        acq.capital.iter().map(|c| c.subscription).sum()
    }
}
