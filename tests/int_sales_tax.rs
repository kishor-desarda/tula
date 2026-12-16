//! Cross-module hooks after the merge (the sales spec SAL-004, SAL-030 to SAL-033, SAL-060 to
//! SAL-064; the tax spec TAX-051; the payables and receivables spec APAR-029): sales billing taxed by
//! the tax module (determination, tax items, export), sales down payments on the special
//! ledger with tax module tax reversed by the final invoice, and payables/receivables down
//! payments whose tax the tax module calculates. Every expected number is worked out in the
//! comment above it.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::items::{ItemRequest, SpecialClass, SpecialLedger};
use ledger_kernel::sales::plans::{BillingPlan, DownPayment, PlanDate, PlanKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special::{self, DownPaymentClearing, DownPaymentTax};
use ledger_kernel::tax::{
    Calc as TaxCalc, Determination, ItemKind, PartnerTax, Registration, Supply, SupplyType, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting,
    TaxRounding,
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

fn code(description: &str, supply: Supply, components: Vec<TaxComponent>) -> TaxCode {
    TaxCode {
        description: s(description),
        kind: TaxKind::Output,
        country: None,
        supply,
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

/// The sales test company with the tax module's codes, determination and accounts, and sales
/// down payments on special-ledger indicator A (180300 -> 184500).
fn kernel_t() -> Kernel {
    let mut c = common::cfg();
    let t = &mut c.tax;
    t.country = s("IN");
    t.codes.insert(s("S1"), code("Output CGST 9 + SGST 9", Supply::Taxable, vec![comp("OUT-CGST", "CGST", "9"), comp("OUT-SGST", "SGST", "9")]));
    t.codes.insert(s("S2"), code("Output IGST 18", Supply::Taxable, vec![comp("OUT-IGST", "IGST", "18")]));
    t.codes.insert(s("S0"), TaxCode { lut_required: true, ..code("Export under LUT", Supply::ZeroRated, vec![comp("OUT-IGST", "IGST", "0")]) });
    t.codes.insert(s("S3"), code("Export with IGST paid (refund)", Supply::ZeroRated, vec![comp("OUT-IGST", "IGST", "18")]));
    for a in ["232500", "233010", "233500"] {
        t.accounts.insert(s(a), ledger_kernel::tax::AccountTax { category: TaxCategory::OutputTax, code_optional: false });
    }
    t.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
    t.default_business_place = Some(s("MH"));
    t.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("27AABCC1111C1Z1")), state: Some(s("27")), ..Default::default() });
    t.partners.insert(s("C-4"), PartnerTax { gstin: Some(s("29AABCC4444C1Z4")), state: Some(s("29")), ..Default::default() });
    t.partners.insert(s("C-2"), PartnerTax { country: Some(s("US")), ..Default::default() });
    let det = |supply, code: &str| Determination { kind: TaxKind::Output, supply, partner_class: None, item_class: Some(s("G18")), code: s(code) };
    t.determination =
        vec![det(SupplyType::Intra, "S1"), det(SupplyType::Inter, "S2"), det(SupplyType::ExportLut, "S0"), det(SupplyType::Export, "S3")];
    for (m, a) in [
        ("OUT-CGST", "232500"),
        ("OUT-SGST", "233010"),
        ("OUT-IGST", "233500"),
        ("OUT-CGST:DP", "234000"),
        ("OUT-SGST:DP", "234000"),
        ("OUT-IGST:DP", "234000"),
    ] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    for m in ["FG-1", "SV-1"] {
        if let Some(x) = c.sales.materials.get_mut(m) {
            x.tax_class = Some(s("G18"));
        }
    }
    c.apar.special_ledger.push(SpecialLedger {
        kind: AccountKind::Customer,
        indicator: s("A"),
        description: s("Down payment"),
        class: SpecialClass::DownPayment,
        accounts: [(s("180300"), s("184500"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    if let Some(dp) = c.sales.down_payments.as_mut() {
        dp.indicator = Some(s("A"));
    }
    Kernel::new(c)
}

fn items_of(doc: &Document) -> Vec<(String, String, ItemKind, Decimal, Decimal)> {
    doc.tax_items.iter().map(|t| (t.code.clone(), t.key.clone(), t.item, t.base_local, t.tax_local)).collect()
}

fn ti(code: &str, key: &str, kind: ItemKind, base: &str, tax: &str) -> (String, String, ItemKind, Decimal, Decimal) {
    (s(code), s(key), kind, dec(base), dec(tax))
}

/// TAX-051, TAX-018, SAL-030: C-1 (Maharashtra, as our registration) buys FG-1 for 1,00,000; the
/// item has no tax code, so it is determined from the material's class G18 and the intra-state
/// supply: S1 = CGST 9 % + SGST 9 %. Invoice: Dr C-1 1,18,000 / Cr sales 1,00,000 / Cr CGST
/// 9,000 / Cr SGST 9,000, with two tax items (base 1,00,000 each) and the statutory data. The
/// same item for C-4 (Karnataka) is inter-state: IGST 18,000. Cancelling the first invoice
/// mirrors its tax items.
#[test]
fn tax_051_billing_taxed_by_the_tax_module_with_determination() {
    let mut k = kernel_t();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("860500", "-100000"), ("232500", "-9000"), ("233010", "-9000"), ("180300", "118000")]));
    assert_eq!(
        items_of(&inv),
        vec![ti("S1", "OUT-CGST", ItemKind::Normal, "-100000", "-9000"), ti("S1", "OUT-SGST", ItemKind::Normal, "-100000", "-9000")]
    );
    assert_eq!(record(&inv).tax, dec("18000"));
    assert_eq!(record(&inv).items[0].tax_code.as_deref(), Some("S1"));
    let td = inv.tax_data.clone().expect("tax data");
    assert_eq!(
        (td.partner_gstin.as_deref(), td.place_of_supply.as_deref(), td.registration.as_deref()),
        (Some("27AABCC1111C1Z1"), Some("27"), Some("27AAACP1234A1Z5"))
    );
    let tax_lines: Vec<_> = inv.lines.iter().filter(|l| l.role == LineRole::Tax).map(|l| l.tax_code.clone()).collect();
    assert_eq!(tax_lines, vec![Some(s("S1")), Some(s("S1"))]);

    let o2 = order(&mut k, so(d(2026, 6, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")]));
    let inv2 = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o2)]);
    assert_eq!(by_account(&inv2), amounts(&[("860500", "-100000"), ("233500", "-18000"), ("180300", "118000")]));
    assert_eq!(items_of(&inv2), vec![ti("S2", "OUT-IGST", ItemKind::Normal, "-100000", "-18000")]);

    let c = ok(&mut k, &cancel_req("S1", d(2026, 6, 3), &inv));
    assert_eq!(
        items_of(&c),
        vec![ti("S1", "OUT-CGST", ItemKind::Normal, "100000", "9000"), ti("S1", "OUT-SGST", ItemKind::Normal, "100000", "9000")]
    );
    assert_eq!((bal(&k, "232500"), bal(&k, "233010"), bal(&k, "233500")), (Decimal::ZERO, Decimal::ZERO, dec("-18000")));
}

/// SAL-031, SAL-032, TAX-014: C-2 (abroad) buys FG-1 for 1,00,000 under a letter of undertaking:
/// code S0 (zero-rated, 0 %): no tax line, one tax item of base 1,00,000 and tax 0 for the
/// return, the undertaking on the document. Without it the export pays IGST for refund: S3, Cr
/// IGST 18,000, still a zero-rated supply. S0 typed on an order without undertaking is refused.
#[test]
fn sales_031_032_exports_under_undertaking_and_with_tax_paid() {
    let mut k = kernel_t();
    let mut o = so(d(2026, 6, 1), "C-2", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")]);
    o.export.insert(s("LUT"), s("AD270326000123X"));
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("864000", "-100000"), ("180300", "100000")]));
    assert_eq!(items_of(&inv), vec![ti("S0", "OUT-IGST", ItemKind::Normal, "-100000", "0")]);
    assert_eq!(inv.tax_items[0].supply, Supply::ZeroRated);
    assert_eq!(inv.tax_data.as_ref().and_then(|t| t.lut.clone()), Some(s("AD270326000123X")));

    let o2 = order(&mut k, so(d(2026, 6, 1), "C-2", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")]));
    let inv2 = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o2)]);
    assert_eq!(by_account(&inv2), amounts(&[("864000", "-100000"), ("233500", "-18000"), ("180300", "118000")]));
    assert_eq!(items_of(&inv2), vec![ti("S3", "OUT-IGST", ItemKind::Normal, "-100000", "-18000")]);
    assert_eq!(inv2.tax_items[0].supply, Supply::ZeroRated);

    let o3 = order(&mut k, so(d(2026, 6, 1), "C-2", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000"), "S0")]));
    let e = refused(&mut k, &bill_req(billing("INV", d(2026, 6, 2), vec![of_order(&o3)])));
    assert!(format!("{e:?}").contains("letter of undertaking"), "{e:?}");
}

/// SAL-004, SAL-061 to SAL-064, TAX-080/081 through sales: C-1 pays 11,800 for a service order
/// with tax S1 on the advance: base 10,000, CGST 900, SGST 900. The advance goes to indicator
/// A's account 184500: Dr bank 11,800 / Cr 184500 (A) 11,800 / Cr CGST 900 / Cr SGST 900 / Dr
/// GST on advances 234000 1,800, with two down-payment tax items. The final invoice of
/// 1,00,000 (S1 determined): Cr 865000 1,00,000, Cr CGST 9,000 and SGST 9,000, Dr 184500
/// 11,800 / Cr 180300 11,800, the advance's tax reversed (Dr CGST 900, Dr SGST 900, Cr 234000
/// 1,800), Dr 180300 1,18,000: CGST and SGST end at 9,000 each, 234000 and 184500 at zero.
#[test]
fn sales_004_062_064_special_ledger_down_payment_with_module_tax() {
    let mut k = kernel_t();
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 1), kind: PlanKind::DownPayment, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2026, 7, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "100000"), plan)]));
    let dp = ok(
        &mut k,
        &sales(SalesRequest::DownPayment(Box::new(DownPayment {
            date: d(2026, 6, 5),
            order: o.number.clone(),
            request: None,
            bank_account: s("111400"),
            amount: dec("11800"),
            tax_code: Some(s("S1")),
            rate: None,
        }))),
    );
    assert_eq!(by_account(&dp), amounts(&[("111400", "11800"), ("184500", "-11800"), ("232500", "-900"), ("233010", "-900"), ("234000", "1800")]));
    assert_eq!((dp.lines[0].special.as_deref(), dp.lines[0].partner.as_deref()), (Some("A"), Some("C-1")));
    assert_eq!(
        items_of(&dp),
        vec![ti("S1", "OUT-CGST", ItemKind::DownPayment, "-10000", "-900"), ti("S1", "OUT-SGST", ItemKind::DownPayment, "-10000", "-900")]
    );
    let inv = ok(
        &mut k,
        &bill_req(BillingRequest {
            clear_down_payments: true,
            ..billing("INV", d(2026, 7, 1), vec![Source::Plan { order: o.number.clone(), item: 10, index: 1 }])
        }),
    );
    assert_eq!(
        by_account(&inv),
        amounts(&[("865000", "-100000"), ("232500", "-8100"), ("233010", "-8100"), ("234000", "-1800"), ("184500", "11800"), ("180300", "106200")])
    );
    let kinds: Vec<ItemKind> = inv.tax_items.iter().map(|t| t.item).collect();
    assert_eq!(kinds, vec![ItemKind::Normal, ItemKind::Normal, ItemKind::AdvanceReversal, ItemKind::AdvanceReversal]);
    assert_eq!(k.state.tax.advances_reversed.get(&dp.number), Some(&inv.number));
    assert_eq!(
        (bal(&k, "232500"), bal(&k, "233010"), bal(&k, "234000"), bal(&k, "184500"), bal(&k, "180300")),
        (dec("-9000"), dec("-9000"), Decimal::ZERO, Decimal::ZERO, dec("106200"))
    );
    assert!(inv.lines.iter().any(|l| l.account == "184500" && l.special.as_deref() == Some("A")));
    assert_eq!(record(&inv).dp_settled.len(), 1);
}

/// APAR-029, TAX-080 (hook `special::down_payment_tax_amount`): a receivables down payment of
/// 1,18,000 with code S2 and no typed amount: the tax module extracts 18,000 (base 1,00,000):
/// Dr bank 1,18,000 / Cr 184500 (A) / Dr 234000 18,000 / Cr IGST 18,000, with a down-payment
/// tax item. Half of it set off against an invoice reverses 9,000 (Dr IGST / Cr 234000) with
/// an advance-reversal item of base 50,000. A code the tax module does not know is refused.
#[test]
fn apar_029_down_payment_tax_calculated_by_the_tax_module() {
    let mut k = kernel_t();
    assert_eq!(special::down_payment_tax_amount(&k.config, "S2", dec("118000"), "INR", d(2026, 6, 5)), Ok(dec("18000")));
    assert_eq!(special::down_payment_tax_amount(&k.config, "S1", dec("11800"), "INR", d(2026, 6, 5)), Ok(dec("1800")));
    let dp_req = |code: &str| {
        Request::Items(ItemRequest::DownPayment(special::DownPayment {
            date: d(2026, 6, 5),
            doc_type: s("CR"),
            currency: s("INR"),
            account: s("180300"),
            partner: s("C-4"),
            indicator: Some(s("A")),
            amount: dec("118000"),
            bank: s("111400"),
            request: None,
            tax: vec![DownPaymentTax { code: s(code), amount: None, tax_account: s("233500"), clearing_account: s("234000") }],
            rate: None,
            text: String::new(),
            reference: None,
        }))
    };
    assert_eq!(refused(&mut k, &dp_req("GST18")), Rejection::NoTaxCalculation(s("GST18")));
    let adv = ok(&mut k, &dp_req("S2"));
    assert_eq!(by_account(&adv), amounts(&[("111400", "118000"), ("184500", "-118000"), ("234000", "18000"), ("233500", "-18000")]));
    assert_eq!(items_of(&adv), vec![ti("S2", "OUT-IGST", ItemKind::DownPayment, "-100000", "-18000")]);
    let inv = ok(&mut k, &journal(d(2026, 7, 1), &[("180300", Some("C-4"), "236000"), ("860500", None, "-236000")]));
    let so = ok(
        &mut k,
        &Request::Items(ItemRequest::DownPaymentClearing(DownPaymentClearing {
            date: d(2026, 7, 2),
            doc_type: s("AJ"),
            account: s("180300"),
            partner: s("C-4"),
            invoice: line_of(&inv, "180300"),
            advances: vec![(ItemRef { document: adv.number.clone(), line: 2 }, Some(dec("59000")))],
            text: String::new(),
        })),
    );
    assert_eq!(on(&so, "233500"), dec("9000"));
    assert_eq!(on(&so, "234000"), dec("-9000"));
    assert_eq!(items_of(&so), vec![ti("S2", "OUT-IGST", ItemKind::AdvanceReversal, "50000", "9000")]);
    assert_eq!((bal(&k, "233500"), bal(&k, "234000")), (dec("-9000"), dec("9000")));
}

fn on(doc: &Document, acc: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == acc).map(|l| l.local).sum()
}
