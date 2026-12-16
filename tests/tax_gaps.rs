//! Tax: the rows left open after P1-P7 (the tax spec), one test per row, amounts
//! in INR computed by hand in the comments.

mod tax_common;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::*;
use ledger_kernel::tax_gaps::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::tax_pay::*;
use ledger_kernel::*;
use std::collections::BTreeMap;
use tax_common::*;

const NOV10: Date = Date::new(2026, 11, 10);
const NOV30: Date = Date::new(2026, 11, 30);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC20: Date = Date::new(2026, 12, 20);
const DEC30: Date = Date::new(2026, 12, 30);

fn rule(modifier: &str, account: &str) -> AccountRule {
    AccountRule { key: AutoKey::Tax, valuation_class: None, account: s(account), credit_account: None, modifier: Some(s(modifier)) }
}

/// Sale of 1,00,000 within Maharashtra: CGST 9,000 and SGST 9,000; settled on 5 Dec with no
/// input credit, so 18,000 is due in cash on 384500.
fn settled() -> Kernel {
    let mut k = kernel();
    k.config.accounts.insert(s("471500"), Account::new("Interest on GST paid late", AccountKind::Gl, false));
    k.config.accounts.insert(s("479100"), Account::new("GST late fee", AccountKind::Gl, false));
    k.config.account_determination.push(rule("INT", "471500"));
    k.config.account_determination.push(rule("FEE", "479100"));
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    let doc = ok(
        &mut k,
        &taxreq(TaxRequest::Settlement(Box::new(Settlement { date: DEC5, doc_type: s("TX"), business_place: None, through: NOV30, manual: vec![] }))),
    );
    assert_eq!(on(&doc, "384500"), dec("-18000"));
    k
}

fn pay(heads: &[(&str, &str)]) -> TaxPaymentToAuthority {
    TaxPaymentToAuthority {
        date: DEC30,
        doc_type: s("JE"),
        bank: s("111400"),
        due: DEC20,
        heads: heads.iter().map(|(h, x)| (s(h), dec(x))).collect(),
        // The India pack's rate for tax paid late (18 % a year), configured explicitly: the
        // kernel has no default.
        interest_pct: Some(dec("18")),
        late_fee: [("CGST", "25"), ("SGST", "25")]
            .into_iter()
            .map(|(h, x)| (s(h), LateFee { per_day: dec(x), cap: Some(dec("5000")) }))
            .collect::<BTreeMap<_, _>>(),
        reference: Some(s("CPIN-26120001")),
    }
}

/// Paid on 30 Dec, due 20 Dec: 10 days late. Interest 18 % a year per head: 9,000 x 18 % x
/// 10 / 365 = 44.38; late fee 25 a day per head = 250. Bank 18,000 + 2 x 44.38 + 2 x 250 =
/// 18,588.76. The cash ledger 384500 is cleared.
#[test]
fn tax_124_payment_to_the_authority_with_interest_and_late_fee() {
    let mut k = settled();
    let doc = ok(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(pay(&[("CGST", "9000"), ("SGST", "9000")])))));
    assert_eq!(on(&doc, "384500"), dec("18000"));
    assert_eq!(on(&doc, "471500"), dec("88.76"));
    assert_eq!(on(&doc, "479100"), dec("500"));
    assert_eq!(on(&doc, "111400"), dec("-18588.76"));
    assert_eq!(balance(&k, "384500"), dec("0"));
    assert_eq!(doc.reference.as_deref(), Some("CPIN-26120001"));
}

/// Paid on the due date: no interest, no fee; more than is due is refused; the fee stops at
/// its cap (50 days x 200 = 10,000 > cap 5,000).
#[test]
fn tax_124_on_time_overpaid_and_capped() {
    let mut k = settled();
    assert!(matches!(
        tax_err(refuse(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(pay(&[("CGST", "10000"), ("SGST", "9000")])))))),
        TaxRefusal::Pending(_)
    ));
    let mut p = pay(&[("CGST", "9000")]);
    p.date = DEC20;
    let doc = ok(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(p))));
    assert_eq!(lines(&doc), vec![(s("384500"), dec("9000"), dec("9000")), (s("111400"), dec("-9000"), dec("-9000"))]);
    let mut p = pay(&[("SGST", "9000")]);
    p.date = Date::new(2027, 2, 8);
    p.late_fee.insert(s("SGST"), LateFee { per_day: dec("200"), cap: Some(dec("5000")) });
    p.interest_pct = Some(dec("0"));
    let (interest, fee) = charges(&k.config, &p, "SGST", dec("9000")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((interest, fee), (dec("0"), dec("5000")));
    let doc = ok(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(p))));
    assert_eq!(on(&doc, "111400"), dec("-14000"));
}

/// The kernel holds no country's interest rate: a payment after its due date without a rate
/// is refused; on time it needs none (no interest).
#[test]
fn tax_124_late_payment_needs_a_configured_interest_rate() {
    let mut k = settled();
    let mut p = pay(&[("CGST", "9000")]);
    p.interest_pct = None;
    assert!(matches!(tax_err(refuse(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(p.clone()))))), TaxRefusal::DataRequired(_)));
    p.date = DEC20;
    let doc = ok(&mut k, &taxreq(TaxRequest::PayAuthority(Box::new(p))));
    assert_eq!(on(&doc, "111400"), dec("-9000"));
}

/// Goods received for 10 x 1,000 = 10,000 and not invoiced; expected input tax with P1
/// (CGST 9 + SGST 9): 1,800 on 238500 against goods received not invoiced 270800, so the
/// liability shows 11,800; the regrouping (and the expected tax) is reversed on 1 Dec.
#[test]
fn tax_033_expected_input_tax_on_grir_regrouping() {
    let mut k = kernel();
    k.config.accounts.insert(s("238500"), Account::new("Expected input tax", AccountKind::Gl, false));
    ok(&mut k, &sample::receipt(Date::new(2026, 11, 2), "PO-33", "M-100", "P1", "10", "1000", "INR"));
    let plain = k.clone().execute(&Request::GrirRegroup(KeyDate { date: NOV30 })).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(lines(&plain), vec![(s("270600"), dec("10000"), dec("10000")), (s("270800"), dec("-10000"), dec("-10000"))]);
    k.config.tax.grir_expected_tax = Some(s("238500"));
    k.config.tax.grir_tax_code = Some(s("P1"));
    let g = ok(&mut k, &Request::GrirRegroup(KeyDate { date: NOV30 }));
    assert_eq!(
        lines(&g),
        vec![
            (s("270600"), dec("10000"), dec("10000")),
            (s("270800"), dec("-10000"), dec("-10000")),
            (s("238500"), dec("1800"), dec("1800")),
            (s("270800"), dec("-1800"), dec("-1800")),
        ]
    );
    assert_eq!(balance(&k, "270800"), dec("-11800"));
    assert_eq!(g.reverse_on, Some(Date::new(2026, 12, 1)));
}

/// Invoice 1,00,000 + IGST 18 % = 1,18,000 with the tax due on payment (code sales, interim
/// account 275390), settled on 20 Nov by a bill of exchange due 15 Feb.
fn deferred_by_bill() -> (Kernel, Document, Document) {
    let mut k = kernel();
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    k.config.accounts.insert(s("275390"), Account::new("Output IGST not yet due", AccountKind::Gl, false));
    k.config.accounts.insert(s("182400"), Account::new("Bills receivable", AccountKind::Customer, false));
    k.config.tax.accounts.insert(s("275390"), AccountTax { category: TaxCategory::OutputTax, code_optional: false });
    k.config.account_determination.push(rule("OUT-IGST:DEF", "275390"));
    k.config
        .tax
        .codes
        .insert(s("SD"), TaxCode { deferred: true, ..code("Output IGST 18 due on payment", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18")]) });
    k.config.apar.special_ledger.push(ledger_kernel::items::SpecialLedger {
        kind: AccountKind::Customer,
        indicator: s("W"),
        description: s("Bill of exchange"),
        class: ledger_kernel::items::SpecialClass::Bill,
        accounts: [(s("180300"), s("182400"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    let inv =
        ok(&mut k, &jr("SI", Date::new(2026, 11, 15), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("SD"))]));
    let bill = ok(
        &mut k,
        &Request::Items(ledger_kernel::items::ItemRequest::BillReceived(ledger_kernel::bills::BillReceived {
            date: Date::new(2026, 11, 20),
            doc_type: s("AJ"),
            account: s("180300"),
            partner: s("C-1"),
            indicator: s("W"),
            items: vec![partner_item(&inv, "180300")],
            request: None,
            currency: s("INR"),
            amount: dec("118000"),
            due_date: Date::new(2027, 2, 15),
            bill_number: Some(s("BE-103")),
            text: String::new(),
        })),
    );
    (k, inv, bill)
}

fn deferred_run(date: Date) -> Request {
    taxreq(TaxRequest::Deferred(Box::new(DeferredRun { date, doc_type: s("TX"), payment_rate: false, per_code: false })))
}

/// The invoice is cleared by the bill on 20 Nov. Without the rule the 18,000 IGST is due on
/// 5 Dec; with it, nothing moves until the bill item is cleared (forfaited on 10 Dec for
/// 1,18,000 less nothing), then 18,000 moves from 275390 to 382700.
#[test]
fn tax_103_deferred_tax_only_when_the_bill_is_honoured() {
    let (mut k, inv, bill) = deferred_by_bill();
    assert_eq!(on(&inv, "275390"), dec("-18000"));
    let plain = k.clone().execute(&deferred_run(DEC5)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((on(&plain, "275390"), on(&plain, "382700")), (dec("18000"), dec("-18000")));
    k.config.tax.deferred_on_encashment = true;
    assert_eq!(tax_err(refuse(&mut k, &deferred_run(DEC5))), TaxRefusal::Nothing);
    let bill_item = partner_item(&bill, "182400");
    ok(
        &mut k,
        &Request::Items(ledger_kernel::items::ItemRequest::BillUsage(ledger_kernel::bills::BillUsage {
            date: Date::new(2026, 12, 10),
            doc_type: s("AJ"),
            bill: bill_item,
            usage: ledger_kernel::bills::Usage::Forfaiting { bank: s("111400"), charges: dec("0"), charges_account: s("622200") },
            text: String::new(),
        })),
    );
    let t = ok(&mut k, &deferred_run(Date::new(2026, 12, 15)));
    assert_eq!((on(&t, "275390"), on(&t, "382700")), (dec("18000"), dec("-18000")));
}

/// Sale of 1,00,000 with CGST 9 + SGST 9 (sales tax) and a purchase of 10,000 under the
/// self-assessed code R5 marked as consumer use tax: the vendor is owed 10,000 net and the
/// use tax 5 % = 500 is a liability of its own type.
#[test]
fn tax_022_tax_type_of_use() {
    let mut k = kernel();
    k.config.tax.uses.insert(s("R5"), TaxUse::Use);
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    let p = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("672400", None, "10000", code_of("R5"))]));
    assert_eq!(on(&p, "220900"), dec("-10000"));
    assert_eq!((tax_use(&k.config, "R5"), tax_use(&k.config, "S1")), (TaxUse::Use, TaxUse::Sales));
    let due = tax_due_by_use(&k.config, &k.state, Date::new(2026, 11, 1), NOV30);
    let got: Vec<_> = due.iter().map(|((u, key), (b, t))| (*u, key.as_str(), *b, *t)).collect();
    assert_eq!(
        got,
        vec![
            (TaxUse::Sales, "OUT-CGST", dec("100000"), dec("9000")),
            (TaxUse::Sales, "OUT-SGST", dec("100000"), dec("9000")),
            (TaxUse::Use, "RC-IGST", dec("10000"), dec("500")),
        ]
    );
}

/// Supply of goods of 2 x 25,000 = 50,000 to a customer in another member state (code EG, zero-rated,
/// indicator goods) and a domestic sale: the recapitulative statement lists only the first,
/// with the customer's tax number and country.
#[test]
fn tax_064_single_market_indicators_and_recapitulative_statement() {
    let mut k = kernel();
    let mut p = k.config.partners["C-1"].clone();
    p.name = s("Customer Hamburg");
    k.config.partners.insert(s("C-5"), p);
    k.config.tax.partners.insert(s("C-5"), PartnerTax { gstin: Some(s("DE811234567")), country: Some(s("DE")), ..Default::default() });
    k.config.tax.codes.insert(
        s("EG"),
        TaxCode {
            supply: Supply::ZeroRated,
            gst: false,
            ..code("Supply of goods to another member state", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "0")])
        },
    );
    k.config.tax.single_market.insert(s("EG"), MarketIndicator::Goods);
    // Two lines of 25,000 each: both count.
    ok(
        &mut k,
        &jr(
            "SI",
            NOV10,
            "INR",
            &[("180300", Some("C-5"), "50000", None), ("860500", None, "-25000", code_of("EG")), ("860500", None, "-25000", code_of("EG"))],
        ),
    );
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(
        recapitulative_statement(&k.config, &k.state, Date::new(2026, 11, 1), NOV30),
        vec![RecapRow {
            partner: s("C-5"),
            tax_number: Some(s("DE811234567")),
            country: Some(s("DE")),
            indicator: MarketIndicator::Goods,
            value: dec("50000")
        }]
    );
}
