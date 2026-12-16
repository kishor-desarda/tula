//! Scenarios of the robustness tests: one per area, every request through `Harness`.
//! The companies are the tests' companies (tests/*_common), so the requests are the
//! ones those tests show to be valid; each scenario also mixes in requests that must be
//! refused.
#![allow(dead_code)]

#[path = "../apar_common/mod.rs"]
mod apar_common;
#[path = "../gl_common/mod.rs"]
mod gl_common;
#[path = "../materials_common/mod.rs"]
mod materials_common;
#[path = "../sales_common/mod.rs"]
mod sales_common;
#[path = "../tax_common/mod.rs"]
mod tax_common;

use crate::robust_common::{s, Harness};
use ledger_kernel::banking::{ChequeLot, MethodControls};
use ledger_kernel::bills::{BillReceived, BillUsage, Usage};
use ledger_kernel::cheques::ChequeRequest;
use ledger_kernel::closing::{self, FxRun};
use ledger_kernel::gl::model::*;
use ledger_kernel::items::ItemRequest;
use ledger_kernel::payments::{self, PaymentRun};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::sim::{random_request, Rng};
use ledger_kernel::special::{DownPayment, DownPaymentClearing, NotedItem, WriteOff};
use ledger_kernel::tax::{TaxRequest, TaxRequest as TR};
use ledger_kernel::withholding::{Challan, WhtType};
use ledger_kernel::*;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn item_of(doc: &Document, account: &str) -> Option<ItemRef> {
    doc.lines.iter().find(|l| l.account == account && l.open_item).map(|l| ItemRef { document: doc.number.clone(), line: l.no })
}

fn clearing(date: Date, cur: &str, account: &str, partner: &str, items: Vec<ItemRef>, bank: Option<(&str, &str)>, mode: ClearingMode) -> Clearing {
    Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: bank.map(|(a, x)| (s(a), dec(x))),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    }
}

// ---------------------------------------------------------------- payables / receivables

pub fn apar() -> Harness {
    use apar_common::{jl, jr};
    let mut cfg = apar_common::cfg();
    cfg.apar.bill_return_reasons.insert(s("01"), s("Not paid at maturity"));
    let mut h = Harness::new("apar", cfg);
    h.reversal_reason = s("01");

    let inv = h.ok(&jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-1"), "118000"), jl("860500", None, "-118000")]));
    let inv4 = h.ok(&jr("SI", d(2026, 6, 2), "INR", vec![jl("180300", Some("C-4"), "500000"), jl("860500", None, "-500000")]));
    let bill = h.ok(&jr("PI", d(2026, 6, 3), "INR", vec![jl("220900", Some("V-1"), "-50000"), jl("600500", None, "50000")]));
    let usd = h.ok(&jr("SI", d(2026, 6, 4), "USD", vec![jl("180300", Some("C-4"), "25000"), jl("860500", None, "-25000")]));
    // Refused: unbalanced, unknown account, customer without partner, bad date.
    h.refused(&jr("JE", d(2026, 6, 5), "INR", vec![jl("600500", None, "100"), jl("111400", None, "-99")]));
    h.refused(&jr("JE", d(2026, 6, 5), "INR", vec![jl("999999", None, "100"), jl("111400", None, "-100")]));
    h.refused(&jr("JE", d(2026, 6, 5), "INR", vec![jl("180300", None, "100"), jl("860500", None, "-100")]));
    h.refused(&jr("JE", d(2026, 2, 30), "INR", vec![jl("600500", None, "100"), jl("111400", None, "-100")]));

    h.ok(&Request::Items(ItemRequest::NotedItem(NotedItem {
        date: d(2026, 6, 5),
        doc_type: s("CD"),
        currency: s("INR"),
        account: s("180300"),
        partner: s("C-4"),
        indicator: s("F"),
        amount: dec("50000"),
        due_date: None,
        payment_method: None,
        text: String::new(),
        reference: None,
        tax: vec![],
    })));
    let dp = |date: Date, cur: &str, amount: &str, bank: &str| {
        Request::Items(ItemRequest::DownPayment(DownPayment {
            date,
            doc_type: s("CR"),
            currency: s(cur),
            account: s("180300"),
            partner: s("C-4"),
            indicator: Some(s("A")),
            amount: dec(amount),
            bank: s(bank),
            request: None,
            tax: vec![],
            rate: None,
            text: String::new(),
            reference: None,
        }))
    };
    let adv = h.ok(&dp(d(2026, 6, 6), "INR", "100000", "111400"));
    let adv_usd = h.ok(&dp(d(2026, 6, 6), "USD", "10000", "117010"));
    if let (Some(i), Some(a)) = (item_of(&inv4, "180300"), item_of(&adv, "181500")) {
        h.step(&Request::Items(ItemRequest::DownPaymentClearing(DownPaymentClearing {
            date: d(2026, 6, 10),
            doc_type: s("AJ"),
            account: s("180300"),
            partner: s("C-4"),
            invoice: i,
            advances: vec![(a, Some(dec("40000")))],
            text: String::new(),
        })))
        .ok();
    }
    if let (Some(i), Some(a)) = (item_of(&usd, "180300"), item_of(&adv_usd, "181500")) {
        h.step(&Request::Items(ItemRequest::DownPaymentClearing(DownPaymentClearing {
            date: d(2026, 6, 12),
            doc_type: s("AJ"),
            account: s("180300"),
            partner: s("C-4"),
            invoice: i,
            advances: vec![(a, None)],
            text: String::new(),
        })))
        .ok();
    }
    // Partial, residual and full payments; a payment far off is refused or left open.
    if let Some(i) = item_of(&inv, "180300") {
        h.step(&Request::Clearing(clearing(
            d(2026, 6, 15),
            "INR",
            "180300",
            "C-1",
            vec![i.clone()],
            Some(("111400", "18000")),
            ClearingMode::Partial,
        )))
        .ok();
        h.step(&Request::Clearing(clearing(d(2026, 6, 16), "INR", "180300", "C-1", vec![i], Some(("111400", "100000")), ClearingMode::Full))).ok();
    }
    if let Some(i) = item_of(&bill, "220900") {
        h.step(&Request::Clearing(clearing(d(2026, 6, 20), "INR", "220900", "V-1", vec![i], Some(("111400", "49000")), ClearingMode::Residual))).ok();
    }
    h.step(&Request::Clearing(clearing(d(2026, 6, 21), "INR", "180300", "C-1", vec![], Some(("111400", "5000")), ClearingMode::OnAccount))).ok();

    // Bill of exchange for a new invoice, then discounted at the bank.
    let inv5 = h.ok(&jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-4"), "300000"), jl("860500", None, "-300000")]));
    if let Some(i) = item_of(&inv5, "180300") {
        let bill_req = |items: Vec<ItemRef>| {
            Request::Items(ItemRequest::BillReceived(BillReceived {
                date: d(2026, 6, 25),
                doc_type: s("AJ"),
                account: s("180300"),
                partner: s("C-4"),
                indicator: s("W"),
                items,
                request: None,
                currency: s("INR"),
                amount: dec("300000"),
                due_date: d(2026, 9, 25),
                bill_number: Some(s("BE-0001")),
                text: String::new(),
            }))
        };
        // The same invoice listed twice would clear it twice (found by fuzzing).
        h.refused(&bill_req(vec![i.clone(), i.clone()]));
        let b = h.step(&bill_req(vec![i]));
        if let Ok(b) = b {
            if let Some(bi) = b.lines.iter().find(|l| l.special.as_deref() == Some("W")).map(|l| ItemRef { document: b.number.clone(), line: l.no }) {
                h.step(&Request::Items(ItemRequest::BillUsage(BillUsage {
                    date: d(2026, 6, 28),
                    doc_type: s("AJ"),
                    bill: bi,
                    usage: Usage::Discounting {
                        bank: s("111400"),
                        charges: dec("6000"),
                        charges_account: s("622200"),
                        liability_account: s("345600"),
                    },
                    text: String::new(),
                })))
                .ok();
            }
        }
    }
    // Write-off of a small invoice.
    let small = h.ok(&jr("SI", d(2026, 7, 1), "INR", vec![jl("180300", Some("C-3"), "1180"), jl("860500", None, "-1180")]));
    if let Some(i) = item_of(&small, "180300") {
        h.step(&Request::Items(ItemRequest::WriteOff(WriteOff {
            date: d(2026, 7, 2),
            doc_type: s("WX"),
            items: vec![i],
            loss_account: s("782400"),
            reason: None,
            tax_lines: vec![],
            text: String::new(),
        })))
        .ok();
    }
    // Dunning notice (refused or posted, both fine).
    h.step(&Request::Items(ItemRequest::Dunning(ledger_kernel::dunning::DunningNotice {
        date: d(2026, 8, 17),
        partner: s("C-4"),
        area: None,
        separate: None,
    })))
    .ok();
    // Payment run: what the proposal asks for is posted.
    let run = PaymentRun {
        date: d(2026, 7, 31),
        next_date: d(2026, 8, 15),
        methods: vec![s("NEFT")],
        doc_type: s("PY"),
        accounts: vec![],
        user_group: None,
    };
    h.ok(&jr("PI", d(2026, 6, 20), "INR", vec![jl("220900", Some("V-1"), "-20000"), jl("600500", None, "20000")]));
    if let Ok(p) = payments::proposal(&h.k.config, &h.k.state, &run) {
        for r in payments::payment_requests(&h.k.config, &run, &p) {
            h.step(&r).ok();
        }
    }
    // Month-end foreign currency valuation of everything open.
    let fx = FxRun {
        method: s("INDAS"),
        key_date: d(2026, 12, 31),
        posting_date: None,
        reversal_date: None,
        customers: true,
        vendors: true,
        gl_items: true,
        balances: true,
    };
    h.ok(&jr("SI", d(2026, 12, 2), "USD", vec![jl("180300", Some("C-1"), "1000"), jl("860500", None, "-1000")]));
    for r in closing::fx_plan(&h.k.config, &h.k.state, &fx) {
        h.step(&r).ok();
    }
    // Reversal of a reversal is refused; a reversal of an unknown document too.
    h.refused(&Request::Reversal(Reversal { date: d(2026, 6, 1), document: s("NOPE"), reason: s("01") }));
    h.step(&Request::Reversal(Reversal { date: d(2026, 6, 3), document: bill.number.clone(), reason: s("01") })).ok();
    h
}

// ---------------------------------------------------------------- bank and cheques

pub fn bank_config() -> Config {
    let mut c = sample::config();
    for (no, name, open) in [("127210", "Cheques issued", true), ("123600", "Bank clearing incoming", true), ("100500", "Cash", false)] {
        c.accounts.insert(s(no), Account { open_items: open, ..Account::new(name, AccountKind::Gl, false) });
    }
    c.payment_methods.push(PaymentMethod {
        code: s("CHQ"),
        bank_account: s("127210"),
        currencies: vec![s("INR")],
        min_amount: None,
        max_amount: None,
        needs_bank_details: false,
    });
    let b = &mut c.banking;
    b.country = Some(s("IN"));
    b.methods.insert(s("NEFT"), MethodControls::default());
    b.methods.insert(s("CHQ"), MethodControls { cheque: true, ..Default::default() });
    b.cheque_lots.push(ChequeLot { id: s("L1"), bank_account: s("127210"), from: 123, to: 140, digits: 6 });
    for (k, v) in [("01", "Spoiled in printing"), ("02", "Lost / wrong payee"), ("03", "Stale")] {
        b.void_reasons.insert(s(k), s(v));
    }
    c.bank_rules.insert(s("LBX+"), BankRule { clearing_account: s("123600"), doc_type: s("BR"), interpretation: Interpretation::Standard });
    c.bank_rules.insert(s("CHQ-"), BankRule { clearing_account: s("127210"), doc_type: s("BR"), interpretation: Interpretation::ChequeNumber });
    c
}

pub fn bank() -> Harness {
    let mut h = Harness::new("bank", bank_config());
    let j = |date: Date, lines: &[(&str, Option<&str>, &str)]| sample::journal("JE", date, "INR", lines);
    let b1 = h.ok(&j(d(2026, 11, 2), &[("220900", Some("V-1"), "-25000"), ("600500", None, "25000")]));
    let b2 = h.ok(&j(d(2026, 11, 3), &[("220900", Some("V-1"), "-12000"), ("600500", None, "12000")]));
    let inv = h.ok(&j(d(2026, 11, 4), &[("180300", Some("C-1"), "40000"), ("860500", None, "-40000")]));
    let pay = |date: Date, item: Option<ItemRef>, amount: &str, number: Option<&str>| {
        Request::Cheque(ChequeRequest::Pay {
            clearing: clearing(date, "INR", "220900", "V-1", item.into_iter().collect(), Some(("127210", amount)), ClearingMode::Full),
            lot: None,
            number: number.map(s),
            withholding: false,
        })
    };
    h.step(&pay(d(2026, 11, 20), item_of(&b1, "220900"), "25000", None)).ok();
    h.step(&pay(d(2026, 11, 21), item_of(&b2, "220900"), "12000", Some("000130"))).ok();
    // A number outside the lot, the same leaf twice.
    h.step(&pay(d(2026, 11, 21), item_of(&b2, "220900"), "12000", Some("999999"))).ok();
    h.step(&Request::Cheque(ChequeRequest::Void { lot: s("L1"), number: s("000125"), reason: s("01"), date: d(2026, 11, 28) })).ok();
    h.step(&Request::Cheque(ChequeRequest::Void { lot: s("L1"), number: s("000125"), reason: s("01"), date: d(2026, 11, 28) })).ok();
    h.step(&Request::Cheque(ChequeRequest::Reissue {
        lot: s("L1"),
        number: s("000123"),
        reason: s("02"),
        date: d(2026, 12, 1),
        new_lot: None,
        new_number: None,
    }))
    .ok();
    h.step(&Request::Cheque(ChequeRequest::Cancel {
        lot: s("L1"),
        number: s("000130"),
        reason: s("02"),
        reversal_reason: s("02"),
        date: d(2026, 12, 2),
    }))
    .ok();
    // Customer pays through the bank: the statement is interpreted and posted.
    let st = ledger_kernel::bank::Statement {
        id: s("ST-1"),
        bank_account: s("111400"),
        currency: s("INR"),
        date: d(2026, 12, 5),
        opening: dec("0"),
        closing: dec("40000"),
        lines: vec![ledger_kernel::bank::StatementLine { code: s("LBX"), amount: dec("40000"), note: inv.number.clone(), ..Default::default() }],
        user_group: None,
    };
    if let Ok(out) = ledger_kernel::bank::interpret(&h.k.config, &h.k.state, &st, None) {
        for x in out {
            if h.step(&x.bank_posting).is_ok() {
                if let Some(c) = &x.clearing {
                    h.step(c).ok();
                }
            }
        }
    }
    if let Some(i) = item_of(&inv, "180300") {
        h.step(&Request::Clearing(clearing(d(2026, 12, 6), "INR", "180300", "C-1", vec![i], Some(("111400", "40000")), ClearingMode::Full))).ok();
    }
    h
}

// ---------------------------------------------------------------- tax

pub fn tax() -> Harness {
    use tax_common::{code_of, jr};
    let mut cfg = tax_common::cfg();
    let t = WhtType { single_limit: Some(dec("30000")), aggregate_limit: Some(dec("100000")), ..tax_common::wtype("194C", "2") };
    cfg.tax.withholding.types.insert(s("194C"), t);
    if let Some(p) = cfg.tax.partners.get_mut("V-1") {
        p.wht = vec![tax_common::pw("194C")];
    }
    if let Some(p) = cfg.partners.get_mut("C-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    let mut h = Harness::new("tax", cfg);
    let nov15 = d(2026, 11, 15);
    let sale = h.ok(&jr(
        "SI",
        nov15,
        "INR",
        &[("180300", Some("C-1"), "11801.49", None), ("860500", None, "-5000.50", code_of("S1")), ("860500", None, "-5000.75", code_of("S1"))],
    ));
    h.ok(&jr("SI", nov15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    // Wrong total, input code on revenue, manual tax line: refused.
    h.refused(&jr(
        "SI",
        nov15,
        "INR",
        &[("180300", Some("C-1"), "11801.99", None), ("860500", None, "-5000.50", code_of("S1")), ("860500", None, "-5000.75", code_of("S1"))],
    ));
    h.refused(&jr("SI", nov15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("P2"))]));
    // Contractor bills with withholding: below the limits, then crossing them.
    let bill = |date: Date, net: &str, gross: &str| {
        jr("PI", date, "INR", &[("220900", Some("V-1"), &format!("-{gross}"), None), ("605000", None, net, code_of("P2"))])
    };
    h.ok(&bill(d(2026, 5, 1), "25000", "29500"));
    h.ok(&bill(d(2026, 6, 1), "28000", "33040"));
    let crossing = h.ok(&bill(d(2026, 7, 1), "60000", "70800"));
    if let Some(w) = crossing.lines.iter().position(|l| l.account == "387200") {
        let _ = w;
        h.step(&Request::Tax(TR::Challan(Box::new(Challan {
            date: d(2026, 7, 10),
            doc_type: s("PY"),
            account: s("387200"),
            items: vec![ledger_kernel::tax::TaxRef { document: crossing.number.clone(), index: 0 }],
            bank: s("111400"),
            challan: s("0510032-07072026-00042"),
            user_group: None,
        }))))
        .ok();
    }
    // Customer payment with cash discount (gross discount by default).
    if let Some(i) = item_of(&sale, "180300") {
        h.step(&tax_common::pay(tax_common::clearing(d(2026, 11, 20), "INR", "180300", "C-1", vec![i], "11565.46", ClearingMode::Full))).ok();
    }
    // GST settlement of the period.
    h.step(&Request::Tax(TaxRequest::Settlement(Box::new(ledger_kernel::tax_gst::Settlement {
        date: d(2026, 12, 5),
        doc_type: s("TX"),
        business_place: None,
        through: d(2026, 11, 30),
        manual: vec![],
    }))))
    .ok();
    h
}

// ---------------------------------------------------------------- sales

pub fn sales() -> Harness {
    use sales_common::*;
    let mut h = Harness::new("sales", sales_common::cfg());
    h.ok(&Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 1),
        material: s("FG-1"),
        plant: s(PLANT),
        quantity: dec("5"),
        value: Some(dec("350000")),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }));
    let o = h.ok(&order_req(so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "STD")])));
    let dl = h.ok(&delivery_req(&o, d(2026, 6, 2), &[(10, "2")]));
    h.refused(&delivery_req(&o, d(2026, 6, 4), &[(10, "2")]));
    let inv = h.ok(&bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&dl)])));
    h.refused(&bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&dl)])));
    let so2 = h.ok(&order_req(so(d(2026, 6, 1), "C-1", vec![taxed(manual(item(10, "SV-1", "10", "SRV"), "PRICE", "1000"), "G18")])));
    let inv2 = h.ok(&bill_req(billing("INV", d(2026, 6, 1), vec![of_order(&so2)])));
    h.step(&cancel_req("S1", d(2026, 6, 5), &inv2)).ok();
    if let Some(i) =
        inv.lines.iter().find(|l| l.role == LineRole::Customer && l.open_item).map(|l| ItemRef { document: inv.number.clone(), line: l.no })
    {
        h.step(&pay("C-1", d(2026, 6, 30), vec![i], "200000")).ok();
    }
    h.step(&run_req(d(2026, 6, 30))).ok();
    h
}

// ---------------------------------------------------------------- general ledger

pub fn general_ledger() -> Harness {
    use gl_common::*;
    let mut h = Harness::new("gl", gl_common::cfg());
    h.ctx = ctx("CLERK");
    let dec1 = d(2026, 12, 1);
    h.ok(&plain(simple("JE", dec1, "603000", "111400", "120000")));
    h.ok(&plain(journal("JE", dec1, "USD", vec![jl("117010", None, "1000"), jl("111400", None, "-1000")])));
    // Accrual with planned reversal, then its reversal on the planned date.
    let acc = h.ok(&entry(Entry {
        reverse_on: Some(d(2027, 1, 1)),
        reverse_reason: Some(s("02")),
        ..Entry::new(simple("JE", d(2026, 12, 31), "602500", "421200", "20000"))
    }));
    h.ok(&rev(d(2027, 1, 1), &acc.number, "02"));
    h.refused(&rev(d(2027, 1, 2), &acc.number, "02"));
    // Parking: park, then post.
    h.ok(&gl(GlRequest::Park(Park { date: dec1, id: s("P-1"), entry: Entry::new(simple("JE", dec1, "603000", "111400", "5000")), complete: true })));
    h.step(&gl(GlRequest::PostParked(PostParked { id: s("P-1"), date: None }))).ok();
    h.refused(&gl(GlRequest::PostParked(PostParked { id: s("P-404"), date: None })));
    // Open items on a clearing account, cleared against each other.
    let a = h.ok(&plain(simple("JE", dec1, "118400", "111400", "700")));
    let b = h.ok(&plain(simple("JE", d(2026, 12, 2), "111400", "118400", "700")));
    let items: Vec<ItemRef> = [&a, &b].iter().filter_map(|x| item_of(x, "118400")).collect();
    h.step(&gl(GlRequest::Clear(GlClear {
        date: d(2026, 12, 3),
        doc_type: s("AJ"),
        account: s("118400"),
        items,
        bank: None,
        user_group: None,
        reason: None,
        text: String::new(),
    })))
    .ok();
    h.step(&Request::Reversal(Reversal { date: dec1, document: a.number.clone(), reason: s("01") })).ok();
    h
}

// ---------------------------------------------------------------- purchasing and stock (logistics)

pub fn logistics() -> Harness {
    use materials_common::*;
    let mut h = Harness::new("logistics", materials_common::cfg());
    h.reversal_reason = s("02");
    h.step(&sm_with("GR_INITIAL", nov(1), "M-200", "10", |m| m.value = Some(dec("1000")))).ok();
    h.ok(&po("PO-702", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    h.ok(&po("PO-703", nov(1), vec![ol(10, "M-200", "5", "100"), with_line(ol(20, "M-200", "2", "100"), |l| l.returns_item = true)]));
    h.ok(&gr(nov(2), vec![rl("PO-702", 10, "10")]));
    h.step(&gr(nov(2), vec![rl("PO-703", 10, "5"), rl("PO-703", 20, "2")])).ok();
    // More than ordered, unknown order: refused or within tolerance.
    h.step(&gr(nov(2), vec![rl("PO-702", 10, "1000")])).ok();
    h.step(&gr(nov(2), vec![rl("PO-404", 10, "1")])).ok();
    h.step(&iv(nov(3), vec![il("PO-702", 10, "10", "10000"), il("PO-703", 10, "5", "500"), il("PO-703", 20, "2", "200")])).ok();
    // USD order received at two rates, invoiced per receipt.
    h.ok(&po_req(order("PO-700", "V-1", "USD", nov(20), vec![with_line(ol(10, "M-200", "20", "5"), |l| l.gr_based = true)])));
    h.step(&gr(de(1), vec![rl("PO-700", 10, "10")])).ok();
    if let Ok(g2) = h.step(&gr(de(10), vec![rl("PO-700", 10, "10")])) {
        let on_g2 = il_with(il("PO-700", 10, "10", "50"), |l| l.receipt = Some(rcpt(&g2, 1)));
        // The same receipt named on two lines would invoice it twice (found by fuzzing).
        h.refused(&iv_req(invoice(de(11), "V-1", "USD", vec![on_g2.clone(), on_g2.clone()])));
        h.step(&iv_req(invoice(de(11), "V-1", "USD", vec![on_g2]))).ok();
    }
    // Small difference within tolerance on the header.
    h.ok(&po("PO-705", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    h.step(&gr(nov(2), vec![rl("PO-705", 10, "10")])).ok();
    // Header amounts at the decimal limit are refused before they are summed (found by fuzzing).
    let max = rust_decimal::Decimal::MAX;
    h.refused(&iv_with(nov(3), vec![il("PO-705", 10, "10", "10000")], |i| i.unplanned_cost = Some(max)));
    h.refused(&iv_with(nov(3), vec![il("PO-705", 10, "10", "10000")], |i| i.gross = Some(-max)));
    h.step(&iv_with(nov(3), vec![il("PO-705", 10, "10", "10000")], |i| i.gross = Some(dec("10000.40")))).ok();
    // One order item invoiced on two lines: split between two lines of the same invoice, for
    // an ordinary and a receipt-based item, and the same receipt named twice.
    h.ok(&po("PO-706", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    h.step(&gr(nov(2), vec![rl("PO-706", 10, "10")])).ok();
    h.step(&iv(nov(3), vec![il("PO-706", 10, "6", "6000"), il("PO-706", 10, "4", "4000")])).ok();
    h.step(&iv(nov(3), vec![il("PO-706", 10, "1", "1000"), il("PO-706", 10, "1", "1000")])).ok();
    h.ok(&po_req(order("PO-707", "V-1", "INR", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.gr_based = true)])));
    if let Ok(g) = h.step(&gr(nov(2), vec![rl("PO-707", 10, "10")])) {
        let twice = il_with(il("PO-707", 10, "6", "6000"), |l| l.receipt = Some(rcpt(&g, 1)));
        h.refused(&iv(nov(3), vec![twice.clone(), twice]));
        h.step(&iv(nov(3), vec![il("PO-707", 10, "6", "6000"), il("PO-707", 10, "4", "4000")])).ok();
    }
    // Stock movements: issue to cost center, scrapping (with and without a reason), transfer
    // between storage locations, and an issue of more than is in stock.
    h.step(&sm_with("GI_CC", nov(5), "M-100", "2", |m| m.cost_center = Some(s("CC-100")))).ok();
    h.step(&sm_req(sm("GI_SCRAP", nov(5), "M-100", "1"))).ok();
    h.step(&sm_with("GI_SCRAP", nov(5), "M-100", "1", |m| {
        m.reason = Some(s("rejected"));
        m.cost_center = Some(s("CC-100"));
    }))
    .ok();
    h.step(&sm_with("TR_LOCATION", nov(6), "M-100", "3", |m| m.to_storage_location = Some(s("0002")))).ok();
    h.step(&sm_with("GI_CC", nov(6), "M-100", "100000", |m| m.cost_center = Some(s("CC-100")))).ok();
    h
}

// ---------------------------------------------------------------- random (materials, clearing)

/// The random generator of tests/invariants.rs (journals, goods receipts and issues, invoices,
/// movements, returns, credits, price changes, clearing, item changes, valuations,
/// reversals, deliberately bad requests) through the harness. Without `full`, the audit and
/// state round trip run every 100 requests and at the end instead of after every posting.
pub fn random(seed: u64, steps: usize, full: bool) -> Harness {
    let mut h = Harness::new("random", sample::config());
    h.full_checks = full;
    h.reversal_reason = s("02");
    let mut rng = Rng::new(seed);
    for i in 0..steps {
        let req = random_request(&mut rng, &h.k.state);
        let _ = h.step(&req);
        if !full && i % 100 == 99 {
            check::audit(&h.k.config, &h.k.state).unwrap_or_else(|e| panic!("seed {seed} step {i}: {e}"));
            crate::robust_common::state_round_trip(&h.k.state);
        }
    }
    check::audit(&h.k.config, &h.k.state).unwrap_or_else(|e| panic!("seed {seed} end: {e}"));
    crate::robust_common::state_round_trip(&h.k.state);
    h
}
