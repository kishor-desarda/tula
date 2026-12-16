//! India pack, stage 1: the configuration builder gives the regional split of one rate, and a
//! sale posted through the hook is split and stamped. Kernel public API only.

use ledger_compliance_india::{code_names, configure, India, RateAccounts, ID, VERSION};
use ledger_kernel::locale::PackStamp;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::{AccountTax, LineTax, PartnerTax, Registration, TaxCategory};
use ledger_kernel::*;

const NOV15: Date = Date::new(2026, 11, 15);

fn s(x: &str) -> String {
    x.to_string()
}

fn accounts() -> RateAccounts {
    RateAccounts { central: (s("380900"), s("232010")), state: (s("381800"), s("235000")), integrated: (s("382700"), s("235500")) }
}

fn cfg() -> Config {
    let mut c = sample::config();
    configure("G18", dec("18"), Date::new(2017, 7, 1), &accounts()).apply(&mut c);
    let t = &mut c.tax;
    t.country = s("IN");
    t.accounts.insert(s("860500"), AccountTax { category: TaxCategory::OutputOnly, code_optional: false });
    t.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
    t.default_business_place = Some(s("MH"));
    t.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("27AABCC1111C1Z1")), state: Some(s("27")), ..Default::default() });
    c
}

fn sale(code: &str) -> Request {
    let line = |a: &str, p: Option<&str>, amt: &str, tax: Option<LineTax>| JournalLine {
        account: s(a),
        partner: p.map(s),
        amount: dec(amt),
        tax,
        ..Default::default()
    };
    Request::Journal(Journal {
        doc_type: s("SI"),
        date: NOV15,
        currency: s("INR"),
        text: String::new(),
        lines: vec![line("180300", Some("C-1"), "118000", None), line("860500", None, "-100000", Some(LineTax::code(code)))],
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

fn on(doc: &Document, account: &str) -> rust_decimal::Decimal {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum()
}

#[test]
fn configure_splits_one_rate_into_regional_codes() {
    let c = cfg();
    let [out_intra, out_inter, in_intra, in_inter] = code_names("G18");
    let rates =
        |code: &str| -> Vec<(String, rust_decimal::Decimal)> { c.tax.codes[code].components.iter().map(|x| (x.key.clone(), x.rates[0].1)).collect() };
    // 18% = 9% central + 9% state within a state, 18% integrated between states.
    assert_eq!(rates(&out_intra), vec![(s("G18-OUT-CGST"), dec("9")), (s("G18-OUT-SGST"), dec("9"))]);
    assert_eq!(rates(&out_inter), vec![(s("G18-OUT-IGST"), dec("18"))]);
    assert_eq!(rates(&in_intra), vec![(s("G18-IN-CGST"), dec("9")), (s("G18-IN-SGST"), dec("9"))]);
    assert_eq!(rates(&in_inter), vec![(s("G18-IN-IGST"), dec("18"))]);
    assert!(c.account_determination.iter().any(|r| r.modifier.as_deref() == Some("G18-OUT-CGST") && r.account == "380900"));
}

#[test]
fn intra_state_sale_through_the_pack_is_split_and_stamped() {
    let mut k = Kernel::new(cfg());
    // 1,00,000 at 18% within the state: central 9,000 + state 9,000; customer 1,18,000.
    let [out_intra, ..] = code_names("G18");
    let p = post_localized(&k.config, &k.state, &sale(&out_intra), &India).unwrap_or_else(|e| panic!("{e:?}"));
    let doc = p.document.clone();
    assert_eq!(on(&doc, "380900"), dec("-9000"));
    assert_eq!(on(&doc, "381800"), dec("-9000"));
    assert_eq!(on(&doc, "860500"), dec("-100000"));
    assert_eq!(on(&doc, "180300"), dec("118000"));
    assert_eq!(doc.localization, Some(PackStamp { id: s(ID), version: s(VERSION) }));
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // The read API lists the two tax items of November (period 8).
    let items: Vec<_> = read::tax_items(&k.state, 2026, 8).map(|(_, t)| (t.key.clone(), t.tax_local.abs())).collect();
    assert_eq!(items, vec![(s("G18-OUT-CGST"), dec("9000")), (s("G18-OUT-SGST"), dec("9000"))]);
    // The same sale without the pack posts the same amounts, unstamped.
    let plain = post(&k.config, &State::default(), &sale(&out_intra)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(plain.document.localization, None);
    assert_eq!(on(&plain.document, "380900"), dec("-9000"));
}

/// Ind AS 40 allows only the cost model for investment property: with a property under the
/// fair value model every real-estate request is refused by the hook; under the cost model the
/// hook lets it through.
#[test]
fn investment_property_cost_model_only() {
    use ledger_kernel::locale::Localization;
    use ledger_kernel::property::{FairValue, Model, Property, PropertyConfig, PropertyRequest};
    use ledger_kernel::state::State;
    let req =
        Request::Property(Box::new(PropertyRequest::FairValue(FairValue { property: s("P"), date: NOV15, fair_value: dec("100"), level: None })));
    let with = |model: Model| {
        let mut c = sample::config();
        let p = Property { investment: true, model, ..Property::default() };
        c.property = Some(PropertyConfig { properties: [(s("P"), p)].into_iter().collect(), ..PropertyConfig::default() });
        c
    };
    let e = India.check(&with(Model::FairValue), &State::default(), &req).expect_err("fair value model refused");
    assert!(matches!(e, Rejection::Localization { ref pack, .. } if pack == ID), "{e:?}");
    assert!(India.check(&with(Model::Cost), &State::default(), &req).is_ok());
}
