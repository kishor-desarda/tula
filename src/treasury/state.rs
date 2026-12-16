//! Instrument register re-derived from the documents' treasury records, balances per account
//! and instrument from the documents' lines, reversal rules and the audit.

use super::*;
use std::collections::BTreeSet;

pub type Amounts = (Decimal, Decimal, Decimal);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreasuryState {
    pub instruments: BTreeMap<String, Instrument>,
    /// Ledger balance (document, local, group currency) per (account, instrument id) of all
    /// lines assigned to a known instrument.
    pub balances: BTreeMap<(String, String), Amounts>,
    /// Cash-credit interest runs per bank account: (document, from, to).
    pub od_runs: BTreeMap<String, Vec<(String, Date, Date)>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instrument {
    pub kind: Kind,
    pub product: String,
    pub currency: String,
    pub created: Date,
    pub closed: Option<Date>,
    /// Every record in posting order with its document.
    pub events: Vec<(String, TrEvent)>,
    pub loan: Option<loan::LoanState>,
    pub deposit: Option<deposit::DepositState>,
    pub forward: Option<fx::ForwardState>,
    pub lc: Option<trade::LcState>,
    pub guarantee: Option<trade::GuaranteeState>,
    pub swap: Option<swap::SwapState>,
    pub fund: Option<fund::FundState>,
    /// Securities held as investments (TRY-083).
    pub security: Option<security::SecurityState>,
}

impl TreasuryState {
    pub fn get(&self, id: &str) -> R<&Instrument> {
        self.instruments.get(id).ok_or_else(|| invalid(format!("unknown instrument {id}")))
    }

    /// Open instrument of a kind.
    pub(crate) fn open(&self, id: &str, kind: Kind) -> R<&Instrument> {
        let i = self.get(id)?;
        if i.kind != kind {
            return Err(invalid(format!("{id} is a {:?}, not a {kind:?}", i.kind)));
        }
        if let Some(c) = i.closed {
            return Err(invalid(format!("{id} was closed on {c}")));
        }
        Ok(i)
    }

    pub fn apply(&mut self, d: &Document) {
        let created: BTreeSet<&str> = d
            .treasury
            .iter()
            .filter(|r| {
                matches!(
                    r.event,
                    TrEvent::LoanCreated(_)
                        | TrEvent::DepositCreated(_)
                        | TrEvent::ForwardCreated(_)
                        | TrEvent::LcOpened(_)
                        | TrEvent::GuaranteeIssued(_)
                        | TrEvent::SwapCreated(_)
                        | TrEvent::FundBought(_)
                        | TrEvent::SecurityBought { .. }
                )
            })
            .map(|r| r.id.as_str())
            .collect();
        for l in &d.lines {
            let Some(a) = &l.assignment else { continue };
            if self.instruments.contains_key(a) || created.contains(a.as_str()) {
                let e = self.balances.entry((l.account.clone(), a.clone())).or_default();
                e.0 += l.doc;
                e.1 += l.local;
                e.2 += l.group;
            }
        }
        if let Some(orig) = &d.reverses {
            let mut gone = Vec::new();
            for (id, i) in &mut self.instruments {
                if i.events.iter().any(|(n, _)| n == orig) {
                    i.events.retain(|(n, _)| n != orig);
                    if i.events.is_empty() {
                        gone.push(id.clone());
                    } else {
                        refold(i);
                    }
                }
            }
            for id in gone {
                self.instruments.remove(&id);
            }
            for runs in self.od_runs.values_mut() {
                runs.retain(|(n, _, _)| n != orig);
            }
            self.od_runs.retain(|_, v| !v.is_empty());
        }
        for r in &d.treasury {
            if let TrEvent::OdCharged { from, to } = &r.event {
                self.od_runs.entry(r.id.clone()).or_default().push((d.number.clone(), *from, *to));
                continue;
            }
            let i = match &r.event {
                TrEvent::LoanCreated(c) => Some(new_instrument(Kind::Loan, &c.product, &c.currency, d.date)),
                TrEvent::DepositCreated(c) => Some(new_instrument(Kind::Deposit, &c.product, &c.currency, d.date)),
                TrEvent::ForwardCreated(c) => Some(new_instrument(Kind::Forward, &c.product, &c.currency, c.deal_date)),
                TrEvent::LcOpened(c) => Some(new_instrument(Kind::Lc, &c.product, &c.currency, d.date)),
                TrEvent::GuaranteeIssued(c) => Some(new_instrument(Kind::Guarantee, &c.product, &c.currency, d.date)),
                TrEvent::SwapCreated(c) => Some(new_instrument(Kind::Swap, &c.product, &c.currency, d.date)),
                // The first purchase opens the folio; later ones add units.
                TrEvent::FundBought(c) if !self.instruments.contains_key(&r.id) => Some(new_instrument(Kind::Fund, &c.product, &d.currency, d.date)),
                TrEvent::SecurityBought { buy, .. } if !self.instruments.contains_key(&r.id) => {
                    Some(new_instrument(Kind::Security, &buy.product, &buy.currency, d.date))
                }
                _ => None,
            };
            if let Some(i) = i {
                self.instruments.insert(r.id.clone(), i);
            }
            if let Some(i) = self.instruments.get_mut(&r.id) {
                i.events.push((d.number.clone(), r.event.clone()));
                refold(i);
            }
        }
    }
}

fn new_instrument(kind: Kind, product: &str, currency: &str, created: Date) -> Instrument {
    Instrument {
        kind,
        product: product.to_string(),
        currency: currency.to_string(),
        created,
        closed: None,
        events: Vec::new(),
        loan: None,
        deposit: None,
        forward: None,
        lc: None,
        guarantee: None,
        swap: None,
        fund: None,
        security: None,
    }
}

/// Re-derive an instrument's current state from its events.
fn refold(i: &mut Instrument) {
    i.closed = None;
    i.loan = None;
    i.deposit = None;
    i.forward = None;
    i.lc = None;
    i.guarantee = None;
    i.swap = None;
    i.fund = None;
    i.security = None;
    for (doc, e) in &i.events {
        match e {
            TrEvent::LoanClosed { date } | TrEvent::DepositClosed { date } | TrEvent::LcClosed { date } | TrEvent::GuaranteeClosed { date } => {
                i.closed = Some(*date);
            }
            _ => {}
        }
        loan::fold(&mut i.loan, e);
        deposit::fold(&mut i.deposit, e);
        fx::fold(&mut i.forward, doc, e);
        trade::fold_lc(&mut i.lc, e);
        trade::fold_guarantee(&mut i.guarantee, e);
        swap::fold(&mut i.swap, doc, e);
        fund::fold(&mut i.fund, e);
        security::fold(&mut i.security, e);
    }
    if let Some(c) = i.swap.as_ref().and_then(|w| w.closed_on) {
        i.closed = Some(c);
    }
    if let Some(c) = i.fund.as_ref().and_then(|f| f.closed_on) {
        i.closed = Some(c);
    }
    if let Some(c) = i.security.as_ref().and_then(|f| f.closed_on) {
        i.closed = Some(c);
    }
    if let Some(f) = &i.forward {
        if f.open_amount().is_zero() {
            i.closed = f.closed_on;
        }
    }
}

/// A treasury document may be reversed only if it is the latest event of every instrument it
/// touched (TRY-029): later events were computed from it.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    for r in &orig.treasury {
        if let TrEvent::OdCharged { .. } = r.event {
            let last = st.treasury.od_runs.get(&r.id).and_then(|v| v.last()).map(|x| x.0.as_str());
            if last != Some(orig.number.as_str()) {
                return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a later interest run exists for the account" });
            }
            continue;
        }
        let Some(i) = st.treasury.instruments.get(&r.id) else { continue };
        if i.events.last().map(|(n, _)| n.as_str()) != Some(orig.number.as_str()) {
            return Err(Rejection::ReversalBlocked {
                document: orig.number.clone(),
                reason: "a later event of the instrument exists; reverse it first",
            });
        }
    }
    Ok(())
}

/// Replay the register from the documents and compare; check the ledger agrees.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = TreasuryState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.treasury {
        return Err("treasury register differs from the documents".into());
    }
    let z = Decimal::ZERO;
    for (id, i) in &s.instruments {
        // A closed loan or deposit leaves nothing on its principal, fee and accrued accounts.
        let roles: &[Role] = match i.kind {
            Kind::Loan | Kind::Deposit => &[Role::Principal, Role::FeeContra, Role::Accrued],
            Kind::Fund => &[Role::Principal, Role::Asset],
            Kind::Security => &[Role::Principal, Role::Accrued, Role::Asset, Role::Allowance, Role::Reserve],
            Kind::Swap => &[Role::Accrued],
            Kind::Forward | Kind::Lc | Kind::Guarantee => &[],
        };
        if i.closed.is_some() {
            for role in roles.iter().copied() {
                let Ok(a) = acct(cfg, &i.product, role) else { continue };
                let b = s.balances.get(&(a.clone(), id.clone())).copied().unwrap_or_default();
                if b.0 != z || b.1 != z {
                    return Err(format!("closed {id}: {a} still holds {b:?}"));
                }
            }
        }
        if let Some(l) = &i.loan {
            // Accrued interest on the ledger = accrued in the schedule not yet paid.
            if let (Some(seg), Ok(a)) = (&l.segment, acct(cfg, &i.product, Role::Accrued)) {
                let paid: Decimal = seg.rows.iter().take(l.paid).map(|r| r.interest).sum();
                let expect = seg.accrued + l.posted_k - paid;
                let b = s.balances.get(&(a.clone(), id.clone())).copied().unwrap_or_default();
                let sign = if l.contract.direction == loan::Direction::Borrow { -Decimal::ONE } else { Decimal::ONE };
                if i.closed.is_none() && b.0 * sign != expect {
                    return Err(format!("loan {id}: accrued interest {} on the ledger, {expect} by the schedule", b.0 * sign));
                }
            }
        }
        if let Some(g) = &i.guarantee {
            if let Ok(a) = acct(cfg, &i.product, Role::Prepaid) {
                let b = s.balances.get(&(a.clone(), id.clone())).copied().unwrap_or_default();
                if i.closed.is_none() && b.1 != g.unamortised() {
                    return Err(format!("guarantee {id}: prepaid commission {} on the ledger, {} unamortised", b.1, g.unamortised()));
                }
            }
        }
    }
    Ok(())
}
