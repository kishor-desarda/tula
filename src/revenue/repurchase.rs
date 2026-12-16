//! Repurchase agreements (REV-051; the revenue standard's guidance on repurchase agreements,
//! B64-B76). An option per obligation (`Obligation.repurchase`), off unless set.
//!
//! The kind of agreement and the repurchase price against the obligation's consideration
//! decide the treatment (`treatment`):
//! - forward (the company must buy back) or call option (the company may): the customer has
//!   not obtained control; a repurchase price below the consideration is a lease, otherwise a
//!   financing arrangement;
//! - put option (the customer may require the buy-back): below the consideration, a lease if
//!   the customer has a significant economic incentive to exercise it, otherwise a sale with a
//!   right of return; at or above the consideration, a financing arrangement if the price is
//!   above the expected market value of the goods, otherwise a sale with a right of return
//!   (REV-050, `revenue::returns`).
//!
//! A lease or a financing arrangement is not a sale. The run recognises the obligation as for
//! any other; the transfer step then takes the revenue back to the repurchase liability and the
//! goods' cost out of cost of sales to the asset for goods under a repurchase agreement. Each
//! accrual moves the liability towards the repurchase price over the time to the exercise
//! date: financing, interest expense (repurchase price above the consideration); lease, lease
//! income (below). Exercise accrues the rest, pays the repurchase price and returns the goods'
//! cost (logistics takes the goods back into stock, crediting cost of sales); an option that
//! lapses unexercised completes the sale: the liability becomes revenue and the goods' cost
//! goes to cost of sales.
//!
//! Amounts in the company currency; not available for contracts in the customer's currency.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepurchaseKind {
    /// The company must repurchase.
    Forward,
    /// The company may repurchase.
    Call,
    /// The customer may require the company to repurchase.
    Put {
        /// The customer has a significant economic incentive to exercise the option.
        incentive: bool,
        /// Expected market value of the goods at the exercise date (company currency).
        market_value: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repurchase {
    pub kind: RepurchaseKind,
    /// Repurchase price (company currency).
    pub price: Decimal,
    /// Exercise date (forward) or last day of the option.
    pub until: Date,
    /// Cost of sales account of the goods.
    pub cost_account: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Treatment {
    Lease,
    Financing,
    /// A sale with a right of return (REV-050).
    SaleWithReturn,
}

/// Treatment of an agreement for an obligation whose consideration is `consideration`.
pub fn treatment(r: &Repurchase, consideration: Decimal) -> Treatment {
    let below = r.price < consideration;
    match &r.kind {
        RepurchaseKind::Forward | RepurchaseKind::Call => {
            if below {
                Treatment::Lease
            } else {
                Treatment::Financing
            }
        }
        RepurchaseKind::Put { incentive, market_value } => {
            if below {
                if *incentive {
                    Treatment::Lease
                } else {
                    Treatment::SaleWithReturn
                }
            } else if r.price > *market_value {
                Treatment::Financing
            } else {
                Treatment::SaleWithReturn
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepurchaseAction {
    /// Control has not passed: the recognised revenue goes to the repurchase liability and the
    /// former carrying amount of the goods out of cost of sales.
    Transfer { carrying: Decimal },
    /// Interest (financing) or lease income up to the date.
    Accrue,
    /// The goods are bought back at the repurchase price, paid to `paid_to`.
    Exercise { paid_to: String },
    /// The option lapsed unexercised: the sale is complete.
    Lapse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepurchaseStep {
    pub contract: String,
    pub obligation: String,
    pub date: Date,
    pub action: RepurchaseAction,
}

/// Change of one obligation's repurchase positions (company currency, deltas).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepurchaseEntry {
    pub contract: String,
    pub obligation: String,
    /// Set by the transfer: the date the agreement started and its treatment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<(Date, Treatment)>,
    pub liability: Decimal,
    pub asset: Decimal,
    /// Interest (financing) or lease income accrued.
    pub accrued: Decimal,
    /// Exercised or lapsed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepurchasePosition {
    pub start: Option<(Date, Treatment)>,
    pub liability: Decimal,
    pub asset: Decimal,
    pub accrued: Decimal,
    pub closed: bool,
}

impl RepurchasePosition {
    pub(crate) fn apply(&mut self, e: &RepurchaseEntry, s: Decimal) {
        let forward = s > Decimal::ZERO;
        if e.start.is_some() {
            self.start = if forward { e.start } else { None };
        }
        if e.closed {
            self.closed = forward;
        }
        self.liability += s * e.liability;
        self.asset += s * e.asset;
        self.accrued += s * e.accrued;
    }
}

struct Accounts {
    liability: String,
    asset: String,
}

fn accounts(cfg: &Config) -> R<Accounts> {
    let k = &cfg.contracts;
    let liability = k.repurchase_liability.clone().ok_or(err(RevenueRejection::NotConfigured("repurchase liability account")))?;
    let asset = k.repurchase_asset.clone().ok_or(err(RevenueRejection::NotConfigured("repurchase asset account")))?;
    if k.doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("document type")));
    }
    Ok(Accounts { liability, asset })
}

fn refuse(what: &'static str) -> Rejection {
    err(RevenueRejection::Repurchase(what))
}

/// Interest (financing, positive) or lease income (lease, positive) due by `date` in total:
/// the difference between repurchase price and the consideration taken over, evenly by days
/// from the start to the exercise date.
pub fn accrual_target(cfg: &Config, pos: &RepurchasePosition, r: &Repurchase, consideration: Decimal, date: Date) -> R<Decimal> {
    let Some((start, t)) = pos.start else { return Ok(Decimal::ZERO) };
    let total = match t {
        Treatment::Financing => r.price.checked_sub(consideration),
        Treatment::Lease => consideration.checked_sub(r.price),
        Treatment::SaleWithReturn => Some(Decimal::ZERO),
    }
    .ok_or(Rejection::Overflow)?;
    let days = start.days_until(r.until);
    let frac = if days <= 0 || date >= r.until {
        Decimal::ONE
    } else {
        (Decimal::from(start.days_until(date).max(0)) / Decimal::from(days)).clamp(Decimal::ZERO, Decimal::ONE)
    };
    Ok(round_to(total.checked_mul(frac).ok_or(Rejection::Overflow)?, decimals(cfg, &cfg.local_currency)?))
}

struct Out {
    lines: Vec<Line>,
    contract: String,
    date: Date,
}

impl Out {
    /// A debit and a credit of the same amount (company currency, translated at the date).
    fn pair(&mut self, cfg: &Config, dr: &str, cr: &str, v: Decimal, text: &str) -> R<()> {
        if v.is_zero() {
            return Ok(());
        }
        let g = translate(cfg, v, &cfg.local_currency, &cfg.group_currency, self.date)?;
        for (acc, l, gg) in [(dr, v, g), (cr, -v, -g)] {
            let mut x = new_line(LineRole::Entered, acc.to_string());
            (x.doc, x.local, x.group) = (l, l, gg);
            x.assignment = Some(self.contract.clone());
            x.text = Some(text.to_string());
            self.lines.push(x);
        }
        Ok(())
    }
}

pub(crate) fn post(cfg: &Config, st: &State, p: &RepurchaseStep) -> R<Draft> {
    let acc = accounts(cfg)?;
    let cs = contract_of(st, &p.contract)?;
    super::fx::refuse(cfg, &cs.contract, "repurchase agreement")?;
    let o = cs.obligation(&p.obligation)?;
    let r = o.repurchase.as_ref().ok_or_else(|| err(RevenueRejection::NoRepurchase(o.id.clone())))?;
    if r.price < Decimal::ZERO || r.price.abs() > crate::engine::MAX_AMOUNT {
        return Err(Rejection::NotPositive("repurchase price"));
    }
    let pos = cs.repurchase.get(&o.id).cloned().unwrap_or_default();
    if pos.closed {
        return Err(refuse("the agreement is closed"));
    }
    let mut out = Out { lines: Vec::new(), contract: p.contract.clone(), date: p.date };
    let mut e = RepurchaseEntry { contract: p.contract.clone(), obligation: o.id.clone(), ..RepurchaseEntry::default() };
    // Interest or lease income up to a date, as lines and in the entry.
    let accrue = |out: &mut Out, e: &mut RepurchaseEntry, pos: &RepurchasePosition, date: Date| -> R<()> {
        let Some((_, t)) = pos.start else { return Err(refuse("not transferred")) };
        let target = accrual_target(cfg, pos, r, pos_consideration(pos), date)?;
        let d = target.checked_sub(pos.accrued).ok_or(Rejection::Overflow)?;
        match t {
            Treatment::Financing => {
                let exp = cfg.contracts.financing_expense.clone().ok_or(err(RevenueRejection::NotConfigured("financing expense account")))?;
                out.pair(cfg, &exp, &acc.liability, d, "interest on repurchase agreement")?;
                e.liability += d;
            }
            Treatment::Lease => {
                let inc = cfg.contracts.lease_income.clone().ok_or(err(RevenueRejection::NotConfigured("lease income account")))?;
                out.pair(cfg, &acc.liability, &inc, d, "lease income from repurchase agreement")?;
                e.liability -= d;
            }
            Treatment::SaleWithReturn => {}
        }
        e.accrued += d;
        Ok(())
    };
    match &p.action {
        RepurchaseAction::Transfer { carrying } => {
            if pos.start.is_some() {
                return Err(refuse("already transferred"));
            }
            if *carrying < Decimal::ZERO || carrying.abs() > crate::engine::MAX_AMOUNT {
                return Err(Rejection::NotPositive("carrying amount"));
            }
            let revenue = cs.revenue.get(&o.id).copied().unwrap_or_default();
            if revenue <= Decimal::ZERO {
                return Err(refuse("no revenue recognised for the obligation yet"));
            }
            let t = treatment(r, revenue);
            if t == Treatment::SaleWithReturn {
                return Err(refuse("a sale with a right of return: use the returns assessment"));
            }
            let carrying = round_to(*carrying, decimals(cfg, &cfg.local_currency)?);
            out.pair(cfg, &o.revenue_account, &acc.liability, revenue, "consideration under repurchase agreement")?;
            out.pair(cfg, &acc.asset, &r.cost_account, carrying, "goods under repurchase agreement")?;
            e.start = Some((p.date, t));
            e.liability = revenue;
            e.asset = carrying;
        }
        RepurchaseAction::Accrue => {
            accrue(&mut out, &mut e, &pos, p.date)?;
            if out.lines.is_empty() {
                return Err(err(RevenueRejection::NothingDue));
            }
        }
        RepurchaseAction::Exercise { paid_to } => {
            if p.date > r.until {
                return Err(refuse("the option has lapsed"));
            }
            if *paid_to == cfg.contracts.billing_clearing {
                return Err(refuse("the repurchase price is not a billing"));
            }
            // All of the interest or lease income is due at the exercise.
            accrue(&mut out, &mut e, &pos, r.until)?;
            let left = pos.liability + e.liability;
            out.pair(cfg, &acc.liability, paid_to, left, "repurchase price paid")?;
            out.pair(cfg, &r.cost_account, &acc.asset, pos.asset, "repurchased goods back in stock")?;
            e.liability -= left;
            e.asset -= pos.asset;
            e.closed = true;
        }
        RepurchaseAction::Lapse => {
            if r.kind == RepurchaseKind::Forward {
                return Err(refuse("a forward does not lapse"));
            }
            if p.date <= r.until {
                return Err(refuse("the option is still open"));
            }
            accrue(&mut out, &mut e, &pos, r.until)?;
            let left = pos.liability + e.liability;
            out.pair(cfg, &acc.liability, &o.revenue_account, left, "repurchase option lapsed: revenue")?;
            out.pair(cfg, &r.cost_account, &acc.asset, pos.asset, "repurchase option lapsed: cost of sales")?;
            e.liability -= left;
            e.asset -= pos.asset;
            e.closed = true;
        }
    }
    Ok(Draft {
        doc_type: cfg.contracts.doc_type.clone(),
        date: p.date,
        currency: cfg.local_currency.clone(),
        text: format!("Repurchase agreement {}/{}", p.contract, o.id),
        reference: Some(p.contract.clone()),
        lines: out.lines,
        revenue: Some(RevenueRecord::Repurchase(Box::new(e))),
        ..Draft::default()
    })
}

/// Consideration taken over to the repurchase liability at the transfer.
fn pos_consideration(pos: &RepurchasePosition) -> Decimal {
    // liability = consideration + interest - lease income: interest and lease income are the
    // accrued amount with the treatment's sign.
    match pos.start {
        Some((_, Treatment::Financing)) => pos.liability - pos.accrued,
        Some((_, Treatment::Lease)) => pos.liability + pos.accrued,
        _ => pos.liability,
    }
}
