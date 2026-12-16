//! Inter-company transactions of the group: cross-company postings, cross-company payments,
//! reversal and field change of a whole transaction, inter-company billing, stock transfer and
//! stock transport between companies, inter-company asset transfer.

use super::model::*;
use super::{Group, Head, Tx};
use crate::engine;
use crate::gl::model::{ChangeField, FieldChange, FieldChanges, GlRequest};
use crate::model::*;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

type R<T> = Result<T, GroupRejection>;
type Docs = Vec<(String, Document)>;

fn journal(doc_type: &str, date: Date, currency: &str, text: &str, reference: Option<&String>, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: doc_type.to_string(),
        date,
        currency: currency.to_string(),
        text: text.to_string(),
        lines,
        import: false,
        reference: reference.cloned(),
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

fn line(account: &str, partner: Option<&String>, amount: Decimal, tp: Option<String>) -> JournalLine {
    JournalLine { account: account.to_string(), partner: partner.cloned(), amount, trading_partner: tp, ..Default::default() }
}

fn pair<'a>(g: &'a GroupConfig, company: &str, partner: &str) -> R<&'a PairAccounts> {
    g.pair(company, partner).ok_or_else(|| GroupRejection::NoPairAccounts { company: company.to_string(), partner: partner.to_string() })
}

/// Clearing line of `company` toward `partner`: debit (positive) on the receivable account,
/// credit on the payable account.
fn pair_line(g: &GroupConfig, company: &str, partner: &str, amount: Decimal) -> R<JournalLine> {
    let p = pair(g, company, partner)?;
    let (acc, who) = if amount > Decimal::ZERO { (&p.receivable, p.receivable_partner.as_ref()) } else { (&p.payable, p.payable_partner.as_ref()) };
    Ok(line(acc, who, amount, Some(g.trading_partner(partner))))
}

/// The pair account of the side, which must be a G/L account (no partner on the line).
fn pair_gl(tx: &Tx<'_>, company: &str, partner: &str, debit: bool) -> R<String> {
    let p = pair(&tx.group().config, company, partner)?;
    let acc = if debit { &p.receivable } else { &p.payable };
    let kind = tx.cfg(company)?.accounts.get(acc).map(|a| a.kind);
    if kind != Some(AccountKind::Gl) {
        return Err(GroupRejection::PairAccountNotGl(acc.clone()));
    }
    Ok(acc.clone())
}

fn movement(
    movement_type: &str,
    date: Date,
    material: &str,
    plant: &str,
    quantity: Decimal,
    value: Option<Decimal>,
    account: Option<String>,
) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: movement_type.to_string(),
        date,
        material: material.to_string(),
        plant: plant.to_string(),
        quantity,
        value,
        cost_center: None,
        account,
        to_plant: None,
        reason: None,
    })
}

fn movement_type<'a>(code: &'a str, what: &'static str) -> R<&'a str> {
    if code.is_empty() {
        Err(GroupRejection::NoMovementType(what))
    } else {
        Ok(code)
    }
}

/// Value of `quantity` at the unit value of the latest inter-company goods issue of a
/// material and plant (returns), if any. A value beyond the decimal range is refused.
fn issue_value(st: &crate::state::State, material: &str, plant: &str, quantity: Decimal) -> R<Option<Decimal>> {
    let found = st.order.iter().rev().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none()).find_map(|d| {
        d.group.as_ref().filter(|g| matches!(g.kind, GroupKind::Billing | GroupKind::StockTransport))?;
        d.stock.iter().find(|s| s.material == material && s.plant == plant && s.quantity < Decimal::ZERO)
    });
    let Some(s) = found else { return Ok(None) };
    let value = s
        .local
        .checked_div(s.quantity)
        .and_then(|unit| unit.checked_mul(quantity))
        .ok_or(GroupRejection::Invalid("value of the returned goods is out of range"))?;
    Ok(Some(engine::round_to(value, s.local.scale())))
}

impl Group {
    fn known(&self, company: &str) -> R<()> {
        if self.companies.contains_key(company) {
            Ok(())
        } else {
            Err(GroupRejection::UnknownCompany(company.to_string()))
        }
    }

    fn two(&self, a: &str, b: &str) -> R<()> {
        self.known(a)?;
        self.known(b)?;
        if a == b {
            return Err(GroupRejection::SameCompany(a.to_string()));
        }
        Ok(())
    }

    fn doc_type(&self, given: Option<&String>) -> R<String> {
        let t = given.cloned().unwrap_or_else(|| self.config.doc_type.clone());
        if t.is_empty() {
            return Err(GroupRejection::Invalid("no document type for inter-company postings"));
        }
        Ok(t)
    }

    /// Cross-company posting (GL-052).
    pub fn cross_company(&mut self, r: &CrossCompany) -> R<Docs> {
        let [lead, rest @ ..] = r.parts.as_slice() else { return Err(GroupRejection::Invalid("no parts")) };
        if rest.is_empty() {
            return Err(GroupRejection::Invalid("a cross-company posting needs two companies"));
        }
        let mut seen = BTreeSet::new();
        for p in &r.parts {
            self.known(&p.company)?;
            if !seen.insert(p.company.clone()) {
                return Err(GroupRejection::SameCompany(p.company.clone()));
            }
        }
        let doc_type = self.doc_type(r.doc_type.as_ref())?;
        let nets: Vec<Decimal> = rest.iter().map(|p| p.lines.iter().map(|l| l.amount).sum()).collect();
        self.run(Head::new(GroupKind::CrossCompany), |tx| {
            let g = &tx.group().config;
            let mut lines = lead.lines.clone();
            for (p, net) in rest.iter().zip(&nets) {
                if !net.is_zero() {
                    lines.push(pair_line(g, &lead.company, &p.company, *net)?);
                }
            }
            tx.post(&lead.company, &journal(&doc_type, r.date, &r.currency, &r.text, r.reference.as_ref(), lines))?;
            for (p, net) in rest.iter().zip(&nets) {
                let mut lines = p.lines.clone();
                if !net.is_zero() {
                    lines.push(pair_line(g, &p.company, &lead.company, -*net)?);
                }
                tx.post(&p.company, &journal(&doc_type, r.date, &r.currency, &r.text, r.reference.as_ref(), lines))?;
            }
            Ok(())
        })
    }

    /// Cross-company payment (GL-053, APAR-098): each owner company clears its items against
    /// its clearing account toward the paying company; the paying company posts the bank line
    /// and one clearing line per owner.
    pub fn cross_payment(&mut self, r: &CrossPayment) -> R<Docs> {
        if r.owners.is_empty() {
            return Err(GroupRejection::Invalid("no items to pay"));
        }
        for o in &r.owners {
            self.two(&o.company, &r.paying_company)?;
        }
        let doc_type = self.doc_type(r.doc_type.as_ref())?;
        let payer = r.paying_company.as_str();
        self.run(Head::new(GroupKind::Payment), |tx| {
            let mut lines = vec![line(&r.bank_account, None, Decimal::ZERO, None)];
            let mut bank = Decimal::ZERO;
            for o in &r.owners {
                // The bank side of the owner's clearing follows the items: credit items
                // (payables) are paid out, so the owner owes the paying company.
                let st = tx.state(&o.company)?;
                let mut net = Decimal::ZERO;
                for it in &o.items {
                    let l = st.documents.get(&it.document).and_then(|d| d.lines.iter().find(|l| l.no == it.line));
                    net += l.map_or(Decimal::ZERO, |l| l.doc);
                }
                let kind = tx.cfg(&o.company)?.accounts.get(&o.account).map(|a| a.kind);
                let debit = if net.is_zero() { kind == Some(AccountKind::Customer) } else { net > Decimal::ZERO };
                let ic = pair_gl(tx, &o.company, payer, debit)?;
                let req = Request::Clearing(Clearing {
                    date: r.date,
                    doc_type: o.doc_type.clone(),
                    currency: r.currency.clone(),
                    account: o.account.clone(),
                    partner: o.partner.clone(),
                    items: o.items.clone(),
                    bank: Some((ic.clone(), o.amount)),
                    mode: o.mode,
                    user_group: None,
                    reason: o.reason.clone(),
                    text: r.text.clone(),
                    reference: r.reference.clone(),
                    assignment: None,
                    discount_override: Vec::new(),
                    payment_run: false,
                });
                let d = tx.post(&o.company, &req)?;
                let moved = d.lines.iter().find(|l| l.role == LineRole::Payment && l.account == ic).map_or(Decimal::ZERO, |l| l.doc);
                lines.push(pair_line(&tx.group().config, payer, &o.company, -moved)?);
                bank += moved;
            }
            if let Some(b) = lines.first_mut() {
                b.amount = bank;
            }
            tx.post(payer, &journal(&doc_type, r.date, &r.currency, &r.text, r.reference.as_ref(), lines))?;
            Ok(())
        })
    }

    /// Reverse every document of a transaction, latest first (GL-054, APAR-099).
    pub fn reverse(&mut self, transaction: &str, date: Date, reason: &str) -> R<Docs> {
        let info = self.index.txns.get(transaction).ok_or_else(|| GroupRejection::UnknownTransaction(transaction.to_string()))?;
        if matches!(info.kind, GroupKind::Reversal | GroupKind::Change) {
            return Err(GroupRejection::Invalid("only a posting transaction can be reversed"));
        }
        if let Some(by) = &info.reversed_by {
            return Err(GroupRejection::AlreadyReversed(by.clone()));
        }
        for f in &info.followers {
            let fi = self.index.txns.get(f);
            if fi.is_some_and(|fi| fi.kind == GroupKind::TransitReceipt && fi.reversed_by.is_none()) {
                return Err(GroupRejection::FollowOnExists(f.clone()));
            }
        }
        let parts = info.parts.clone();
        let head = Head { reverses: Some(transaction.to_string()), ..Head::new(GroupKind::Reversal) };
        self.run(head, |tx| {
            for (c, n) in parts.iter().rev() {
                tx.post(c, &Request::Reversal(Reversal { date, document: n.clone(), reason: reason.to_string() }))?;
            }
            Ok(())
        })
    }

    /// Change header text or reference of every document of a transaction (GL-055), all
    /// or nothing, by the general-ledger change rules of each company.
    pub fn change_fields(&mut self, transaction: &str, date: Date, changes: &[(ChangeField, Option<String>)]) -> R<Docs> {
        let info = self.index.txns.get(transaction).ok_or_else(|| GroupRejection::UnknownTransaction(transaction.to_string()))?;
        if changes.is_empty() || changes.iter().any(|(f, _)| !matches!(f, ChangeField::HeaderText | ChangeField::Reference)) {
            return Err(GroupRejection::Invalid("only header text and reference change for a whole transaction"));
        }
        let parts = info.parts.clone();
        let companies = info.companies.clone();
        let head = Head { refers: Some(transaction.to_string()), ..Head::new(GroupKind::Change) };
        self.run(head, |tx| {
            for c in &companies {
                let mut list = Vec::new();
                for (_, n) in parts.iter().filter(|(pc, _)| pc == c) {
                    for (field, value) in changes {
                        list.push(FieldChange { document: n.clone(), line: None, field: field.clone(), value: value.clone() });
                    }
                }
                tx.post(c, &Request::Gl(GlRequest::ChangeFields(FieldChanges { date, changes: list })))?;
            }
            Ok(())
        })
    }

    /// Inter-company invoice or credit memo (SAL-109 - SAL-112): the selling company's
    /// receivable from the buying company and inter-company revenue, the buying company's
    /// payable and cost; optionally the seller's goods issue (or the return receipt).
    pub fn ic_billing(&mut self, r: &IcBilling) -> R<Docs> {
        self.two(&r.seller, &r.buyer)?;
        let b = self
            .config
            .billing(&r.seller, &r.buyer)
            .cloned()
            .ok_or_else(|| GroupRejection::NoBillingSettings { seller: r.seller.clone(), buyer: r.buyer.clone() })?;
        if r.items.is_empty() || r.items.iter().any(|i| i.amount <= Decimal::ZERO) {
            return Err(GroupRejection::Invalid("inter-company items need positive amounts"));
        }
        let goods_type = match (r.credit_memo, r.goods_issue, r.return_goods) {
            (false, true, _) => Some(movement_type(&self.config.stock.delivery_issue, "delivery issue")?.to_string()),
            (true, _, true) => Some(movement_type(&self.config.stock.return_receipt, "return receipt")?.to_string()),
            _ => None,
        };
        let kind = if r.credit_memo { GroupKind::CreditMemo } else { GroupKind::Billing };
        let sign = if r.credit_memo { -Decimal::ONE } else { Decimal::ONE };
        let total = r
            .items
            .iter()
            .try_fold(Decimal::ZERO, |a, i| a.checked_add(i.amount))
            .ok_or(GroupRejection::Invalid("inter-company items total is out of range"))?;
        self.run(Head::new(kind), |tx| {
            let g = &tx.group().config;
            let (tp_buyer, tp_seller) = (Some(g.trading_partner(&r.buyer)), Some(g.trading_partner(&r.seller)));
            if let Some(mt) = &goods_type {
                for i in &r.items {
                    if let (Some(m), Some(p)) = (&i.material, &i.plant) {
                        // Returns come back at the value they left with (last inter-company issue).
                        let value = if r.credit_memo { issue_value(tx.state(&r.seller)?, m, p, i.quantity)? } else { None };
                        tx.post(&r.seller, &movement(mt, r.date, m, p, i.quantity, value, None))?;
                    }
                }
            }
            let mut lines = vec![line(&b.customer_account, Some(&b.customer), sign * total, tp_buyer.clone())];
            lines.extend(r.items.iter().map(|i| line(&b.revenue, None, -sign * i.amount, tp_buyer.clone())));
            let doc_type =
                if r.credit_memo { b.credit_doc_type.clone().unwrap_or_else(|| b.billing_doc_type.clone()) } else { b.billing_doc_type.clone() };
            tx.post(&r.seller, &journal(&doc_type, r.date, &r.currency, &r.text, r.reference.as_ref(), lines))?;
            let mut lines: Vec<JournalLine> =
                r.items.iter().map(|i| line(i.cost_account.as_ref().unwrap_or(&b.cost), None, sign * i.amount, tp_seller.clone())).collect();
            lines.push(line(&b.vendor_account, Some(&b.vendor), -sign * total, tp_seller.clone()));
            tx.post(&r.buyer, &journal(&b.invoice_doc_type, r.date, &r.currency, &r.text, r.reference.as_ref(), lines))?;
            Ok(())
        })
    }

    /// Stock moved from a plant of one company to a plant of another at the issuing plant's
    /// value (MAT-052): issue against the pair receivable, receipt against the pair payable.
    pub fn stock_transfer(&mut self, r: &StockTransfer) -> R<Docs> {
        self.two(&r.from_company, &r.to_company)?;
        if r.quantity <= Decimal::ZERO {
            return Err(GroupRejection::Invalid("quantity must be positive"));
        }
        let issue = movement_type(&self.config.stock.transfer_issue, "transfer issue")?.to_string();
        let receipt = movement_type(&self.config.stock.transfer_receipt, "transfer receipt")?.to_string();
        let goods = Goods { material: r.material.clone(), plant: r.to_plant.clone(), quantity: r.quantity };
        let head = Head { goods: Some(goods), ..Head::new(GroupKind::StockTransfer) };
        self.run(head, |tx| {
            let recv = pair_gl(tx, &r.from_company, &r.to_company, true)?;
            let pay = pair_gl(tx, &r.to_company, &r.from_company, false)?;
            let d = tx.post(&r.from_company, &movement(&issue, r.date, &r.material, &r.from_plant, r.quantity, None, Some(recv)))?;
            let value: Decimal = -d.stock.iter().map(|s| s.local).sum::<Decimal>();
            let (fc, tc) = (tx.cfg(&r.from_company)?, tx.cfg(&r.to_company)?);
            let value = if fc.local_currency == tc.local_currency {
                value
            } else {
                engine::translate(tc, value, &fc.local_currency, &tc.local_currency, r.date)
                    .map_err(|rejection| GroupRejection::Part { company: r.to_company.clone(), rejection })?
            };
            tx.post(&r.to_company, &movement(&receipt, r.date, &r.material, &r.to_plant, r.quantity, Some(value), Some(pay)))?;
            Ok(())
        })
    }

    /// Inter-company stock transport (MAT-061, SAL-108, SAL-114), step 1: the issuing company
    /// posts the goods issue (cost of sales) and the inter-company invoice; the receiving
    /// company its payable and the goods in transit.
    pub fn stock_transport(&mut self, r: &StockTransport) -> R<Docs> {
        self.two(&r.seller, &r.buyer)?;
        if r.quantity <= Decimal::ZERO || r.amount <= Decimal::ZERO {
            return Err(GroupRejection::Invalid("quantity and amount must be positive"));
        }
        let b = self
            .config
            .billing(&r.seller, &r.buyer)
            .cloned()
            .ok_or_else(|| GroupRejection::NoBillingSettings { seller: r.seller.clone(), buyer: r.buyer.clone() })?;
        let transit = b.transit.clone().ok_or(GroupRejection::Invalid("no stock in transit account for this company pair"))?;
        let issue = movement_type(&self.config.stock.delivery_issue, "delivery issue")?.to_string();
        let goods = Goods { material: r.material.clone(), plant: r.to_plant.clone(), quantity: r.quantity };
        let head = Head { goods: Some(goods), ..Head::new(GroupKind::StockTransport) };
        self.run(head, |tx| {
            let g = &tx.group().config;
            let (tp_buyer, tp_seller) = (Some(g.trading_partner(&r.buyer)), Some(g.trading_partner(&r.seller)));
            tx.post(&r.seller, &movement(&issue, r.date, &r.material, &r.from_plant, r.quantity, None, None))?;
            let text = format!("Stock transport {} {}", r.material, r.quantity);
            let lines =
                vec![line(&b.customer_account, Some(&b.customer), r.amount, tp_buyer.clone()), line(&b.revenue, None, -r.amount, tp_buyer.clone())];
            tx.post(&r.seller, &journal(&b.billing_doc_type, r.date, &r.currency, &text, r.reference.as_ref(), lines))?;
            let lines = vec![line(&transit, None, r.amount, None), line(&b.vendor_account, Some(&b.vendor), -r.amount, tp_seller.clone())];
            tx.post(&r.buyer, &journal(&b.invoice_doc_type, r.date, &r.currency, &text, r.reference.as_ref(), lines))?;
            Ok(())
        })
    }

    /// Quantity and value (receiving company's currency) still in transit for a stock
    /// transport.
    pub fn in_transit(&self, transaction: &str) -> Option<(Decimal, Decimal)> {
        let info = self.index.txns.get(transaction).filter(|i| i.kind == GroupKind::StockTransport && i.reversed_by.is_none())?;
        let goods = info.goods.as_ref()?;
        let buyer = info.companies.get(1)?;
        let k = self.companies.get(buyer)?;
        let b = self.config.billing(info.companies.first()?, buyer)?;
        let transit = b.transit.as_ref()?;
        let doc = info.parts.iter().filter(|(c, _)| c == buyer).find_map(|(_, n)| k.state.documents.get(n))?;
        let mut value: Decimal = doc.lines.iter().filter(|l| &l.account == transit).map(|l| l.local).sum();
        let mut quantity = goods.quantity;
        for f in &info.followers {
            let Some(fi) = self.index.txns.get(f).filter(|fi| fi.kind == GroupKind::TransitReceipt && fi.reversed_by.is_none()) else { continue };
            quantity -= fi.goods.as_ref().map_or(Decimal::ZERO, |g| g.quantity);
            for (c, n) in &fi.parts {
                let Some(d) = self.companies.get(c).and_then(|k| k.state.documents.get(n)) else { continue };
                value -= d.stock.iter().map(|s| s.local).sum::<Decimal>();
            }
        }
        Some((quantity, value))
    }

    /// Step 2 of a stock transport: the receiving plant takes the goods out of transit (all
    /// of the open quantity, or part of it; the last receipt takes the remaining value).
    pub fn transport_receipt(&mut self, r: &TransitReceipt) -> R<Docs> {
        let (open_q, open_v) = self.in_transit(&r.transaction).ok_or_else(|| GroupRejection::UnknownTransaction(r.transaction.clone()))?;
        let info = self.index.txns.get(&r.transaction).ok_or_else(|| GroupRejection::UnknownTransaction(r.transaction.clone()))?;
        let goods = info.goods.clone().ok_or(GroupRejection::Invalid("stock transport without goods"))?;
        let (seller, buyer) = match info.companies.as_slice() {
            [s, b] => (s.clone(), b.clone()),
            _ => return Err(GroupRejection::Invalid("stock transport needs two companies")),
        };
        let q = r.quantity.unwrap_or(open_q);
        if q <= Decimal::ZERO || q > open_q {
            return Err(GroupRejection::NothingToReceive(r.transaction.clone()));
        }
        let transit =
            self.config.billing(&seller, &buyer).and_then(|b| b.transit.clone()).ok_or(GroupRejection::Invalid("no stock in transit account"))?;
        let receipt = movement_type(&self.config.stock.transfer_receipt, "transfer receipt")?.to_string();
        let k = self.companies.get(&buyer).ok_or_else(|| GroupRejection::UnknownCompany(buyer.clone()))?;
        let dl =
            engine::decimals(&k.config, &k.config.local_currency).map_err(|rejection| GroupRejection::Part { company: buyer.clone(), rejection })?;
        let value = if q == open_q {
            open_v
        } else {
            // Multiply first for precision; divide first when the product is beyond the range.
            let v = open_v
                .checked_mul(q)
                .and_then(|x| x.checked_div(open_q))
                .or_else(|| open_v.checked_div(open_q).and_then(|x| x.checked_mul(q)))
                .ok_or(GroupRejection::Invalid("value of the partial transit receipt is out of range"))?;
            engine::round_to(v, dl)
        };
        let head = Head {
            refers: Some(r.transaction.clone()),
            goods: Some(Goods { material: goods.material.clone(), plant: goods.plant.clone(), quantity: q }),
            ..Head::new(GroupKind::TransitReceipt)
        };
        self.run(head, |tx| {
            tx.post(&buyer, &movement(&receipt, r.date, &goods.material, &goods.plant, q, Some(value), Some(transit.clone())))?;
            Ok(())
        })
    }

    /// Inter-company asset transfer, ledger side (AST-065, AST-066).
    pub fn asset_transfer(&mut self, r: &AssetTransfer) -> R<Docs> {
        self.two(&r.sender, &r.receiver)?;
        if r.cost <= Decimal::ZERO || r.accumulated < Decimal::ZERO || r.accumulated > r.cost {
            return Err(GroupRejection::Invalid("cost must be positive and at least the accumulated depreciation"));
        }
        let doc_type = self.doc_type(r.doc_type.as_ref())?;
        let book = r.cost - r.accumulated;
        let settle = match r.variant {
            AssetVariant::Gross | AssetVariant::Net => book,
            AssetVariant::Price(p) if p > Decimal::ZERO => p,
            AssetVariant::Price(_) => return Err(GroupRejection::Invalid("price must be positive")),
        };
        let result = settle - book;
        let result_account = match result.cmp(&Decimal::ZERO) {
            std::cmp::Ordering::Greater => Some(r.gain.clone().ok_or(GroupRejection::Invalid("no gain account"))?),
            std::cmp::Ordering::Less => Some(r.loss.clone().ok_or(GroupRejection::Invalid("no loss account"))?),
            std::cmp::Ordering::Equal => None,
        };
        let text = format!("Inter-company transfer of asset {}", r.asset);
        self.run(Head::new(GroupKind::AssetTransfer), |tx| {
            let g = &tx.group().config;
            let asset_line = |account: &str, amount: Decimal| JournalLine { assignment: Some(r.asset.clone()), ..line(account, None, amount, None) };
            let mut lines = vec![asset_line(&r.sender_accounts.cost, -r.cost)];
            if !r.accumulated.is_zero() {
                lines.push(asset_line(&r.sender_accounts.accumulated, r.accumulated));
            }
            if !settle.is_zero() {
                lines.push(pair_line(g, &r.sender, &r.receiver, settle)?);
            }
            if let Some(a) = &result_account {
                lines.push(line(a, None, -result, Some(g.trading_partner(&r.receiver))));
            }
            tx.post(&r.sender, &journal(&doc_type, r.date, &r.currency, &text, None, lines))?;
            let mut lines = Vec::new();
            match r.variant {
                AssetVariant::Gross => {
                    lines.push(asset_line(&r.receiver_accounts.cost, r.cost));
                    if !r.accumulated.is_zero() {
                        lines.push(asset_line(&r.receiver_accounts.accumulated, -r.accumulated));
                    }
                }
                AssetVariant::Net | AssetVariant::Price(_) => lines.push(asset_line(&r.receiver_accounts.cost, settle)),
            }
            if !settle.is_zero() {
                lines.push(pair_line(g, &r.receiver, &r.sender, -settle)?);
            }
            tx.post(&r.receiver, &journal(&doc_type, r.date, &r.currency, &text, None, lines))?;
            Ok(())
        })
    }
}
