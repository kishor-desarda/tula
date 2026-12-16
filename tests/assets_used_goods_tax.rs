//! Output tax on the sale of used capital goods through the tax module (the asset spec AST-117,
//! decisions 21 and 22; follows AST-058 and AST-116): with `SaleTax::used_goods` the tax
//! code (given or determined) decides heads and accounts, and the tax payable is the higher of
//! the tax on the sale value by the code and the input tax credit taken reduced by the
//! configured rule (`AssetConfig::used_goods_rule`). A higher reduced credit is shared over
//! the code's components by rate, on the sale value as base, so the return shows it; reversal
//! nets the return to zero. The asset sample company configures the Indian sample rule: 5
//! percentage points per quarter or part since the invoice (CGST Act s.18(6), CGST Rules
//! 40(2) and 44(6)); the last test configures another rule.
//!
//! Company: the asset sample company, registered in Maharashtra (business place "MH", state
//! 27). Codes: S1 output CGST 9 + SGST 9 (intra-state), S2 output IGST 18 (inter-state),
//! S0 output IGST 0, P1 input CGST 9 + SGST 9. Determination for item tax class G18: intra ->
//! S1, inter -> S2. Customers: C-1 in Maharashtra (27), C-2 in Karnataka (29).
//!
//! Machine A1 bought 15 Aug 2026 for 6,00,000 with input tax 1,08,000 (18 %) on 231520; the
//! input-tax line carries the asset, so the credit taken is traced. Sold 20 Aug 2026 (before
//! its first depreciation): under the sample rule 15 Aug to 20 Aug is 1 quarter or part, so the
//! credit is reduced by 5 %: 1,08,000 x 95 % = 1,02,600.

mod assets_support;
use assets_support::*;
use ledger_kernel::tax::*;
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
    t.codes.insert(s("S0"), code("Output IGST 0", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "0")]));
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

fn g18_used_goods() -> sale_tax::SaleTax {
    sale_tax::SaleTax { class: Some(s("G18")), hsn: Some(s("8439")), used_goods: true, ..Default::default() }
}

/// A1 bought 15 Aug 2026 for 6,00,000 with traced input tax 1,08,000.
fn bought(k: &mut Kernel) {
    let mut a = ax::acquisition("A1", d(2026, 8, 15), "600000");
    a.tax = vec![TaxLine { account: s("231520"), amount: dec("108000"), deductible: true }];
    let doc = ok(k, AssetRequest::Acquisition(a));
    assert!(doc.lines.iter().any(|l| l.account == "231520" && l.local == dec("108000") && l.asset.as_deref() == Some("A1")));
}

/// Sale of A1 on 20 Aug 2026 to `partner` for `amount`.
fn sale(partner: &str, amount: &str, tax: Option<sale_tax::SaleTax>) -> Retirement {
    let mut r = ax::sale("A1", d(2026, 8, 20), amount);
    if let Proceeds::Customer { partner: p, .. } = &mut r.proceeds {
        *p = s(partner);
    }
    r.output_tax = tax;
    r
}

/// (code, key, base, tax) of the document's tax items, company currency.
fn items(doc: &Document) -> Vec<(String, String, Decimal, Decimal)> {
    doc.tax_items.iter().map(|t| (t.code.clone(), t.key.clone(), t.base_local, t.tax_local)).collect()
}

fn ret(k: &Kernel) -> tax_gst::ReturnReport {
    let sel = ReturnSelection { registrations: vec![], from: None, to: d(2026, 8, 31), include_reported: true, period: s("2026-08") };
    tax_gst::return_report(&k.config, &k.state, &sel)
}

/// Intra-state (C-1) for 4,00,000 with the rule on the request, code determined S1.
/// Tax on value: CGST 9 % = 36,000 + SGST 9 % = 36,000 = 72,000 < reduced credit 1,02,600,
/// so 1,02,600 is payable, shared by rate 9 : 9: CGST 51,300, SGST 51,300 (remainder 0 on
/// SGST). Customer 4,00,000 + 1,02,600 = 5,02,600. Cost 6,00,000 leaves; loss 6,00,000 -
/// 4,00,000 = 2,00,000 on 841200 (net value, no tax in it).
/// Check: 5,02,600 - 51,300 - 51,300 - 6,00,000 + 2,00,000 = 0. Tax items on base -4,00,000 each; the return shows 1,02,600.
/// Reversal on 25 Aug mirrors every line and item; the return nets to zero.
/// Rows: AST-117.
#[test]
fn assets_used_goods_tax_module_intra_state_reduced_credit_and_reversal() {
    let mut k = company(None);
    bought(&mut k);
    let c = gst::used_goods_tax(&k.config, &k.state, &[(s("A1"), dec("600000"))], d(2026, 8, 20), dec("400000"), dec("18")).unwrap();
    assert_eq!((c.on_value, c.credit_taken, c.credit_reduced, c.payable), (dec("72000"), dec("108000"), dec("102600"), dec("102600")));

    let doc = ok(&mut k, AssetRequest::Retirement(sale("C-1", "400000", Some(g18_used_goods()))));
    assert_eq!(lines(&doc), want(&[("180300", "502600"), ("380900", "-51300"), ("381800", "-51300"), ("140710", "-600000"), ("841200", "200000")]));
    assert_eq!(items(&doc), vec![(s("S1"), s("OUT-CGST"), dec("-400000"), dec("-51300")), (s("S1"), s("OUT-SGST"), dec("-400000"), dec("-51300"))]);
    assert!(doc.tax_items.iter().all(|t| t.hsn.as_deref() == Some("8439") && t.head.is_some()));
    let data = doc.tax_data.clone().expect("tax data");
    assert_eq!(data.place_of_supply.as_deref(), Some("27"));
    let loss: Decimal = values(&doc).iter().filter(|v| v.kind == Kind::GainLoss && v.area == "01").map(|v| v.amount).sum();
    assert_eq!(loss, dec("-200000"));
    let r = ret(&k);
    assert_eq!(r.rows.iter().map(|x| x.tax).sum::<Decimal>(), dec("-102600"));
    assert_eq!(r.rows.iter().filter(|x| x.key == "OUT-CGST").map(|x| x.base).sum::<Decimal>(), dec("-400000"));
    assert_eq!(r.rows.iter().filter(|x| x.key == "OUT-SGST").map(|x| x.tax).sum::<Decimal>(), dec("-51300"));

    let rev = reverse(&mut k, &doc.number, d(2026, 8, 25)).expect("reversal");
    assert_eq!(lines(&rev), want(&[("180300", "-502600"), ("380900", "51300"), ("381800", "51300"), ("140710", "600000"), ("841200", "-200000")]));
    assert_eq!(items(&rev), vec![(s("S1"), s("OUT-CGST"), dec("400000"), dec("51300")), (s("S1"), s("OUT-SGST"), dec("400000"), dec("51300"))]);
    let r = ret(&k);
    assert_eq!(r.rows.iter().map(|x| x.tax).sum::<Decimal>(), Decimal::ZERO);
    assert_eq!(reg(&k, "A1", "01").cost, dec("600000"));
}

/// Inter-state (C-2) for 7,00,000 with the rule from the company default, code determined S2.
/// Tax on value IGST 18 % = 1,26,000 > reduced credit 1,02,600, so the code's tax stands:
/// customer 8,26,000, IGST 1,26,000 on base 7,00,000; gain 7,00,000 - 6,00,000 = 1,00,000.
/// Rows: AST-117.
#[test]
fn assets_used_goods_tax_module_inter_state_value_wins() {
    let mut k = company(Some(g18_used_goods()));
    bought(&mut k);
    let doc = ok(&mut k, AssetRequest::Retirement(sale("C-2", "700000", None)));
    assert_eq!(lines(&doc), want(&[("180300", "826000"), ("382700", "-126000"), ("140710", "-600000"), ("973600", "-100000")]));
    assert_eq!(items(&doc), vec![(s("S2"), s("OUT-IGST"), dec("-700000"), dec("-126000"))]);
    assert_eq!(doc.tax_data.and_then(|x| x.place_of_supply).as_deref(), Some("29"));
    let r = ret(&k);
    assert_eq!(r.rows.iter().map(|x| x.tax).sum::<Decimal>(), dec("-126000"));
}

/// `used_goods_gst {account, rate}` posts exactly as before: 1,02,600 (higher than 18 % of
/// 4,00,000 = 72,000) on 237500 without tax items; customer 5,02,600, loss 2,00,000.
/// Together with `output_tax` it is still refused. A code without a rate (S0, IGST 0 %) cannot
/// carry a higher reduced credit: refused, nothing posted.
/// Rows: AST-117, AST-058.
#[test]
fn assets_used_goods_tax_module_refusals_and_old_path() {
    let mut k = company(None);
    bought(&mut k);
    let mut both = sale("C-1", "400000", Some(g18_used_goods()));
    both.used_goods_gst = Some(gst::UsedGoodsGst { account: s("237500"), rate: dec("18") });
    assert!(matches!(asset_err(refuse(&mut k, AssetRequest::Retirement(both))), AssetError::Other(_)));
    let zero = sale_tax::SaleTax { code: Some(s("S0")), used_goods: true, ..Default::default() };
    assert!(matches!(refuse(&mut k, AssetRequest::Retirement(sale("C-2", "400000", Some(zero)))), Rejection::Tax(TaxRefusal::Unsupported(_))));

    let mut old = sale("C-1", "400000", None);
    old.used_goods_gst = Some(gst::UsedGoodsGst { account: s("237500"), rate: dec("18") });
    let doc = ok(&mut k, AssetRequest::Retirement(old));
    assert_eq!(lines(&doc), want(&[("180300", "502600"), ("237500", "-102600"), ("140710", "-600000"), ("841200", "200000")]));
    assert!(doc.tax_items.is_empty() && doc.tax_data.is_none());
}

/// The reduction is configuration. A rule of 10 points per whole year (a part year does not
/// count): 15 Aug 2026 to 14 Aug 2027 is 0 years, to 15 Aug 2027 1, to 20 Aug 2028 2; with
/// part years counting, 15 Aug to 20 Aug 2026 is 1. Under that rule A1 sold 20 Aug 2026 to
/// C-1 for 4,00,000: 0 whole years, so the full credit 1,08,000 beats 72,000 on value and is
/// shared 9 : 9: CGST 54,000, SGST 54,000; customer 5,08,000; loss 2,00,000.
/// Check: 5,08,000 - 54,000 - 54,000 - 6,00,000 + 2,00,000 = 0.
/// With the sample rule 1,02,600 as above; with no rule configured the kernel refuses.
/// Rows: AST-117, AST-058.
#[test]
fn assets_used_goods_rule_is_configuration() {
    let yearly = gst::UsedGoodsRule { reduction_pct: dec("10"), period_months: 12, part_counts: false };
    assert_eq!(gst::periods(d(2026, 8, 15), d(2027, 8, 14), &yearly), 0);
    assert_eq!(gst::periods(d(2026, 8, 15), d(2027, 8, 15), &yearly), 1);
    assert_eq!(gst::periods(d(2026, 8, 15), d(2028, 8, 20), &yearly), 2);
    let yearly_part = gst::UsedGoodsRule { part_counts: true, ..yearly.clone() };
    assert_eq!(gst::periods(d(2026, 8, 15), d(2026, 8, 20), &yearly_part), 1);
    let sample_rule = gst::UsedGoodsRule { reduction_pct: dec("5"), period_months: 3, part_counts: true };
    assert_eq!(ax::config().assets.used_goods_rule, Some(sample_rule.clone()));

    let mut k = company(None);
    k.config.assets.used_goods_rule = Some(yearly);
    bought(&mut k);
    let doc = ok(&mut k, AssetRequest::Retirement(sale("C-1", "400000", Some(g18_used_goods()))));
    assert_eq!(lines(&doc), want(&[("180300", "508000"), ("380900", "-54000"), ("381800", "-54000"), ("140710", "-600000"), ("841200", "200000")]));
    assert_eq!(items(&doc), vec![(s("S1"), s("OUT-CGST"), dec("-400000"), dec("-54000")), (s("S1"), s("OUT-SGST"), dec("-400000"), dec("-54000"))]);

    // The sample rule (5 points per quarter or part) gives 1,02,600 as above.
    let mut k = company(None);
    k.config.assets.used_goods_rule = Some(sample_rule);
    bought(&mut k);
    let c = gst::used_goods_tax(&k.config, &k.state, &[(s("A1"), dec("600000"))], d(2026, 8, 20), dec("400000"), dec("18")).unwrap();
    assert_eq!((c.credit_taken, c.credit_reduced), (dec("108000"), dec("102600")));
    // With no rule configured the kernel has no default: the computation and the sale are
    // refused.
    k.config.assets.used_goods_rule = None;
    assert!(matches!(
        gst::used_goods_tax(&k.config, &k.state, &[(s("A1"), dec("600000"))], d(2026, 8, 20), dec("400000"), dec("18")),
        Err(Rejection::Asset(AssetError::Other(_)))
    ));
    assert!(k.execute(&Request::Asset(AssetRequest::Retirement(sale("C-1", "400000", Some(g18_used_goods()))))).is_err());
}
