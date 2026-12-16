//! Shared set-up of the tax tests: the sample company with GST and TDS configuration.
//!
//! Company PM01 is registered in Maharashtra (business place "MH", state 27) and Karnataka
//! ("KA", state 29). Codes: S1 output CGST 9 + SGST 9, S2 output IGST 18, S0 export under
//! LUT (zero-rated), P1 input CGST 9 + SGST 9, P2 input IGST 18, PN input IGST 18 not
//! deductible (distributed onto cost), R5 reverse charge IGST 5 (input + liability), P5
//! input IGST 5, E0 exempt sale.
#![allow(dead_code)]

use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn comp(key: &str, head: &str, rate: &str) -> TaxComponent {
    TaxComponent {
        key: s(key),
        head: if head.is_empty() { None } else { Some(s(head)) },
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

pub fn code(description: &str, kind: TaxKind, components: Vec<TaxComponent>) -> TaxCode {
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

fn tax_rule(modifier: &str, account: &str) -> AccountRule {
    AccountRule { key: AutoKey::Tax, valuation_class: None, account: s(account), credit_account: None, modifier: Some(s(modifier)) }
}

fn wht_rule(modifier: &str, account: &str) -> AccountRule {
    AccountRule { key: AutoKey::Withholding, valuation_class: None, account: s(account), credit_account: None, modifier: Some(s(modifier)) }
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    for p in c.partners.values_mut() {
        p.payment_terms = Some(s("N30"));
    }
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    for (no, name) in [
        ("232010", "Input CGST"),
        ("235000", "Input SGST"),
        ("235500", "Input IGST"),
        ("236010", "Input IGST awaiting GSTR-2B / payment"),
        ("236500", "Input IGST (Karnataka)"),
        ("237000", "Input IGST (ISD)"),
        ("380900", "Output CGST"),
        ("381800", "Output SGST"),
        ("382700", "Output IGST"),
        ("383600", "Output IGST (Karnataka)"),
        ("385400", "IGST payable under reverse charge"),
        ("234500", "GST on advances: clearing"),
        ("384500", "GST electronic cash ledger"),
        ("388100", "TCS payable"),
        ("389000", "TDS receivable from customers"),
        ("864500", "Export revenue"),
        ("863000", "Exempt sales"),
        ("607500", "Professional fees"),
        ("605000", "Contract work"),
        ("605500", "TDS borne (grossed up)"),
        ("401600", "Customer advances"),
        ("251900", "Vendor advances"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    c.accounts.insert(s("387200"), Account { open_items: true, ..gl("TDS payable") });
    c.series.insert(s("TX"), Series::new("TX", 8, false, None));
    c.series.insert(s("VPY"), Series::new("VPY", 8, false, None));
    c.series.insert(s("CR"), Series::new("CR", 8, false, None));

    let t = &mut c.tax;
    t.country = s("IN");
    let s1 = code("Output CGST 9 + SGST 9", TaxKind::Output, vec![comp("OUT-CGST", "CGST", "9"), comp("OUT-SGST", "SGST", "9")]);
    t.codes.insert(s("S1"), TaxCode { tolerance_pct: Some(dec("0.5")), ..s1 });
    t.codes.insert(s("S2"), code("Output IGST 18", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18")]));
    t.codes.insert(
        s("S0"),
        TaxCode { supply: Supply::ZeroRated, lut_required: true, ..code("Export under LUT", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "0")]) },
    );
    t.codes.insert(s("E0"), TaxCode { supply: Supply::Exempt, ..code("Exempt sale", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "0")]) });
    t.codes.insert(s("P1"), code("Input CGST 9 + SGST 9", TaxKind::Input, vec![comp("IN-CGST", "CGST", "9"), comp("IN-SGST", "SGST", "9")]));
    t.codes.insert(s("P2"), code("Input IGST 18", TaxKind::Input, vec![comp("IN-IGST", "IGST", "18")]));
    t.codes.insert(s("P5"), code("Input IGST 5", TaxKind::Input, vec![comp("IN-IGST", "IGST", "5")]));
    t.codes.insert(
        s("PN"),
        code("Input IGST 18 not deductible", TaxKind::Input, vec![TaxComponent { posting: TaxPosting::Distributed, ..comp("IN-ND", "IGST", "18") }]),
    );
    let mut rc = vec![comp("IN-IGST", "IGST", "5"), comp("RC-IGST", "IGST", "5")];
    for x in &mut rc {
        x.discount_relevant = false;
    }
    if let Some(x) = rc.get_mut(1) {
        x.negative = true;
    }
    t.codes.insert(s("R5"), TaxCode { reverse_charge: true, ..code("Reverse charge IGST 5", TaxKind::Input, rc) });
    use TaxCategory::*;
    let cat = |c: TaxCategory| AccountTax { category: c, code_optional: false };
    for a in ["232010", "235000", "235500", "236010", "236500", "237000"] {
        t.accounts.insert(s(a), cat(InputTax));
    }
    for a in ["380900", "381800", "382700", "383600", "385400"] {
        t.accounts.insert(s(a), cat(OutputTax));
    }
    t.accounts.insert(s("860500"), cat(OutputOnly));
    t.accounts.insert(s("864500"), cat(OutputOnly));
    t.accounts.insert(s("863000"), cat(OutputOnly));
    t.accounts.insert(s("600500"), cat(InputOnly));
    t.accounts.insert(s("607500"), cat(InputOnly));
    t.accounts.insert(s("605000"), cat(InputOnly));
    t.accounts.insert(s("672400"), cat(InputOnly));
    t.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
    t.registrations.insert(s("KA"), Registration { gstin: s("29AAACP1234A1Z3"), state: s("29"), isd: false });
    t.default_business_place = Some(s("MH"));
    t.partners
        .insert(s("C-1"), PartnerTax { gstin: Some(s("27AABCC1111C1Z1")), state: Some(s("27")), pan: Some(s("AABCC1111C")), ..Default::default() });
    t.partners
        .insert(s("V-1"), PartnerTax { gstin: Some(s("27AABCV2222V1Z2")), state: Some(s("27")), pan: Some(s("AABCV2222V")), ..Default::default() });
    use SupplyType::*;
    let det =
        |kind, supply, class: Option<&str>, code: &str| Determination { kind, supply, partner_class: None, item_class: class.map(s), code: s(code) };
    t.determination = vec![
        det(TaxKind::Output, Intra, Some("G18"), "S1"),
        det(TaxKind::Output, Inter, Some("G18"), "S2"),
        det(TaxKind::Output, ExportLut, None, "S0"),
        det(TaxKind::Input, Intra, Some("G18"), "P1"),
        det(TaxKind::Input, Inter, Some("G18"), "P2"),
    ];

    for (m, a) in [
        ("OUT-CGST", "380900"),
        ("OUT-SGST", "381800"),
        ("OUT-IGST", "382700"),
        ("IN-CGST", "232010"),
        ("IN-SGST", "235000"),
        ("IN-IGST", "235500"),
        ("IN-IGST:DEF", "236010"),
        ("RC-IGST", "385400"),
        ("OUT-IGST:DP", "234500"),
        ("OUT-CGST:DP", "234500"),
        ("OUT-SGST:DP", "234500"),
        ("IN-IGST:DP", "234500"),
        ("PAY-IGST", "384500"),
        ("PAY-CGST", "384500"),
        ("PAY-SGST", "384500"),
        ("PAY-CESS", "384500"),
    ] {
        c.account_determination.push(tax_rule(m, a));
    }
    for (m, a) in [
        ("194C", "387200"),
        ("194J", "387200"),
        ("195", "387200"),
        ("206C", "388100"),
        ("194C:GROSSUP", "605500"),
        ("195:GROSSUP", "605500"),
        ("CUST-194J", "389000"),
        ("SUR", "387200"),
        ("CESS4", "387200"),
    ] {
        c.account_determination.push(wht_rule(m, a));
    }
    c
}

/// A withholding type with the given section and rate, at invoice, net base, nearest rupee.
pub fn wtype(section: &str, rate: &str) -> WhtType {
    WhtType {
        description: format!("TDS {section}"),
        section: s(section),
        at: WhtTime::Invoice,
        base: WhtBase::Net,
        base_tax_keys: vec![],
        base_pct: Decimal::ONE_HUNDRED,
        rate: dec(rate),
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
    }
}

pub fn pw(wtype: &str) -> PartnerWht {
    PartnerWht { wtype: s(wtype), recipient: Recipient::Company, exemption: None }
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

pub fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

/// Journal line: account, partner, amount, tax.
pub type L<'a> = (&'a str, Option<&'a str>, &'a str, Option<LineTax>);

pub fn journal(doc_type: &str, date: Date, cur: &str, lines: &[L]) -> Journal {
    Journal {
        doc_type: s(doc_type),
        date,
        currency: s(cur),
        text: String::new(),
        lines: lines
            .iter()
            .map(|(a, p, amt, t)| JournalLine { account: s(a), partner: p.map(s), amount: dec(amt), tax: t.clone(), ..Default::default() })
            .collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }
}

/// Plain taxed journal (no header).
pub fn jr(doc_type: &str, date: Date, cur: &str, lines: &[L]) -> Request {
    Request::Journal(journal(doc_type, date, cur, lines))
}

/// Taxed journal with a header.
pub fn tj(doc_type: &str, date: Date, cur: &str, lines: &[L], header: TaxHeader) -> Request {
    Request::Tax(TaxRequest::Journal(Box::new(TaxJournal { journal: journal(doc_type, date, cur, lines), header })))
}

pub fn code_of(c: &str) -> Option<LineTax> {
    Some(LineTax::code(c))
}

/// (account, doc, local) of every line, in order.
pub fn lines(doc: &Document) -> Vec<(String, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect()
}

/// Sum of document-currency amounts on an account.
pub fn on(doc: &Document, acc: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == acc).map(|l| l.doc).sum()
}

pub fn on_local(doc: &Document, acc: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == acc).map(|l| l.local).sum()
}

/// Balance of an account over all documents (company currency).
pub fn balance(k: &Kernel, acc: &str) -> Decimal {
    k.state.order.iter().filter_map(|n| k.state.documents.get(n)).flat_map(|d| d.lines.iter()).filter(|l| l.account == acc).map(|l| l.local).sum()
}

pub fn tax_err(e: Rejection) -> TaxRefusal {
    match e {
        Rejection::Tax(t) => t,
        other => panic!("expected a tax refusal, got {other:?}"),
    }
}

pub fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

/// The open-item line of a partner on a document.
pub fn partner_item(doc: &Document, acc: &str) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.account == acc).unwrap_or_else(|| panic!("no line on {acc}"));
    ItemRef { document: doc.number.clone(), line: l.no }
}

pub fn clearing(date: Date, cur: &str, account: &str, partner: &str, items: Vec<ItemRef>, bank: &str, mode: ClearingMode) -> Clearing {
    Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: Some((s("111400"), dec(bank))),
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

pub fn pay(c: Clearing) -> Request {
    Request::Tax(TaxRequest::Payment(Box::new(TaxPayment { clearing: c, charges: vec![], withholding: false, wht_base: None, customer_wht: vec![] })))
}

pub fn taxreq(r: TaxRequest) -> Request {
    Request::Tax(r)
}
