//! Output GST on the sale of a fixed asset by the tax module (issue #268; the asset spec AST-116,
//! the tax spec TAX-184): the tax code comes from the request or the company default, else from the
//! determination by place of supply; the tax lines carry tax items for the return; the gain
//! or loss stays on the net sale value; reversing the sale reverses the tax.
//!
//! Company: the asset sample company, registered in Maharashtra (business place "MH", state
//! 27). Codes: S1 output CGST 9 + SGST 9 (intra-state), S2 output IGST 18 (inter-state),
//! P1 input CGST 9 + SGST 9. Determination for item tax class G18: intra -> S1, inter -> S2.
//! Customers: C-1 in Maharashtra (27), C-2 in Karnataka (29).

mod assets_support;
use assets_support::*;
use ledger_kernel::tax::{self, *};
use ledger_kernel::tax_gst::{self, ReturnSelection};
use ledger_kernel::{Account, AccountKind, AccountRule, AutoKey};

fn comp(key: &str, head: &str, rate: &str) -> TaxComponent {
    TaxComponent {
        key: s(key),
        head: Some(s(head)),
        calc: Calc::Percent,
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

fn code(description: &str, kind: TaxKind, components: Vec<TaxComponent>) -> TaxCode {
    TaxCode {
        description: s(description),
        kind,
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

/// Asset sample company with GST and machines A1, A2 (cost centre CC-100).
fn company(default: Option<sale_tax::SaleTax>) -> Kernel {
    let mut c = ax::config();
    c.assets.assets.insert(s("A1"), ax::machine("M1"));
    c.assets.assets.insert(s("A2"), ax::machine("M2"));
    c.assets.sale_tax = default;
    for (no, name) in [("380900", "Output CGST"), ("381800", "Output SGST"), ("382700", "Output IGST")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
    }
    let c2 = c.partners.get("C-1").cloned().expect("sample customer C-1");
    c.partners.insert(s("C-2"), c2);
    let t = &mut c.tax;
    t.country = s("IN");
    t.codes.insert(s("S1"), code("Output CGST 9 + SGST 9", TaxKind::Output, vec![comp("OUT-CGST", "CGST", "9"), comp("OUT-SGST", "SGST", "9")]));
    t.codes.insert(s("S2"), code("Output IGST 18", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18")]));
    t.codes.insert(s("P1"), code("Input CGST 9 + SGST 9", TaxKind::Input, vec![comp("IN-CGST", "CGST", "9"), comp("IN-SGST", "SGST", "9")]));
    t.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
    t.default_business_place = Some(s("MH"));
    t.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("27AABCC1111C1Z1")), state: Some(s("27")), ..Default::default() });
    t.partners.insert(s("C-2"), PartnerTax { gstin: Some(s("29AABCC2222C1Z2")), state: Some(s("29")), ..Default::default() });
    let det = |supply, code: &str| Determination { kind: TaxKind::Output, supply, partner_class: None, item_class: Some(s("G18")), code: s(code) };
    t.determination = vec![det(SupplyType::Intra, "S1"), det(SupplyType::Inter, "S2")];
    for (m, a) in [("OUT-CGST", "380900"), ("OUT-SGST", "381800"), ("OUT-IGST", "382700")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    Kernel::new(c)
}

fn class_g18() -> sale_tax::SaleTax {
    sale_tax::SaleTax { class: Some(s("G18")), hsn: Some(s("8439")), ..Default::default() }
}

/// A1 bought 15 Aug 2026 for 6,00,000; sold 20 Aug 2026, before its first depreciation.
fn bought_and_sold(k: &mut Kernel, partner: &str, amount: &str, tax: Option<sale_tax::SaleTax>) -> Document {
    ok(k, acq("A1", d(2026, 8, 15), "600000"));
    let mut r = ax::sale("A1", d(2026, 8, 20), amount);
    if let Proceeds::Customer { partner: p, .. } = &mut r.proceeds {
        *p = s(partner);
    }
    r.output_tax = tax;
    ok(k, AssetRequest::Retirement(r))
}

/// (code, key, base, tax) of the document's tax items, company currency.
fn items(doc: &Document) -> Vec<(String, String, Decimal, Decimal)> {
    doc.tax_items.iter().map(|t| (t.code.clone(), t.key.clone(), t.base_local, t.tax_local)).collect()
}

fn ret(k: &Kernel) -> tax_gst::ReturnReport {
    let sel = ReturnSelection { registrations: vec![], from: None, to: d(2026, 8, 31), include_reported: true, period: s("2026-08") };
    tax_gst::return_report(&k.config, &k.state, &sel)
}

/// Intra-state sale by the company default (class G18 -> S1): sold for 7,00,000.
/// CGST 9 % = 63,000, SGST 9 % = 63,000; customer 7,00,000 + 1,26,000 = 8,26,000.
/// Cost 6,00,000 leaves; gain 7,00,000 - 6,00,000 = 1,00,000 on the net value (no tax in it).
/// Reversal on 25 Aug: every line and tax item mirrored; the return nets to zero.
/// Rows: AST-116, TAX-184.
#[test]
fn assets_sale_output_gst_intra_state_default_and_reversal() {
    let mut k = company(Some(class_g18()));
    let doc = bought_and_sold(&mut k, "C-1", "700000", None);
    assert_eq!(lines(&doc), want(&[("180300", "826000"), ("380900", "-63000"), ("381800", "-63000"), ("140710", "-600000"), ("973600", "-100000")]));
    assert_eq!(items(&doc), vec![(s("S1"), s("OUT-CGST"), dec("-700000"), dec("-63000")), (s("S1"), s("OUT-SGST"), dec("-700000"), dec("-63000"))]);
    let data = doc.tax_data.clone().expect("tax data");
    assert_eq!(data.partner_gstin.as_deref(), Some("27AABCC1111C1Z1"));
    assert_eq!(data.place_of_supply.as_deref(), Some("27"));
    assert_eq!(data.registration.as_deref(), Some("27AAACP1234A1Z5"));
    assert_eq!(data.doc_kind, Some(GstDocKind::TaxInvoice));
    assert!(doc.tax_items.iter().all(|t| t.hsn.as_deref() == Some("8439")));
    // Gain on the net amount in the register.
    let gain: Decimal = values(&doc).iter().filter(|v| v.kind == Kind::GainLoss && v.area == "01").map(|v| v.amount).sum();
    assert_eq!(gain, dec("100000"));
    // Reported in the return: taxable value 7,00,000, tax 1,26,000.
    let r = ret(&k);
    assert_eq!(r.rows.iter().map(|x| x.tax).sum::<Decimal>(), dec("-126000"));
    assert_eq!(r.rows.iter().filter(|x| x.key == "OUT-CGST").map(|x| x.base).sum::<Decimal>(), dec("-700000"));

    let rev = reverse(&mut k, &doc.number, d(2026, 8, 25)).expect("reversal");
    assert_eq!(lines(&rev), want(&[("180300", "-826000"), ("380900", "63000"), ("381800", "63000"), ("140710", "600000"), ("973600", "100000")]));
    assert_eq!(items(&rev), vec![(s("S1"), s("OUT-CGST"), dec("700000"), dec("63000")), (s("S1"), s("OUT-SGST"), dec("700000"), dec("63000"))]);
    let r = ret(&k);
    assert_eq!(r.rows.iter().map(|x| x.tax).sum::<Decimal>(), Decimal::ZERO);
    assert_eq!(reg(&k, "A1", "01").cost, dec("600000"));
}

/// Inter-state customer (C-2, Karnataka): the determination picks S2, IGST 18 % = 1,26,000.
/// A code on the request wins over the company default: S2 for C-1 too (IGST 1,26,000).
/// Rows: AST-116, TAX-184.
#[test]
fn assets_sale_output_gst_inter_state_and_request_code() {
    let mut k = company(Some(class_g18()));
    let doc = bought_and_sold(&mut k, "C-2", "700000", None);
    assert_eq!(lines(&doc), want(&[("180300", "826000"), ("382700", "-126000"), ("140710", "-600000"), ("973600", "-100000")]));
    assert_eq!(items(&doc), vec![(s("S2"), s("OUT-IGST"), dec("-700000"), dec("-126000"))]);
    assert_eq!(doc.tax_data.and_then(|x| x.place_of_supply).as_deref(), Some("29"));

    let mut k = company(Some(class_g18()));
    let t = sale_tax::SaleTax { code: Some(s("S2")), ..Default::default() };
    let doc = bought_and_sold(&mut k, "C-1", "700000", Some(t));
    assert_eq!(items(&doc), vec![(s("S2"), s("OUT-IGST"), dec("-700000"), dec("-126000"))]);
}

/// Without a company default and without tax on the request the sale posts as before (no
/// tax, no tax items); typed tax lines also keep the earlier behaviour under a default.
/// Request tax on a sale without customer, together with typed lines or with an input
/// code is refused, and nothing is posted.
/// Rows: AST-116.
#[test]
fn assets_sale_output_gst_unchanged_and_refusals() {
    let mut k = company(None);
    let doc = bought_and_sold(&mut k, "C-1", "700000", None);
    assert_eq!(lines(&doc), want(&[("180300", "700000"), ("140710", "-600000"), ("973600", "-100000")]));
    assert!(doc.tax_items.is_empty() && doc.tax_data.is_none());

    let mut k = company(Some(class_g18()));
    ok(&mut k, acq("A1", d(2026, 8, 15), "600000"));
    let mut r = ax::sale("A1", d(2026, 8, 20), "700000");
    if let Proceeds::Customer { tax, .. } = &mut r.proceeds {
        *tax = vec![TaxLine { account: s("382700"), amount: dec("126000"), deductible: true }];
    }
    let mut typed_and_code = r.clone();
    let doc = ok(&mut k, AssetRequest::Retirement(r));
    assert_eq!(lines(&doc), want(&[("180300", "826000"), ("382700", "-126000"), ("140710", "-600000"), ("973600", "-100000")]));
    assert!(doc.tax_items.is_empty());

    let mut k = company(Some(class_g18()));
    ok(&mut k, acq("A1", d(2026, 8, 15), "600000"));
    typed_and_code.output_tax = Some(class_g18());
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Retirement(typed_and_code))), AssetError::Other(_)));
    let mut r = ax::sale("A1", d(2026, 8, 20), "0");
    r.proceeds = Proceeds::Clearing(dec("700000"));
    r.output_tax = Some(class_g18());
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Retirement(r))), AssetError::Other(_)));
    let mut r = ax::sale("A1", d(2026, 8, 20), "700000");
    r.output_tax = Some(sale_tax::SaleTax { code: Some(s("P1")), ..Default::default() });
    assert!(matches!(refuse(&mut k, AssetRequest::Retirement(r)), Rejection::Tax(TaxRefusal::CodeNotAllowed { .. })));
    let _ = tax::tax_code(&k.config, "S1").expect("code S1");
}
