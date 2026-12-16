//! Shipping bills, export incentives, scrips and e-way bills (the trade spec T3,
//! the statutory spec S3).

use super::customs::{customs_rate, local_line, pct, round_unit};
use super::*;
use crate::engine::{self, decimals, round_to, Draft};

fn accounts_for(cfg: &Config, kind: IncentiveKind) -> (&str, &str) {
    let a = &cfg.trade.accounts;
    match kind {
        IncentiveKind::Drawback | IncentiveKind::ReExport => (&a.drawback_receivable, &a.drawback_income),
        IncentiveKind::Remission => (&a.remission_receivable, &a.remission_income),
        IncentiveKind::IgstRefund => (&a.igst_refund_receivable, &a.refund_difference),
    }
}

/// Incentive = % of FOB in company currency, rounded to the rupee, capped (TRD-056, 057).
fn incentive(cfg: &Config, fob_local: Decimal, p: Option<Decimal>, cap: Option<Decimal>) -> R<Decimal> {
    let Some(p) = p else { return Ok(Decimal::ZERO) };
    if p < Decimal::ZERO {
        return invalid("negative incentive rate");
    }
    if cap.is_some_and(|c| c < Decimal::ZERO) {
        return invalid("negative incentive cap");
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut x = round_unit(pct(fob_local, p)?, cfg.trade.duty_unit(), dl)?;
    if let Some(c) = cap {
        x = x.min(round_to(c, dl));
    }
    Ok(x)
}

pub(crate) fn shipping_bill(cfg: &Config, st: &State, s: &ShippingBill) -> R<Draft> {
    if s.number.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "shipping bill number" });
    }
    if s.fob <= Decimal::ZERO {
        return Err(Rejection::NotPositive("free-on-board value"));
    }
    if s.invoices.is_empty() {
        return invalid("a shipping bill names its export invoices");
    }
    let reg = report::register(st);
    if reg.sbs.contains_key(&s.number) {
        return invalid(format!("shipping bill {} already posted", s.number));
    }
    for it in &s.invoices {
        let d = st.documents.get(&it.document).ok_or_else(|| Rejection::DocumentNotFound(it.document.clone()))?;
        let l =
            d.lines.iter().find(|l| l.no == it.line).ok_or_else(|| Rejection::TradeInvalid(format!("{} has no line {}", it.document, it.line)))?;
        if !cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer) {
            return invalid(format!("{} line {} is not a customer item", it.document, it.line));
        }
        if st.reversed.contains(&d.number) || d.reverses.is_some() {
            return invalid(format!("{} is reversed", d.number));
        }
    }
    if let Some(l) = &s.licence {
        if !cfg.trade.licences.contains_key(l) {
            return invalid(format!("licence {l} not found"));
        }
        if reg.licence_events.contains_key(l) {
            return invalid(format!("licence {l} is closed"));
        }
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let rate = customs_rate(cfg, s.rate, &s.currency, s.sb_date)?;
    let fob_local = super::customs::bound(round_to(engine::mul(s.fob, rate)?, dl))?;
    let drawback = incentive(cfg, fob_local, s.drawback_pct, s.drawback_cap)?;
    let remission = incentive(cfg, fob_local, s.remission_pct, s.remission_cap)?;
    if s.igst_refund < Decimal::ZERO {
        return Err(Rejection::NotPositive("IGST refund"));
    }
    let (reexport, reexport_of) = match &s.reexport {
        Some(c) => (reexport_drawback(cfg, &reg, s, c)?, Some((c.bill.clone(), c.share_pct))),
        None => (Decimal::ZERO, None),
    };
    let accrued = !cfg.trade.incentives_on_receipt;
    let rec = SbRecord {
        number: s.number.clone(),
        sb_date: s.sb_date,
        port: s.port.clone(),
        destination: s.destination,
        invoices: s.invoices.clone(),
        currency: s.currency.clone(),
        fob: s.fob,
        rate,
        fob_local,
        licence: s.licence.clone(),
        drawback,
        remission,
        igst_refund: round_to(s.igst_refund, dl),
        accrued,
        reexport,
        reexport_of,
    };
    let text = format!("Shipping bill {} ({})", s.number, s.port);
    let mut lines = Vec::new();
    if accrued {
        for (kind, amount) in [(IncentiveKind::Drawback, drawback), (IncentiveKind::Remission, remission), (IncentiveKind::ReExport, reexport)] {
            if amount.is_zero() {
                continue;
            }
            let (rcv, inc) = accounts_for(cfg, kind);
            engine::account(cfg, rcv)?;
            engine::account(cfg, inc)?;
            let mut d = local_line(cfg, &s.doc_type, s.date, LineRole::Entered, rcv, amount)?;
            d.assignment = Some(s.number.clone());
            let mut c = local_line(cfg, &s.doc_type, s.date, LineRole::Entered, inc, -amount)?;
            c.assignment = Some(s.number.clone());
            lines.push(d);
            lines.push(c);
        }
    }
    if lines.is_empty() {
        return Ok(event_draft(cfg, &s.doc_type, s.date, text, TradeRecord::ShippingBill(rec)));
    }
    Ok(Draft {
        doc_type: s.doc_type.clone(),
        date: s.date,
        currency: cfg.local_currency.clone(),
        text,
        lines,
        reference: Some(s.number.clone()),
        trade: Some(TradeRecord::ShippingBill(rec)),
        ..Draft::default()
    })
}

/// Drawback on re-export (Customs Act s. 74): the cost duty paid on the bill of entry (final
/// assessment if any; IGST and cess are input credit and not refunded), for the share of the
/// goods re-exported, at 98 % for unused goods or the stated rate for used goods, rounded to the
/// duty unit. The goods must leave within the period from the bill of entry, and the shares of
/// a bill claimed on all shipping bills stay within 100 %.
fn reexport_drawback(cfg: &Config, reg: &report::TradeRegister, s: &ShippingBill, c: &ReExportClaim) -> R<Decimal> {
    let (_, b) = reg.boes.get(&c.bill).ok_or_else(|| Rejection::TradeInvalid(format!("bill of entry {} not found", c.bill)))?;
    if b.kind == BoeKind::Warehousing {
        return invalid(format!("no duty was paid on warehousing bill {}", c.bill));
    }
    if c.share_pct <= Decimal::ZERO || c.share_pct > Decimal::ONE_HUNDRED {
        return invalid("the re-exported share must be above 0 and at most 100 %");
    }
    let claimed: Decimal = reg.sbs.values().filter_map(|(_, _, x)| x.reexport_of.as_ref()).filter(|(n, _)| *n == c.bill).map(|x| x.1).sum();
    if claimed + c.share_pct > Decimal::ONE_HUNDRED {
        return invalid(format!("re-export of more than the goods of bill {} ({}% already claimed)", c.bill, claimed));
    }
    let months = cfg.trade.reexport_months.unwrap_or(24);
    if s.sb_date > b.be_date.add_months(months, None) {
        return invalid(format!("re-exported more than {months} months after bill of entry {}", c.bill));
    }
    let rate = match (c.used, c.drawback_pct) {
        (_, Some(p)) if p < Decimal::ZERO || p > Decimal::ONE_HUNDRED => return invalid("drawback rate must be between 0 and 100 %"),
        (_, Some(p)) => p,
        (false, None) => Decimal::new(98, 0),
        (true, None) => return invalid("used goods need the drawback rate notified for their time of use"),
    };
    let items = reg.finals.get(&c.bill).map_or(&b.items, |(_, f)| &f.items);
    let duty: Decimal = items.iter().filter(|i| !i.foregone).map(BoeItemRecord::cost_duty).sum();
    let dl = decimals(cfg, &cfg.local_currency)?;
    round_unit(pct(pct(duty, c.share_pct)?, rate)?, cfg.trade.duty_unit(), dl)
}

fn sb_of<'a>(reg: &'a report::TradeRegister, n: &str) -> R<&'a SbRecord> {
    reg.sbs.get(n).map(|x| &x.2).ok_or_else(|| Rejection::TradeInvalid(format!("shipping bill {n} not found")))
}

/// Incentive received in cash or as a scrip (TRD-053, 058, 061).
pub(crate) fn incentive_receipt(cfg: &Config, st: &State, r: &IncentiveReceipt) -> R<Draft> {
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    engine::account(cfg, &r.account)?;
    let reg = report::register(st);
    let sb = sb_of(&reg, &r.shipping_bill)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let amount = round_to(r.amount, dl);
    let (rcv, other) = accounts_for(cfg, r.kind);
    let receivable = sb.accrued || r.kind == IncentiveKind::IgstRefund;
    let outstanding = report::outstanding(&reg, sb, r.kind);
    let mut lines = vec![local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &r.account, amount)?];
    let cleared = if receivable {
        if outstanding <= Decimal::ZERO {
            return invalid(format!("nothing outstanding for {:?} of shipping bill {}", r.kind, r.shipping_bill));
        }
        let cleared = if r.partial { amount } else { outstanding };
        if r.partial && amount > outstanding {
            return invalid("part payment exceeds the outstanding claim");
        }
        lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, rcv, -cleared)?);
        let diff = amount - cleared;
        if !diff.is_zero() {
            lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, other, -diff)?);
        }
        cleared
    } else {
        lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, other, -amount)?);
        Decimal::ZERO
    };
    for l in &mut lines {
        l.assignment = Some(r.shipping_bill.clone());
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("{:?} for shipping bill {}", r.kind, r.shipping_bill),
        lines,
        reference: Some(r.shipping_bill.clone()),
        trade: Some(TradeRecord::Incentive(IncentiveEvent::Received { shipping_bill: r.shipping_bill.clone(), kind: r.kind, amount, cleared })),
        ..Draft::default()
    })
}

/// Incentive recovered: the outstanding claim is cancelled first, the rest is paid back
/// (TRD-060).
pub(crate) fn incentive_recovery(cfg: &Config, st: &State, r: &IncentiveRecovery) -> R<Draft> {
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let reg = report::register(st);
    let sb = sb_of(&reg, &r.shipping_bill)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let amount = round_to(r.amount, dl);
    let (rcv, income) = accounts_for(cfg, r.kind);
    let received = report::received(&reg, &r.shipping_bill, r.kind);
    let outstanding = report::outstanding(&reg, sb, r.kind).max(Decimal::ZERO);
    let recognised = if sb.accrued || r.kind == IncentiveKind::IgstRefund { sb.claimed(r.kind) } else { received };
    let already: Decimal = reg
        .incentives
        .iter()
        .filter_map(|(_, _, e)| match e {
            IncentiveEvent::Recovered { shipping_bill, kind, cancelled, repaid } if *shipping_bill == r.shipping_bill && *kind == r.kind => {
                Some(*cancelled + *repaid)
            }
            _ => None,
        })
        .sum();
    if amount > recognised - already {
        return invalid("recovery exceeds the incentive recognised");
    }
    let cancelled = if sb.accrued || r.kind == IncentiveKind::IgstRefund { amount.min(outstanding) } else { Decimal::ZERO };
    let repaid = amount - cancelled;
    let mut lines = vec![local_line(cfg, &r.doc_type, r.date, LineRole::Entered, income, amount)?];
    if !cancelled.is_zero() {
        lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, rcv, -cancelled)?);
    }
    if !repaid.is_zero() {
        engine::account(cfg, &r.account)?;
        let mut l = local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &r.account, -repaid)?;
        l.partner = r.partner.clone();
        lines.push(l);
    }
    for l in &mut lines {
        l.assignment = Some(r.shipping_bill.clone());
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("{:?} recovered, shipping bill {}", r.kind, r.shipping_bill),
        lines,
        reference: Some(r.shipping_bill.clone()),
        trade: Some(TradeRecord::Incentive(IncentiveEvent::Recovered { shipping_bill: r.shipping_bill.clone(), kind: r.kind, cancelled, repaid })),
        ..Draft::default()
    })
}

/// Scrip sold below face value (TRD-059).
pub(crate) fn scrip_sale(cfg: &Config, st: &State, r: &ScripSale) -> R<Draft> {
    if r.face <= Decimal::ZERO || r.proceeds <= Decimal::ZERO {
        return Err(Rejection::NotPositive("scrip value"));
    }
    if r.proceeds > r.face {
        return invalid("proceeds above face value");
    }
    let a = &cfg.trade.accounts;
    let held = st.balance(&a.scrip).local;
    if r.face > held {
        return invalid(format!("scrip balance {held} is less than {}", r.face));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let (face, proceeds) = (round_to(r.face, dl), round_to(r.proceeds, dl));
    let mut lines = vec![local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &r.bank, proceeds)?];
    if face > proceeds {
        lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &a.scrip_loss, face - proceeds)?);
    }
    lines.push(local_line(cfg, &r.doc_type, r.date, LineRole::Entered, &a.scrip, -face)?);
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: "Scrip sold".into(),
        lines,
        trade: Some(TradeRecord::Incentive(IncentiveEvent::ScripSold { face, proceeds })),
        ..Draft::default()
    })
}

/// Days of validity of an e-way bill: one per 200 km started (20 km for over-dimensional
/// cargo), at least one (STA-035).
pub fn eway_days(distance_km: u32, over_dimensional: bool) -> i64 {
    let per = if over_dimensional { 20 } else { 200 };
    i64::from(distance_km.div_ceil(per).max(1))
}

pub(crate) fn eway_bill(cfg: &Config, st: &State, e: &EwayBill) -> R<Draft> {
    if e.number.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "e-way bill number" });
    }
    if e.distance_km == 0 {
        return Err(Rejection::NotPositive("distance"));
    }
    let doc = st.documents.get(&e.document).ok_or_else(|| Rejection::DocumentNotFound(e.document.clone()))?;
    let reg = report::register(st);
    if reg.eway.contains_key(&e.number) {
        return invalid(format!("e-way bill {} already recorded", e.number));
    }
    if reg.eway.values().any(|(_, x)| x.document == doc.number && !reg.eway_cancelled.contains_key(&x.number)) {
        return invalid(format!("{} already has an active e-way bill", doc.number));
    }
    let rec = EwayRecord {
        number: e.number.clone(),
        document: e.document.clone(),
        generated: e.generated,
        distance_km: e.distance_km,
        vehicle: e.vehicle.clone(),
        over_dimensional: e.over_dimensional,
        value: e.value,
        valid_until: e.generated.date.add_days(eway_days(e.distance_km, e.over_dimensional)),
    };
    Ok(event_draft(cfg, &e.doc_type, e.date, format!("E-way bill {} for {}", e.number, e.document), TradeRecord::Eway(rec)))
}

/// Cancellation only within 24 hours of generation (STA-036).
pub(crate) fn eway_cancel(cfg: &Config, st: &State, c: &EwayCancel) -> R<Draft> {
    let reg = report::register(st);
    let (_, e) = reg.eway.get(&c.number).ok_or_else(|| Rejection::TradeInvalid(format!("e-way bill {} not found", c.number)))?;
    if reg.eway_cancelled.contains_key(&c.number) {
        return invalid(format!("e-way bill {} already cancelled", c.number));
    }
    let elapsed = c.at.minutes() - e.generated.minutes();
    if !(0..=1440).contains(&elapsed) {
        return invalid(format!("e-way bill {} can be cancelled only within 24 hours", c.number));
    }
    Ok(event_draft(
        cfg,
        &c.doc_type,
        c.date,
        format!("E-way bill {} cancelled", c.number),
        TradeRecord::EwayCancelled { number: c.number.clone(), at: c.at },
    ))
}
