//! United States pack, stage 1: jurisdiction tax codes from a rate table, the ship-to rule of
//! the posting hook, and tax items per jurisdiction. Kernel public API only.

use ledger_compliance_us::{code_name, component_key, configure, LevelAccounts, RateRow, Us, ID, SALES_TAX, SHIP_TO, VERSION};
use ledger_kernel::locale::PackStamp;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::{AccountTax, LineTax, TaxCategory};
use ledger_kernel::*;
use rust_decimal::Decimal;

const NOV15: Date = Date::new(2026, 11, 15);

fn s(x: &str) -> String {
    x.to_string()
}

/// Rate table: J1 = state S1 6.25%, county C1 1%, city T1 0.5%; J2 = state S1 6.25%,
/// county C2 1.25%, no city tax.
fn rows() -> Vec<RateRow> {
    let from = Date::new(2026, 1, 1);
    vec![
        RateRow { jurisdiction: s("J1"), state: (s("S1"), dec("6.25")), county: (s("C1"), dec("1")), city: (s("T1"), dec("0.5")), valid_from: from },
        RateRow { jurisdiction: s("J2"), state: (s("S1"), dec("6.25")), county: (s("C2"), dec("1.25")), city: (s("T2"), dec("0")), valid_from: from },
    ]
}

fn accounts() -> LevelAccounts {
    LevelAccounts { state: s("276100"), county: s("276200"), city: s("385400") }
}

/// The sample company kept in USD, with the rate table configured and sales tax switched on.
fn cfg() -> Config {
    let mut c = sample::config();
    c.local_currency = s("USD");
    c.group_currency = s("USD");
    configure(&rows(), &accounts()).apply(&mut c);
    c.tax.country = s("US");
    c.tax.accounts.insert(s("860500"), AccountTax { category: TaxCategory::OutputOnly, code_optional: false });
    c.localization.company.insert(s(SALES_TAX), s("on"));
    c
}

/// Sale to C-1: customer gross, revenue net with the jurisdiction's code; optional ship-to on
/// the customer line.
fn sale(gross: &str, net: &str, jurisdiction: &str, ship_to: Option<&str>) -> Request {
    let mut customer = JournalLine { account: s("180300"), partner: Some(s("C-1")), amount: dec(gross), ..Default::default() };
    if let Some(j) = ship_to {
        customer.attrs.insert(s(SHIP_TO), s(j));
    }
    let revenue = JournalLine { account: s("860500"), amount: -dec(net), tax: Some(LineTax::code(&code_name(jurisdiction))), ..Default::default() };
    Request::Journal(Journal {
        doc_type: s("SI"),
        date: NOV15,
        currency: s("USD"),
        text: String::new(),
        lines: vec![customer, revenue],
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

fn on(doc: &Document, account: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum()
}

fn refusal(e: Rejection) -> String {
    match e {
        Rejection::Localization { pack, reason } if pack == ID => reason,
        other => panic!("expected a refusal by the pack, got {other:?}"),
    }
}

#[test]
fn configure_builds_jurisdiction_codes_from_the_rate_table() {
    let c = cfg();
    let j1 = &c.tax.codes[&code_name("J1")];
    let comps: Vec<(String, Decimal)> = j1.components.iter().map(|x| (x.key.clone(), x.rates[0].1)).collect();
    assert_eq!(comps, vec![(component_key("state"), dec("6.25")), (component_key("county"), dec("1")), (component_key("city"), dec("0.5"))]);
    // A zero city rate adds no component.
    assert_eq!(c.tax.codes[&code_name("J2")].components.len(), 2);
    assert_eq!(c.localization.level_code("J1", "county"), Some("C1"));
    let cj = c.localization.component_jurisdiction(&code_name("J2"), &component_key("county")).unwrap_or_else(|| panic!("jurisdiction"));
    assert_eq!((cj.jurisdiction.as_str(), cj.level.as_str()), ("J2", "county"));
}

#[test]
fn sale_without_ship_to_is_refused_when_sales_tax_is_on() {
    let c = cfg();
    let st = State::default();
    let e = post_localized(&c, &st, &sale("1077.50", "1000", "J1", None), &Us).expect_err("refused");
    assert_eq!(refusal(e), "sales posting to C-1 has no ship-to jurisdiction");
    // An unknown jurisdiction is refused too.
    let e = post_localized(&c, &st, &sale("1077.50", "1000", "J1", Some("J9")), &Us).expect_err("refused");
    assert_eq!(refusal(e), "ship-to jurisdiction J9 of C-1 is not configured");
    // With sales tax off the pack does not ask for it.
    let mut off = c.clone();
    off.localization.company.remove(SALES_TAX);
    assert!(post_localized(&off, &st, &sale("1077.50", "1000", "J1", None), &Us).is_ok());
    // A posting that is not a sale (expense against bank) needs no ship-to.
    let expense = sample::journal("JE", NOV15, "USD", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert!(post_localized(&c, &st, &expense, &Us).is_ok());
}

#[test]
fn ship_to_from_customer_master_data() {
    let mut c = cfg();
    c.localization.partners.entry(s("C-1")).or_default().insert(s(SHIP_TO), s("J2"));
    // 200 in J2: state 6.25% = 12.50, county 1.25% = 2.50; customer 215.00.
    let p = post_localized(&c, &State::default(), &sale("215", "200", "J2", None), &Us).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(on(&p.document, "276100"), dec("-12.50"));
    assert_eq!(on(&p.document, "276200"), dec("-2.50"));
    assert_eq!(on(&p.document, "385400"), dec("0"));
    assert_eq!(p.document.attrs.get(SHIP_TO).map(String::as_str), Some("J2"));
}

#[test]
fn sales_tax_by_jurisdiction_level() {
    let mut k = Kernel::new(cfg());
    // 1,000 in J1: state 6.25% = 62.50, county 1% = 10.00, city 0.5% = 5.00; customer 1,077.50.
    let p = post_localized(&k.config, &k.state, &sale("1077.50", "1000", "J1", Some("J1")), &Us).unwrap_or_else(|e| panic!("{e:?}"));
    let doc = p.document.clone();
    assert_eq!(on(&doc, "276100"), dec("-62.50"));
    assert_eq!(on(&doc, "276200"), dec("-10.00"));
    assert_eq!(on(&doc, "385400"), dec("-5.00"));
    assert_eq!(on(&doc, "860500"), dec("-1000"));
    assert_eq!(on(&doc, "180300"), dec("1077.50"));
    assert_eq!(doc.attrs.get(SHIP_TO).map(String::as_str), Some("J1"));
    assert_eq!(doc.localization, Some(PackStamp { id: s(ID), version: s(VERSION) }));
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    // 200 in J2 (ship-to on the line): state 12.50, county 2.50.
    let p = post_localized(&k.config, &k.state, &sale("215", "200", "J2", Some("J2")), &Us).unwrap_or_else(|e| panic!("{e:?}"));
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // November is period 8 of fiscal year 2026 (April start).
    let by = read::tax_items_by_jurisdiction(&k.config, &k.state, 2026, 8);
    let total = |level: &str, code: &str| -> Decimal {
        by.get(&(s(level), s(code))).map(|v| v.iter().map(|(_, t)| t.tax_local.abs()).sum()).unwrap_or_default()
    };
    assert_eq!(total("state", "S1"), dec("75.00"));
    assert_eq!(total("county", "C1"), dec("10.00"));
    assert_eq!(total("county", "C2"), dec("2.50"));
    assert_eq!(total("city", "T1"), dec("5.00"));
    assert_eq!(by.len(), 4);
    assert_eq!(by.get(&(s("state"), s("S1"))).map(Vec::len), Some(2));
}
