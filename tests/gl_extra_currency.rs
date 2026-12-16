//! GL-090: further company currencies beside the group currency.
mod gl_common;

use ledger_kernel::gl::extra_currency::{balance, ExtraBasis, ExtraCurrency, ExtraKind};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use gl_common::*;
use rust_decimal::Decimal;

fn with(extra: Vec<ExtraCurrency>) -> Kernel {
    let mut k = kernel();
    k.config.gl.extra_currencies = extra;
    k
}

fn hard_usd(basis: ExtraBasis) -> ExtraCurrency {
    ExtraCurrency { kind: ExtraKind::Hard, currency: s("USD"), rate_type: None, basis }
}

fn extras(doc: &Document, account: &str) -> Vec<Decimal> {
    doc.lines.iter().find(|l| l.account == account && l.role != LineRole::Rounding).map(|l| l.extra.clone()).unwrap_or_default()
}

fn rounding(doc: &Document) -> Vec<Decimal> {
    doc.lines.iter().find(|l| l.role == LineRole::Rounding).map(|l| l.extra.clone()).unwrap_or_default()
}

/// INR 1,000 electricity, 1,000 rent and 2,000 from the bank on 5 December (USD at 84):
/// 1,000 / 84 = 11.90 twice and 2,000 / 84 = 23.81, so 0.01 USD goes to the rounding line.
/// The reversal on 12 December (USD at 85) mirrors the original amounts exactly.
#[test]
fn gl_090_hard_currency_from_company_currency_and_reversal() {
    let mut k = with(vec![hard_usd(ExtraBasis::Company)]);
    let dec5 = d(2026, 12, 5);
    let j = journal("JE", dec5, "INR", vec![jl("602500", None, "1000"), jl("603000", None, "1000"), jl("111400", None, "-2000")]);
    let doc = ok(&mut k, &plain(j));
    assert_eq!(extras(&doc, "602500"), vec![dec("11.90")]);
    assert_eq!(extras(&doc, "603000"), vec![dec("11.90")]);
    assert_eq!(extras(&doc, "111400"), vec![dec("-23.81")]);
    assert_eq!(rounding(&doc), vec![dec("0.01")]);
    assert_eq!(balance(&k.state, "111400", 0), dec("-23.81"));

    let r = ok(&mut k, &rev(d(2026, 12, 12), &doc.number, "02"));
    assert_eq!(extras(&r, "602500"), vec![dec("-11.90")]);
    assert_eq!(extras(&r, "111400"), vec![dec("23.81")]);
    assert_eq!(rounding(&r), vec![dec("-0.01")]);
    assert_eq!(balance(&k.state, "111400", 0), Decimal::ZERO);
    assert_eq!(balance(&k.state, "602500", 0), Decimal::ZERO);
}

/// A USD 100 document translated on 5 December (84) but posted on 12 December (85): company
/// currency 8,400. From the company currency the hard currency is 8,400 / 85 = 98.82; from
/// the document currency it stays 100.00.
#[test]
fn gl_090_document_or_company_basis() {
    let mut k = with(vec![hard_usd(ExtraBasis::Company), ExtraCurrency { kind: ExtraKind::Global, ..hard_usd(ExtraBasis::Document) }]);
    let mut j = journal("JE", d(2026, 12, 12), "USD", vec![jl("602500", None, "100"), jl("111400", None, "-100")]);
    j.translation_date = Some(d(2026, 12, 5));
    let doc = ok(&mut k, &plain(j));
    assert_eq!(doc.lines.iter().find(|l| l.account == "602500").map(|l| l.local), Some(dec("8400")));
    assert_eq!(extras(&doc, "602500"), vec![dec("98.82"), dec("100.00")]);
    assert_eq!(extras(&doc, "111400"), vec![dec("-98.82"), dec("-100.00")]);
    assert_eq!(balance(&k.state, "602500", 1), dec("100"));

    // Without further currencies nothing changes: lines carry none.
    let mut k = kernel();
    let doc = ok(&mut k, &plain(simple("JE", d(2026, 12, 5), "602500", "111400", "1000")));
    assert!(doc.lines.iter().all(|l| l.extra.is_empty()));
    // At most two further currencies.
    let mut k = with(vec![hard_usd(ExtraBasis::Company); 3]);
    assert_eq!(
        refuse(&mut k, &plain(simple("JE", d(2026, 12, 5), "602500", "111400", "1000"))),
        Rejection::GlInvalid(s("at most two further company currencies"))
    );
}
