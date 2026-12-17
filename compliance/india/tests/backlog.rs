//! India backlog built in the pack: STA-055 (Income-tax Act 2025 numbering), TRD-040 (bonded
//! procurement of a zone unit), TRD-065 (write-off of an export bill) and STA-099 (unspent
//! corporate social responsibility). Kernel public API only; amounts worked out by hand.

use ledger_compliance_india::csr::{self, CsrAccounts, CsrYear};
use ledger_compliance_india::export_write_off::{self, Approval, Limits, WriteOff};
use ledger_compliance_india::{act2025, zone, India, ID};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::{PartnerTax, TaxRounding};
use ledger_kernel::trade::{BillOfEntry, BoeItem, BoeKind, DutyTarget, TradeRequest};
use ledger_kernel::withholding::{Accumulation, PartialRule, PartnerWht, Recipient, WhtBase, WhtPosting, WhtTime, WhtType};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn on(doc: &Document, account: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum()
}

/// Post through the India hook, apply, audit.
fn post_in(k: &mut Kernel, r: &Request) -> Result<Document, Rejection> {
    let p = post_localized(&k.config, &k.state, r, &India)?;
    let doc = p.document.clone();
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    Ok(doc)
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    post_in(k, r).unwrap_or_else(|e| panic!("{e:?}"))
}

fn is_pack_refusal(e: &Rejection) -> bool {
    matches!(e, Rejection::Localization { pack, .. } if pack == ID)
}

fn gl(name: &str) -> Account {
    Account::new(name, AccountKind::Gl, false)
}

// ---------------------------------------------------------------- STA-055

fn wht_kernel() -> Kernel {
    let mut c = sample::config();
    c.accounts.insert(s("605000"), gl("Contract work"));
    c.accounts.insert(s("387200"), Account { open_items: true, ..gl("TDS payable") });
    c.tax.country = s("IN");
    c.tax.withholding.types.insert(
        s("194C"),
        WhtType {
            description: s("TDS 194C"),
            section: s("194C"),
            at: WhtTime::Invoice,
            base: WhtBase::Net,
            base_tax_keys: vec![],
            base_pct: Decimal::ONE_HUNDRED,
            rate: dec("2"),
            rate_individual: None,
            no_pan_rate: None,
            single_limit: None,
            aggregate_limit: None,
            accumulation: Accumulation::FiscalYear,
            exempt_base: None,
            min_amount: None,
            max_amount: None,
            rounding: TaxRounding::Commercial,
            unit: Some(Decimal::ONE),
            posting: WhtPosting::Reduce,
            collect: false,
            customer: false,
            depends_on: None,
            manual_allowed: false,
            rate_type: None,
            after_discount: false,
            partial: PartialRule::Proportional,
            form: None,
        },
    );
    c.tax.partners.insert(
        s("V-1"),
        PartnerTax {
            pan: Some(s("AABCV2222V")),
            wht: vec![PartnerWht { wtype: s("194C"), recipient: Recipient::Company, exemption: None }],
            ..Default::default()
        },
    );
    c.account_determination.push(AccountRule {
        key: AutoKey::Withholding,
        valuation_class: None,
        account: s("387200"),
        credit_account: None,
        modifier: Some(s("194C")),
    });
    Kernel::new(c)
}

/// STA-055: a contract bill of 1,00,000 on 15 Apr 2026 (tax year 2026-27, Income-tax Act
/// 2025): 2 % deducted = 2,000; vendor 98,000. The pack records the Act and the section of the
/// new Act (393 for payments other than salary), and the return form 140 replaces 26Q. Dated
/// before 1 April 2026 the 1961 numbers stay. A company attribute overrides the default.
#[test]
fn sta_055_income_tax_act_2025_sections_and_forms() {
    let mut k = wht_kernel();
    let bill = sample::journal("PI", d(2026, 4, 15), "INR", &[("220900", Some("V-1"), "-100000"), ("605000", None, "100000")]);
    let doc = ok(&mut k, &bill);
    assert_eq!(on(&doc, "387200"), dec("-2000"));
    assert_eq!(on(&doc, "220900"), dec("-98000"));
    assert_eq!(on(&doc, "605000"), dec("100000"));
    assert_eq!(doc.attrs.get("in.act").map(String::as_str), Some("2025"));
    assert_eq!(doc.attrs.get("in.section.194C").map(String::as_str), Some("393"));
    let w = doc.wht_items.first().cloned().unwrap_or_else(|| panic!("no withholding"));
    assert_eq!(act2025::return_form(&k.config, &w), "140");

    // The 1961 Act before 1 April 2026; the new forms from then.
    let mar = d(2026, 3, 31);
    assert_eq!(
        (act2025::act_on(mar), act2025::section(&k.config, "194-C", mar), act2025::form(&k.config, "26Q", mar)),
        ("1961", s("194-C"), s("26Q"))
    );
    let apr = act2025::FROM;
    let forms: Vec<String> = ["24Q", "26Q", "27Q", "27EQ"].iter().map(|f| act2025::form(&k.config, f, apr)).collect();
    assert_eq!(forms, vec![s("138"), s("140"), s("144"), s("143")]);
    let sections: Vec<String> = ["192", "192A", "194J", "195", "206C(1H)", "206AA"].iter().map(|x| act2025::section(&k.config, x, apr)).collect();
    assert_eq!(sections, vec![s("392"), s("392"), s("393"), s("393"), s("394"), s("206AA")]);
    // Override by company attribute (e.g. the table item of section 393).
    k.config.localization.company.insert(s("in.section.194C"), s("393(1)-6"));
    assert_eq!(act2025::section(&k.config, "194C", apr), "393(1)-6");
    let doc = ok(&mut k, &sample::journal("PI", d(2026, 4, 20), "INR", &[("220900", Some("V-1"), "-50000"), ("605000", None, "50000")]));
    assert_eq!(on(&doc, "387200"), dec("-1000"));
    assert_eq!(doc.attrs.get("in.section.194C").map(String::as_str), Some("393(1)-6"));
}

// ---------------------------------------------------------------- TRD-040

fn zone_kernel() -> Kernel {
    let mut c = sample::config();
    c.accounts.insert(s("426010"), gl("Customs duty payable"));
    c.accounts.insert(s("694900"), gl("Capital work in progress"));
    c.series.insert(s("CU"), Series::new("CU", 8, false, None));
    zone::configure(&mut c, "SEZ-1", zone::authorisation(d(2026, 6, 1), d(2031, 3, 31)), dec("200000"));
    Kernel::new(c)
}

fn boe(number: &str, licence: Option<&str>) -> Request {
    let item = BoeItem {
        description: s("Headbox lip actuators"),
        hsn: Some(s("84399100")),
        fob: dec("10000"),
        freight: None,
        insurance: None,
        bcd_pct: dec("10"),
        sws_pct: None,
        other: vec![],
        igst_code: None,
        cess_code: None,
        licence: licence.map(s),
        licence_item: None,
        quantity: None,
        unit: None,
        target: DutyTarget::Account { account: s("694900"), cost_center: None },
    };
    Request::Trade(Box::new(TradeRequest::BillOfEntry(BillOfEntry {
        doc_type: s("CU"),
        date: d(2026, 6, 2),
        number: s(number),
        be_date: d(2026, 6, 2),
        port: s("INNSA1"),
        kind: BoeKind::HomeConsumption,
        currency: s("USD"),
        rate: Some(dec("84")),
        items: vec![item],
        charges: vec![],
        payable_account: s("426010"),
        payable_partner: None,
        scrip: Decimal::ZERO,
        supplier_item: None,
        shipped: None,
        business_place: None,
    })))
}

/// TRD-040: FOB USD 10,000 + deemed freight 20 % + insurance 1.125 % = CIF 12,112.50 at 84 =
/// assessable 10,17,450; basic duty 10 % = 1,01,745, surcharge 10 % of it = 10,175 (rupee);
/// duty foregone 1,11,920. Imported under the unit's bond: nothing posted, the duty recorded
/// against the authorisation. A second bill would take the duty foregone to 2,23,840, above
/// the bond of 2,00,000: refused by the pack (the kernel alone would post it). An import of
/// the unit outside its bond is refused.
#[test]
fn trd_040_bonded_procurement_of_a_zone_unit() {
    let mut k = zone_kernel();
    let doc = ok(&mut k, &boe("BE-Z1", Some("SEZ-1")));
    assert!(doc.lines.is_empty(), "duty foregone, nothing paid");
    assert_eq!(zone::duty_foregone(&k.config, &k.state, d(2026, 6, 2)).unwrap_or_else(|e| panic!("{e:?}")), dec("111920"));
    let e = post_in(&mut k, &boe("BE-Z2", Some("SEZ-1"))).expect_err("bond exceeded");
    assert!(is_pack_refusal(&e), "{e:?}");
    let e = post_in(&mut k, &boe("BE-Z3", None)).expect_err("not under bond");
    assert!(is_pack_refusal(&e), "{e:?}");
    assert!(post(&k.config, &k.state, &boe("BE-Z2", Some("SEZ-1"))).is_ok(), "the kernel alone has no bond limit");
    // A company that is not a zone unit is not checked.
    k.config.localization.company.remove(zone::LICENCE);
    assert!(post_localized(&k.config, &k.state, &boe("BE-Z3", None), &India).is_ok());
}

// ---------------------------------------------------------------- TRD-065

/// TRD-065: export bill to C-1 of USD 10,000 on 1 Aug 2026 at 83 = 8,30,000, unrealised. Export
/// proceeds realised last calendar year 1,00,00,000: the exporter may write off 5 % =
/// 5,00,000 (refused), the bank 10 % = 10,00,000. Written off on 20 Nov 2026 (rate still 83)
/// with the bank's approval: Dr 479900 USD 10,000 = 8,30,000, Cr C-1 8,30,000; no exchange
/// difference, the bill is cleared.
#[test]
fn trd_065_export_bill_written_off_with_bank_approval() {
    let mut k = Kernel::new(sample::config());
    k.config.accounts.insert(s("479900"), gl("Export bills written off"));
    let inv = ok(&mut k, &sample::journal("JE", d(2026, 8, 1), "USD", &[("180300", Some("C-1"), "10000"), ("860500", None, "-10000")]));
    assert_eq!(on(&inv, "180300"), dec("830000"));
    let item = ItemRef { document: inv.number.clone(), line: 1 };
    let mut w = WriteOff {
        date: d(2026, 11, 20),
        doc_type: s("PY"),
        item: item.clone(),
        account: s("479900"),
        approval: Approval::Exporter,
        status_holder: false,
        realised_previous_year: dec("10000000"),
        written_off_before: Decimal::ZERO,
    };
    let limits = Limits::default();
    assert!(is_pack_refusal(&export_write_off::request(&k.config, &k.state, &w, &limits).expect_err("above 5 %")));
    w.approval = Approval::Bank(String::new());
    assert!(is_pack_refusal(&export_write_off::request(&k.config, &k.state, &w, &limits).expect_err("no reference")));
    w.approval = Approval::Bank(s("AD-WO-2026-17"));
    let r = export_write_off::request(&k.config, &k.state, &w, &limits).unwrap_or_else(|e| panic!("{e:?}"));
    let doc = ok(&mut k, &r);
    let mut lines: Vec<(String, Decimal, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect();
    lines.sort();
    assert_eq!(lines, vec![(s("180300"), dec("-10000"), dec("-830000")), (s("479900"), dec("10000"), dec("830000"))]);
    assert!(!k.state.open.contains(&item));
    assert_eq!(k.state.balance("180300").local, dec("0"));
    // Nothing left to write off.
    assert!(is_pack_refusal(&export_write_off::request(&k.config, &k.state, &w, &limits).expect_err("cleared")));
}

// ---------------------------------------------------------------- STA-099

fn csr_accounts() -> CsrAccounts {
    CsrAccounts { expense: s("479700"), unspent_liability: s("289700"), fund_payable: s("289710"), bank: s("111400"), unspent_bank: s("100700") }
}

/// STA-099: net profits of the three preceding years 4,50,00,000, 5,10,00,000 and 6,00,00,000:
/// average 5,20,00,000, obligation 2 % = 10,40,000 for 2026-27. Spent 6,00,000; unspent
/// 4,40,000, of which 3,00,000 for an ongoing project. 31 Mar 2027: Dr CSR expense 4,40,000,
/// Cr unspent-CSR liability 3,00,000, Cr fund payable 1,40,000. The 3,00,000 goes to the
/// Unspent CSR Account by 30 Apr 2027 (thirty days): transferred 25 Apr: Dr 100700, Cr bank.
/// A transfer on 2 May is late and refused unless recorded as late. The 1,40,000 goes to a
/// Schedule VII fund by 30 Sep 2027. Spent on the project 10 Jun 2027 1,20,000: Dr liability,
/// Cr unspent account.
#[test]
fn sta_099_unspent_csr_to_the_unspent_account_in_time() {
    let mut k = Kernel::new(sample::config());
    let acc = csr_accounts();
    csr::configure(&acc).apply(&mut k.config);
    for kind in [None, Some(PeriodKind::Gl)] {
        k.config.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    let ob = csr::obligation([dec("45000000"), dec("51000000"), dec("60000000")]);
    assert_eq!(ob, dec("1040000"));
    assert_eq!(csr::obligation([dec("-100"), dec("50"), dec("20")]), dec("0"));
    let fy = d(2026, 4, 1);
    let y = CsrYear { fy_start: fy, obligation: ob, spent: dec("600000"), ongoing: dec("300000") };
    assert_eq!((csr::unspent_transfer_due(fy), csr::fund_transfer_due(fy)), (d(2027, 4, 30), d(2027, 9, 30)));

    let ye = csr::year_end(&k.config, &y, &acc, "JE").unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|| panic!("nothing"));
    let doc = ok(&mut k, &ye);
    assert_eq!(doc.date, d(2027, 3, 31));
    assert_eq!((on(&doc, "479700"), on(&doc, "289700"), on(&doc, "289710")), (dec("440000"), dec("-300000"), dec("-140000")));

    let late = csr::transfer_to_unspent_account(&k.config, &acc, fy, d(2027, 5, 2), dec("300000"), false, "JE");
    assert!(is_pack_refusal(&late.expect_err("after thirty days")));
    let r = csr::transfer_to_unspent_account(&k.config, &acc, fy, d(2027, 4, 25), dec("300000"), false, "JE").unwrap_or_else(|e| panic!("{e:?}"));
    let doc = ok(&mut k, &r);
    assert_eq!((on(&doc, "100700"), on(&doc, "111400")), (dec("300000"), dec("-300000")));
    let st = csr::status(&k.state, &acc, &y, d(2027, 5, 31));
    assert_eq!((st.due, st.required, st.in_time, st.late, st.outstanding), (d(2027, 4, 30), dec("300000"), dec("300000"), dec("0"), dec("0")));

    let r = csr::transfer_to_fund(&k.config, &acc, fy, d(2027, 9, 15), dec("140000"), false, "JE").unwrap_or_else(|e| panic!("{e:?}"));
    let doc = ok(&mut k, &r);
    assert_eq!((on(&doc, "289710"), on(&doc, "111400")), (dec("140000"), dec("-140000")));

    let r = csr::spend_from_unspent_account(&k.config, &acc, d(2027, 6, 10), dec("120000"), "JE").unwrap_or_else(|e| panic!("{e:?}"));
    let doc = ok(&mut k, &r);
    assert_eq!((on(&doc, "289700"), on(&doc, "100700")), (dec("120000"), dec("-120000")));
    assert_eq!(
        (k.state.balance("289700").local, k.state.balance("100700").local, k.state.balance("289710").local),
        (dec("-180000"), dec("180000"), dec("0"))
    );
    // A late transfer, recorded as such, shows as late.
    let mut k2 = Kernel::new(k.config.clone());
    ok(&mut k2, &ye);
    let r = csr::transfer_to_unspent_account(&k2.config, &acc, fy, d(2027, 5, 2), dec("300000"), true, "JE").unwrap_or_else(|e| panic!("{e:?}"));
    ok(&mut k2, &r);
    let st = csr::status(&k2.state, &acc, &y, d(2027, 5, 31));
    assert_eq!((st.in_time, st.late, st.outstanding), (dec("0"), dec("300000"), dec("0")));
}
