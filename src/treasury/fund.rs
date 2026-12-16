//! Liquid mutual-fund units (TRY-045): purchases, fair value at the net asset value through
//! profit or loss (Ind AS 109 FVTPL), redemptions at weighted-average cost with the realised
//! gain. Units are held per folio (the instrument id) in company currency. The cost sits on the
//! product's principal account, the fair-value adjustment on its asset account; a valuation
//! is not reversed (the carrying amount is the fair value), so a redemption takes the
//! proportional cost and adjustment off and the rest of the proceeds is the gain or loss.

use super::*;
use crate::engine::{div, mul};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundTrade {
    /// Folio (instrument id).
    pub id: String,
    pub product: String,
    pub date: Date,
    pub units: Decimal,
    /// Amount paid (purchase) or received (redemption), company currency.
    pub amount: Decimal,
    pub bank: String,
    /// Charges (stamp duty, exit load) expensed at once.
    #[serde(default)]
    pub charges: Vec<Charge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundValue {
    pub id: String,
    pub date: Date,
    /// Net asset value per unit, company currency.
    pub nav: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FundState {
    pub units: Decimal,
    /// Last valuation: date and net asset value.
    pub nav: Option<(Date, Decimal)>,
    pub closed_on: Option<Date>,
}

pub(crate) fn fold(s: &mut Option<FundState>, e: &TrEvent) {
    match e {
        TrEvent::FundBought(t) => match s {
            Some(f) => f.units += t.units,
            None => *s = Some(FundState { units: t.units, nav: None, closed_on: None }),
        },
        TrEvent::FundRedeemed { date, units, .. } => {
            if let Some(f) = s {
                f.units -= *units;
                if f.units.is_zero() {
                    f.closed_on = Some(*date);
                }
            }
        }
        TrEvent::FundValued { date, nav } => {
            if let Some(f) = s {
                f.nav = Some((*date, *nav));
            }
        }
        _ => {}
    }
}

fn state<'a>(st: &'a State, id: &str) -> R<&'a FundState> {
    st.treasury.open(id, Kind::Fund)?.fund.as_ref().ok_or_else(|| invalid(format!("folio {id} holds no units")))
}

fn check_trade(cfg: &Config, t: &FundTrade) -> R<()> {
    product(cfg, &t.product, Kind::Fund)?;
    bounded(&[t.units, t.amount])?;
    positive(t.units, "units")?;
    if t.amount < Decimal::ZERO {
        return Err(invalid("amount must not be negative".into()));
    }
    account(cfg, &t.bank)?;
    Ok(())
}

pub(crate) fn buy(cfg: &Config, st: &State, t: &FundTrade) -> R<Draft> {
    check_trade(cfg, t)?;
    positive(t.amount, "purchase amount")?;
    if st.treasury.instruments.contains_key(&t.id) {
        let i = st.treasury.open(&t.id, Kind::Fund)?;
        if i.product != t.product {
            return Err(invalid(format!("folio {} is held under product {}", t.id, i.product)));
        }
    } else {
        new_id(st, &t.id)?;
    }
    let lc = cfg.local_currency.clone();
    let mut d = base(cfg, t.date, &lc, format!("Purchase of {} units in {}", t.units, t.id));
    let text = format!("Units purchased {}", t.id);
    d.lines.push(line(cfg, &acct(cfg, &t.product, Role::Principal)?, &lc, t.amount, t.date, &t.id, &text)?);
    d.lines.push(line(cfg, &t.bank, &lc, -t.amount, t.date, &t.id, &text)?);
    d.lines.extend(charge_lines(cfg, &t.product, &t.charges, &t.bank, &lc, t.date, &t.id)?);
    d.treasury.push(TrRecord { id: t.id.clone(), event: TrEvent::FundBought(Box::new(t.clone())) });
    Ok(d)
}

fn pl_line(cfg: &Config, product_name: &str, gain: Decimal, date: Date, id: &str, text: &str) -> R<Line> {
    let role = if gain > Decimal::ZERO { Role::Gain } else { Role::Loss };
    line(cfg, &acct(cfg, product_name, role)?, &cfg.local_currency, -gain, date, id, text)
}

pub(crate) fn value(cfg: &Config, st: &State, x: &FundValue) -> R<Draft> {
    let f = state(st, &x.id)?;
    let i = st.treasury.get(&x.id)?;
    positive(x.nav, "net asset value")?;
    bounded(&[x.nav])?;
    if f.nav.is_some_and(|(d, _)| x.date < d) {
        return Err(invalid(format!("folio {} is valued at a later date already", x.id)));
    }
    let lc = cfg.local_currency.clone();
    let dl = decimals(cfg, &lc)?;
    let fair = round_to(mul(f.units, x.nav)?, dl);
    let cost = balance(st, &acct(cfg, &i.product, Role::Principal)?, &x.id).0;
    let asset = acct(cfg, &i.product, Role::Asset)?;
    let adj = balance(st, &asset, &x.id).0;
    let change = fair - cost - adj;
    let mut d = base(cfg, x.date, &lc, format!("Folio {} at NAV {}", x.id, x.nav));
    if !change.is_zero() {
        let text = format!("Fair value of {} at NAV {}", x.id, x.nav);
        d.lines.push(line(cfg, &asset, &lc, change, x.date, &x.id, &text)?);
        d.lines.push(pl_line(cfg, &i.product, change, x.date, &x.id, &text)?);
    } else {
        d.event = true;
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::FundValued { date: x.date, nav: x.nav } });
    Ok(d)
}

pub(crate) fn redeem(cfg: &Config, st: &State, t: &FundTrade) -> R<Draft> {
    check_trade(cfg, t)?;
    let f = state(st, &t.id)?;
    let i = st.treasury.get(&t.id)?;
    if i.product != t.product {
        return Err(invalid(format!("folio {} is held under product {}", t.id, i.product)));
    }
    if t.units > f.units {
        return Err(invalid(format!("folio {} holds {} units only", t.id, f.units)));
    }
    let lc = cfg.local_currency.clone();
    let dl = decimals(cfg, &lc)?;
    let principal = acct(cfg, &i.product, Role::Principal)?;
    let asset = acct(cfg, &i.product, Role::Asset)?;
    let (cost, adj) = (balance(st, &principal, &t.id).0, balance(st, &asset, &t.id).0);
    // Weighted-average cost of the units redeemed (all of it when the folio is emptied).
    let share = |x: Decimal| -> R<Decimal> {
        if t.units == f.units {
            Ok(x)
        } else {
            Ok(round_to(div(mul(x, t.units)?, f.units)?, dl))
        }
    };
    let (c_out, a_out) = (share(cost)?, share(adj)?);
    let mut d = base(cfg, t.date, &lc, format!("Redemption of {} units of {}", t.units, t.id));
    let text = format!("Units redeemed {}", t.id);
    if !t.amount.is_zero() {
        d.lines.push(line(cfg, &t.bank, &lc, t.amount, t.date, &t.id, &text)?);
    }
    if !c_out.is_zero() {
        d.lines.push(line(cfg, &principal, &lc, -c_out, t.date, &t.id, "Cost of units redeemed (weighted average)")?);
    }
    if !a_out.is_zero() {
        d.lines.push(line(cfg, &asset, &lc, -a_out, t.date, &t.id, "Fair-value adjustment of units redeemed")?);
    }
    let gain = t.amount - c_out - a_out;
    if !gain.is_zero() {
        d.lines.push(pl_line(cfg, &i.product, gain, t.date, &t.id, "Gain or loss on redemption")?);
    }
    d.lines.extend(charge_lines(cfg, &i.product, &t.charges, &t.bank, &lc, t.date, &t.id)?);
    d.treasury.push(TrRecord { id: t.id.clone(), event: TrEvent::FundRedeemed { date: t.date, units: t.units, amount: t.amount } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}
