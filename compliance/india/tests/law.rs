//! India's values for the kernel's generic mechanisms, moved out of the kernel (rules.rs): the
//! kernel refuses or does nothing without them, the pack's configuration gives the amounts the
//! kernel used to give by default. Kernel public API only; amounts worked out by hand.

use ledger_compliance_india::rules;
use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{gst, AssetRequest, RetireItem, Share, TaxLine};
use ledger_kernel::banking::PartnerPayment;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax_pay::{charges, TaxPaymentToAuthority};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn on(doc: &Document, account: &str) -> Decimal {
    doc.lines.iter().filter(|l| l.account == account).map(|l| l.local).sum()
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// Used capital goods (CGST Act s.18(6)): machine bought 10 Apr 2026 for 10,00,000 with
/// 1,80,000 input tax, sold 20 Mar 2027 for 5,00,000. Four quarters or parts: credit reduced by
/// 4 x 5 % = 20 % to 1,44,000, more than 18 % of 5,00,000 = 90,000, so 1,44,000 is payable;
/// customer 6,44,000. Without a configured rule the kernel refuses the sale.
#[test]
fn used_capital_goods_rule_comes_from_the_pack() {
    let mut c = ax::config();
    c.assets.used_goods_rule = None;
    c.assets.assets.insert(s("A1"), ax::machine("M1"));
    let mut k = Kernel::new(c);
    let mut a = ax::acquisition("A1", d(2026, 4, 10), "1000000");
    a.tax = vec![TaxLine { account: s("231520"), amount: dec("180000"), deductible: true }];
    ok(&mut k, &Request::Asset(AssetRequest::Acquisition(a)));
    let mut r = ax::sale("A1", d(2027, 3, 20), "500000");
    r.items = vec![RetireItem { asset: s("A1"), share: Share::Full }];
    r.used_goods_gst = Some(gst::UsedGoodsGst { account: s("237500"), rate: dec("18") });
    let sale = Request::Asset(AssetRequest::Retirement(r));
    assert!(k.execute(&sale).is_err(), "no rule configured: refused");

    rules::configure_used_goods(&mut k.config);
    assert_eq!(k.config.assets.used_goods_rule, Some(gst::UsedGoodsRule { reduction_pct: dec("5"), period_months: 3, part_counts: true }));
    assert_eq!(gst::periods(d(2026, 4, 10), d(2027, 3, 20), &rules::used_goods_rule()), 4);
    let doc = ok(&mut k, &sale);
    assert_eq!(on(&doc, "237500"), dec("-144000"));
    assert_eq!(on(&doc, "180300"), dec("644000"));
}

/// Tax paid to the authority on 30 Dec, due 20 Dec: 10 days late. The kernel needs a rate;
/// the pack gives 18 % a year: 9,000 x 18 % x 10 / 365 = 44.38.
#[test]
fn interest_on_tax_paid_late_comes_from_the_pack() {
    let c = sample::config();
    let r = TaxPaymentToAuthority {
        date: d(2026, 12, 30),
        doc_type: s("JE"),
        bank: s("111400"),
        due: d(2026, 12, 20),
        heads: [(s("CGST"), dec("9000"))].into_iter().collect(),
        interest_pct: None,
        late_fee: BTreeMap::new(),
        reference: None,
    };
    assert!(matches!(charges(&c, &r, "CGST", dec("9000")), Err(Rejection::Tax(_))));
    let r = rules::with_gst_interest(r);
    assert_eq!(r.interest_pct, Some(dec("18")));
    assert_eq!(charges(&c, &r, "CGST", dec("9000")).unwrap_or_else(|e| panic!("{e:?}")), (dec("44.38"), dec("0")));
}

fn msme_kernel() -> Kernel {
    let mut c = sample::config();
    for (code, days) in [("N45", 45), ("N60", 60)] {
        let mut t = c.payment_terms.get("N30").cloned().unwrap_or_else(|| panic!("N30"));
        t.description = s(code);
        if let Some(e) = t.entries.first_mut() {
            e.net_days = days;
        }
        c.payment_terms.insert(s(code), t);
    }
    if let Some(p) = c.partners.get_mut("V-1") {
        p.payment_terms = Some(s("N45"));
        p.interest = None;
    }
    // V-1 is a micro enterprise (payment data flag).
    c.banking.partners.insert(s("V-1"), PartnerPayment { msme: true, ..Default::default() });
    Kernel::new(c)
}

fn bill(k: &mut Kernel, terms: Option<&str>) -> Result<Document, Rejection> {
    let mut r = sample::journal("JE", d(2026, 10, 1), "INR", &[("220900", Some("V-1"), "-100000"), ("600500", None, "100000")]);
    if let Request::Journal(j) = &mut r {
        if let Some(l) = j.lines.first_mut() {
            l.terms = terms.map(s);
        }
    }
    let doc = k.execute(&r)?;
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    Ok(doc)
}

fn pay(k: &mut Kernel, b: &Document) {
    let c = Clearing {
        date: d(2026, 12, 15),
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("220900"),
        partner: Some(s("V-1")),
        items: vec![ItemRef { document: b.number.clone(), line: 1 }],
        bank: Some((s("111400"), dec("100000"))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    };
    ok(k, &Request::Clearing(c));
}

/// Micro supplier V-1, terms 45 days: bill of 1 Oct due 15 Nov, paid 15 Dec (30 days late).
/// Bank rate 6.5 %: interest at 3 x 6.5 = 19.5 %. With the pack: compound with monthly rests,
/// one whole month = 1,00,000 x 19.5 % / 12 = 1,625.00; 60-day terms are refused. Without the
/// pack's configuration (the same rate as simple interest): 1,00,000 x 19.5 % x 30 / 365 =
/// 1,602.74, and 60-day terms are accepted.
#[test]
fn small_supplier_rules_come_from_the_pack() {
    let mut plain = msme_kernel();
    let mut simple = rules::msme_interest_terms(dec("6.5"), d(2020, 1, 1));
    simple.compounding = None;
    plain.config.interest_terms.insert(s("MSME"), simple);
    if let Some(p) = plain.config.partners.get_mut("V-1") {
        p.interest = Some(s("MSME"));
    }
    assert!(bill(&mut plain, Some("N60")).is_ok(), "no limit in the kernel");
    let b = bill(&mut plain, None).unwrap_or_else(|e| panic!("{e:?}"));
    pay(&mut plain, &b);
    let i = interest::run(&plain.config, &plain.state, "V-1", d(2026, 12, 31), &BTreeMap::new()).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<_> = i.items.iter().filter(|x| x.item.document == b.number).map(|x| (x.from, x.to, x.days, x.amount)).collect();
    assert_eq!(got, vec![(d(2026, 11, 15), d(2026, 12, 15), 30, dec("1602.74"))]);

    let mut k = msme_kernel();
    rules::configure_msme(&mut k.config, "MSME", dec("6.5"), d(2020, 1, 1));
    assert_eq!(k.config.partners.get("V-1").and_then(|p| p.interest.clone()), Some(s("MSME")));
    assert_eq!(k.config.banking.msme_max_days, Some(45));
    assert_eq!(bill(&mut k, Some("N60")).err(), Some(Rejection::MsmeTermsTooLong { terms: s("N60"), days: 60 }));
    let b = bill(&mut k, None).unwrap_or_else(|e| panic!("{e:?}"));
    pay(&mut k, &b);
    let i = interest::run(&k.config, &k.state, "V-1", d(2026, 12, 31), &BTreeMap::new()).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<_> = i.items.iter().map(|x| (x.from, x.to, x.days, x.amount)).collect();
    assert_eq!(got, vec![(d(2026, 11, 15), d(2026, 12, 15), 30, dec("1625.00"))]);
}

/// Cheques: the kernel has no validity; the pack sets three months (90 days).
#[test]
fn cheque_validity_comes_from_the_pack() {
    let mut c = sample::config();
    assert_eq!(c.banking.cheque_validity_days, None);
    rules::configure_banking(&mut c);
    assert_eq!(c.banking.cheque_validity_days, Some(90));
}
