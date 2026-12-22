//! Wave 3 material processes: goods movements by movement type, return to vendor, vendor
//! credit memo and subsequent debit/credit, price change, material debit/credit, GR/IR
//! maintenance and regrouping, stock as of a date.

use crate::engine::{
    account, check_scale, decimals, determine, determine_mod, mul, new_line, round_to, rt_for, share, standard_price, translate_rt, Draft,
};
use crate::model::*;
use crate::state::{OpenReceipt, State, StockBalance};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Amounts in the three currencies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Amt {
    doc: Decimal,
    local: Decimal,
    group: Decimal,
}

impl Amt {
    fn neg(self) -> Self {
        Self { doc: -self.doc, local: -self.local, group: -self.group }
    }
    fn sub(self, o: Self) -> Self {
        Self { doc: self.doc - o.doc, local: self.local - o.local, group: self.group - o.group }
    }
    fn add(self, o: Self) -> Self {
        Self { doc: self.doc + o.doc, local: self.local + o.local, group: self.group + o.group }
    }
    fn is_zero(self) -> bool {
        self.doc.is_zero() && self.local.is_zero() && self.group.is_zero()
    }
}

struct Ctx<'a> {
    cfg: &'a Config,
    rt: &'a str,
    date: Date,
    dl: u32,
    dg: u32,
}

impl<'a> Ctx<'a> {
    fn new(cfg: &'a Config, doc_type: &str, date: Date) -> R<Self> {
        Ok(Self { cfg, rt: rt_for(cfg, doc_type), date, dl: decimals(cfg, &cfg.local_currency)?, dg: decimals(cfg, &cfg.group_currency)? })
    }
    /// A company-currency amount in all three currencies (document = company currency).
    fn local(&self, l: Decimal) -> R<Amt> {
        let l = round_to(l, self.dl);
        let g = translate_rt(self.cfg, self.rt, l, &self.cfg.local_currency, &self.cfg.group_currency, self.date)?;
        Ok(Amt { doc: l, local: l, group: g })
    }
    /// A document-currency amount in all three currencies.
    fn doc(&self, cur: &str, d: Decimal) -> R<Amt> {
        let l = translate_rt(self.cfg, self.rt, d, cur, &self.cfg.local_currency, self.date)?;
        let g = crate::engine::to_group(self.cfg, self.rt, d, l, cur, self.date)?;
        Ok(Amt { doc: d, local: l, group: g })
    }
}

fn line(role: LineRole, account: String, mat: &str, plant: &str, a: Amt) -> Line {
    let mut l = new_line(role, account);
    l.material = Some(mat.to_string());
    l.plant = Some(plant.to_string());
    (l.doc, l.local, l.group) = (a.doc, a.local, a.group);
    l
}

/// Value of `q` taken from stock: proportional, the last unit takes the rest (V1, SP2).
fn issue_value(have: &StockBalance, q: Decimal, c: &Ctx) -> R<Amt> {
    let (l, g) = if q == have.quantity {
        (have.local, have.group)
    } else {
        (share(have.local, q, have.quantity, c.dl)?, share(have.group, q, have.quantity, c.dg)?)
    };
    Ok(Amt { doc: l, local: l, group: g })
}

fn check_stock(r_mat: &str, plant: &str, have: &StockBalance, q: Decimal) -> R<()> {
    if q > have.quantity {
        return Err(Rejection::InsufficientStock { material: r_mat.to_string(), plant: plant.to_string(), available: have.quantity, requested: q });
    }
    Ok(())
}

/// Share of a value difference that the stock takes: by stock coverage of the quantity, and
/// never driving stock value below zero (owner decision; reference cases C3-C5). Standard price: none.
fn stock_share(d: Amt, have: &StockBalance, q: Decimal, standard: bool, c: &Ctx, dd: u32) -> R<Amt> {
    let ratio = if standard || have.quantity <= Decimal::ZERO || q <= Decimal::ZERO {
        Decimal::ZERO
    } else if have.quantity >= q {
        Decimal::ONE
    } else {
        have.quantity / q
    };
    let mut s =
        Amt { doc: round_to(mul(d.doc, ratio)?, dd), local: round_to(mul(d.local, ratio)?, c.dl), group: round_to(mul(d.group, ratio)?, c.dg) };
    // A positive stock's value never goes below zero. When the stock takes no share (standard
    // price, no stock, negative stock) there is nothing to limit: a negative stock at standard
    // price is rightly worth less than zero.
    if !ratio.is_zero() && have.local + s.local < Decimal::ZERO {
        s.local = -have.local;
    }
    if !ratio.is_zero() && have.group + s.group < Decimal::ZERO {
        s.group = -have.group;
    }
    Ok(s)
}

fn movement_draft(doc_type: &str, date: Date, currency: &str, text: String, lines: Vec<Line>, stock: Vec<StockDelta>) -> Draft {
    Draft {
        doc_type: doc_type.to_string(),
        date,
        currency: currency.to_string(),
        text,
        lines: lines.into_iter().filter(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero())).collect(),
        material_movement: true,
        stock,
        ..Draft::default()
    }
}

fn delta(mat: &str, plant: &str, q: Decimal, a: Amt) -> StockDelta {
    StockDelta { material: mat.to_string(), plant: plant.to_string(), quantity: q, local: a.local, group: a.group }
}

// ---------------------------------------------------------------- goods movements

/// Goods movement by movement type (M1-M5, V1, V3, T5, T8-T11, SP1-SP3, SP7).
pub(crate) fn movement(cfg: &Config, st: &State, r: &GoodsMovement) -> R<Draft> {
    movement_from(cfg, st, r, None)
}

/// Same, valued against `have` instead of the stock in `st` (the stock left by earlier items
/// of the same document).
pub(crate) fn movement_from(cfg: &Config, st: &State, r: &GoodsMovement, have: Option<StockBalance>) -> R<Draft> {
    let mt = cfg.movement_types.get(&r.movement_type).ok_or_else(|| Rejection::UnknownMovementType(r.movement_type.clone()))?;
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let filled = |x: &Option<String>| x.as_deref().is_some_and(|v| !v.trim().is_empty());
    if mt.reason_required && !filled(&r.reason) {
        return Err(Rejection::HeaderFieldRequired { field: "reason" });
    }
    if mt.cost_center_required && !filled(&r.cost_center) {
        return Err(Rejection::HeaderFieldRequired { field: "cost center" });
    }
    if crate::materials_nonval::is_non_valuated(cfg, &r.material) {
        return crate::materials_nonval::movement(cfg, st, r, mt.kind);
    }
    let class_s = crate::valuation::class_for(cfg, &r.material, Some(&r.plant))?;
    let class = Some(class_s.as_str());
    let (q, m, p) = (r.quantity, r.material.as_str(), r.plant.as_str());
    let doc_type = if mt.kind == MovementKind::Receipt { DOC_GOODS_RECEIPT } else { DOC_GOODS_ISSUE };
    let c = Ctx::new(cfg, doc_type, r.date)?;
    let stock_acc = determine(cfg, AutoKey::Stock, class)?;
    let offset_acc = || -> R<String> {
        match r.account.as_ref().filter(|a| !a.is_empty()) {
            Some(a) if mt.account_override_allowed => {
                // A typed account must be one a person may post to, and not a partner account.
                let acc = account(cfg, a)?;
                if acc.automatic_only {
                    return Err(Rejection::AutomaticOnly(a.clone()));
                }
                if matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer) {
                    return Err(Rejection::PartnerRequired(a.clone()));
                }
                Ok(a.clone())
            }
            Some(a) => Err(Rejection::AccountOverrideNotAllowed(a.clone())),
            None => determine_mod(cfg, AutoKey::Offsetting, class, mt.modifier.as_deref()),
        }
    };
    let have = have.unwrap_or_else(|| st.stock_of(m, p));
    let text = format!("{} {} {} {}", r.movement_type, mt.description, m, p);
    let tag = |mut l: Line| {
        l.quantity = Some(q);
        l.cost_center = r.cost_center.clone().filter(|x| !x.is_empty());
        l.text = r.reason.clone().filter(|x| !x.is_empty());
        l
    };
    match mt.kind {
        MovementKind::Issue => {
            let negative = crate::valuation::negative_allowed(cfg, m, p);
            if !negative {
                check_stock(m, p, &have, q)?;
            }
            let v = if negative && q > have.quantity {
                // Beyond stock (MAT-047, MAT-089): what is there at its value, the rest at the
                // current price.
                let covered = have.quantity.max(Decimal::ZERO);
                let base = if covered > Decimal::ZERO {
                    issue_value(&have, covered, &c)?
                } else {
                    Amt { doc: Decimal::ZERO, local: Decimal::ZERO, group: Decimal::ZERO }
                };
                let price = crate::valuation::unit_price(cfg, st, m, p, &have)?.ok_or(Rejection::NothingToValue)?;
                base.add(c.local(round_to(mul(price, q - covered)?, c.dl))?)
            } else {
                issue_value(&have, q, &c)?
            };
            let lines = vec![tag(line(LineRole::Offsetting, offset_acc()?, m, p, v)), tag(line(LineRole::Stock, stock_acc, m, p, v.neg()))];
            Ok(movement_draft(doc_type, r.date, &cfg.local_currency, text, lines, vec![delta(m, p, -q, v.neg())]))
        }
        MovementKind::Receipt => {
            let std = standard_price(cfg, st, m, p)?;
            // External value: entered, else quantity x current price (T10, T11).
            let ext = match (r.value, std) {
                (Some(v), _) => v,
                (None, Some(price)) => mul(price, q)?,
                (None, None) if have.quantity > Decimal::ZERO => share(have.local, q, have.quantity, c.dl)?,
                // No stock to take a price from: the last moving price of the record.
                (None, None) => match crate::valuation::unit_price(cfg, st, m, p, &have)? {
                    Some(price) => round_to(mul(price, q)?, c.dl),
                    None => return Err(Rejection::NotPositive("value")),
                },
            };
            if ext <= Decimal::ZERO {
                return Err(Rejection::NotPositive("value"));
            }
            check_scale(cfg, &cfg.local_currency, ext)?;
            let mut e = c.local(ext)?;
            // Valued from the stock (moving price, no value given): the group amount is the
            // same share of the stock's group value, not today's translation (#322).
            if r.value.is_none() && std.is_none() && have.quantity > Decimal::ZERO {
                e.group = share(have.group, q, have.quantity, c.dg)?;
            }
            let s = match std {
                Some(price) => c.local(mul(price, q)?)?,
                None => e,
            };
            let lines = vec![
                tag(line(LineRole::Stock, stock_acc, m, p, s)),
                tag(line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, p, e.sub(s))),
                tag(line(LineRole::Offsetting, offset_acc()?, m, p, e.neg())),
            ];
            Ok(movement_draft(doc_type, r.date, &cfg.local_currency, text, lines, vec![delta(m, p, q, s)]))
        }
        MovementKind::Transfer => {
            let to = r.to_plant.as_deref().filter(|x| !x.is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "to plant" })?;
            if to == p {
                return Err(Rejection::SamePlant);
            }
            check_stock(m, p, &have, q)?;
            // The issuing value is the receiving plant's external value (T5); a standard-price
            // receiving plant takes its standard and the difference is its price difference.
            let v = issue_value(&have, q, &c)?;
            let s = match standard_price(cfg, st, m, to)? {
                Some(price) => c.local(mul(price, q)?)?,
                None => v,
            };
            let lines = vec![
                tag(line(LineRole::Stock, stock_acc.clone(), m, p, v.neg())),
                tag(line(LineRole::Stock, stock_acc, m, to, s)),
                tag(line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, to, v.sub(s))),
            ];
            Ok(movement_draft(doc_type, r.date, &cfg.local_currency, text, lines, vec![delta(m, p, -q, v.neg()), delta(m, to, q, s)]))
        }
    }
}

// ---------------------------------------------------------------- returns and vendor credits

fn open_receipt<'a>(st: &'a State, po: &str) -> R<&'a OpenReceipt> {
    st.open_receipts.get(po).ok_or_else(|| Rejection::NoOpenGoodsReceipt(po.to_string()))
}

fn part_of(total: Amt, part: Decimal, whole: Decimal, dd: u32, c: &Ctx) -> R<Amt> {
    if part == whole {
        return Ok(total);
    }
    Ok(Amt { doc: share(total.doc, part, whole, dd)?, local: share(total.local, part, whole, c.dl)?, group: share(total.group, part, whole, c.dg)? })
}

fn open_amt(o: &OpenReceipt) -> Amt {
    Amt { doc: o.doc, local: o.local, group: o.group }
}

fn received_amt(o: &OpenReceipt) -> Amt {
    Amt { doc: o.received_doc, local: o.received_local, group: o.received_group }
}

/// Return to vendor (T2): GR/IR is debited at what it holds for the uninvoiced quantity, the
/// rest at the average invoiced price; stock is credited by V5; difference to price
/// differences.
pub(crate) fn return_to_vendor(cfg: &Config, st: &State, r: &ReturnToVendor) -> R<Draft> {
    let o = open_receipt(st, &r.po)?;
    let q = r.quantity;
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if q > o.received_quantity {
        return Err(Rejection::ReturnExceedsReceived { po: r.po.clone(), received: o.received_quantity, requested: q });
    }
    let c = Ctx::new(cfg, DOC_GOODS_RECEIPT, r.date)?;
    let dd = decimals(cfg, &o.currency)?;
    let uninvoiced = o.quantity.max(Decimal::ZERO);
    let p1 = q.min(uninvoiced);
    let mut e = if p1.is_zero() { Amt::default() } else { part_of(open_amt(o), p1, o.quantity, dd, &c)? };
    let p2 = q - p1;
    if !p2.is_zero() {
        let invoiced_q = o.received_quantity - o.quantity;
        if invoiced_q <= Decimal::ZERO {
            return Err(Rejection::GrirHistoryInconsistent(r.po.clone()));
        }
        e = e.add(part_of(received_amt(o).sub(open_amt(o)), p2, invoiced_q, dd, &c)?);
    }
    let have = st.stock_of(&o.material, &o.plant);
    check_stock(&o.material, &o.plant, &have, q)?;
    let standard = standard_price(cfg, st, &o.material, &o.plant)?.is_some();
    // V5 per currency: the whole value if everything goes; the GR/IR value if stock can
    // carry it; else what stock has. Standard price: proportional (SP2).
    let pick = |v: Decimal, ext: Decimal, dp: u32| -> R<Decimal> {
        Ok(if q == have.quantity {
            v
        } else if standard {
            share(v, q, have.quantity, dp)?
        } else if v >= ext {
            ext
        } else {
            v
        })
    };
    let sl = pick(have.local, e.local, c.dl)?;
    let sg = pick(have.group, e.group, c.dg)?;
    let sdoc = if e.local.is_zero() { Decimal::ZERO } else { share(e.doc, sl, e.local, dd)? };
    let s = Amt { doc: sdoc, local: sl, group: sg };
    let class_s = crate::valuation::class_for(cfg, &o.material, Some(&o.plant))?;
    let class = Some(class_s.as_str());
    let (m, p) = (o.material.as_str(), o.plant.as_str());
    let mut lines = vec![
        line(LineRole::GrIr, determine(cfg, AutoKey::GrIr, class)?, m, p, e),
        line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, m, p, s.neg()),
        line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, p, s.sub(e)),
    ];
    for l in &mut lines {
        l.po = Some(r.po.clone());
        l.quantity = Some(q);
    }
    let mut d =
        movement_draft(DOC_GOODS_RECEIPT, r.date, &o.currency, format!("Return to vendor {} for {}", m, r.po), lines, vec![delta(m, p, -q, s.neg())]);
    d.grir = vec![GrirDelta {
        receipt: true,
        po: r.po.clone(),
        currency: o.currency.clone(),
        material: o.material.clone(),
        plant: o.plant.clone(),
        quantity: -q,
        doc: -e.doc,
        local: -e.local,
        group: -e.group,
    }];
    Ok(d)
}

/// Credit memo (R6, R7) and subsequent debit/credit (R8) against an order.
pub(crate) fn vendor_credit(cfg: &Config, st: &State, r: &VendorCredit) -> R<Draft> {
    let o = open_receipt(st, &r.po)?;
    let q = r.quantity;
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    if account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if r.vendor.is_empty() {
        return Err(Rejection::PartnerRequired(r.vendor_account.clone()));
    }
    check_scale(cfg, &o.currency, r.amount)?;
    let invoiced_q = o.received_quantity - o.quantity;
    if q > invoiced_q {
        return Err(Rejection::CreditExceedsInvoiced { po: r.po.clone(), invoiced: invoiced_q, requested: q });
    }
    let c = Ctx::new(cfg, DOC_VENDOR_INVOICE, r.date)?;
    let dd = decimals(cfg, &o.currency)?;
    let a = c.doc(&o.currency, r.amount)?;
    let have = st.stock_of(&o.material, &o.plant);
    let standard = standard_price(cfg, st, &o.material, &o.plant)?.is_some();
    let class_s = crate::valuation::class_for(cfg, &o.material, Some(&o.plant))?;
    let class = Some(class_s.as_str());
    let (m, p) = (o.material.as_str(), o.plant.as_str());
    // Invoiced, not yet received.
    let ahead = (-o.quantity).max(Decimal::ZERO);
    // `covered`: the quantity whose cost difference the stock on hand may take. For a
    // subsequent debit/credit the invoiced-ahead part went to GR/IR; the rest of the amount
    // belongs to the received quantity only.
    let (vendor, grir_line, grir_q, cost, covered) = match r.kind {
        CreditKind::CreditMemo => {
            // GR/IR value given back: the invoice-ahead part at its value, the rest at the
            // average receipt value (R4/R6).
            let pa = q.min(ahead);
            let mut e = if pa.is_zero() { Amt::default() } else { part_of(open_amt(o).neg(), pa, ahead, dd, &c)? };
            let rest = q - pa;
            if !rest.is_zero() {
                if o.received_quantity <= Decimal::ZERO {
                    return Err(Rejection::GrirHistoryInconsistent(r.po.clone()));
                }
                e = e.add(part_of(received_amt(o), rest, o.received_quantity, dd, &c)?);
            }
            // Vendor debit A, GR/IR credit E, the difference E - A is cost (debit).
            (a, e.neg(), q, e.sub(a), q)
        }
        CreditKind::SubsequentDebit | CreditKind::SubsequentCredit => {
            let cost = if r.kind == CreditKind::SubsequentDebit { a } else { a.neg() };
            // The part for goods invoiced but not received follows the goods into GR/IR.
            let na = q.min(ahead);
            let mut g = if na.is_zero() { Amt::default() } else { part_of(cost, na, q, dd, &c)? };
            // An invoiced-ahead (or returned) position holds a credit value; the GR/IR part
            // may use it up but never turn it into a debit. The rest is cost.
            for (x, open) in [(&mut g.doc, o.doc), (&mut g.local, o.local), (&mut g.group, o.group)] {
                if open <= Decimal::ZERO && *x < open {
                    *x = open;
                }
            }
            (cost.neg(), g, Decimal::ZERO, cost.sub(g), q - na)
        }
    };
    let s = stock_share(cost, &have, covered, standard, &c, dd)?;
    let mut lines = vec![
        line(LineRole::GrIr, determine(cfg, AutoKey::GrIr, class)?, m, p, grir_line),
        line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, m, p, s),
        line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, p, cost.sub(s)),
    ];
    let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
    v.partner = Some(r.vendor.clone());
    (v.doc, v.local, v.group) = (vendor.doc, vendor.local, vendor.group);
    lines.push(v);
    for l in &mut lines {
        l.po = Some(r.po.clone());
    }
    let kind = match r.kind {
        CreditKind::CreditMemo => "Credit memo",
        CreditKind::SubsequentDebit => "Subsequent debit",
        CreditKind::SubsequentCredit => "Subsequent credit",
    };
    let mut d = movement_draft(DOC_VENDOR_INVOICE, r.date, &o.currency, format!("{kind} {} for {}", r.vendor, r.po), lines, vec![]);
    d.material_movement = !s.local.is_zero() || !s.group.is_zero();
    if d.material_movement {
        d.stock = vec![delta(m, p, Decimal::ZERO, s)];
    }
    d.reference = r.reference.clone();
    if !grir_line.is_zero() {
        d.grir = vec![GrirDelta {
            receipt: false,
            po: r.po.clone(),
            currency: o.currency.clone(),
            material: o.material.clone(),
            plant: o.plant.clone(),
            quantity: grir_q,
            doc: -grir_line.doc,
            local: -grir_line.local,
            group: -grir_line.group,
        }];
    }
    Ok(d)
}

// ---------------------------------------------------------------- price change, revaluation

/// Price change (P1-P3, P9): the whole quantity on hand is revalued at the new price; at zero
/// quantity any value left is written off. A document is written even when no value changes.
pub(crate) fn price_change(cfg: &Config, st: &State, r: &PriceChange) -> R<Draft> {
    if r.price <= Decimal::ZERO {
        return Err(Rejection::NotPositive("price"));
    }
    let class_s = crate::valuation::class_for(cfg, &r.material, Some(&r.plant))?;
    let class = Some(class_s.as_str());
    let c = Ctx::new(cfg, DOC_PRICE_CHANGE, r.date)?;
    let (m, p) = (r.material.as_str(), r.plant.as_str());
    let have = st.stock_of(m, p);
    let same = standard_price(cfg, st, m, p)? == Some(r.price);
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    if !same {
        let new_l = round_to(mul(have.quantity, r.price)?, c.dl);
        let new_g = if have.quantity.is_zero() {
            Decimal::ZERO
        } else if have.local.is_zero() {
            c.local(new_l)?.group
        } else {
            share(have.group, new_l, have.local, c.dg)?
        };
        let dv = Amt { doc: new_l - have.local, local: new_l - have.local, group: new_g - have.group };
        if !dv.is_zero() {
            lines.push(line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, m, p, dv));
            lines.push(line(LineRole::Revaluation, determine(cfg, AutoKey::Revaluation, class)?, m, p, dv.neg()));
            stock.push(delta(m, p, Decimal::ZERO, dv));
        }
    }
    let mut d = movement_draft(DOC_PRICE_CHANGE, r.date, &cfg.local_currency, format!("Price change {m} {p} to {}", r.price), lines, stock);
    d.price_changes = vec![PriceSet { material: r.material.clone(), plant: r.plant.clone(), price: r.price }];
    Ok(d)
}

/// Debit or credit a material's value (P8): by stock coverage of the given quantity; at zero
/// stock or for standard price all to price differences; stock value never below zero.
pub(crate) fn material_value(cfg: &Config, st: &State, r: &MaterialValue) -> R<Draft> {
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.amount.is_zero() {
        return Err(Rejection::ZeroAmount { line: 1 });
    }
    check_scale(cfg, &cfg.local_currency, r.amount)?;
    let off = account(cfg, &r.offset_account)?;
    // A partner account needs a partner, and this request has none.
    if matches!(off.kind, AccountKind::Vendor | AccountKind::Customer) {
        return Err(Rejection::PartnerRequired(r.offset_account.clone()));
    }
    if off.automatic_only {
        return Err(Rejection::AutomaticOnly(r.offset_account.clone()));
    }
    let class_s = crate::valuation::class_for(cfg, &r.material, Some(&r.plant))?;
    let class = Some(class_s.as_str());
    let c = Ctx::new(cfg, DOC_PRICE_CHANGE, r.date)?;
    let (m, p) = (r.material.as_str(), r.plant.as_str());
    let have = st.stock_of(m, p);
    let standard = standard_price(cfg, st, m, p)?.is_some();
    let a = c.local(r.amount)?;
    let s = stock_share(a, &have, r.quantity, standard, &c, c.dl)?;
    let mut off_line = new_line(LineRole::Entered, r.offset_account.clone());
    (off_line.doc, off_line.local, off_line.group) = (-a.doc, -a.local, -a.group);
    let lines = vec![
        line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, m, p, s),
        line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, p, a.sub(s)),
        off_line,
    ];
    let stock = if s.is_zero() { vec![] } else { vec![delta(m, p, Decimal::ZERO, s)] };
    let mut d = movement_draft(DOC_PRICE_CHANGE, r.date, &cfg.local_currency, format!("Value change {m} {p}"), lines, stock);
    d.material_movement = true;
    Ok(d)
}

/// A material line inside a G/L document (GL-007): its value goes to the material's stock by
/// coverage of `quantity`, the rest to price differences, as a material value change does.
/// Returns the replacement lines and the stock change.
#[allow(clippy::too_many_arguments)]
pub(crate) fn material_line(
    cfg: &Config,
    st: &State,
    doc_type: &str,
    date: Date,
    l: &Line,
    material: &str,
    plant: &str,
    quantity: Decimal,
) -> R<(Vec<Line>, Option<StockDelta>)> {
    if quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    let class_s = crate::valuation::class_for(cfg, material, Some(plant))?;
    let class = Some(class_s.as_str());
    let c = Ctx::new(cfg, doc_type, date)?;
    let have = st.stock_of(material, plant);
    let standard = standard_price(cfg, st, material, plant)?.is_some();
    let a = Amt { doc: l.doc, local: l.local, group: l.group };
    let s = stock_share(a, &have, quantity, standard, &c, c.dl)?;
    let mut lines = vec![
        line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, material, plant, s),
        line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, material, plant, a.sub(s)),
    ];
    lines.retain(|x| !(x.doc.is_zero() && x.local.is_zero() && x.group.is_zero()));
    for x in &mut lines {
        x.text = l.text.clone();
        x.quantity = Some(quantity);
    }
    let stock = (!s.is_zero()).then(|| delta(material, plant, Decimal::ZERO, s));
    Ok((lines, stock))
}

// ---------------------------------------------------------------- GR/IR

/// GR/IR maintenance (G2-G5): close what is left open on an order line; the offset follows
/// the goods (stock by coverage, else price differences). Reversible like any document (G7).
pub(crate) fn grir_maintenance(cfg: &Config, st: &State, r: &GrirMaintenance) -> R<Draft> {
    let o = open_receipt(st, &r.po)?;
    let open = open_amt(o);
    if o.quantity.is_zero() && open.is_zero() {
        return Err(Rejection::NothingToClear);
    }
    if o.received_quantity < Decimal::ZERO || o.received_quantity - o.quantity < Decimal::ZERO {
        return Err(Rejection::GrirHistoryInconsistent(r.po.clone()));
    }
    let c = Ctx::new(cfg, DOC_GRIR_MAINTENANCE, r.date)?;
    let dd = decimals(cfg, &o.currency)?;
    let class_s = crate::valuation::class_for(cfg, &o.material, Some(&o.plant))?;
    let class = Some(class_s.as_str());
    let (m, p) = (o.material.as_str(), o.plant.as_str());
    let have = st.stock_of(m, p);
    let standard = standard_price(cfg, st, m, p)?.is_some();
    let offset = open.neg();
    let s = stock_share(offset, &have, o.quantity.abs(), standard || o.quantity.is_zero(), &c, dd)?;
    let mut lines = vec![
        line(LineRole::GrIr, determine(cfg, AutoKey::GrIr, class)?, m, p, open),
        line(LineRole::Stock, determine(cfg, AutoKey::Stock, class)?, m, p, s),
        line(LineRole::PriceDifference, determine(cfg, AutoKey::PriceDifference, class)?, m, p, offset.sub(s)),
    ];
    for l in &mut lines {
        l.po = Some(r.po.clone());
        l.quantity = Some(o.quantity);
    }
    let stock = if s.is_zero() { vec![] } else { vec![delta(m, p, Decimal::ZERO, s)] };
    let mut d = movement_draft(DOC_GRIR_MAINTENANCE, r.date, &o.currency, format!("GR/IR maintenance {}", r.po), lines, stock);
    d.material_movement = !d.stock.is_empty();
    d.grir = vec![GrirDelta {
        receipt: false,
        po: r.po.clone(),
        currency: o.currency.clone(),
        material: o.material.clone(),
        plant: o.plant.clone(),
        quantity: -o.quantity,
        doc: -o.doc,
        local: -o.local,
        group: -o.group,
    }];
    Ok(d)
}

/// Orders whose GR/IR difference is old and small enough to write off (G1): last movement on
/// or before the key date, open quantity at most `max_pct` of the received quantity, open
/// value at most `max_value` (company currency).
pub fn grir_candidates(st: &State, key_date: Date, max_pct: Option<Decimal>, max_value: Option<Decimal>) -> Vec<String> {
    st.open_receipts
        .iter()
        .filter(|(_, o)| o.last_date <= key_date && !(o.quantity.is_zero() && o.local.is_zero() && o.group.is_zero() && o.doc.is_zero()))
        .filter(|(_, o)| {
            max_pct.is_none_or(|m| o.received_quantity > Decimal::ZERO && o.quantity.abs() * Decimal::ONE_HUNDRED / o.received_quantity <= m)
        })
        .filter(|(_, o)| max_value.is_none_or(|m| o.local.abs() <= m))
        .map(|(po, _)| po.clone())
        .collect()
}

/// GR/IR open amount per order as of a date (company and group currency), from documents.
pub fn grir_as_of(st: &State, date: Date) -> BTreeMap<String, (Decimal, Decimal)> {
    let mut out: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= date) {
        for g in &d.grir {
            let e = out.entry(g.po.clone()).or_default();
            e.0 += g.local;
            e.1 += g.group;
        }
    }
    out
}

/// GR/IR regrouping (G8, G10, G12): received-not-invoiced balances (GR/IR credit) to their
/// liability account, invoiced-not-received (GR/IR debit) to their asset account, against
/// the adjustment account; the direction is decided per order and per currency. The caller
/// reverses the document at the start of the next period.
pub(crate) fn grir_regroup(cfg: &Config, st: &State, date: Date) -> R<Draft> {
    let g = cfg.grir_regroup.as_ref().ok_or(Rejection::NothingToClear)?;
    let (mut rl, mut rg, mut il, mut ig) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for (l, gr) in grir_as_of(st, date).values() {
        if *l > Decimal::ZERO {
            rl += *l
        } else {
            il += *l
        }
        if *gr > Decimal::ZERO {
            rg += *gr
        } else {
            ig += *gr
        }
    }
    let mk = |acc: &str, l: Decimal, gr: Decimal| {
        let mut x = new_line(LineRole::Entered, acc.to_string());
        (x.doc, x.local, x.group) = (l, l, gr);
        x
    };
    let mut lines: Vec<Line> = vec![
        mk(&g.adjustment_account, rl, rg),
        mk(&g.received_target, -rl, -rg),
        mk(&g.adjustment_account, il, ig),
        mk(&g.invoiced_target, -il, -ig),
    ]
    .into_iter()
    .filter(|l| !(l.local.is_zero() && l.group.is_zero()))
    .collect();
    lines.extend(crate::tax_gaps::grir_expected_tax(cfg, st, date, &g.received_target)?);
    if lines.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    Ok(Draft {
        doc_type: g.doc_type.clone(),
        date,
        currency: cfg.local_currency.clone(),
        text: format!("GR/IR regrouping at {date}"),
        lines,
        reverse_on: Some(date.add_days(1)),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- stock as of a date

/// Stock per (material, plant) at the end of `date`, summed forward from the documents.
pub fn stock_as_of(st: &State, date: Date) -> BTreeMap<(String, String), StockBalance> {
    let mut out: BTreeMap<(String, String), StockBalance> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= date) {
        for s in &d.stock {
            let e = out.entry((s.material.clone(), s.plant.clone())).or_default();
            e.quantity += s.quantity;
            e.local += s.local;
            e.group += s.group;
        }
    }
    out.retain(|_, b| !(b.quantity.is_zero() && b.local.is_zero() && b.group.is_zero()));
    out
}

/// Same, rolled back from current stock by the movements dated after `date` (S1). Must equal
/// `stock_as_of`; the tests check that it does.
pub fn stock_as_of_rollback(st: &State, date: Date) -> BTreeMap<(String, String), StockBalance> {
    let mut out = st.stock.clone();
    for d in st.documents.values().filter(|d| d.date > date) {
        for s in &d.stock {
            let e = out.entry((s.material.clone(), s.plant.clone())).or_default();
            e.quantity -= s.quantity;
            e.local -= s.local;
            e.group -= s.group;
        }
    }
    out.retain(|_, b| !(b.quantity.is_zero() && b.local.is_zero() && b.group.is_zero()));
    out
}
