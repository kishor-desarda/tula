//! Bills of entry and licences (the trade spec T1, T2).

use super::*;
use crate::engine::{self, decimals, determine, new_line, round_to, rt_for, to_group, Draft};
use crate::tax::{GstDocKind, LineTax, TaxHeader};
use rust_decimal::RoundingStrategy;

pub(crate) fn hundred() -> Decimal {
    Decimal::ONE_HUNDRED
}

/// Checked sum: an overflow is refused, never a panic.
pub(crate) fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// Checked sum of amounts.
pub(crate) fn sum(xs: impl IntoIterator<Item = Decimal>) -> R<Decimal> {
    xs.into_iter().try_fold(Decimal::ZERO, add)
}

/// An amount computed from a request beyond the largest line amount is refused.
pub(crate) fn bound(x: Decimal) -> R<Decimal> {
    if x.abs() > engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    Ok(x)
}

/// `x` % of `base`.
pub(crate) fn pct(base: Decimal, x: Decimal) -> R<Decimal> {
    engine::div(engine::mul(base, x)?, hundred())
}

/// Round to a unit (e.g. whole rupees), half away from zero, at the currency's decimals.
pub(crate) fn round_unit(x: Decimal, unit: Decimal, dp: u32) -> R<Decimal> {
    if unit <= Decimal::ZERO {
        return Ok(round_to(x, dp));
    }
    let n = engine::div(x, unit)?.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    Ok(round_to(engine::mul(n, unit)?, dp))
}

/// Customs rate (1 unit of `cur` in company currency): typed, else the customs rate type.
pub(crate) fn customs_rate(cfg: &Config, typed: Option<Decimal>, cur: &str, date: Date) -> R<Decimal> {
    if cur == cfg.local_currency {
        return Ok(Decimal::ONE);
    }
    match typed {
        Some(r) if r > Decimal::ZERO => Ok(r),
        Some(_) => Err(Rejection::NotPositive("rate")),
        None => {
            let rt = cfg.trade.customs_rate_type.clone().unwrap_or_else(|| cfg.rate_type.clone());
            engine::factor(cfg, &rt, cur, &cfg.local_currency, date)
        }
    }
}

/// Total tax of a tax code on a base (company currency).
pub(crate) fn tax_on(cfg: &Config, code: &str, date: Date, base: Decimal, dp: u32) -> R<Decimal> {
    sum(crate::tax::compute(cfg, code, date, base, None, dp)?.iter().map(|a| a.tax))
}

/// IGST or cess on import: the code's tax on the base, rounded to the duty unit (the rupee,
/// Customs Act s. 154A) whatever the code's own rounding unit is (TRD-005, TRD-006).
pub(crate) fn duty_tax(cfg: &Config, code: &str, date: Date, base: Decimal, dp: u32) -> R<Decimal> {
    round_unit(tax_on(cfg, code, date, base, dp)?, cfg.trade.duty_unit(), dp)
}

/// Assess one item: values and duties in company currency (TRD-002..007).
pub(crate) fn assess(cfg: &Config, cur: &str, rate: Decimal, tax_date: Date, item: &BoeItem) -> R<BoeItemRecord> {
    if item.fob <= Decimal::ZERO {
        return Err(Rejection::NotPositive("free-on-board value"));
    }
    if item.bcd_pct < Decimal::ZERO || item.sws_pct.is_some_and(|p| p < Decimal::ZERO) {
        return invalid("negative duty rate");
    }
    if item.freight.is_some_and(|f| f < Decimal::ZERO) || item.insurance.is_some_and(|i| i < Decimal::ZERO) {
        return invalid("negative freight or insurance");
    }
    if item.other.iter().any(|o| o.pct.is_some_and(|p| p < Decimal::ZERO) || o.amount.is_some_and(|a| a < Decimal::ZERO)) {
        return invalid("negative duty rate or amount");
    }
    let dd = decimals(cfg, cur)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let unit = cfg.trade.duty_unit();
    let freight = match item.freight {
        Some(f) => f,
        None => pct(item.fob, cfg.trade.deemed_freight())?,
    };
    let insurance = match item.insurance {
        Some(i) => i,
        None => pct(item.fob, cfg.trade.deemed_insurance())?,
    };
    let cif = bound(round_to(add(add(item.fob, freight)?, insurance)?, dd))?;
    let value = bound(round_to(engine::mul(cif, rate)?, dl))?;
    let bcd = bound(round_unit(pct(value, item.bcd_pct)?, unit, dl)?)?;
    let sws = bound(round_unit(pct(bcd, item.sws_pct.unwrap_or(Decimal::TEN))?, unit, dl)?)?;
    let mut other = Decimal::ZERO;
    for o in &item.other {
        let x = match (o.pct, o.amount) {
            (Some(p), None) => round_unit(pct(value, p)?, unit, dl)?,
            (None, Some(a)) => round_to(a, dl),
            _ => return invalid(format!("duty {} needs either a percentage or an amount", o.name)),
        };
        other = bound(add(other, x)?)?;
    }
    // Each amount of an item stays within the largest line amount, so the sums of items,
    // bills and licences below cannot overflow.
    let base = sum([value, bcd, sws, other])?;
    let igst = match &item.igst_code {
        Some(c) => bound(duty_tax(cfg, c, tax_date, base, dl)?)?,
        None => Decimal::ZERO,
    };
    let cess = match &item.cess_code {
        Some(c) => bound(duty_tax(cfg, c, tax_date, base, dl)?)?,
        None => Decimal::ZERO,
    };
    Ok(BoeItemRecord {
        description: item.description.clone(),
        hsn: item.hsn.clone(),
        cif,
        value,
        bcd,
        sws,
        other,
        igst,
        cess,
        igst_code: item.igst_code.clone(),
        cess_code: item.cess_code.clone(),
        licence: item.licence.clone(),
        licence_item: item.licence_item,
        quantity: if item.licence.is_some() { super::licence::import_quantity(item) } else { None },
        foregone: item.licence.is_some(),
        target: item.target.clone(),
    })
}

/// A company-currency line with its group amount.
pub(crate) fn local_line(cfg: &Config, doc_type: &str, date: Date, role: LineRole, account: &str, amount: Decimal) -> R<Line> {
    let mut l = new_line(role, account.to_string());
    l.doc = amount;
    l.local = amount;
    l.group = to_group(cfg, rt_for(cfg, doc_type), amount, amount, &cfg.local_currency, date)?;
    Ok(l)
}

/// Lines that put a cost duty on its target; stock deltas for materials (stock coverage).
fn target_lines(cfg: &Config, st: &State, doc_type: &str, date: Date, it: &BoeItemRecord, amount: Decimal) -> R<(Vec<Line>, Vec<StockDelta>)> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    match &it.target {
        DutyTarget::Account { account, cost_center } => {
            engine::account(cfg, account)?;
            let mut l = local_line(cfg, doc_type, date, LineRole::Entered, account, amount)?;
            l.cost_center = cost_center.clone();
            l.text = Some(format!("Customs duty: {}", it.description));
            Ok((vec![l], vec![]))
        }
        DutyTarget::Material { material, plant, quantity } => {
            if *quantity <= Decimal::ZERO {
                return Err(Rejection::NotPositive("quantity"));
            }
            let class = crate::valuation::class_for(cfg, material, Some(plant))?;
            let have = st.stock_of(material, plant).quantity.max(Decimal::ZERO);
            let covered = have.min(*quantity);
            let to_stock = round_to(engine::div(engine::mul(amount, covered)?, *quantity)?, dl);
            let mut lines = Vec::new();
            let mut stock = Vec::new();
            if !to_stock.is_zero() {
                let mut l = local_line(cfg, doc_type, date, LineRole::Stock, &determine(cfg, AutoKey::Stock, Some(&class))?, to_stock)?;
                l.material = Some(material.clone());
                l.plant = Some(plant.clone());
                stock.push(StockDelta { material: material.clone(), plant: plant.clone(), quantity: Decimal::ZERO, local: l.local, group: l.group });
                lines.push(l);
            }
            let rest = amount - to_stock;
            if !rest.is_zero() {
                let mut l =
                    local_line(cfg, doc_type, date, LineRole::PriceDifference, &determine(cfg, AutoKey::PriceDifference, Some(&class))?, rest)?;
                l.material = Some(material.clone());
                l.plant = Some(plant.clone());
                lines.push(l);
            }
            Ok((lines, stock))
        }
    }
}

/// Who is paid and how much of it is paid by scrip.
pub(crate) struct Payable<'a> {
    pub account: &'a str,
    pub partner: Option<&'a str>,
    pub scrip: Decimal,
}

/// Build the posting: tax-only lines through the tax module (tax items, input credit),
/// the other lines as given, one payable line for the rest and a scrip line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn posting(
    cfg: &Config,
    st: &State,
    doc_type: &str,
    date: Date,
    tax_date: Date,
    text: String,
    taxes: &[(String, Decimal, Decimal)],
    pay: &Payable,
    extra: Vec<Line>,
    business_place: Option<String>,
) -> R<Draft> {
    let extra_sum = sum(extra.iter().map(|l| l.local))?;
    let tax_sum = sum(taxes.iter().map(|t| t.2))?;
    let total = add(extra_sum, tax_sum)?;
    if pay.scrip < Decimal::ZERO {
        return Err(Rejection::NotPositive("scrip"));
    }
    if pay.scrip > Decimal::ZERO && pay.scrip > total {
        return invalid("scrip exceeds the amount due");
    }
    if pay.scrip > Decimal::ZERO {
        let held = st.balance(&cfg.trade.accounts.scrip).local;
        if pay.scrip > held {
            return invalid(format!("scrip balance {held} is less than {}", pay.scrip));
        }
    }
    engine::account(cfg, pay.account)?;
    let payable = total - pay.scrip;
    let mut d = if taxes.is_empty() {
        Draft { doc_type: doc_type.to_string(), date, currency: cfg.local_currency.clone(), text, ..Draft::default() }
    } else {
        let mut lines = Vec::new();
        for (code, base, amount) in taxes {
            let c = crate::tax::tax_code(cfg, code)?;
            let key =
                c.components.first().map(|x| x.key.clone()).ok_or_else(|| Rejection::TradeInvalid(format!("tax code {code} has no component")))?;
            lines.push(JournalLine {
                account: crate::tax::tax_account(cfg, &key, code, false)?,
                amount: *amount,
                tax: Some(LineTax::only(code, *base)),
                ..JournalLine::default()
            });
        }
        lines.push(JournalLine {
            account: pay.account.to_string(),
            partner: pay.partner.map(str::to_string),
            amount: -tax_sum,
            ..JournalLine::default()
        });
        let j = Journal {
            doc_type: doc_type.to_string(),
            date,
            currency: cfg.local_currency.clone(),
            text,
            lines,
            import: false,
            reference: None,
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        };
        // Duty and tax were assessed at the rates of the assessment date.
        let h = TaxHeader {
            tax_date: Some(tax_date),
            rate_date: Some(tax_date),
            doc_kind: Some(GstDocKind::BillOfEntry),
            business_place,
            no_wht: true,
            tax_only_unit: Some(cfg.trade.duty_unit()),
            ..TaxHeader::default()
        };
        let mut d = crate::tax::journal(cfg, st, &j, &h)?;
        // The payable line goes out here and is added back below with the full amount.
        let pos = d.lines.iter().position(|l| l.role == LineRole::Entered && l.account == pay.account);
        if let Some(p) = pos {
            d.lines.remove(p);
        }
        d
    };
    d.lines.extend(extra);
    if !payable.is_zero() {
        let mut l = local_line(cfg, doc_type, date, LineRole::Entered, pay.account, -payable)?;
        l.partner = pay.partner.map(str::to_string);
        d.lines.push(l);
    }
    if !pay.scrip.is_zero() {
        let mut l = local_line(cfg, doc_type, date, LineRole::Entered, &cfg.trade.accounts.scrip, -pay.scrip)?;
        l.text = Some("Duty paid by scrip".into());
        d.lines.push(l);
    }
    Ok(d)
}

pub(crate) fn bill_of_entry(cfg: &Config, st: &State, b: &BillOfEntry) -> R<Draft> {
    if b.number.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "bill of entry number" });
    }
    if b.items.is_empty() {
        return invalid("a bill of entry needs items");
    }
    let reg = report::register(st);
    if reg.boes.contains_key(&b.number) {
        return invalid(format!("bill of entry {} already posted", b.number));
    }
    let warehoused = match &b.kind {
        BoeKind::ExBond { warehousing } => {
            let (_, w) = reg.boes.get(warehousing).ok_or_else(|| Rejection::TradeInvalid(format!("warehousing bill {warehousing} not found")))?;
            if w.kind != BoeKind::Warehousing {
                return invalid(format!("{warehousing} is not a warehousing bill"));
            }
            if reg.boes.values().any(|(_, x)| matches!(&x.kind, BoeKind::ExBond { warehousing: o } if o == warehousing)) {
                return invalid(format!("{warehousing} was already cleared"));
            }
            Some((w.be_date, w.currency.clone(), w.rate))
        }
        _ => None,
    };
    // Customs Act s. 14: the rate of exchange of the warehousing bill (the bill presented for
    // the goods) applies to its ex-bond bill; only the rates of duty and tax are those of the
    // ex-bond date. A rate typed on the ex-bond bill still wins.
    let rate = match (&warehoused, b.rate) {
        (Some((_, wcur, wrate)), None) if *wcur == b.currency => *wrate,
        (Some((wdate, _, _)), None) => customs_rate(cfg, None, &b.currency, *wdate)?,
        _ => customs_rate(cfg, b.rate, &b.currency, b.be_date)?,
    };
    let clearing = match &b.kind {
        BoeKind::ExBond { warehousing } => Some(warehousing.as_str()),
        _ => None,
    };
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut items = Vec::with_capacity(b.items.len());
    for it in &b.items {
        items.push(assess(cfg, &b.currency, rate, b.be_date, it)?);
    }
    super::licence::check_imports(cfg, &reg, b.be_date, clearing, &b.items, &items)?;
    let mut rec = BoeRecord {
        number: b.number.clone(),
        be_date: b.be_date,
        port: b.port.clone(),
        kind: b.kind.clone(),
        currency: b.currency.clone(),
        rate,
        items,
        duty: Decimal::ZERO,
        igst: Decimal::ZERO,
        cess: Decimal::ZERO,
        charges: Decimal::ZERO,
        interest: Decimal::ZERO,
        scrip: Decimal::ZERO,
        payable: Decimal::ZERO,
        supplier_item: b.supplier_item.clone(),
        shipped: b.shipped,
    };
    let text = format!("Bill of entry {} ({})", b.number, b.port);
    if b.kind == BoeKind::Warehousing {
        if !b.charges.is_empty() || !b.scrip.is_zero() {
            return invalid("a warehousing bill pays nothing");
        }
        return Ok(event_draft(cfg, &b.doc_type, b.date, text, TradeRecord::BillOfEntry(rec)));
    }
    let mut extra = Vec::new();
    let mut stock = Vec::new();
    let mut taxes = Vec::new();
    for it in rec.items.iter().filter(|i| !i.foregone) {
        let duty = it.cost_duty();
        if !duty.is_zero() {
            let (l, s) = target_lines(cfg, st, &b.doc_type, b.date, it, duty)?;
            extra.extend(l);
            stock.extend(s);
        }
        let base = it.value + it.cost_duty();
        for (code, amount) in [(&it.igst_code, it.igst), (&it.cess_code, it.cess)] {
            if let (Some(c), false) = (code, amount.is_zero()) {
                taxes.push((c.clone(), base, amount));
            }
        }
        rec.duty = add(rec.duty, duty)?;
        rec.igst = add(rec.igst, it.igst)?;
        rec.cess = add(rec.cess, it.cess)?;
    }
    for c in &b.charges {
        if c.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("charge"));
        }
        engine::account(cfg, &c.account)?;
        let mut l = local_line(cfg, &b.doc_type, b.date, LineRole::Entered, &c.account, round_to(c.amount, dl))?;
        l.text = c.text.clone();
        rec.charges = add(rec.charges, l.local)?;
        extra.push(l);
    }
    if let Some((wdate, _, _)) = warehoused {
        let days = wdate.days_until(b.be_date) - cfg.trade.warehouse_free_days.unwrap_or(90);
        if days > 0 {
            let p = cfg.trade.warehouse_interest_pct.unwrap_or_else(|| Decimal::new(15, 0));
            let raw = engine::div(engine::mul(pct(sum([rec.duty, rec.igst, rec.cess])?, p)?, Decimal::from(days))?, Decimal::from(365))?;
            let interest = round_unit(raw, cfg.trade.duty_unit(), dl)?;
            if !interest.is_zero() {
                let mut l = local_line(cfg, &b.doc_type, b.date, LineRole::Entered, &cfg.trade.accounts.interest_expense, interest)?;
                l.text = Some(format!("Interest on warehoused goods, {days} days"));
                rec.interest = interest;
                extra.push(l);
            }
        }
    }
    let total = sum([rec.duty, rec.igst, rec.cess, rec.charges, rec.interest])?;
    if total.is_zero() {
        return Ok(event_draft(cfg, &b.doc_type, b.date, text, TradeRecord::BillOfEntry(rec)));
    }
    rec.scrip = round_to(b.scrip, dl);
    rec.payable = total - rec.scrip;
    let pay = Payable { account: &b.payable_account, partner: b.payable_partner.as_deref(), scrip: rec.scrip };
    let mut d = posting(cfg, st, &b.doc_type, b.date, b.be_date, text, &taxes, &pay, extra, b.business_place.clone())?;
    d.material_movement = !stock.is_empty();
    d.stock = stock;
    d.reference = Some(b.number.clone());
    d.trade = Some(TradeRecord::BillOfEntry(rec));
    Ok(d)
}

/// Final assessment of a provisionally assessed bill (TRD-016): each item assessed again at the
/// bill's date (rates of duty and tax) and rate; the difference in cost duty goes where the
/// bill put the duty (stock by coverage, else price differences, or the account); the
/// provisional IGST and cess are reversed and the final ones taken as input tax; a short levy is owed to customs, an excess is a refund
/// receivable. Bills in a warehouse, already finally assessed or with items under a licence
/// are refused.
pub(crate) fn boe_final(cfg: &Config, st: &State, f: &BoeFinal) -> R<Draft> {
    let reg = report::register(st);
    let (_, prov) = reg.boes.get(&f.bill).ok_or_else(|| Rejection::TradeInvalid(format!("bill of entry {} not found", f.bill)))?;
    if prov.kind == BoeKind::Warehousing {
        return invalid(format!("{} is a warehousing bill: the duty is assessed at clearance", f.bill));
    }
    if reg.finals.contains_key(&f.bill) {
        return invalid(format!("bill of entry {} was already finally assessed", f.bill));
    }
    if f.items.len() != prov.items.len() {
        return invalid(format!("the final assessment needs the {} items of bill {}", prov.items.len(), f.bill));
    }
    if prov.items.iter().any(|i| i.foregone) || f.items.iter().any(|i| i.licence.is_some()) {
        return invalid("items imported under a licence are not assessed again");
    }
    let rate = match f.rate {
        Some(_) => customs_rate(cfg, f.rate, &prov.currency, prov.be_date)?,
        None => prov.rate,
    };
    let mut rec = BoeFinalRecord { bill: f.bill.clone(), items: Vec::new(), duty: Decimal::ZERO, igst: Decimal::ZERO, cess: Decimal::ZERO };
    let mut extra = Vec::new();
    let mut stock = Vec::new();
    let mut taxes = Vec::new();
    for (p, it) in prov.items.iter().zip(&f.items) {
        let mut r = assess(cfg, &prov.currency, rate, prov.be_date, it)?;
        r.target = p.target.clone();
        if r.igst_code != p.igst_code || r.cess_code != p.cess_code {
            return invalid(format!("{}: the tax codes of the final assessment differ from the bill", r.description));
        }
        let duty = r.cost_duty() - p.cost_duty();
        if !duty.is_zero() {
            let (l, s) = target_lines(cfg, st, &f.doc_type, f.date, &r, duty)?;
            extra.extend(l);
            stock.extend(s);
        }
        // The provisional tax goes out and the final tax comes in on their own bases (each
        // rounded tax agrees with its base; the difference of two rounded amounts need not).
        let (pbase, rbase) = (p.value + p.cost_duty(), r.value + r.cost_duty());
        let (igst, cess) = (r.igst - p.igst, r.cess - p.cess);
        for (code, diff, old, new) in [(&r.igst_code, igst, p.igst, r.igst), (&r.cess_code, cess, p.cess, r.cess)] {
            if let (Some(c), false) = (code, diff.is_zero()) {
                if !old.is_zero() {
                    taxes.push((c.clone(), -pbase, -old));
                }
                if !new.is_zero() {
                    taxes.push((c.clone(), rbase, new));
                }
            }
        }
        rec.duty = add(rec.duty, duty)?;
        rec.igst = add(rec.igst, igst)?;
        rec.cess = add(rec.cess, cess)?;
        rec.items.push(r);
    }
    let text = format!("Final assessment of bill of entry {}", f.bill);
    let net = sum([rec.duty, rec.igst, rec.cess])?;
    if net.is_zero() && extra.is_empty() && taxes.is_empty() {
        let mut d = event_draft(cfg, &f.doc_type, f.date, text, TradeRecord::BoeFinal(rec));
        d.reference = Some(f.bill.clone());
        return Ok(d);
    }
    let pay = if net >= Decimal::ZERO {
        Payable { account: &f.payable_account, partner: f.payable_partner.as_deref(), scrip: Decimal::ZERO }
    } else {
        Payable { account: &f.refund_account, partner: None, scrip: Decimal::ZERO }
    };
    let mut d = posting(cfg, st, &f.doc_type, f.date, f.date, text, &taxes, &pay, extra, f.business_place.clone())?;
    d.material_movement = !stock.is_empty();
    d.stock = stock;
    d.reference = Some(f.bill.clone());
    d.trade = Some(TradeRecord::BoeFinal(rec));
    Ok(d)
}

// ---------------------------------------------------------------- licences

pub(crate) fn licence_redeem(cfg: &Config, st: &State, r: &LicenceRedeem) -> R<Draft> {
    let status = report::licence_status(cfg, st, &r.licence, r.date)?;
    if status.closed {
        return invalid(format!("licence {} is closed", r.licence));
    }
    if status.remaining > Decimal::ZERO {
        return invalid(format!("licence {}: export obligation of {} not yet fulfilled", r.licence, status.remaining));
    }
    Ok(event_draft(
        cfg,
        &r.doc_type,
        r.date,
        format!("Licence {} redeemed ({})", r.licence, r.reference),
        TradeRecord::Licence(LicenceEvent::Redeemed { licence: r.licence.clone(), reference: r.reference.clone() }),
    ))
}

/// Default: duty and IGST on the unfulfilled share of each import under the licence, with
/// interest from the bill-of-entry date (TRD-037).
pub(crate) fn licence_default(cfg: &Config, st: &State, r: &LicenceDefault) -> R<Draft> {
    let status = report::licence_status(cfg, st, &r.licence, r.date)?;
    if status.closed {
        return invalid(format!("licence {} is closed", r.licence));
    }
    if status.obligation.is_zero() || status.remaining.is_zero() {
        return invalid(format!("licence {}: nothing unfulfilled", r.licence));
    }
    engine::account(cfg, &r.duty_account)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let unit = cfg.trade.duty_unit();
    let share = engine::div(status.remaining, status.obligation)?;
    let ipct = cfg.trade.default_interest_pct.unwrap_or_else(|| Decimal::new(15, 0));
    let reg = report::register(st);
    let (mut duty, mut igst, mut interest) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut taxes: Vec<(String, Decimal, Decimal)> = Vec::new();
    for b in report::licence_bills(&reg, None) {
        for it in b.items.iter().filter(|i| i.licence.as_deref() == Some(r.licence.as_str())) {
            let d = round_unit(engine::mul(it.cost_duty(), share)?, unit, dl)?;
            let mut paid = d;
            if let (Some(code), false) = (&it.igst_code, it.igst.is_zero()) {
                let base = round_to(engine::mul(add(it.value, it.cost_duty())?, share)?, dl);
                let t = duty_tax(cfg, code, r.date, base, dl)?;
                if !t.is_zero() {
                    taxes.push((code.clone(), base, t));
                    igst = add(igst, t)?;
                    paid = add(paid, t)?;
                }
            }
            let days = b.be_date.days_until(r.date).max(0);
            let raw = engine::div(engine::mul(pct(paid, ipct)?, Decimal::from(days))?, Decimal::from(365))?;
            interest = add(interest, round_unit(raw, unit, dl)?)?;
            duty = add(duty, d)?;
        }
    }
    let mut extra = Vec::new();
    if !duty.is_zero() {
        let mut l = local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &r.duty_account, duty)?;
        l.text = Some(format!("Duty on unfulfilled obligation, licence {}", r.licence));
        extra.push(l);
    }
    if !interest.is_zero() {
        extra.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &cfg.trade.accounts.interest_expense, interest)?);
    }
    if extra.is_empty() && taxes.is_empty() {
        return invalid(format!("licence {}: no duty to pay", r.licence));
    }
    let pay = Payable { account: &r.payable_account, partner: r.payable_partner.as_deref(), scrip: Decimal::ZERO };
    let mut d = posting(cfg, st, &r.doc_type, r.date, r.date, format!("Licence {} default", r.licence), &taxes, &pay, extra, None)?;
    d.reference = Some(r.licence.clone());
    d.trade = Some(TradeRecord::Licence(LicenceEvent::Defaulted {
        licence: r.licence.clone(),
        unfulfilled_pct: round_to(engine::mul(share, hundred())?, 4),
        duty,
        igst,
        interest,
    }));
    Ok(d)
}
