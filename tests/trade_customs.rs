//! Trade T1/T2: bills of entry (valuation, duties, import IGST, warehousing and
//! ex-bond clearance, charges, scrip) and licences (duty foregone, export obligation,
//! contingent liability, redemption, default) (the trade spec).

mod tax_common;
mod trade_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::GstDocKind;
use ledger_kernel::trade::report::*;
use ledger_kernel::trade::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;
use trade_common::*;

const JUN2: Date = Date::new(2026, 6, 2);
const JUL1: Date = Date::new(2026, 7, 1);
const SEP30: Date = Date::new(2026, 9, 30);
const DEC1: Date = Date::new(2026, 12, 1);

fn sorted(mut v: Vec<(String, Decimal)>) -> Vec<(String, Decimal)> {
    v.sort();
    v
}

#[test]
fn trd_002_boe_valuation_duties_and_import_igst() {
    let mut k = trade_kernel();
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-1001", JUL1, vec![boe_item()]))));
    // CIF 10,000 + 20 % freight + 1.125 % insurance = 12,112.50 USD at 84 = 10,17,450.
    // Basic duty 10 % = 1,01,745; surcharge 10 % of it = 10,175; IGST 18 % of 11,29,370
    // = 2,03,287 (whole rupees); payable 3,15,207.
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "203287"), ("694900", "111920"), ("426010", "-315207")])));
    let Some(TradeRecord::BillOfEntry(b)) = doc.trade.as_deref() else { panic!("no record") };
    let i = &b.items[0];
    assert_eq!((i.cif, i.value, i.bcd, i.sws, i.igst), (dec("12112.50"), dec("1017450"), dec("101745"), dec("10175"), dec("203287")));
    assert_eq!((b.duty, b.igst, b.payable), (dec("111920"), dec("203287"), dec("315207")));
    assert_eq!(doc.tax_data.as_ref().and_then(|t| t.doc_kind), Some(GstDocKind::BillOfEntry));
    assert_eq!(doc.reference.as_deref(), Some("BE-1001"));
    // Landed cost: value plus cost duties.
    let rows = landed_cost(&k.state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].landed, dec("1129370"));
    // The same bill number twice is refused.
    let e = refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-1001", JUL1, vec![boe_item()]))));
    assert!(trade_err(e).contains("already posted"));
}

#[test]
fn trd_006_charges_other_duty_and_typed_freight() {
    let mut k = trade_kernel();
    let mut it = boe_item();
    it.freight = Some(dec("500"));
    it.insurance = Some(dec("100"));
    it.other = vec![OtherDuty { name: s("Anti-dumping"), pct: None, amount: Some(dec("2500")) }];
    let mut b = boe("BE-1002", JUL1, vec![it]);
    b.charges = vec![Charge { account: s("824000"), amount: dec("1200"), text: Some(s("Demurrage")) }];
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(b)));
    // CIF 10,600 x 84 = 8,90,400; duty 89,040; surcharge 8,904; other 2,500;
    // IGST 18 % of 9,90,844 = 1,78,352 (1,78,351.92 to the rupee).
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "178352"), ("694900", "100444"), ("824000", "1200"), ("426010", "-279996")])));
}

#[test]
fn trd_011_warehousing_and_ex_bond_with_interest() {
    let mut k = trade_kernel();
    let mut w = boe("BE-W1", JUN2, vec![boe_item()]);
    w.kind = BoeKind::Warehousing;
    let wd = ok(&mut k, &treq(TradeRequest::BillOfEntry(w)));
    assert!(wd.lines.is_empty(), "warehousing pays nothing");
    // Cleared 120 days later: 30 days beyond the free period at 15 % on 3,15,207 = 3,886.
    let mut x = boe("BE-X1", SEP30, vec![boe_item()]);
    x.kind = BoeKind::ExBond { warehousing: s("BE-W1") };
    let xd = ok(&mut k, &treq(TradeRequest::BillOfEntry(x.clone())));
    assert_eq!(sorted(local_lines(&xd)), sorted(ll(&[("235500", "203287"), ("694900", "111920"), ("823200", "3886"), ("426010", "-319093")])));
    // Cleared once only, and the warehousing bill can no longer be reversed.
    let mut again = x;
    again.number = s("BE-X2");
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BillOfEntry(again)))).contains("already cleared"));
    assert!(matches!(refuse(&mut k, &ledger_kernel::sample::reverse(SEP30, &wd.number)), Rejection::ReversalBlocked { .. }));
    // Reversing the ex-bond bill frees the warehousing bill again.
    ok(&mut k, &ledger_kernel::sample::reverse(SEP30, &xd.number));
    ok(&mut k, &ledger_kernel::sample::reverse(SEP30, &wd.number));
}

fn with_licence(k: &mut Kernel) {
    k.config.trade.licences.insert(
        s("AA-1"),
        Licence {
            scheme: Scheme::AdvanceAuthorisation,
            issued: JUN2,
            import_limit: Some(dec("1500000")),
            obligation: Some(dec("2000000")),
            ..Default::default()
        },
    );
}

#[test]
fn trd_031_licence_import_obligation_contingent_and_default() {
    let mut k = trade_kernel();
    with_licence(&mut k);
    let mut it = boe_item();
    it.licence = Some(s("AA-1"));
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-L1", JUN2, vec![it.clone()]))));
    assert!(doc.lines.is_empty(), "all duty foregone");
    // A second import would pass the entitlement of 15,00,000.
    let e = refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-L2", JUN2, vec![it]))));
    assert!(trade_err(e).contains("entitlement"));
    // Exports under the licence: FOB 12,000 USD at 84 = 10,08,000.
    let inv = export_invoice(&mut k, JUL1, "12000");
    let mut s1 = sb("SB-L1", JUL1, vec![partner_item(&inv, "180300")], "12000");
    s1.licence = Some(s("AA-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    let st = licence_status(&k.config, &k.state, "AA-1", JUL1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.imports, st.duty_saved, st.fulfilled, st.remaining), (dec("1017450"), dec("315207"), dec("1008000"), dec("992000")));
    // Contingent liability: duty saved x unfulfilled share = 3,15,207 x 49.6 %.
    assert_eq!(st.contingent, dec("156342.67"));
    assert!(!st.overdue);
    // Not redeemable while the obligation is open.
    let red = LicenceRedeem { doc_type: s("CU"), date: DEC1, licence: s("AA-1"), reference: s("EODC-1") };
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::LicenceRedeem(red)))).contains("not yet fulfilled"));
    // Default: duty 55,512 and IGST 1,00,830 on the unfulfilled 49.6 %, interest at 15 %
    // for 182 days on 1,56,342 = 11,694.
    let def = LicenceDefault {
        doc_type: s("CU"),
        date: DEC1,
        licence: s("AA-1"),
        duty_account: s("694900"),
        payable_account: s("426010"),
        payable_partner: None,
    };
    let dd = ok(&mut k, &treq(TradeRequest::LicenceDefault(def.clone())));
    assert_eq!(sorted(local_lines(&dd)), sorted(ll(&[("235500", "100830"), ("694900", "55512"), ("823200", "11694"), ("426010", "-168036")])));
    let st = licence_status(&k.config, &k.state, "AA-1", DEC1).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(st.defaulted && st.closed && st.contingent.is_zero());
    // Closed: no second default, no further imports, the bill of entry stays.
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::LicenceDefault(def)))).contains("closed"));
    assert!(matches!(refuse(&mut k, &ledger_kernel::sample::reverse(DEC1, &doc.number)), Rejection::ReversalBlocked { .. }));
}

#[test]
fn trd_035_licence_redeemed_when_obligation_met() {
    let mut k = trade_kernel();
    with_licence(&mut k);
    let mut it = boe_item();
    it.licence = Some(s("AA-1"));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-L1", JUN2, vec![it]))));
    let inv = export_invoice(&mut k, JUL1, "25000");
    let mut s1 = sb("SB-L2", JUL1, vec![partner_item(&inv, "180300")], "25000");
    s1.licence = Some(s("AA-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    let red = LicenceRedeem { doc_type: s("CU"), date: DEC1, licence: s("AA-1"), reference: s("EODC-1") };
    let d = ok(&mut k, &treq(TradeRequest::LicenceRedeem(red.clone())));
    assert!(d.lines.is_empty());
    let all = licences(&k.config, &k.state, DEC1).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(all[0].redeemed && all[0].remaining.is_zero() && all[0].contingent.is_zero());
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::LicenceRedeem(red)))).contains("closed"));
}

#[test]
fn trd_026_scrip_pays_duty() {
    let mut k = trade_kernel();
    ok(&mut k, &jr("JE", JUL1, "INR", &[("205600", None, "50000", None), ("882400", None, "-50000", None)]));
    let mut b = boe("BE-S1", JUL1, vec![boe_item()]);
    b.scrip = dec("50000");
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(b.clone())));
    // Each line is translated into group currency on its own; the scrip line splits the
    // credit, so a group-only rounding line (company currency zero) may close the document.
    let (rounding, rest): (Vec<_>, Vec<_>) = doc.lines.iter().partition(|l| l.role == LineRole::Rounding);
    assert!(rounding.iter().all(|l| l.local.is_zero() && l.account == "337200"));
    let rest: Vec<(String, Decimal)> = rest.iter().map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(sorted(rest), sorted(ll(&[("235500", "203287"), ("694900", "111920"), ("426010", "-265207"), ("205600", "-50000")])));
    let Some(TradeRecord::BillOfEntry(r)) = doc.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.scrip, r.payable), (dec("50000"), dec("265207")));
    // No scrip left for another bill.
    b.number = s("BE-S2");
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BillOfEntry(b)))).contains("scrip balance"));
}

/// Compensation cess on import: input cess 15 %, whole rupees, own input account.
fn with_cess(k: &mut Kernel) {
    k.config.accounts.insert(s("175600"), Account::new("Input cess", AccountKind::Gl, false));
    k.config
        .tax
        .accounts
        .insert(s("175600"), ledger_kernel::tax::AccountTax { category: ledger_kernel::tax::TaxCategory::InputTax, code_optional: false });
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("175600"),
        credit_account: None,
        modifier: Some(s("IN-CESS")),
    });
    k.config.tax.codes.insert(
        s("IC"),
        code(
            "Import compensation cess 15",
            ledger_kernel::tax::TaxKind::Input,
            vec![ledger_kernel::tax::TaxComponent { unit: Some(Decimal::ONE), ..comp("IN-CESS", "CESS", "15") }],
        ),
    );
}

#[test]
fn trd_006_compensation_cess_and_landed_cost() {
    let mut k = trade_kernel();
    with_cess(&mut k);
    let mut it = boe_item();
    it.cess_code = Some(s("IC"));
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-C1", JUL1, vec![it]))));
    // Cess on the same base as IGST (value + customs duties) 11,29,370 x 15 % = 1,69,405.50,
    // to the rupee 1,69,406; payable 3,15,207 + 1,69,406 = 4,84,613.
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "203287"), ("175600", "169406"), ("694900", "111920"), ("426010", "-484613")])));
    // Both creditable taxes are tax items of the bill of entry on the same base.
    let mut items: Vec<(String, Decimal, Decimal)> = doc.tax_items.iter().map(|t| (t.code.clone(), t.base_local, t.tax_local)).collect();
    items.sort();
    assert_eq!(items, vec![(s("IC"), dec("1129370"), dec("169406")), (s("IG"), dec("1129370"), dec("203287"))]);
    // Landed cost leaves the creditable taxes out.
    let rows = landed_cost(&k.state);
    assert_eq!((rows[0].igst, rows[0].cess, rows[0].landed, rows[0].not_paid), (dec("203287"), dec("169406"), dec("1129370"), false));
}

#[test]
fn trd_009_duty_to_material_by_stock_coverage() {
    let mut k = trade_kernel();
    // 10 plates received at 5,000; 4 already issued when the duty is assessed.
    ok(&mut k, &ledger_kernel::sample::receipt(JUN2, "PO1", "M-100", "P1", "10", "5000", "INR"));
    ok(&mut k, &ledger_kernel::sample::issue(JUN2, "M-100", "P1", "4"));
    let mut it = boe_item();
    it.fob = dec("1000");
    it.freight = Some(Decimal::ZERO);
    it.insurance = Some(Decimal::ZERO);
    it.igst_code = None;
    it.target = DutyTarget::Material { material: s("M-100"), plant: s("P1"), quantity: dec("10") };
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-M1", JUL1, vec![it]))));
    // Value 1,000 x 84 = 84,000; duty 8,400 + surcharge 840 = 9,240: 6/10 = 5,544 to stock,
    // 3,696 for the consumed part to price differences.
    assert_eq!(local_lines(&doc), ll(&[("441400", "5544"), ("333300", "3696"), ("426010", "-9240")]));
    assert_eq!(k.state.stock_of("M-100", "P1").quantity, dec("6"));
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("35544"));
    // A quantity of zero is refused.
    let mut bad = boe_item();
    bad.target = DutyTarget::Material { material: s("M-100"), plant: s("P1"), quantity: Decimal::ZERO };
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-M2", JUL1, vec![bad])))), Rejection::NotPositive(_)));
}

#[test]
fn trd_008_011_duty_clears_planned_customs_and_goes_to_cost_centre() {
    let mut k = trade_kernel();
    k.config.accounts.insert(s("219500"), Account::new("Customs clearing (planned at receipt)", AccountKind::Gl, false));
    // Planned customs credited at receipt (stand-in for the receipt's delivery cost, MAT-015).
    ok(&mut k, &jr("JE", JUN2, "INR", &[("694900", None, "111920", None), ("219500", None, "-111920", None)]));
    let mut a = boe_item();
    a.target = DutyTarget::Account { account: s("219500"), cost_center: None };
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-P1", JUL1, vec![a]))));
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "203287"), ("219500", "111920"), ("426010", "-315207")])));
    assert_eq!(balance(&k, "219500"), Decimal::ZERO);
    // Spares imported for a cost centre: duty 8,400 + 840 on value 84,000 to the expense.
    let mut e = boe_item();
    e.fob = dec("1000");
    e.freight = Some(Decimal::ZERO);
    e.insurance = Some(Decimal::ZERO);
    e.igst_code = None;
    e.target = DutyTarget::Account { account: s("510900"), cost_center: Some(s("CC-100")) };
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-P2", JUL1, vec![e]))));
    assert_eq!(local_lines(&doc), ll(&[("510900", "9240"), ("426010", "-9240")]));
    assert_eq!(doc.lines[0].cost_center.as_deref(), Some("CC-100"));
}

#[test]
fn trd_023_reversal_removes_the_bill_of_entry() {
    let mut k = trade_kernel();
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-R1", JUL1, vec![boe_item()]))));
    let rev = ok(&mut k, &ledger_kernel::sample::reverse(JUL1, &doc.number));
    // Every line and tax item mirrored; the register and landed cost forget the bill.
    for acc in ["235500", "694900", "426010"] {
        assert_eq!(balance(&k, acc), Decimal::ZERO, "{acc}");
    }
    assert_eq!(rev.tax_items.iter().map(|t| t.tax_local).sum::<Decimal>(), dec("-203287"));
    assert!(landed_cost(&k.state).is_empty());
    assert!(register(&k.state).boes.is_empty());
    // The number is free again.
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-R1", JUL1, vec![boe_item()]))));
}

#[test]
fn trd_074_customs_rate_type() {
    let mut k = trade_kernel();
    k.config.rates.push(Rate {
        rate_type: s("CUS"),
        from: s("USD"),
        to: s("INR"),
        valid_from: Date::new(2026, 6, 1),
        rate: dec("84.50"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Default::default(),
    });
    k.config.trade.customs_rate_type = Some(s("CUS"));
    let mut it = boe_item();
    it.freight = Some(Decimal::ZERO);
    it.insurance = Some(Decimal::ZERO);
    let mut b = boe("BE-T1", JUL1, vec![it]);
    b.rate = None;
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(b)));
    // 10,000 USD at the notified 84.50 (the ledger rate is 83): value 8,45,000; duty 84,500;
    // surcharge 8,450; IGST 18 % of 9,37,950 = 1,68,831; payable 2,61,781.
    let Some(TradeRecord::BillOfEntry(r)) = doc.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.rate, r.items[0].value), (dec("84.50"), dec("845000")));
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "168831"), ("694900", "92950"), ("426010", "-261781")])));
    // A non-positive typed rate is refused.
    let mut it = boe_item();
    it.description = s("x");
    let mut b = boe("BE-T2", JUL1, vec![it]);
    b.rate = Some(Decimal::ZERO);
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(b))), Rejection::NotPositive(_)));
}

#[test]
fn trd_034_capital_goods_obligation_and_block() {
    let mut k = trade_kernel();
    k.config.trade.licences.insert(s("EPCG-1"), Licence { scheme: Scheme::CapitalGoods, issued: JUN2, ..Default::default() });
    let mut it = boe_item();
    it.licence = Some(s("EPCG-1"));
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-E1", JUN2, vec![it]))));
    assert!(doc.lines.is_empty(), "duty foregone");
    // Duty saved 1,01,745 + 10,175 + 2,03,287 = 3,15,207; obligation 6 x = 18,91,242 within
    // 6 years; first block 50 % = 9,45,621 within 4 years.
    let inv = export_invoice(&mut k, JUL1, "11000");
    let mut s1 = sb("SB-E1", JUL1, vec![partner_item(&inv, "180300")], "11000");
    s1.licence = Some(s("EPCG-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    let st = licence_status(&k.config, &k.state, "EPCG-1", DEC1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.duty_saved, st.obligation, st.fulfilled, st.remaining), (dec("315207"), dec("1891242"), dec("924000"), dec("967242")));
    assert_eq!(st.deadline, Date::new(2032, 6, 2));
    assert_eq!(st.block, Some((Date::new(2030, 6, 2), dec("945621"), dec("924000"), false)));
    // Contingent liability: 3,15,207 x 9,67,242 / 18,91,242 = 1,61,207.
    assert_eq!(st.contingent, dec("161207"));
    assert!(!st.overdue);
    // After the block date with the block not met the licence is overdue.
    let late = licence_status(&k.config, &k.state, "EPCG-1", Date::new(2030, 6, 3)).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(late.overdue);
    // A further export of 300 USD (25,200) meets the block.
    let inv2 = export_invoice(&mut k, JUL1, "300");
    let mut s2 = sb("SB-E2", JUL1, vec![partner_item(&inv2, "180300")], "300");
    s2.licence = Some(s("EPCG-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s2)));
    let st = licence_status(&k.config, &k.state, "EPCG-1", Date::new(2030, 6, 3)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(st.block, Some((Date::new(2030, 6, 2), dec("945621"), dec("949200"), true)));
    assert!(!st.overdue);
    assert_eq!(st.contingent, dec("157007"));
}

#[test]
fn trd_020_import_payment_tracking() {
    let mut k = trade_kernel();
    let inv = ok(&mut k, &jr("PI", JUL1, "USD", &[("220900", Some("V-1"), "-10000", None), ("694900", None, "10000", None)]));
    let mut b = boe("BE-I1", JUL1, vec![boe_item()]);
    b.supplier_item = Some(partner_item(&inv, "220900"));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(b)));
    let rows = import_payments(&k.config, &k.state, Date::new(2026, 10, 1));
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].due, rows[0].status, rows[0].open), (Some(Date::new(2027, 1, 1)), Realisation::Outstanding, dec("-10000")));
    assert_eq!(import_payments(&k.config, &k.state, Date::new(2027, 1, 2))[0].status, Realisation::Overdue);
    // Paid on 30 September: settled in time.
    ok(&mut k, &Request::Clearing(clearing(SEP30, "USD", "220900", "V-1", vec![partner_item(&inv, "220900")], "10000", ClearingMode::Full)));
    let rows = import_payments(&k.config, &k.state, Date::new(2027, 1, 2));
    assert_eq!((rows[0].status, rows[0].realised_on), (Realisation::Realised, Some(SEP30)));
}

#[test]
fn trd_075_audit_detects_a_bill_that_disagrees_with_its_lines() {
    let mut k = trade_kernel();
    let d = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-A1", JUL1, vec![boe_item()]))));
    let Some(doc) = k.state.documents.get_mut(&d.number) else { panic!("no document") };
    if let Some(TradeRecord::BillOfEntry(r)) = doc.trade.as_deref_mut() {
        r.payable += Decimal::ONE;
    }
    // The document hash already gives the change away; the trade check names the record.
    assert!(ledger_kernel::check::audit(&k.config, &k.state).is_err());
    let e = ledger_kernel::trade::audit(&k.config, &k.state).err().unwrap_or_default();
    assert!(e.contains("payable and scrip"), "{e}");
}

fn final_of(bill: &str, date: Date, bcd: &str) -> BoeFinal {
    BoeFinal {
        doc_type: s("CU"),
        date,
        bill: s(bill),
        items: vec![BoeItem { bcd_pct: dec(bcd), ..boe_item() }],
        rate: None,
        payable_account: s("426010"),
        payable_partner: None,
        refund_account: s("155400"),
        business_place: None,
    }
}

/// TRD-016: provisional assessment at basic duty 10 % (the worked example: duty 1,11,920, IGST
/// 2,03,287), finally assessed:
/// * at 7.5 %: basic duty 76,309, surcharge 7,631, cost duty 83,940; IGST 18 % of 11,01,390 =
///   1,98,250. Excess paid: duty 27,980 back out of capital work in progress, IGST credit 5,037
///   less (2,03,287 reversed, 1,98,250 taken), refund receivable 33,017.
/// * at 15 % (second bill): basic duty 1,52,618, surcharge 15,262, cost duty 1,67,880; IGST 18 %
///   of 11,85,330 = 2,13,359. Short levy: duty 55,960 and IGST credit 10,072, payable 66,032.
/// * unchanged (third bill): a record without value closes the provisional assessment.
///
/// The provisional bill can no longer be reversed nor assessed again; landed cost shows the
/// final figures.
#[test]
fn trd_016_final_assessment_refund_and_short_levy() {
    let mut k = trade_kernel();
    k.config.accounts.insert(s("155400"), Account::new("Customs duty refund receivable", AccountKind::Gl, false));
    let p1 = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-2001", JUL1, vec![boe_item()]))));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-2002", JUL1, vec![boe_item()]))));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-2003", JUL1, vec![boe_item()]))));

    let f1 = ok(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2001", SEP30, "7.5"))));
    // The provisional IGST credit goes out and the final one comes in: net 5,037 less.
    assert_eq!(sorted(local_lines(&f1)), sorted(ll(&[("155400", "33017"), ("235500", "-203287"), ("235500", "198250"), ("694900", "-27980")])));
    let Some(TradeRecord::BoeFinal(r)) = f1.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.duty, r.igst, r.cess), (dec("-27980"), dec("-5037"), Decimal::ZERO));
    let i = &r.items[0];
    assert_eq!((i.value, i.bcd, i.sws, i.igst), (dec("1017450"), dec("76309"), dec("7631"), dec("198250")));
    assert_eq!(f1.reference.as_deref(), Some("BE-2001"));
    assert_eq!(f1.tax_items.iter().map(|t| t.tax_local).sum::<Decimal>(), dec("-5037"));

    let f2 = ok(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2002", SEP30, "15"))));
    assert_eq!(sorted(local_lines(&f2)), sorted(ll(&[("235500", "-203287"), ("235500", "213359"), ("426010", "-66032"), ("694900", "55960")])));

    let f3 = ok(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2003", SEP30, "10"))));
    assert!(f3.lines.is_empty());
    assert!(matches!(f3.trade.as_deref(), Some(TradeRecord::BoeFinal(BoeFinalRecord { duty, .. })) if duty.is_zero()));

    // Landed cost: value + final cost duty.
    let landed: Vec<(String, Decimal)> = landed_cost(&k.state).into_iter().map(|r| (r.bill, r.landed)).collect();
    assert_eq!(landed, vec![(s("BE-2001"), dec("1101390")), (s("BE-2002"), dec("1185330")), (s("BE-2003"), dec("1129370"))]);
    // Once finally assessed: no second final assessment, no reversal of the bill.
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2001", SEP30, "5"))))).contains("already finally assessed"));
    assert!(matches!(refuse(&mut k, &ledger_kernel::sample::reverse(SEP30, &p1.number)), Rejection::ReversalBlocked { .. }));
    // Unknown bill, wrong item count, a warehousing bill.
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-9999", SEP30, "5"))))).contains("not found"));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-2004", JUL1, vec![boe_item()]))));
    let mut two = final_of("BE-2004", SEP30, "5");
    two.items.push(boe_item());
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BoeFinal(two)))).contains("needs the 1 items"));
    let mut w = boe("BE-2005", JUL1, vec![boe_item()]);
    w.kind = BoeKind::Warehousing;
    ok(&mut k, &treq(TradeRequest::BillOfEntry(w)));
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2005", SEP30, "5"))))).contains("warehousing"));
    // Reversing the final assessment reopens the bill for it.
    ok(&mut k, &ledger_kernel::sample::reverse(SEP30, &f2.number));
    ok(&mut k, &treq(TradeRequest::BoeFinal(final_of("BE-2002", DEC1, "12.5"))));
}

/// TRD-021: advances paid abroad for imports. USD 5,000 paid to V-1 on 1 July 2026 as a down
/// payment: the goods must be imported within six months, so it is reported from 2 January
/// 2027 while still open. An advance for a machine (capital goods indicator "M") has three
/// years. Advances in rupees are not reported.
#[test]
fn trd_021_import_advance_without_bill_of_entry() {
    use ledger_kernel::items::{SpecialClass, SpecialLedger};
    let mut k = trade_kernel();
    k.config.accounts.insert(s("223600"), Account::new("Advances to vendors", AccountKind::Vendor, false));
    for ind in ["A", "M"] {
        k.config.apar.special_ledger.push(SpecialLedger {
            kind: AccountKind::Vendor,
            indicator: s(ind),
            description: String::new(),
            class: SpecialClass::DownPayment,
            accounts: [(s("220900"), s("223600"))].into_iter().collect(),
            noted: false,
            credit_relevant: false,
            targets: vec![],
            offset_account: None,
        });
    }
    k.config.trade.capital_advance_indicators.insert(s("M"));
    let advance = |k: &mut Kernel, ind: &str, cur: &str, amount: &str| {
        let mut j = journal("VPY", JUL1, cur, &[("220900", Some("V-1"), amount, None), ("111400", None, &format!("-{amount}"), None)]);
        if let Some(l) = j.lines.get_mut(0) {
            l.special = Some(s(ind));
        }
        ok(k, &Request::Journal(j))
    };
    let a = advance(&mut k, "A", "USD", "5000");
    let m = advance(&mut k, "M", "USD", "20000");
    advance(&mut k, "A", "INR", "50000");
    assert!(import_advances(&k.config, &k.state, Date::new(2027, 1, 1)).is_empty());
    let late = import_advances(&k.config, &k.state, Date::new(2027, 1, 2));
    assert_eq!(late, vec![(partner_item(&a, "223600"), Some(s("V-1")), dec("5000"), JUL1, Date::new(2027, 1, 1))]);
    let later = import_advances(&k.config, &k.state, Date::new(2029, 7, 2));
    assert_eq!(
        later.iter().map(|r| (r.0.clone(), r.4)).collect::<Vec<_>>(),
        vec![(partner_item(&a, "223600"), Date::new(2027, 1, 1)), (partner_item(&m, "223600"), Date::new(2029, 7, 1)),]
    );
}

#[test]
fn issue_228_import_payment_from_shipment_then_contract() {
    let mut k = trade_kernel();
    // Shipped 10 June 2026, bill of entry 1 July: six months from shipment, due 10 December
    // 2026 (not 1 January 2027 from the bill of entry).
    let inv = ok(&mut k, &jr("PI", JUL1, "USD", &[("220900", Some("V-1"), "-10000", None), ("694900", None, "10000", None)]));
    let mut b = boe("BE-P1", JUL1, vec![boe_item()]);
    b.supplier_item = Some(partner_item(&inv, "220900"));
    b.shipped = Some(Date::new(2026, 6, 10));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(b)));
    // Shipped 5 October 2026, supplier invoice of 10 October on net 30 days: the contract,
    // due 9 November 2026.
    let oct10 = Date::new(2026, 10, 10);
    let mut j = journal("PI", oct10, "USD", &[("220900", Some("V-1"), "-4000", None), ("694900", None, "4000", None)]);
    if let Some(l) = j.lines.get_mut(0) {
        l.terms = Some(s("N30"));
    }
    let inv2 = ok(&mut k, &Request::Journal(j));
    let mut b2 = boe("BE-P2", Date::new(2026, 10, 12), vec![boe_item()]);
    b2.supplier_item = Some(partner_item(&inv2, "220900"));
    b2.shipped = Some(Date::new(2026, 10, 5));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(b2)));
    let rows = import_payments(&k.config, &k.state, Date::new(2026, 11, 10));
    let got: Vec<(String, Option<Date>, Realisation)> = rows.iter().map(|r| (r.shipping_bill.clone(), r.due, r.status)).collect();
    assert_eq!(
        got,
        vec![(s("BE-P1"), Some(Date::new(2026, 12, 10)), Realisation::Outstanding), (s("BE-P2"), Some(Date::new(2026, 11, 9)), Realisation::Overdue)]
    );
    assert_eq!(import_payments(&k.config, &k.state, Date::new(2026, 12, 11))[0].status, Realisation::Overdue);
    // A period set by the company applies to both: three months from shipment.
    k.config.trade.import_payment_months = Some(3);
    let rows = import_payments(&k.config, &k.state, Date::new(2026, 11, 10));
    assert_eq!((rows[0].due, rows[1].due), (Some(Date::new(2026, 9, 10)), Some(Date::new(2027, 1, 5))));
}

#[test]
fn issue_228_import_advance_after_1_october_2026_follows_the_contract() {
    use ledger_kernel::items::{SpecialClass, SpecialLedger};
    let mut k = trade_kernel();
    k.config.accounts.insert(s("223600"), Account::new("Advances to vendors", AccountKind::Vendor, false));
    k.config.apar.special_ledger.push(SpecialLedger {
        kind: AccountKind::Vendor,
        indicator: s("A"),
        description: String::new(),
        class: SpecialClass::DownPayment,
        accounts: [(s("220900"), s("223600"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    let oct15 = Date::new(2026, 10, 15);
    let mut j = journal("VPY", oct15, "USD", &[("220900", Some("V-1"), "5000", None), ("111400", None, "-5000", None)]);
    if let Some(l) = j.lines.get_mut(0) {
        l.special = Some(s("A"));
    }
    let a = ok(&mut k, &Request::Journal(j));
    assert!(import_advances(&k.config, &k.state, Date::new(2030, 1, 1)).is_empty());
    k.config.trade.import_advance_months = Some(6);
    assert_eq!(
        import_advances(&k.config, &k.state, Date::new(2027, 4, 16)),
        vec![(partner_item(&a, "223600"), Some(s("V-1")), dec("5000"), oct15, Date::new(2027, 4, 15))]
    );
}

#[test]
fn issue_229_import_igst_and_cess_rounded_to_the_rupee() {
    let mut k = trade_kernel();
    with_cess(&mut k);
    // Both codes round to the paisa: IGST 11,29,370 x 18 % = 2,03,286.60 and cess x 15 % =
    // 1,69,405.50 are still rounded to the rupee on the bill of entry: 2,03,287 and 1,69,406;
    // payable 1,01,745 + 10,175 + 2,03,287 + 1,69,406 = 4,84,613.
    for c in ["IG", "IC"] {
        if let Some(code) = k.config.tax.codes.get_mut(c) {
            for comp in &mut code.components {
                comp.unit = None;
            }
        }
    }
    let mut it = boe_item();
    it.cess_code = Some(s("IC"));
    let doc = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-R1", JUL1, vec![it]))));
    assert_eq!(sorted(local_lines(&doc)), sorted(ll(&[("235500", "203287"), ("175600", "169406"), ("694900", "111920"), ("426010", "-484613")])));
    let mut items: Vec<(String, Decimal, Decimal)> = doc.tax_items.iter().map(|t| (t.code.clone(), t.base_local, t.tax_local)).collect();
    items.sort();
    assert_eq!(items, vec![(s("IC"), dec("1129370"), dec("169406")), (s("IG"), dec("1129370"), dec("203287"))]);
}

fn with_item_licence(k: &mut Kernel) {
    k.config.trade.licences.insert(
        s("AA-Q"),
        Licence {
            scheme: Scheme::AdvanceAuthorisation,
            issued: JUN2,
            obligation: Some(dec("3000000")),
            items: vec![
                LicenceItem { no: 1, description: s("Actuators"), unit: Some(s("PC")), quantity: Some(dec("10")), ..Default::default() },
                LicenceItem { no: 2, description: s("Spares"), value: Some(dec("1500000")), ..Default::default() },
            ],
            ..Default::default()
        },
    );
}

fn licence_boe(number: &str, date: Date, item: Option<u32>, qty: Option<&str>, unit: Option<&str>) -> Request {
    let mut it = boe_item();
    it.licence = Some(s("AA-Q"));
    it.licence_item = item;
    it.quantity = qty.map(dec);
    it.unit = unit.map(s);
    treq(TradeRequest::BillOfEntry(boe(number, date, vec![it])))
}

#[test]
fn issue_227_licence_items_quantity_and_value_balances() {
    let mut k = trade_kernel();
    with_item_licence(&mut k);
    // 6 actuators of value 10,17,450 against item 1 (10 PC).
    ok(&mut k, &licence_boe("BE-Q1", JUL1, Some(1), Some("6"), Some("PC")));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q2", JUL1, Some(1), Some("5"), Some("PC")))).contains("quantity entitlement"));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q3", JUL1, Some(1), None, None))).contains("state the quantity"));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q4", JUL1, None, Some("1"), None))).contains("name the item"));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q5", JUL1, Some(1), Some("1"), Some("KG")))).contains("is in PC"));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q6", JUL1, Some(3), None, None))).contains("no item 3"));
    // Item 2 is value based (15,00,000): one import of 10,17,450 fits, a second does not.
    ok(&mut k, &licence_boe("BE-Q7", JUL1, Some(2), None, None));
    assert!(trade_err(refuse(&mut k, &licence_boe("BE-Q8", JUL1, Some(2), None, None))).contains("value entitlement"));
    let st = licence_status(&k.config, &k.state, "AA-Q", JUL1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.status, st.valid_until, st.expired), (LicenceState::Active, Date::new(2027, 6, 2), false));
    let bal: Vec<_> = st.items.iter().map(|i| (i.no, i.quantity_used, i.quantity_remaining, i.value_used, i.value_remaining, i.duty_saved)).collect();
    // Duty saved per import: 1,01,745 + 10,175 + 2,03,287 = 3,15,207.
    assert_eq!(
        bal,
        vec![
            (1, dec("6"), Some(dec("4")), dec("1017450"), None, dec("315207")),
            (2, Decimal::ZERO, None, dec("1017450"), Some(dec("482550")), dec("315207"))
        ]
    );
    assert_eq!(st.duty_saved, dec("630414"));
}

#[test]
fn issue_227_licence_validity_and_status() {
    let mut k = trade_kernel();
    // Advance authorisation issued 2 November 2025: imports until 2 November 2026.
    k.config.trade.licences.insert(s("AA-V"), Licence { scheme: Scheme::AdvanceAuthorisation, issued: Date::new(2025, 11, 2), ..Default::default() });
    let imp = |n: &str, l: &str, date: Date| {
        let mut it = boe_item();
        it.licence = Some(s(l));
        treq(TradeRequest::BillOfEntry(boe(n, date, vec![it])))
    };
    ok(&mut k, &imp("BE-V1", "AA-V", Date::new(2026, 11, 2)));
    assert!(trade_err(refuse(&mut k, &imp("BE-V2", "AA-V", Date::new(2026, 11, 3)))).contains("expired"));
    // Extended by the licensing authority to 31 December 2026.
    if let Some(l) = k.config.trade.licences.get_mut("AA-V") {
        l.extended_until = Some(Date::new(2026, 12, 31));
    }
    ok(&mut k, &imp("BE-V2", "AA-V", Date::new(2026, 11, 3)));
    // Capital goods issued 1 December 2024: 24 months, imports until 1 December 2026.
    k.config.trade.licences.insert(s("EPCG-V"), Licence { scheme: Scheme::CapitalGoods, issued: Date::new(2024, 12, 1), ..Default::default() });
    ok(&mut k, &imp("BE-V3", "EPCG-V", DEC1));
    assert!(trade_err(refuse(&mut k, &imp("BE-V4", "EPCG-V", Date::new(2026, 12, 2)))).contains("expired"));
    // The validity is a setting: 36 months for capital goods.
    k.config.trade.epcg_validity_months = Some(36);
    ok(&mut k, &imp("BE-V4", "EPCG-V", Date::new(2026, 12, 2)));
    // A validity stated on the licence replaces the default.
    k.config.trade.licences.insert(
        s("AA-W"),
        Licence { scheme: Scheme::AdvanceAuthorisation, issued: JUN2, valid_until: Some(Date::new(2026, 9, 30)), ..Default::default() },
    );
    assert!(trade_err(refuse(&mut k, &imp("BE-W1", "AA-W", DEC1))).contains("expired"));
    let st = licence_status(&k.config, &k.state, "AA-W", DEC1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.valid_until, st.expired), (Date::new(2026, 9, 30), true));
    // Suspended or cancelled licences take no imports; nor does one not yet issued.
    k.config
        .trade
        .licences
        .insert(s("AA-X"), Licence { scheme: Scheme::AdvanceAuthorisation, issued: JUN2, status: LicenceState::Cancelled, ..Default::default() });
    assert!(trade_err(refuse(&mut k, &imp("BE-X1", "AA-X", JUL1))).contains("cancelled"));
    if let Some(l) = k.config.trade.licences.get_mut("AA-X") {
        l.status = LicenceState::Suspended;
    }
    assert!(trade_err(refuse(&mut k, &imp("BE-X1", "AA-X", JUL1))).contains("suspended"));
    if let Some(l) = k.config.trade.licences.get_mut("AA-X") {
        l.status = LicenceState::Active;
        l.issued = DEC1;
    }
    assert!(trade_err(refuse(&mut k, &imp("BE-X1", "AA-X", JUL1))).contains("not issued yet"));
}

/// Issue 137: amounts beyond the largest line amount are refused (overflow), never a panic,
/// and nothing is posted: FOB and freight at the decimal limit, two charges of 5 x 10^28,
/// and a basic duty rate so large that the duty cannot be computed.
#[test]
fn issue_137_trade_amounts_overflow_refused() {
    let mut k = trade_kernel();
    let before = k.state.documents.len();
    let mut it = boe_item();
    it.fob = Decimal::MAX;
    it.freight = Some(Decimal::MAX);
    it.insurance = Some(Decimal::ZERO);
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-O1", JUL1, vec![it])))), Rejection::Overflow));
    let mut b = boe("BE-O2", JUL1, vec![boe_item()]);
    b.charges = vec![Charge { account: s("824000"), amount: dec("50000000000000000000000000000"), text: None }; 2];
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(b))), Rejection::Overflow));
    let mut it = boe_item();
    it.bcd_pct = dec("1000000000000000000");
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-O3", JUL1, vec![it])))), Rejection::Overflow));
    // FOB at the limit: with deemed freight and insurance the CIF passes it.
    let mut it = boe_item();
    it.fob = dec("1000000000000000000");
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-O4", JUL1, vec![it])))), Rejection::Overflow));
    let inv = export_invoice(&mut k, JUL1, "100");
    let mut x = sb("SB-O1", JUL1, vec![partner_item(&inv, "180300")], "1000000000000000000");
    x.rate = Some(dec("84"));
    assert!(matches!(refuse(&mut k, &treq(TradeRequest::ShippingBill(x))), Rejection::Overflow));
    assert_eq!(k.state.documents.len(), before + 1, "only the export invoice was posted");
    assert!(register(&k.state).boes.is_empty());
}

/// Issue 138: goods warehoused under licence AA-1 (import limit 15,00,000) and cleared ex-bond
/// under it count once. Warehousing bill BE-W1 and ex-bond bill BE-X1 carry the same item
/// (value 10,17,450); the ex-bond is accepted, entitlement used 10,17,450, duty saved 3,15,207.
/// Export of 10,08,000 leaves 49.6 % unfulfilled; the default charges the duty of one bill:
/// duty 1,11,920 x 49.6 % = 55,512; IGST 18 % of 11,29,370 x 49.6 % = 5,60,167.52 -> 1,00,830;
/// interest 15 % on 1,56,342 for 62 days (30 Sep to 1 Dec) = 3,983.51 -> 3,984.
/// Capital goods: warehoused and cleared under EPCG-1, duty saved 3,15,207 and obligation
/// 6 x = 18,91,242 (not 6,30,414 and 37,82,484).
#[test]
fn issue_138_warehoused_and_ex_bond_bills_count_once_under_a_licence() {
    let mut k = trade_kernel();
    with_licence(&mut k);
    k.config.trade.licences.insert(s("EPCG-1"), Licence { scheme: Scheme::CapitalGoods, issued: JUN2, ..Default::default() });
    let mut it = boe_item();
    it.licence = Some(s("AA-1"));
    let mut w = boe("BE-W1", JUN2, vec![it.clone()]);
    w.kind = BoeKind::Warehousing;
    ok(&mut k, &treq(TradeRequest::BillOfEntry(w)));
    let mut x = boe("BE-X1", SEP30, vec![it]);
    x.kind = BoeKind::ExBond { warehousing: s("BE-W1") };
    let xd = ok(&mut k, &treq(TradeRequest::BillOfEntry(x)));
    assert!(xd.lines.is_empty(), "duty foregone, no interest");
    let st = licence_status(&k.config, &k.state, "AA-1", SEP30).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.imports, st.duty_saved), (dec("1017450"), dec("315207")));
    let mut e = boe_item();
    e.licence = Some(s("EPCG-1"));
    let mut w2 = boe("BE-W2", JUN2, vec![e.clone()]);
    w2.kind = BoeKind::Warehousing;
    ok(&mut k, &treq(TradeRequest::BillOfEntry(w2)));
    let mut x2 = boe("BE-X2", SEP30, vec![e]);
    x2.kind = BoeKind::ExBond { warehousing: s("BE-W2") };
    ok(&mut k, &treq(TradeRequest::BillOfEntry(x2)));
    let cg = licence_status(&k.config, &k.state, "EPCG-1", SEP30).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((cg.duty_saved, cg.obligation), (dec("315207"), dec("1891242")));
    let inv = export_invoice(&mut k, JUL1, "12000");
    let mut s1 = sb("SB-L1", JUL1, vec![partner_item(&inv, "180300")], "12000");
    s1.licence = Some(s("AA-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    let def = LicenceDefault {
        doc_type: s("CU"),
        date: DEC1,
        licence: s("AA-1"),
        duty_account: s("694900"),
        payable_account: s("426010"),
        payable_partner: None,
    };
    let dd = ok(&mut k, &treq(TradeRequest::LicenceDefault(def)));
    // A group-currency rounding line (no company-currency amount) may appear; it is left out.
    let lines: Vec<(String, Decimal)> = local_lines(&dd).into_iter().filter(|(_, v)| !v.is_zero()).collect();
    assert_eq!(sorted(lines), sorted(ll(&[("235500", "100830"), ("694900", "55512"), ("823200", "3984"), ("426010", "-160326")])));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// Issue 141: an ex-bond bill without a typed rate takes the exchange rate of its warehousing
/// bill (Customs Act s. 14), not the rate of the clearance date. Customs rate type USD 84.00
/// from 1 Jun, 86.00 from 1 Sep; warehousing on 2 Jun, ex-bond on 30 Sep: CIF 12,112.50 at 84
/// = 10,17,450; duty 1,01,745; surcharge 10,175; IGST 2,03,287; 30 days' interest at 15 % on
/// 3,15,207 = 3,886; payable 3,19,093 (at 86 the value would be 10,41,675).
#[test]
fn issue_141_ex_bond_takes_the_warehousing_exchange_rate() {
    let mut k = trade_kernel();
    for (from, rate) in [(Date::new(2026, 6, 1), "84"), (Date::new(2026, 9, 1), "86")] {
        k.config.rates.push(Rate {
            rate_type: s("CUS"),
            from: s("USD"),
            to: s("INR"),
            valid_from: from,
            rate: dec(rate),
            from_units: Decimal::ONE,
            to_units: Decimal::ONE,
            quotation: Default::default(),
        });
    }
    k.config.trade.customs_rate_type = Some(s("CUS"));
    let mut w = boe("BE-W1", JUN2, vec![boe_item()]);
    w.kind = BoeKind::Warehousing;
    w.rate = None;
    ok(&mut k, &treq(TradeRequest::BillOfEntry(w)));
    let mut x = boe("BE-X1", SEP30, vec![boe_item()]);
    x.kind = BoeKind::ExBond { warehousing: s("BE-W1") };
    x.rate = None;
    let xd = ok(&mut k, &treq(TradeRequest::BillOfEntry(x)));
    let Some(TradeRecord::BillOfEntry(r)) = xd.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.rate, r.items[0].value), (dec("84"), dec("1017450")));
    assert_eq!(sorted(local_lines(&xd)), sorted(ll(&[("235500", "203287"), ("694900", "111920"), ("823200", "3886"), ("426010", "-319093")])));
    // A bill for home consumption on 30 Sep takes the rate of its own date (86).
    let h = ok(&mut k, &treq(TradeRequest::BillOfEntry(BillOfEntry { rate: None, ..boe("BE-H1", SEP30, vec![boe_item()]) })));
    let Some(TradeRecord::BillOfEntry(r)) = h.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.rate, r.items[0].value), (dec("86"), dec("1041675")));
}

/// Issue 146: negative freight, insurance, surcharge rate, other-duty rate or amount are
/// refused like a negative basic duty rate (a surcharge of -10 % would cut the cost duty from
/// 1,11,920 to 91,570).
#[test]
fn issue_146_negative_duty_inputs_refused() {
    let mut k = trade_kernel();
    for n in 0..5 {
        let mut it = boe_item();
        match n {
            0 => it.sws_pct = Some(dec("-10")),
            1 => it.freight = Some(dec("-1")),
            2 => it.insurance = Some(dec("-1")),
            3 => it.other = vec![OtherDuty { name: s("Anti-dumping"), pct: Some(dec("-5")), amount: None }],
            _ => it.other = vec![OtherDuty { name: s("Anti-dumping"), pct: None, amount: Some(dec("-2500")) }],
        }
        let e = refuse(&mut k, &treq(TradeRequest::BillOfEntry(boe(&format!("BE-N{n}"), JUL1, vec![it]))));
        assert!(trade_err(e).contains("negative"), "case {n}");
    }
    assert!(register(&k.state).boes.is_empty());
}
