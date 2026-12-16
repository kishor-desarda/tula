//! A modification that adds distinct goods or services at their stand-alone selling prices is
//! a separate contract (REV-032, the revenue standard's first modification case): the original
//! contract is not touched; the added obligations form a new contract for the same customer,
//! dated at the modification and linked to the original (`Contract.origin`). The price of the
//! added goods must equal their selling prices (adjusted selling prices are entered as the
//! obligations' selling prices); otherwise the modification is a catch-up or prospective one.
//! The added goods are billed through their own sales order (an order belongs to one contract).

use super::*;

pub(crate) fn separate(cfg: &Config, st: &State, m: &Modification) -> R<Draft> {
    let cs = contract_of(st, &m.contract)?;
    if cs.terminated {
        return Err(err(RevenueRejection::Terminated(m.contract.clone())));
    }
    let id = m.new_contract.clone().filter(|x| !x.trim().is_empty()).ok_or(err(RevenueRejection::SeparateContract("number of the new contract")))?;
    if m.add.is_empty() {
        return Err(err(RevenueRejection::SeparateContract("no goods or services added")));
    }
    if !m.change.is_empty() || m.discount_to.is_some() {
        return Err(err(RevenueRejection::SeparateContract("existing obligations are not changed by a separate contract")));
    }
    let c = Contract {
        id: id.clone(),
        customer: cs.contract.customer.clone(),
        date: m.date,
        orders: m.orders.clone(),
        obligations: m.add.clone(),
        price: m.price,
        discount_to: Vec::new(),
        variable: m.variable.clone(),
        financing: None,
        collectable: m.collectable.unwrap_or(cs.contract.collectable),
        currency: cs.contract.currency.clone(),
        origin: Some(m.contract.clone()),
        fees: Vec::new(),
    };
    // The price of the added goods reflects their stand-alone selling prices.
    let mut ssp = Decimal::ZERO;
    for o in &c.obligations {
        ssp = ssp.checked_add(o.ssp).ok_or(Rejection::Overflow)?;
    }
    let price = match c.price {
        Some(p) => p,
        None => {
            let mut s = Decimal::ZERO;
            for o in &c.obligations {
                s = s.checked_add(super::fx::obligation_price(cfg, st, &c, o)?).ok_or(Rejection::Overflow)?;
            }
            s
        }
    };
    let mut price = price;
    for v in &c.variable {
        price = price.checked_add(v.amount).ok_or(Rejection::Overflow)?;
    }
    if price != ssp {
        return Err(err(RevenueRejection::NotAtSellingPrice { price, ssp }));
    }
    let mut d = super::create(cfg, st, &c)?;
    d.text = format!("Revenue contract {id} (separate contract from a modification of {})", m.contract);
    Ok(d)
}
