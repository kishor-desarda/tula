//! Tax rows completed after the audit of overstated rows (the tax spec): modified net
//! and modified tax withholding bases (TAX-142), withholding offset to a G/L account
//! (TAX-148), statistical tax items that post no ledger line (TAX-185). Company currency INR,
//! group currency USD (USD 1 = INR 83 in November 2026).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

const NOV10: Date = Date::new(2026, 11, 10);
const NOV12: Date = Date::new(2026, 11, 12);
const NOV30: Date = Date::new(2026, 11, 30);

fn simple_type(k: &mut Kernel, id: &str, t: WhtType) {
    k.config.tax.withholding.types.insert(s(id), t);
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw(id)];
    }
}

/// (doc, local, group) on an account.
fn on3(doc: &Document, acc: &str) -> (Decimal, Decimal, Decimal) {
    doc.lines
        .iter()
        .filter(|l| l.account == acc)
        .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group))
}

fn d3(a: &str, b: &str, c: &str) -> (Decimal, Decimal, Decimal) {
    (dec(a), dec(b), dec(c))
}

/// Vendor invoice: professional fees with input CGST 9 % + SGST 9 % (code P1).
fn fees(cur: &str, net: &str, gross: &str) -> Request {
    jr("PI", NOV10, cur, &[("220900", Some("V-1"), &format!("-{gross}"), None), ("607500", None, net, code_of("P1"))])
}

/// Modified bases count the tax of the type's selected keys only (here CGST, key IN-CGST).
/// INR: net 10,000, CGST 900, SGST 900, gross 11,800; 10 %:
/// - modified net: 10,000 + 900 = 10,900 -> 1,090; vendor 11,800 - 1,090 = 10,710;
/// - modified tax: 900 -> 90; vendor 11,710;
/// - net (as before): 10,000 -> 1,000.
///
/// USD (rate 83): net 1,000, CGST 90, SGST 90, gross 1,180; modified net 1,090 = INR 90,470
/// -> 9,047.00 = USD 109; vendor USD 1,071 = INR 97,940 - 9,047 = 88,893; group (USD) as the
/// document.
///
/// Rows: TAX-142.
#[test]
fn tax_142_modified_net_and_modified_tax_bases() {
    for (base, tds, vendor) in [(WhtBase::ModifiedNet, "1090", "10710"), (WhtBase::ModifiedTax, "90", "11710"), (WhtBase::Net, "1000", "10800")] {
        let mut k = kernel();
        simple_type(&mut k, "194J", WhtType { base, base_tax_keys: vec![s("IN-CGST")], unit: None, ..wtype("194J", "10") });
        let doc = ok(&mut k, &fees("INR", "10000", "11800"));
        assert_eq!(on(&doc, "387200"), -dec(tds), "{base:?}");
        assert_eq!(on(&doc, "220900"), -dec(vendor), "{base:?}");
        assert_eq!((on(&doc, "232010"), on(&doc, "235000"), on(&doc, "607500")), (dec("900"), dec("900"), dec("10000")));
    }
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { base: WhtBase::ModifiedNet, base_tax_keys: vec![s("IN-CGST")], unit: None, ..wtype("194J", "10") });
    let doc = ok(&mut k, &fees("USD", "1000", "1180"));
    assert_eq!(on3(&doc, "387200"), d3("-109", "-9047", "-109"));
    assert_eq!(on3(&doc, "220900"), d3("-1071", "-88893", "-1071"));
    assert_eq!(doc.wht_items[0].base_doc, dec("1090"));
    assert_eq!(doc.wht_items[0].base_local, dec("90470"));
    assert_eq!(doc.lines.iter().map(|l| l.local).sum::<Decimal>(), Decimal::ZERO);
}

/// Offset to a G/L account: we bear the tax at the normal rate, without grossing up, and the
/// vendor is not reduced. INR 10,000 at 10 %: 387200 Cr 1,000, 605500 (modifier
/// `195:OFFSET`) Dr 1,000, vendor 10,000. The reversal mirrors it. USD 1,000 = INR 83,000:
/// 100 USD = 8,300 INR on both lines (group USD 100); vendor USD 1,000 = INR 83,000.
/// Rows: TAX-148.
#[test]
fn tax_148_withholding_offset_to_account() {
    let mut k = kernel();
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Withholding,
        valuation_class: None,
        account: s("605500"),
        credit_account: None,
        modifier: Some(s("195:OFFSET")),
    });
    simple_type(&mut k, "195", WhtType { posting: WhtPosting::OffsetToAccount, unit: None, ..wtype("195", "10") });
    let a = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("510900", None, "10000", None)]));
    assert_eq!((on(&a, "387200"), on(&a, "605500"), on(&a, "220900"), on(&a, "510900")), (dec("-1000"), dec("1000"), dec("-10000"), dec("10000")));
    let w = &a.wht_items[0];
    assert!(w.offset && !w.gross_up);
    assert_eq!((w.amount_local, w.taxed_base), (dec("-1000"), dec("10000")));
    let r = ok(&mut k, &sample::reverse(NOV12, &a.number));
    assert_eq!((on(&r, "387200"), on(&r, "605500"), on(&r, "220900")), (dec("1000"), dec("-1000"), dec("10000")));
    assert_eq!(balance(&k, "387200"), Decimal::ZERO);

    let b = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1000", None), ("510900", None, "1000", None)]));
    assert_eq!(on3(&b, "387200"), d3("-100", "-8300", "-100"));
    assert_eq!(on3(&b, "605500"), d3("100", "8300", "100"));
    assert_eq!(on3(&b, "220900"), d3("-1000", "-83000", "-1000"));
}

/// Input code with IGST 18 % posted and a statistical 2 % component (no posting): the
/// statistical tax is calculated and kept as a tax item (no account), no ledger line is
/// posted for it, and the return reports it in its own box (rule by key), with no base
/// (the code's first component carries the base). INR: net 10,000, IGST 1,800, statistical
/// 200; vendor 11,800. USD (83): net 1,000, IGST 180 = INR 14,940, statistical USD 20 = INR
/// 1,660. The reversal mirrors the item: the box nets to zero.
/// Rows: TAX-185.
#[test]
fn tax_185_statistical_tax_item_without_ledger_line() {
    let mut k = kernel();
    let stat = TaxComponent { posting: TaxPosting::NoPosting, ..comp("IN-STAT", "", "2") };
    k.config.tax.codes.insert(s("PS"), code("Input IGST 18 with statistical 2", TaxKind::Input, vec![comp("IN-IGST", "IGST", "18"), stat]));
    k.config.tax.boxes.push(BoxRule {
        box_id: s("STAT"),
        kind: None,
        code: None,
        key: Some(s("IN-STAT")),
        supply: None,
        doc_kind: None,
        reverse_charge: None,
    });
    let a = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("605000", None, "10000", code_of("PS"))]));
    let mut accounts: Vec<(String, Decimal)> = a.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    accounts.sort();
    assert_eq!(accounts, vec![(s("220900"), dec("-11800")), (s("235500"), dec("1800")), (s("605000"), dec("10000"))]);
    let st = a.tax_items.iter().find(|t| t.key == "IN-STAT").expect("statistical item");
    assert_eq!(
        (st.tax_doc, st.tax_local, st.base_local, st.posting, st.account.clone()),
        (dec("200"), dec("200"), dec("10000"), TaxPosting::NoPosting, None)
    );
    let sel = ReturnSelection { to: NOV30, include_reported: true, ..ReturnSelection::default() };
    assert_eq!(return_report(&k.config, &k.state, &sel).boxes.get("STAT"), Some(&(Decimal::ZERO, dec("200"))));
    ok(&mut k, &sample::reverse(NOV12, &a.number));
    assert_eq!(return_report(&k.config, &k.state, &sel).boxes.get("STAT"), Some(&(Decimal::ZERO, Decimal::ZERO)));

    let b = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1180", None), ("605000", None, "1000", code_of("PS"))]));
    assert_eq!(on3(&b, "235500"), d3("180", "14940", "180"));
    assert_eq!(on3(&b, "220900"), d3("-1180", "-97940", "-1180"));
    assert_eq!(b.lines.len(), 3);
    let st = b.tax_items.iter().find(|t| t.key == "IN-STAT").expect("statistical item");
    assert_eq!((st.tax_doc, st.tax_local, st.tax_group), (dec("20"), dec("1660"), dec("20")));
}

/// Net method for a taxed vendor invoice: the net method of the vendor document type
/// (`apar.net_method`, discount held on 169500) with the tax base net of the cash discount.
/// Terms 2 % within 10 days. INR: expense 1,00,000 with input IGST 18 % on 98,000 = 17,640,
/// gross 1,17,640; discount 2 % of 1,17,640 = 2,352.80 taken out of the expense (97,647.20)
/// onto 169500. Paid on 20 Nov (in time): bank 1,15,287.20, the discount taken releases
/// 169500. A second invoice paid on 20 Dec (late): bank 1,17,640, 2,352.80 discount lost
/// (473500). USD 1,000 (rate 83): IGST 18 % of 980 = 176.40 (INR 14,641.20), gross 1,176.40
/// (INR 97,641.20); discount USD 23.53 / INR 1,952.82 (2 % of each, rounded); expense USD
/// 976.47 / INR 81,047.18.
/// Rows: TAX-074.
#[test]
fn tax_074_net_method_with_tax_on_the_net() {
    use ledger_kernel::net_discount::NetMethod;
    let mut k = kernel();
    k.config.tax.tax_base_net_of_discount = true;
    k.config.accounts.insert(s("169500"), Account::new("Cash discount clearing (net method)", AccountKind::Gl, false));
    k.config.accounts.insert(s("473500"), Account { pl_type: Some(s("X")), ..Account::new("Cash discount lost", AccountKind::Gl, false) });
    k.config.apar.net_method = Some(NetMethod { doc_types: vec![s("PI")], clearing_account: s("169500"), lost_account: s("473500") });
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    let bill = |cur: &str, net: &str, gross: &str| {
        jr("PI", Date::new(2026, 11, 15), cur, &[("220900", Some("V-1"), &format!("-{gross}"), None), ("600500", None, net, code_of("P2"))])
    };
    let a = ok(&mut k, &bill("INR", "100000", "117640"));
    assert_eq!(
        (on(&a, "220900"), on(&a, "600500"), on(&a, "235500"), on(&a, "169500")),
        (dec("-117640"), dec("97647.20"), dec("17640"), dec("2352.80"))
    );
    assert_eq!((a.tax_items[0].base_local, a.tax_items[0].tax_local), (dec("98000"), dec("17640")));
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(
            Date::new(2026, 11, 20),
            "INR",
            "220900",
            "V-1",
            vec![partner_item(&a, "220900")],
            "115287.20",
            ClearingMode::Full,
        )),
    );
    assert_eq!((on(&p, "111400"), on(&p, "169500")), (dec("-115287.20"), dec("-2352.80")));
    assert_eq!((balance(&k, "169500"), balance(&k, "220900")), (Decimal::ZERO, Decimal::ZERO));

    let b = ok(&mut k, &bill("INR", "100000", "117640"));
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(Date::new(2026, 12, 20), "INR", "220900", "V-1", vec![partner_item(&b, "220900")], "117640", ClearingMode::Full)),
    );
    assert_eq!(on(&p, "473500"), dec("2352.80"));
    assert_eq!((balance(&k, "169500"), balance(&k, "473500")), (Decimal::ZERO, dec("2352.80")));

    let c = ok(&mut k, &bill("USD", "1000", "1176.40"));
    assert_eq!(on3(&c, "220900"), d3("-1176.40", "-97641.20", "-1176.40"));
    assert_eq!(on3(&c, "235500"), d3("176.40", "14641.20", "176.40"));
    assert_eq!(on3(&c, "169500"), d3("23.53", "1952.82", "23.53"));
    assert_eq!(on3(&c, "600500"), d3("976.47", "81047.18", "976.47"));
}
