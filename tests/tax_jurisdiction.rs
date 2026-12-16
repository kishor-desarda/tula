//! Tax jurisdictions with their own rates per level (TAX-020) and tax decided by an external
//! engine (TAX-021). Company currency INR, group currency USD (USD 1 = INR 83 in 2026).
//! The codes are plain (not GST) input codes with three levels: state, county and city.

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::tax_jurisdiction::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

const NOV10: Date = Date::new(2026, 11, 10);
const DEC05: Date = Date::new(2026, 12, 5);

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

/// Kernel with input code `J1` (state 4 %, county 0.5 %, city 1 %) and code `X1` (state 4 %,
/// city 1 %), the levels on accounts 175700 / 175710 / 175720.
fn setup() -> Kernel {
    let mut k = kernel();
    for (no, name, key) in [("175700", "Input state tax", "IN-ST"), ("175710", "Input county tax", "IN-CO"), ("175720", "Input city tax", "IN-CI")] {
        k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
        k.config.tax.accounts.insert(s(no), AccountTax { category: TaxCategory::InputTax, code_optional: false });
        k.config.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(no),
            credit_account: None,
            modifier: Some(s(key)),
        });
    }
    let plain = |name: &str, comps: Vec<TaxComponent>| TaxCode { gst: false, ..code(name, TaxKind::Input, comps) };
    k.config
        .tax
        .codes
        .insert(s("J1"), plain("Input state, county, city", vec![comp("IN-ST", "", "4"), comp("IN-CO", "", "0.5"), comp("IN-CI", "", "1")]));
    k.config.tax.codes.insert(s("X1"), plain("Input state and city, external", vec![comp("IN-ST", "", "4"), comp("IN-CI", "", "1")]));
    k
}

fn in_jur(code: &str, jur: &str) -> Option<LineTax> {
    Some(LineTax { jurisdiction: Some(s(jur)), ..LineTax::code(code) })
}

fn rates(r: &[(&str, Date, &str)]) -> Jurisdiction {
    let mut j = Jurisdiction::default();
    for (key, from, rate) in r {
        j.rates.entry(s(key)).or_default().push((*from, dec(rate)));
    }
    j
}

/// Jurisdictions: CA-LA names all three levels (state 6 %, county 1 %, city 2.25 %; state 7 %
/// from 1 Dec 2026); TX-AU names state 6.25 % and city 2 %, so its county keeps the code's
/// 0.5 %. One invoice, three lines of code J1 taxed line by line:
///
/// - 10,000 in CA-LA: 600 + 100 + 225 = 925;
/// - 20,000 in TX-AU: 1,250 + 100 + 400 = 1,750;
/// - 5,000 without a jurisdiction (the code's rates): 200 + 25 + 50 = 275.
///
/// State 2,050, county 225, city 675; vendor 37,950. Group USD per line (base / 83 rounded):
/// state 7.23 + 15.06 + 2.41, county 1.20 + 1.20 + 0.30, city 2.71 + 4.82 + 0.60. USD 1,000
/// in CA-LA: 60 / 10 / 22.50 (INR 4,980 / 830 / 1,867.50), vendor USD 1,092.50 (INR
/// 90,677.50). On 5 Dec the state rate 7 % applies (700 on 10,000). Refused: an unknown
/// jurisdiction, a jurisdiction whose level has no rate yet.
///
/// Rows: TAX-020.
#[test]
fn tax_020_jurisdiction_rates_line_by_line() {
    let mut k = setup();
    let from = Date::new(2026, 1, 1);
    k.config
        .tax
        .jurisdictions
        .insert(s("CA-LA"), rates(&[("IN-ST", from, "6"), ("IN-ST", Date::new(2026, 12, 1), "7"), ("IN-CO", from, "1"), ("IN-CI", from, "2.25")]));
    k.config.tax.jurisdictions.insert(s("TX-AU"), rates(&[("IN-ST", from, "6.25"), ("IN-CI", from, "2")]));
    k.config.tax.jurisdictions.insert(s("NEW"), rates(&[("IN-ST", Date::new(2027, 1, 1), "5")]));

    let a = ok(
        &mut k,
        &jr(
            "PI",
            NOV10,
            "INR",
            &[
                ("220900", Some("V-1"), "-37950", None),
                ("605000", None, "10000", in_jur("J1", "CA-LA")),
                ("605000", None, "20000", in_jur("J1", "TX-AU")),
                ("605000", None, "5000", code_of("J1")),
            ],
        ),
    );
    assert_eq!(on3(&a, "175700"), d3("2050", "2050", "24.70"));
    assert_eq!(on3(&a, "175710"), d3("225", "225", "2.70"));
    assert_eq!(on3(&a, "175720"), d3("675", "675", "8.13"));
    assert_eq!((on(&a, "605000"), on(&a, "220900")), (dec("35000"), dec("-37950")));
    let item = |key: &str, base: &str| {
        let t = a.tax_items.iter().find(|t| t.key == key && t.base_doc == dec(base)).unwrap_or_else(|| panic!("{key} on {base}"));
        (t.rate, t.tax_doc)
    };
    assert_eq!(item("IN-ST", "10000"), (dec("6"), dec("600")));
    assert_eq!(item("IN-CI", "10000"), (dec("2.25"), dec("225")));
    assert_eq!(item("IN-CO", "20000"), (dec("0.5"), dec("100")));
    assert_eq!(item("IN-ST", "20000"), (dec("6.25"), dec("1250")));
    assert_eq!(item("IN-ST", "5000"), (dec("4"), dec("200")));

    let b = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1092.50", None), ("605000", None, "1000", in_jur("J1", "CA-LA"))]));
    assert_eq!(on3(&b, "175700"), d3("60", "4980", "60"));
    assert_eq!(on3(&b, "175710"), d3("10", "830", "10"));
    assert_eq!(on3(&b, "175720"), d3("22.50", "1867.50", "22.50"));
    assert_eq!(on3(&b, "220900"), d3("-1092.50", "-90677.50", "-1092.50"));

    let c = ok(&mut k, &jr("PI", DEC05, "INR", &[("220900", Some("V-1"), "-11025", None), ("605000", None, "10000", in_jur("J1", "CA-LA"))]));
    assert_eq!((on(&c, "175700"), on(&c, "175710"), on(&c, "175720")), (dec("700"), dec("100"), dec("225")));

    let e = refuse(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10650", None), ("605000", None, "10000", in_jur("J1", "XX"))]));
    assert!(matches!(tax_err(e), TaxRefusal::NotFound(_)));
    let e = refuse(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10650", None), ("605000", None, "10000", in_jur("J1", "NEW"))]));
    assert!(matches!(tax_err(e), TaxRefusal::NoRate { .. }));
}

fn with_manual(cur: &str, vendor: &str, net: &str, manual: &[(&str, &str)]) -> Request {
    let header = TaxHeader {
        manual: manual.iter().map(|(key, amount)| ManualTax { code: s("X1"), key: Some(s(key)), amount: dec(amount) }).collect(),
        ..Default::default()
    };
    tj("PI", NOV10, cur, &[("220900", Some("V-1"), vendor, None), ("605000", None, net, code_of("X1"))], header)
}

/// External tax engine. Code X1 decided externally ("always"): the amounts come as manual tax
/// and are taken as given (state 512.34 and city 77.77 on 10,000, where the kernel would
/// calculate 400 and 100; vendor 10,590.11); a missing level is refused. USD 1,000 with
/// state 41.11 and city 9.99: INR 3,412.13 and 829.17, vendor USD 1,051.10 / INR 87,241.30.
/// Kernel decides (default): the same amounts are refused as a deviation. Never: any manual
/// amount for the code is refused.
///
/// Rows: TAX-021.
#[test]
fn tax_021_external_tax_engine_relevance() {
    let mut k = setup();
    let off = with_manual("INR", "-10590.11", "10000", &[("IN-ST", "512.34"), ("IN-CI", "77.77")]);
    assert!(matches!(tax_err(refuse(&mut k, &off)), TaxRefusal::Deviation { .. }));

    k.config.tax.external.insert(s("X1"), ExternalRelevance::Always);
    let e = refuse(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10500", None), ("605000", None, "10000", code_of("X1"))]));
    assert!(matches!(tax_err(e), TaxRefusal::DataRequired(_)));
    let e = refuse(&mut k, &with_manual("INR", "-10512.34", "10000", &[("IN-ST", "512.34")]));
    assert!(matches!(tax_err(e), TaxRefusal::DataRequired(_)));

    let a = ok(&mut k, &off);
    assert_eq!(on3(&a, "175700"), d3("512.34", "512.34", "6.17"));
    assert_eq!((on(&a, "175720"), on(&a, "605000"), on(&a, "220900")), (dec("77.77"), dec("10000"), dec("-10590.11")));
    let st = a.tax_items.iter().find(|t| t.key == "IN-ST").expect("state item");
    assert_eq!((st.base_doc, st.tax_doc), (dec("10000"), dec("512.34")));

    let b = ok(&mut k, &with_manual("USD", "-1051.10", "1000", &[("IN-ST", "41.11"), ("IN-CI", "9.99")]));
    assert_eq!(on3(&b, "175700"), d3("41.11", "3412.13", "41.11"));
    assert_eq!(on3(&b, "175720"), d3("9.99", "829.17", "9.99"));
    assert_eq!(on3(&b, "220900"), d3("-1051.10", "-87241.30", "-1051.10"));

    k.config.tax.external.insert(s("X1"), ExternalRelevance::Never);
    let e = refuse(&mut k, &with_manual("INR", "-10500", "10000", &[("IN-ST", "400"), ("IN-CI", "100")]));
    assert!(matches!(tax_err(e), TaxRefusal::Unsupported(_)));
    let c = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10500", None), ("605000", None, "10000", code_of("X1"))]));
    assert_eq!((on(&c, "175700"), on(&c, "175720")), (dec("400"), dec("100")));
}

const NOV15: Date = Date::new(2026, 11, 15);
const NOV20: Date = Date::new(2026, 11, 20);
const NOV30: Date = Date::new(2026, 11, 30);

/// Levels of a jurisdiction for the return: state, county, city codes.
fn place(state: &str, county: &str, city: &str) -> ledger_kernel::locale::Jurisdiction {
    use ledger_kernel::locale::JurisdictionLevel;
    let lv = |level: &str, code: &str| JurisdictionLevel { level: s(level), code: s(code) };
    ledger_kernel::locale::Jurisdiction { description: String::new(), levels: vec![lv("state", state), lv("county", county), lv("city", city)] }
}

/// Return row: (level, authority, base, tax, base USD, tax USD, items).
#[allow(clippy::type_complexity)]
fn row(r: &JurisdictionRow) -> (&str, &str, Decimal, Decimal, Decimal, Decimal, usize) {
    (r.level.as_str(), r.authority.as_str(), r.base, r.tax, r.base_group, r.tax_group, r.items.len())
}

#[allow(clippy::type_complexity)]
fn rows(
    want: &[(&'static str, &'static str, &str, &str, &str, &str, usize)],
) -> Vec<(&'static str, &'static str, Decimal, Decimal, Decimal, Decimal, usize)> {
    want.iter().map(|(l, a, b, t, bg, tg, n)| (*l, *a, dec(b), dec(t), dec(bg), dec(tg), *n)).collect()
}

/// The tax item keeps the line's jurisdiction, and the return is read per level and
/// authority. Jurisdictions CA-LA (state 6 %, county 1 %, city 2.25 %; state 7 % from 1 Dec),
/// CA-SF (state 6 %, county 1.25 %, city 1.5 %) and TX-AU (state 6.25 %, city 2 %, county the
/// code's 0.5 %); levels: CA-LA = state CA, county CA-LAC, city CA-LA; CA-SF = CA, CA-SFC,
/// CA-SF; TX-AU = TX, TX-TRV, TX-AU.
///
/// - 10 Nov, INR: 10,000 in CA-LA (600 / 100 / 225), 20,000 in TX-AU (1,250 / 100 / 400),
///   5,000 without a jurisdiction (200 / 25 / 50, not in the return); vendor 37,950. USD
///   (base / 83): 120.48 (7.23 / 1.20 / 2.71) and 240.96 (15.06 / 1.20 / 4.82).
/// - 10 Nov, USD 1,000 in CA-SF: 60 / 12.50 / 15 = INR 4,980 / 1,037.50 / 1,245 on a base of
///   INR 83,000; vendor USD 1,087.50 = INR 90,262.50.
/// - 5 Dec, INR 10,000 in CA-LA: 700 / 100 / 225; vendor 11,025.
///
/// Return to 30 Nov (rows by level, authority; INR base, tax; USD base, tax):
/// city CA-LA 10,000 / 225 / 120.48 / 2.71; city CA-SF 83,000 / 1,245 / 1,000 / 15;
/// city TX-AU 20,000 / 400 / 240.96 / 4.82; county CA-LAC 10,000 / 100 / 120.48 / 1.20;
/// county CA-SFC 83,000 / 1,037.50 / 1,000 / 12.50; county TX-TRV 20,000 / 100 / 240.96 /
/// 1.20; state CA 93,000 / 5,580 / 1,120.48 / 67.23 (two items); state TX 20,000 / 1,250 /
/// 240.96 / 15.06. December alone: city CA-LA 225, county CA-LAC 100, state CA 700. Without
/// levels the row is the component key and the jurisdiction itself (IN-ST / CA-LA: 600).
///
/// Rows: TAX-020.
#[test]
fn tax_020_jurisdiction_on_the_item_and_return_by_level() {
    let mut k = setup();
    let from = Date::new(2026, 1, 1);
    k.config
        .tax
        .jurisdictions
        .insert(s("CA-LA"), rates(&[("IN-ST", from, "6"), ("IN-ST", Date::new(2026, 12, 1), "7"), ("IN-CO", from, "1"), ("IN-CI", from, "2.25")]));
    k.config.tax.jurisdictions.insert(s("CA-SF"), rates(&[("IN-ST", from, "6"), ("IN-CO", from, "1.25"), ("IN-CI", from, "1.5")]));
    k.config.tax.jurisdictions.insert(s("TX-AU"), rates(&[("IN-ST", from, "6.25"), ("IN-CI", from, "2")]));
    for (key, level) in [("IN-ST", "state"), ("IN-CO", "county"), ("IN-CI", "city")] {
        k.config.tax.jurisdiction_levels.insert(s(key), s(level));
    }
    k.config.localization.jurisdictions.insert(s("CA-LA"), place("CA", "CA-LAC", "CA-LA"));
    k.config.localization.jurisdictions.insert(s("CA-SF"), place("CA", "CA-SFC", "CA-SF"));
    k.config.localization.jurisdictions.insert(s("TX-AU"), place("TX", "TX-TRV", "TX-AU"));

    let a = ok(
        &mut k,
        &jr(
            "PI",
            NOV10,
            "INR",
            &[
                ("220900", Some("V-1"), "-37950", None),
                ("605000", None, "10000", in_jur("J1", "CA-LA")),
                ("605000", None, "20000", in_jur("J1", "TX-AU")),
                ("605000", None, "5000", code_of("J1")),
            ],
        ),
    );
    let jur_of = |base: &str| {
        let t = a.tax_items.iter().find(|t| t.key == "IN-ST" && t.base_doc == dec(base)).expect("state item");
        t.jurisdiction.clone()
    };
    assert_eq!((jur_of("10000"), jur_of("20000"), jur_of("5000")), (Some(s("CA-LA")), Some(s("TX-AU")), None));
    assert_eq!(on3(&a, "175700"), d3("2050", "2050", "24.70"));

    let b = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1087.50", None), ("605000", None, "1000", in_jur("J1", "CA-SF"))]));
    assert_eq!(on3(&b, "175700"), d3("60", "4980", "60"));
    assert_eq!(on3(&b, "175710"), d3("12.50", "1037.50", "12.50"));
    assert_eq!(on3(&b, "175720"), d3("15", "1245", "15"));
    assert_eq!(on3(&b, "605000"), d3("1000", "83000", "1000"));
    assert_eq!(on3(&b, "220900"), d3("-1087.50", "-90262.50", "-1087.50"));
    assert!(b.tax_items.iter().all(|t| t.jurisdiction.as_deref() == Some("CA-SF")));

    let c = ok(&mut k, &jr("PI", DEC05, "INR", &[("220900", Some("V-1"), "-11025", None), ("605000", None, "10000", in_jur("J1", "CA-LA"))]));
    assert_eq!((on(&c, "175700"), on(&c, "175710"), on(&c, "175720")), (dec("700"), dec("100"), dec("225")));

    let nov = jurisdiction_return(&k.config, &k.state, None, NOV30);
    assert_eq!(
        nov.iter().map(row).collect::<Vec<_>>(),
        rows(&[
            ("city", "CA-LA", "10000", "225", "120.48", "2.71", 1),
            ("city", "CA-SF", "83000", "1245", "1000", "15", 1),
            ("city", "TX-AU", "20000", "400", "240.96", "4.82", 1),
            ("county", "CA-LAC", "10000", "100", "120.48", "1.20", 1),
            ("county", "CA-SFC", "83000", "1037.50", "1000", "12.50", 1),
            ("county", "TX-TRV", "20000", "100", "240.96", "1.20", 1),
            ("state", "CA", "93000", "5580", "1120.48", "67.23", 2),
            ("state", "TX", "20000", "1250", "240.96", "15.06", 1),
        ])
    );
    assert!(nov.iter().all(|r| r.code == "J1" && r.kind == TaxKind::Input));
    let dec_rows = jurisdiction_return(&k.config, &k.state, Some(Date::new(2026, 12, 1)), Date::new(2026, 12, 31));
    assert_eq!(
        dec_rows.iter().map(|r| (r.authority.as_str(), r.tax)).collect::<Vec<_>>(),
        vec![("CA-LA", dec("225")), ("CA-LAC", dec("100")), ("CA", dec("700"))]
    );

    // Without levels: the component key and the jurisdiction itself.
    let mut plain = k.config.clone();
    plain.tax.jurisdiction_levels.clear();
    let r = jurisdiction_return(&plain, &k.state, None, NOV30);
    let st = r.iter().find(|r| r.level == "IN-ST" && r.authority == "CA-LA").expect("state row of CA-LA");
    assert_eq!((st.base, st.tax), (dec("10000"), dec("600")));
}

/// Cash discount rules per jurisdiction; vendor terms 2 % within 10 days.
///
/// Tax base net of the discount in CA-LA only (company: off). One invoice, 10,000 in CA-LA
/// taxed on 9,800 (588 / 98 / 220.50 = 906.50) and 10,000 in TX-AU on the full amount
/// (625 / 50 / 200 = 875); vendor 21,781.50. USD 1,000 in CA-LA: taxed on 980, 58.80 /
/// 9.80 / 22.05 = INR 4,880.40 / 813.40 / 1,830.15; vendor USD 1,090.65 = INR 90,523.95.
///
/// Discount on the net amount in CA-LA only (company: gross, with the tax adjustment): an
/// invoice of 10,000 in CA-LA (tax 600 + 100 + 225 = 925, vendor 10,925) is paid with 2 % of
/// the net 10,000 = 200 (paid 10,725), no tax adjustment; an invoice of 10,000 in TX-AU (tax 875, vendor
/// 10,875) gets 2 % of the gross = 217.50 (paid 10,657.50): 200 discount and input tax back
/// 12.50 / 1.00 / 4.00.
///
/// Rows: TAX-020.
#[test]
fn tax_020_cash_discount_rules_per_jurisdiction() {
    let from = Date::new(2026, 1, 1);
    let ca = || rates(&[("IN-ST", from, "6"), ("IN-CO", from, "1"), ("IN-CI", from, "2.25")]);
    let tx = rates(&[("IN-ST", from, "6.25"), ("IN-CI", from, "2")]);
    let mut k = setup();
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    k.config.tax.jurisdictions.insert(s("CA-LA"), Jurisdiction { tax_base_net_of_discount: Some(true), ..ca() });
    k.config.tax.jurisdictions.insert(s("TX-AU"), tx.clone());
    let a = ok(
        &mut k,
        &jr(
            "PI",
            NOV15,
            "INR",
            &[
                ("220900", Some("V-1"), "-21781.50", None),
                ("605000", None, "10000", in_jur("J1", "CA-LA")),
                ("605000", None, "10000", in_jur("J1", "TX-AU")),
            ],
        ),
    );
    assert_eq!((on(&a, "175700"), on(&a, "175710"), on(&a, "175720")), (dec("1213"), dec("148"), dec("420.50")));
    let st = |doc: &Document, j: &str| {
        let t = doc.tax_items.iter().find(|t| t.key == "IN-ST" && t.jurisdiction.as_deref() == Some(j)).expect("state item");
        (t.base_doc, t.tax_doc)
    };
    assert_eq!(st(&a, "CA-LA"), (dec("9800"), dec("588")));
    assert_eq!(st(&a, "TX-AU"), (dec("10000"), dec("625")));
    let b = ok(&mut k, &jr("PI", NOV15, "USD", &[("220900", Some("V-1"), "-1090.65", None), ("605000", None, "1000", in_jur("J1", "CA-LA"))]));
    assert_eq!(on3(&b, "175700"), d3("58.80", "4880.40", "58.80"));
    assert_eq!(on3(&b, "175710"), d3("9.80", "813.40", "9.80"));
    assert_eq!(on3(&b, "175720"), d3("22.05", "1830.15", "22.05"));
    assert_eq!(on3(&b, "220900"), d3("-1090.65", "-90523.95", "-1090.65"));

    let mut k = setup();
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    k.config.tax.discount_tax_adjustment = true;
    k.config.tax.jurisdictions.insert(s("CA-LA"), Jurisdiction { discount_base: Some(DiscountBase::Net), ..ca() });
    k.config.tax.jurisdictions.insert(s("TX-AU"), tx);
    let inv = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-10925", None), ("605000", None, "10000", in_jur("J1", "CA-LA"))]));
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "10725", ClearingMode::Full)));
    assert_eq!((on(&p, "952400"), on(&p, "220900")), (dec("-200"), dec("10925")));
    assert!(p.tax_items.is_empty());
    assert_eq!((on(&p, "175700"), on(&p, "175710"), on(&p, "175720")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));

    let inv = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-10875", None), ("605000", None, "10000", in_jur("J1", "TX-AU"))]));
    let p =
        ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "10657.50", ClearingMode::Full)));
    assert_eq!((on(&p, "952400"), on(&p, "220900")), (dec("-200"), dec("10875")));
    assert_eq!((on(&p, "175700"), on(&p, "175710"), on(&p, "175720")), (dec("-12.50"), dec("-1.00"), dec("-4.00")));
    assert!(p.tax_items.iter().all(|t| t.item == ItemKind::DiscountAdjustment && t.jurisdiction.as_deref() == Some("TX-AU")));
}
