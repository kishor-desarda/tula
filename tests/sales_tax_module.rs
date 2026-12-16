//! Sales GST worked out in one place (issue #267; the sales spec SAL-030, the tax spec
//! TAX-051): the sales test company's interim tax codes mapped onto the tax module's codes
//! (`SalesConfig.tax_code_map`: G18L -> S1 = CGST 9 % + SGST 9 %, G18 -> S2 = IGST 18 %), so
//! billing takes GST from the tax module only (tax lines with the code, tax items, statutory
//! data) and keeps the amounts the interim table gave. A company that maps nothing keeps its
//! postings; `SalesConfig.tax_module_only` refuses codes the tax module does not know. Every
//! expected number is worked out in the comment above it.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::{
    AccountTax, Calc as TaxCalc, GstDocKind, ItemKind, PartnerTax, Registration, Supply, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting,
    TaxRefusal, TaxRounding,
};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn comp(key: &str, head: &str, rate: &str) -> TaxComponent {
    TaxComponent {
        key: s(key),
        head: Some(s(head)),
        calc: TaxCalc::Percent,
        rates: vec![(d(2017, 7, 1), dec(rate))],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

fn code(description: &str, components: Vec<TaxComponent>) -> TaxCode {
    TaxCode {
        description: s(description),
        kind: TaxKind::Output,
        country: None,
        supply: Supply::Taxable,
        components,
        tolerance_abs: None,
        tolerance_pct: None,
        deferred: false,
        gst: true,
        reverse_charge: false,
        lut_required: false,
        common_credit: false,
        valid_from: None,
        valid_to: None,
    }
}

/// The sales test company with the tax module's output codes S1 and S2 on the interim table's
/// accounts (CGST 232500, SGST 233010, IGST 233500), our registration in Maharashtra, C-1 in
/// Maharashtra and C-4 in Karnataka, and the interim codes mapped onto S1 and S2.
fn cfg_t() -> Config {
    let mut c = common::cfg();
    let t = &mut c.tax;
    t.country = s("IN");
    t.codes.insert(s("S1"), code("Output CGST 9 + SGST 9", vec![comp("OUT-CGST", "CGST", "9"), comp("OUT-SGST", "SGST", "9")]));
    t.codes.insert(s("S2"), code("Output IGST 18", vec![comp("OUT-IGST", "IGST", "18")]));
    for a in ["232500", "233010", "233500"] {
        t.accounts.insert(s(a), AccountTax { category: TaxCategory::OutputTax, code_optional: false });
    }
    t.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
    t.default_business_place = Some(s("MH"));
    t.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("27AABCC1111C1Z1")), state: Some(s("27")), ..Default::default() });
    t.partners.insert(s("C-4"), PartnerTax { gstin: Some(s("29AABCC4444C1Z4")), state: Some(s("29")), ..Default::default() });
    for (m, a) in [("OUT-CGST", "232500"), ("OUT-SGST", "233010"), ("OUT-IGST", "233500")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    c.sales.tax_code_map.insert(s("G18L"), s("S1"));
    c.sales.tax_code_map.insert(s("G18"), s("S2"));
    c
}

fn items_of(doc: &Document) -> Vec<(String, String, ItemKind, Decimal, Decimal)> {
    doc.tax_items.iter().map(|t| (t.code.clone(), t.key.clone(), t.item, t.base_local, t.tax_local)).collect()
}

fn ti(code: &str, key: &str, base: &str, tax: &str) -> (String, String, ItemKind, Decimal, Decimal) {
    (s(code), s(key), ItemKind::Normal, dec(base), dec(tax))
}

fn tax_lines(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    doc.lines.iter().filter(|l| l.role == LineRole::Tax).map(|l| (l.account.clone(), l.tax_code.clone(), l.doc)).collect()
}

/// Intra-state: C-1 (Maharashtra, as our registration) buys FG-1 for 1,00,000 with the interim
/// code G18L, mapped onto S1: CGST 9 % = 9,000 and SGST 9 % = 9,000. Invoice: Dr C-1 1,18,000
/// / Cr sales 860500 1,00,000 / Cr CGST 232500 9,000 / Cr SGST 233010 9,000: the amounts the
/// interim table gives (G18L = 232500 9 % + 233010 9 %), now as tax lines with code S1 and two
/// tax items (base 1,00,000, tax 9,000 each), the billed item on S1, and the statutory data
/// (C-1's GSTIN, place of supply 27). The same order in the unmapped company posts the same
/// amounts with no tax items and no statutory data.
#[test]
fn sales_030_mapped_intra_state_code_taxed_by_the_tax_module() {
    let mut k = Kernel::new(cfg_t());
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18L")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    let expected = amounts(&[("180300", "118000"), ("860500", "-100000"), ("232500", "-9000"), ("233010", "-9000")]);
    assert_eq!(by_account(&inv), expected);
    assert_eq!(tax_lines(&inv), vec![(s("232500"), Some(s("S1")), dec("-9000")), (s("233010"), Some(s("S1")), dec("-9000"))]);
    assert_eq!(items_of(&inv), vec![ti("S1", "OUT-CGST", "-100000", "-9000"), ti("S1", "OUT-SGST", "-100000", "-9000")]);
    assert_eq!(record(&inv).items[0].tax_code.as_deref(), Some("S1"));
    assert_eq!(record(&inv).tax, dec("18000"));
    let td = inv.tax_data.clone().expect("tax data");
    assert_eq!(
        (td.partner_gstin.as_deref(), td.place_of_supply.as_deref(), td.registration.as_deref()),
        (Some("27AABCC1111C1Z1"), Some("27"), Some("27AAACP1234A1Z5"))
    );

    // Unmapped company: the interim table, same amounts, no tax items.
    let mut u = kernel();
    let uo = order(&mut u, so(d(2026, 6, 1), "C-1", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18L")]));
    let uinv = bill(&mut u, "INV", d(2026, 6, 2), vec![of_order(&uo)]);
    assert_eq!(by_account(&uinv), expected);
    assert!(uinv.tax_items.is_empty());
    assert!(uinv.tax_data.is_none());
    assert!(tax_lines(&uinv).is_empty());
    assert_eq!(record(&uinv).items[0].tax_code.as_deref(), Some("G18L"));
}

/// Inter-state: C-4 (Karnataka) buys FG-1 for 1,00,000 with G18, mapped onto S2: IGST 18 % =
/// 18,000. Invoice: Dr C-4 1,18,000 / Cr 860500 1,00,000 / Cr IGST 233500 18,000 (as the
/// interim G18 = 233500 18 %), one tax item base 1,00,000 tax 18,000, place of supply 29.
#[test]
fn sales_030_mapped_inter_state_code_gives_igst() {
    let mut k = Kernel::new(cfg_t());
    let o = order(&mut k, so(d(2026, 6, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "118000"), ("860500", "-100000"), ("233500", "-18000")]));
    assert_eq!(tax_lines(&inv), vec![(s("233500"), Some(s("S2")), dec("-18000"))]);
    assert_eq!(items_of(&inv), vec![ti("S2", "OUT-IGST", "-100000", "-18000")]);
    assert_eq!(inv.tax_data.as_ref().and_then(|t| t.place_of_supply.clone()), Some(s("29")));
}

/// Credit memo and cancellation reverse the tax. C-1's credit memo request for 2 x SV-1 at
/// 1,000 with G18L (S1): net 2,000, CGST 9 % = 180, SGST 9 % = 180. Credit memo: Dr 865000
/// 2,000 / Dr CGST 180 / Dr SGST 180 / Cr C-1 2,360; tax items base +2,000 and tax +180 each,
/// kind credit note. An invoice of 1,00,000 on FG-1 (CGST 9,000, SGST 9,000) cancelled: the
/// cancellation mirrors the tax items (base +1,00,000, tax +9,000), so CGST and SGST end at the
/// credit memo's 180 each, debit.
#[test]
fn sales_030_credit_memo_and_cancellation_reverse_the_tax() {
    let mut k = Kernel::new(cfg_t());
    let req = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::CreditMemoRequest,
            ..so(d(2026, 6, 5), "C-1", vec![taxed(manual(item(10, "SV-1", "2", "SRV"), "PRICE", "1000"), "G18L")])
        },
    );
    let cm = bill(&mut k, "CRM", d(2026, 6, 6), vec![of_order(&req)]);
    assert_eq!(by_account(&cm), amounts(&[("865000", "2000"), ("232500", "180"), ("233010", "180"), ("180300", "-2360")]));
    assert_eq!(items_of(&cm), vec![ti("S1", "OUT-CGST", "2000", "180"), ti("S1", "OUT-SGST", "2000", "180")]);
    assert_eq!(cm.tax_data.as_ref().and_then(|t| t.doc_kind), Some(GstDocKind::CreditNote));

    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18L")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!((bal(&k, "232500"), bal(&k, "233010")), (dec("-8820"), dec("-8820")));
    let c = ok(&mut k, &cancel_req("S1", d(2026, 6, 3), &inv));
    assert_eq!(items_of(&c), vec![ti("S1", "OUT-CGST", "100000", "9000"), ti("S1", "OUT-SGST", "100000", "9000")]);
    assert_eq!((bal(&k, "232500"), bal(&k, "233010")), (dec("180"), dec("180")));
}

/// One place only: with `tax_module_only` the unmapped interim code G18 is refused at the order
/// (its value includes tax); a code mapped onto a code the tax module does not know (G18 -> S9)
/// is refused too, never taxed by the interim table.
#[test]
fn sales_030_unknown_codes_refused_when_tax_comes_from_the_module_only() {
    let mut c = cfg_t();
    c.sales.tax_code_map.remove("G18");
    c.sales.tax_module_only = true;
    let mut k = Kernel::new(c);
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18")])));
    assert_eq!(sales_refusal(e), SalesRejection::Unknown { what: "tax-module tax code", id: s("G18") });

    let mut c = cfg_t();
    c.sales.tax_code_map.insert(s("G18"), s("S9"));
    let mut k = Kernel::new(c);
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "G18")])));
    assert!(matches!(e, Rejection::Tax(TaxRefusal::UnknownCode(ref x)) if x == "S9"), "{e:?}");
}
