//! Customer deductions and claims (the payables and receivables spec APAR-188 to APAR-195): a short payment
//! split into deductions by reason, small deductions written off at once, acceptance (write-off
//! or credit memo), rejection (chargeback), partial acceptance, a trade deduction that consumes
//! the promotion accrual, claims raised before payment, reversals and the ageing of open
//! deductions. Amounts worked out by hand in each test (INR, company currency).

mod apar_common;

use apar_common::*;
use ledger_kernel::deductions::{
    self, ApplyPayment, Charge, ClaimSettlement, ClaimSettlementKind, ClaimStatus, DeductionCategory, DeductionLine, DeductionReason,
    DeductionRequest, DeductionSettings, DeductionStatus, OpenClaim, Outcome, Promotion, ResolveDeduction, Rest, SettleClaim,
};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Deduction reasons (difference reasons without an account, so the deduction stays open):
/// PRC pricing, DMG damage, SHT shortage, PRO promotion, TAX tax. Write-off reasons (with an
/// account): PRW price allowances 801700, DMW damage and shortage 801800, TXW tax deducted
/// by customers 141800. Automatic write-off up to 100 (shortage: up to 500). Chargebacks are
/// due at once (IMM). Promotion TP-1 of C-4 accrued on 195400, excess to 801900.
fn kernel_with_deductions() -> Kernel {
    let mut k = kernel();
    let c = &mut k.config;
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    c.accounts.insert(s("141800"), Account::new("Tax deducted by customers", AccountKind::Gl, false));
    c.accounts.insert(s("195400"), Account::new("Accrued trade promotions", AccountKind::Gl, false));
    c.accounts.insert(s("862000"), pl("Sales deductions"));
    c.accounts.insert(s("801700"), pl("Price allowances"));
    c.accounts.insert(s("801800"), pl("Damage and shortage allowances"));
    c.accounts.insert(s("801900"), pl("Trade promotion expense"));
    for (code, text, account) in [
        ("PRC", "Price deduction", None),
        ("DMG", "Damage deduction", None),
        ("SHT", "Shortage deduction", None),
        ("PRO", "Promotion deduction", None),
        ("TAX", "Tax deduction", None),
        ("PRW", "Price allowance", Some("801700")),
        ("DMW", "Damage allowance", Some("801800")),
        ("TXW", "Tax deducted", Some("141800")),
    ] {
        c.difference_reasons.insert(s(code), DifferenceReason { text: s(text), account: account.map(s), disputed: false });
    }
    let reason =
        |category, w: Option<&str>, limit: Option<&str>| DeductionReason { category, write_off_reason: w.map(s), auto_write_off: limit.map(dec) };
    let mut set = DeductionSettings { auto_write_off: Some(dec("100")), chargeback_terms: Some(s("IMM")), ..Default::default() };
    set.reasons.insert(s("PRC"), reason(DeductionCategory::Pricing, Some("PRW"), None));
    set.reasons.insert(s("DMG"), reason(DeductionCategory::Damage, Some("DMW"), None));
    set.reasons.insert(s("SHT"), reason(DeductionCategory::Shortage, Some("DMW"), Some("500")));
    set.reasons.insert(s("PRO"), reason(DeductionCategory::Promotion, None, None));
    set.reasons.insert(s("TAX"), reason(DeductionCategory::Tax, Some("TXW"), None));
    set.promotions.insert(
        s("TP-1"),
        Promotion { customer: s("C-4"), accrual_account: s("195400"), expense_account: s("801900"), assignment: None, text: s("Diwali display") },
    );
    c.apar.deductions = Some(set);
    k
}

fn ded(id: Option<&str>, reason: &str, amount: &str) -> DeductionLine {
    DeductionLine { id: id.map(s), reason: s(reason), amount: dec(amount), ..Default::default() }
}

fn req(r: DeductionRequest) -> Request {
    Request::Items(ItemRequest::Deduction(r))
}

fn pay(date: Date, items: Vec<ItemRef>, amount: &str, deductions: Vec<DeductionLine>) -> Request {
    let clearing = clearing(date, "INR", "180300", "C-4", items, Some(("111400", amount)), ClearingMode::Residual);
    req(DeductionRequest::Apply(Box::new(ApplyPayment { clearing, deductions, user: s("CASH") })))
}

fn resolve(id: &str, date: Date, outcome: Outcome) -> Request {
    req(DeductionRequest::Resolve(ResolveDeduction { deduction: s(id), date, doc_type: s("AJ"), outcome, user: s("CLERK"), text: String::new() }))
}

fn claim(id: &str, date: Date, amount: &str, reason: &str, invoice: Option<ItemRef>) -> Request {
    req(DeductionRequest::OpenClaim(OpenClaim {
        claim: s(id),
        date,
        partner: s("C-4"),
        currency: s("INR"),
        amount: dec(amount),
        reason: s(reason),
        invoice,
        customer_reference: None,
        user: s("CLERK"),
        text: String::new(),
    }))
}

fn settle(id: &str, date: Date, doc_type: &str, amount: Option<&str>, how: ClaimSettlement) -> Request {
    req(DeductionRequest::SettleClaim(SettleClaim {
        claim: s(id),
        date,
        doc_type: s(doc_type),
        amount: amount.map(dec),
        how,
        user: s("CLERK"),
        text: String::new(),
    }))
}

fn reverse(k: &mut Kernel, doc: &Document, date: Date) {
    ok(k, &Request::Reversal(Reversal { date, document: doc.number.clone(), reason: s("01") }));
}

fn register(k: &Kernel, id: &str) -> deductions::Deduction {
    deductions::deductions(&k.state).remove(id).unwrap_or_else(|| panic!("no deduction {id}"))
}

/// APAR-188, 189, 190, 194, 195: invoices of 1,00,000 and 50,000 (2 May) paid on 10 June with
/// 1,38,410 and four deductions: price 6,000, damage 5,000, shortage 400, tax 90; the rest is
/// unexplained. 1,50,000 - 1,38,410 - 6,000 - 5,000 - 400 - 90 = 100 stays open as a residual.
/// Shortage 400 is within its own limit (500) and tax 90 within the general limit (100): both
/// written off at once (801800 and 141800). Price and damage become open items DED-000001 and
/// DED-000002 (lines 3 and 4). Payment: Dr bank 1,38,410 · Cr C-4 1,50,000 · Dr C-4 6,000 ·
/// Dr C-4 5,000 · Dr 801800 400 · Dr 141800 90 · Dr C-4 100 (sum 0).
/// Ageing on 30 June (20 days): bucket "up to 30", 11,000 (pricing 6,000, damage 5,000).
/// 1 July: the price deduction is accepted (Cr C-4 6,000 · Dr 801700 6,000) and the damage
/// deduction rejected: Cr C-4 5,000 · Dr C-4 5,000 charged back, due at once from 1 July.
/// Reversing the acceptance reopens DED-000001 (aged 66 days on 15 August: over 60). After
/// reversing the rejection and the payment nothing is left: no deductions, invoices open,
/// write-off accounts zero.
#[test]
fn apar_188_190_payment_split_into_deductions_accept_reject_reverse_and_age() {
    let mut k = kernel_with_deductions();
    let a = invoice(&mut k, d(2026, 5, 2), "C-4", "100000");
    let b = invoice(&mut k, d(2026, 5, 2), "C-4", "50000");
    let lines = vec![ded(None, "PRC", "6000"), ded(None, "DMG", "5000"), ded(None, "SHT", "400"), ded(None, "TAX", "90")];
    let p = ok(&mut k, &pay(d(2026, 6, 10), vec![it(&a, 1), it(&b, 1)], "138410", lines));
    assert_eq!(
        rows(&p),
        vec![
            row("111400", None, "138410"),
            row("180300", Some("C-4"), "-150000"),
            row("180300", Some("C-4"), "6000"),
            row("180300", Some("C-4"), "5000"),
            row("801800", None, "400"),
            row("141800", None, "90"),
            row("180300", Some("C-4"), "100"),
        ]
    );
    assert_eq!((p.lines[2].assignment.as_deref(), p.lines[2].reason.as_deref()), (Some("DED-000001"), Some("PRC")));
    assert_eq!((p.lines[3].assignment.as_deref(), p.lines[3].reason.as_deref()), (Some("DED-000002"), Some("DMG")));
    assert_eq!(p.lines[6].assignment, None, "the unexplained rest is an ordinary residual item");
    assert!(!is_open(&k, &it(&a, 1)) && !is_open(&k, &it(&b, 1)));

    let x1 = register(&k, "DED-000001");
    assert_eq!(
        (x1.status, x1.category, x1.amount, x1.item.clone()),
        (DeductionStatus::Open, DeductionCategory::Pricing, dec("6000"), Some(it(&p, 3)))
    );
    let x3 = register(&k, "DED-000003");
    assert_eq!((x3.status, x3.category, x3.accepted, x3.item), (DeductionStatus::WrittenOff, DeductionCategory::Shortage, dec("400"), None));
    assert_eq!(register(&k, "DED-000004").status, DeductionStatus::WrittenOff);
    assert_eq!(register(&k, "DED-000004").category, DeductionCategory::Tax);

    let age = deductions::ageing(&k.state, d(2026, 6, 30), &[30, 60]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        age.iter().map(|r| (r.up_to_days, r.deductions.clone(), r.open_local)).collect::<Vec<_>>(),
        vec![(Some(30), vec![s("DED-000001"), s("DED-000002")], dec("11000")), (Some(60), vec![], Decimal::ZERO), (None, vec![], Decimal::ZERO)]
    );
    assert_eq!(age[0].by_category.get(&DeductionCategory::Pricing), Some(&dec("6000")));
    assert_eq!(age[0].by_category.get(&DeductionCategory::Damage), Some(&dec("5000")));

    let acc = ok(&mut k, &resolve("DED-000001", d(2026, 7, 1), Outcome::Accept { charge: Charge::WriteOff }));
    assert_eq!(rows(&acc), vec![row("180300", Some("C-4"), "-6000"), row("801700", None, "6000")]);
    let x1 = register(&k, "DED-000001");
    assert_eq!((x1.status, x1.accepted, x1.item), (DeductionStatus::Accepted, dec("6000"), None));

    let rej = ok(&mut k, &resolve("DED-000002", d(2026, 7, 1), Outcome::Reject));
    assert_eq!(rows(&rej), vec![row("180300", Some("C-4"), "-5000"), row("180300", Some("C-4"), "5000")]);
    let cb = &rej.lines[1];
    assert_eq!((cb.terms.as_deref(), cb.baseline, cb.assignment.as_deref()), (Some("IMM"), Some(d(2026, 7, 1)), Some("DED-000002")));
    assert!(is_open(&k, &it(&rej, 2)), "the chargeback is a new open item");
    let x2 = register(&k, "DED-000002");
    assert_eq!((x2.status, x2.charged_back, x2.accepted), (DeductionStatus::Rejected, dec("5000"), Decimal::ZERO));
    assert_eq!(refused(&mut k, &resolve("DED-000002", d(2026, 7, 2), Outcome::Reject)), Rejection::Deduction(s("the deduction is not open")));

    // Reversal of the acceptance reopens the deduction.
    reverse(&mut k, &acc, d(2026, 7, 1));
    let x1 = register(&k, "DED-000001");
    assert_eq!((x1.status, x1.accepted, x1.item), (DeductionStatus::Open, Decimal::ZERO, Some(it(&p, 3))));
    assert_eq!(bal(&k, "801700"), Decimal::ZERO);
    let age = deductions::ageing(&k.state, d(2026, 8, 15), &[30, 60]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((age[2].deductions.clone(), age[2].open_local), (vec![s("DED-000001")], dec("6000")));

    // Reversal of the rejection, then of the payment: back to the two open invoices.
    reverse(&mut k, &rej, d(2026, 7, 1));
    assert_eq!(register(&k, "DED-000002").status, DeductionStatus::Open);
    reverse(&mut k, &p, d(2026, 6, 10));
    assert!(deductions::deductions(&k.state).is_empty());
    assert!(is_open(&k, &it(&a, 1)) && is_open(&k, &it(&b, 1)));
    for acct in ["801700", "801800", "141800"] {
        assert_eq!(bal(&k, acct), Decimal::ZERO, "{acct}");
    }
    assert_eq!(bal(&k, "180300"), dec("150000"));
}

/// APAR-191: invoice 80,000 (2 May) paid with 70,000 on 10 June; damage deduction RMA-77 of
/// 10,000 (customer's debit note DN-12). 15 June: 4,000 accepted by credit memo to sales
/// deductions, the rest kept open: Cr C-4 10,000 · Dr 862000 4,000 · Dr C-4 6,000 (still
/// RMA-77). 20 June: 1,000 more accepted (written off to 801800), the rest charged back:
/// Cr C-4 6,000 · Dr C-4 5,000 (chargeback) · Dr 801800 1,000. In total 5,000 accepted and
/// 5,000 charged back.
#[test]
fn apar_191_partial_acceptance_kept_open_then_charged_back() {
    let mut k = kernel_with_deductions();
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "80000");
    let line = DeductionLine { customer_reference: Some(s("DN-12")), ..ded(Some("RMA-77"), "DMG", "10000") };
    let p = ok(&mut k, &pay(d(2026, 6, 10), vec![it(&inv, 1)], "70000", vec![line]));
    assert_eq!(rows(&p), vec![row("111400", None, "70000"), row("180300", Some("C-4"), "-80000"), row("180300", Some("C-4"), "10000")]);
    assert_eq!(register(&k, "RMA-77").customer_reference.as_deref(), Some("DN-12"));

    let cm = Charge::CreditMemo(vec![jl("862000", None, "4000")]);
    let r1 = ok(&mut k, &resolve("RMA-77", d(2026, 6, 15), Outcome::Partial { accepted: dec("4000"), charge: cm, rest: Rest::KeepOpen }));
    assert_eq!(rows(&r1), vec![row("180300", Some("C-4"), "-10000"), row("862000", None, "4000"), row("180300", Some("C-4"), "6000")]);
    let x = register(&k, "RMA-77");
    assert_eq!((x.status, x.accepted, x.item), (DeductionStatus::Open, dec("4000"), Some(it(&r1, 3))));
    // A partial acceptance is less than what is open.
    let e = refused(
        &mut k,
        &resolve("RMA-77", d(2026, 6, 16), Outcome::Partial { accepted: dec("6000"), charge: Charge::WriteOff, rest: Rest::ChargeBack }),
    );
    assert_eq!(e, Rejection::Deduction(s("a partial acceptance is more than zero and less than the open deduction")));

    let r2 =
        ok(&mut k, &resolve("RMA-77", d(2026, 6, 20), Outcome::Partial { accepted: dec("1000"), charge: Charge::WriteOff, rest: Rest::ChargeBack }));
    assert_eq!(rows(&r2), vec![row("180300", Some("C-4"), "-6000"), row("180300", Some("C-4"), "5000"), row("801800", None, "1000")]);
    assert!(is_open(&k, &it(&r2, 2)));
    let x = register(&k, "RMA-77");
    assert_eq!((x.status, x.accepted, x.charged_back, x.item), (DeductionStatus::PartlyAccepted, dec("5000"), dec("5000"), None));
}

/// APAR-192, 193, 194: promotion TP-1 accrued 30,000 (Dr 801900 · Cr 195400, assignment TP-1).
/// The customer claims 35,000 for the promotion (claim CL-P, 1 June) and deducts it from the
/// payment of an invoice of 2,00,000 (10 June: bank 1,65,000, deduction PD-1 35,000 for CL-P).
/// The claim is settled by accepting the deduction against the promotion (20 June): the
/// accrual covers 30,000, the excess 5,000 is expense: Cr C-4 35,000 · Dr 195400 30,000 ·
/// Dr 801900 5,000. The promotion costs 35,000 in all (not 30,000 + 35,000) and nothing is
/// left accrued. Reversing the settlement reopens claim and deduction and restores the accrual.
#[test]
fn apar_192_193_promotion_deduction_consumes_the_accrual() {
    let mut k = kernel_with_deductions();
    let mut accrue = jr("JE", d(2026, 5, 31), "INR", vec![jl("801900", None, "30000"), jl("195400", None, "-30000")]);
    if let Request::Journal(j) = &mut accrue {
        j.lines[1].assignment = Some(s("TP-1"));
    }
    ok(&mut k, &accrue);
    assert_eq!(deductions::promotion_available(&k.config, &k.state, "TP-1"), Ok(dec("30000")));
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "200000");
    ok(&mut k, &claim("CL-P", d(2026, 6, 1), "35000", "PRO", None));
    let line = DeductionLine { claim: Some(s("CL-P")), ..ded(Some("PD-1"), "PRO", "35000") };
    let p = ok(&mut k, &pay(d(2026, 6, 10), vec![it(&inv, 1)], "165000", vec![line]));
    assert_eq!(rows(&p), vec![row("111400", None, "165000"), row("180300", Some("C-4"), "-200000"), row("180300", Some("C-4"), "35000")]);
    assert_eq!(deductions::claims(&k.state)["CL-P"].deductions, vec![s("PD-1")]);

    let how = ClaimSettlement::Deduction { deduction: s("PD-1"), charge: Charge::Promotion(s("TP-1")), rest: Rest::ChargeBack };
    let st = ok(&mut k, &settle("CL-P", d(2026, 6, 20), "AJ", None, how));
    assert_eq!(rows(&st), vec![row("180300", Some("C-4"), "-35000"), row("195400", None, "30000"), row("801900", None, "5000")]);
    assert_eq!(deductions::claims(&k.state)["CL-P"].status, ClaimStatus::Settled(ClaimSettlementKind::Deduction));
    assert_eq!(register(&k, "PD-1").status, DeductionStatus::Accepted);
    assert_eq!(deductions::promotion_available(&k.config, &k.state, "TP-1"), Ok(Decimal::ZERO));
    assert_eq!(bal(&k, "801900"), dec("35000"));
    assert_eq!(bal(&k, "195400"), Decimal::ZERO);

    reverse(&mut k, &st, d(2026, 6, 20));
    assert!(deductions::claims(&k.state)["CL-P"].is_open());
    assert!(register(&k, "PD-1").is_open());
    assert_eq!(deductions::promotion_available(&k.config, &k.state, "TP-1"), Ok(dec("30000")));
    assert_eq!(bal(&k, "801900"), dec("30000"));
}

/// APAR-193: claims raised before payment. CL-1, damage 12,000 on an invoice of 1,00,000 (5
/// May), settled by a credit note (12 May): Dr 801800 12,000 (the damage write-off account) ·
/// Cr C-4 12,000, an open credit that refers to the invoice. CL-2, price 3,000, of which 2,500
/// is accepted and paid out (Dr 862000 2,500 · Cr bank 2,500). CL-3 is rejected: no posting.
/// A settled claim is not settled again; a claim cannot settle more than claimed.
#[test]
fn apar_193_claims_settled_by_credit_note_payment_or_rejection() {
    let mut k = kernel_with_deductions();
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "100000");
    let opened = ok(&mut k, &claim("CL-1", d(2026, 5, 5), "12000", "DMG", Some(it(&inv, 1))));
    assert!(opened.lines.is_empty());
    assert_eq!(deductions::claims(&k.state)["CL-1"].status, ClaimStatus::Open);
    let cn = ok(&mut k, &settle("CL-1", d(2026, 5, 12), "CN", None, ClaimSettlement::CreditNote { charge: Charge::WriteOff }));
    assert_eq!(rows(&cn), vec![row("801800", None, "12000"), row("180300", Some("C-4"), "-12000")]);
    assert_eq!(cn.lines[1].invoice_ref, Some(it(&inv, 1)));
    assert!(is_open(&k, &it(&cn, 2)));
    let c1 = &deductions::claims(&k.state)["CL-1"];
    assert_eq!(
        (c1.status, c1.settled.clone()),
        (ClaimStatus::Settled(ClaimSettlementKind::CreditNote), Some((d(2026, 5, 12), cn.number.clone(), dec("12000"))))
    );
    let again = settle("CL-1", d(2026, 5, 13), "CN", None, ClaimSettlement::Rejected);
    assert_eq!(refused(&mut k, &again), Rejection::Deduction(s("the claim is not open")));

    ok(&mut k, &claim("CL-2", d(2026, 5, 5), "3000", "PRC", None));
    let too_much = settle("CL-2", d(2026, 5, 12), "PY", Some("3500"), ClaimSettlement::Rejected);
    assert_eq!(refused(&mut k, &too_much), Rejection::Deduction(s("the settled amount must be positive and at most the claim")));
    let how = ClaimSettlement::Payment { bank: s("111400"), charge: Charge::CreditMemo(vec![jl("862000", None, "2500")]) };
    let paid = ok(&mut k, &settle("CL-2", d(2026, 5, 12), "PY", Some("2500"), how));
    assert_eq!(rows(&paid), vec![row("862000", None, "2500"), row("111400", None, "-2500")]);
    assert_eq!(deductions::claims(&k.state)["CL-2"].status, ClaimStatus::Settled(ClaimSettlementKind::Payment));

    ok(&mut k, &claim("CL-3", d(2026, 5, 5), "700", "SHT", None));
    let rej = ok(&mut k, &settle("CL-3", d(2026, 5, 12), "PY", None, ClaimSettlement::Rejected));
    assert!(rej.lines.is_empty());
    assert_eq!(deductions::claims(&k.state)["CL-3"].status, ClaimStatus::Settled(ClaimSettlementKind::Rejected));
}

/// Refusals: deductions not configured; an unknown deduction reason; a deduction reason with
/// an account of its own; a deduction id taken; a promotion of another customer; a claim id
/// taken; a deduction for a claim of another customer. A refused request changes nothing.
#[test]
fn apar_188_refusals() {
    let mut k = kernel_with_deductions();
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "10000");
    let other = invoice(&mut k, d(2026, 5, 2), "C-3", "10000");
    assert_eq!(refused(&mut k, &pay(d(2026, 6, 1), vec![it(&inv, 1)], "9000", vec![ded(None, "ZZ", "1000")])), Rejection::UnknownReason(s("ZZ")));
    if let Some(x) = k.config.apar.deductions.as_mut() {
        x.reasons.insert(s("PRW"), DeductionReason::default());
    }
    assert_eq!(
        refused(&mut k, &pay(d(2026, 6, 1), vec![it(&inv, 1)], "9000", vec![ded(None, "PRW", "1000")])),
        Rejection::Deduction(s("a deduction reason is a difference reason without an account"))
    );
    let twice = vec![ded(Some("X-1"), "PRC", "500"), ded(Some("X-1"), "DMG", "500")];
    assert_eq!(refused(&mut k, &pay(d(2026, 6, 1), vec![it(&inv, 1)], "9000", twice)), Rejection::Deduction(s("the deduction id is taken")));
    ok(&mut k, &pay(d(2026, 6, 1), vec![it(&inv, 1)], "9000", vec![ded(Some("X-1"), "PRO", "1000")]));
    let wrong = resolve("X-1", d(2026, 6, 2), Outcome::Accept { charge: Charge::Promotion(s("TP-1")) });
    // The deduction is C-4's; a promotion of another customer is refused.
    if let Some(x) = k.config.apar.deductions.as_mut() {
        if let Some(p) = x.promotions.get_mut("TP-1") {
            p.customer = s("C-3");
        }
    }
    assert_eq!(refused(&mut k, &wrong), Rejection::Deduction(s("the promotion is for another customer")));

    ok(&mut k, &claim("CL-9", d(2026, 6, 1), "100", "PRC", None));
    assert_eq!(refused(&mut k, &claim("CL-9", d(2026, 6, 1), "100", "PRC", None)), Rejection::Deduction(s("the claim id is taken")));
    let c3 = clearing(d(2026, 6, 3), "INR", "180300", "C-3", vec![it(&other, 1)], Some(("111400", "9900")), ClearingMode::Residual);
    let mut line = ded(None, "PRC", "100");
    line.claim = Some(s("CL-9"));
    let r = req(DeductionRequest::Apply(Box::new(ApplyPayment { clearing: c3, deductions: vec![line], user: s("CASH") })));
    assert_eq!(refused(&mut k, &r), Rejection::Deduction(s("the claim is not an open claim of this customer and currency")));

    k.config.apar.deductions = None;
    assert_eq!(refused(&mut k, &resolve("X-1", d(2026, 6, 2), Outcome::Reject)), Rejection::Deduction(s("deductions are not configured")));
}
