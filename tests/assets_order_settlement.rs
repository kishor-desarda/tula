//! Settlement of investment orders to fixed assets and to assets under construction
//! (the assets and controlling spec AST-044, AST-B15, AST-B55). Amounts in INR computed by hand.

mod controlling_common;

use ledger_kernel::assets;
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use controlling_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

/// Controlling test company with the asset register of the asset tests: machines M-1, M-2
/// (class maintenance, areas 01 book in real time and 15 income tax), asset under construction C-1;
/// investment orders IO-A (to M-1), IO-B (to M-1, profile keeping interest out of area 15) and
/// IO-C (to C-1); interest on investment financing 662100 is a primary cost type.
fn kernel_with_assets() -> Kernel {
    let mut c = cfg();
    let a = assets::sample::config();
    for (no, acc) in a.accounts {
        c.accounts.entry(no).or_insert(acc);
    }
    for (id, series) in a.series {
        c.series.entry(id).or_insert(series);
    }
    c.assets = a.assets;
    let mut interest = Account::new("Interest on investment financing", AccountKind::Gl, false);
    interest.pl_type = Some(s("X"));
    c.accounts.insert(s("662100"), interest);
    c.controlling.cost_elements.insert(s("662100"), CostElement { name: s("Interest on investment financing"), category: ElementCategory::Primary });
    c.assets.assets.insert(s("M-1"), assets::sample::machine("Winder"));
    c.assets.assets.insert(s("M-2"), assets::sample::machine("Calender"));
    c.assets.assets.insert(s("C-1"), assets::sample::asset_of("CWIP", "Calender under construction"));
    let mut spa = c.controlling.settlement_profiles.get("SP").cloned().unwrap_or_default();
    spa.area_exclusions.insert(s("15"), [s("662100")].into_iter().collect::<BTreeSet<String>>());
    c.controlling.settlement_profiles.insert(s("SPA"), spa);
    for (id, to, profile) in [("IO-A", "M-1", "SP"), ("IO-B", "M-1", "SPA"), ("IO-C", "C-1", "SP")] {
        let mut o = order_master("Investment", OrderKind::Investment);
        o.settlement_profile = Some(s(profile));
        o.settlement = vec![pct(Receiver::Asset(s(to)), "100")];
        c.controlling.orders.insert(s(id), o);
    }
    Kernel::new(c)
}

fn cost(k: &mut Kernel, order: &str, date: Date, expense: &str, interest: &str) {
    let total = (-(dec(expense) + dec(interest))).to_string();
    let mut lines = vec![l("600500", expense).order(order)];
    if !dec(interest).is_zero() {
        lines.push(l("662100", interest).order(order));
    }
    lines.push(l("111400", &total));
    ok(k, &journal(date, lines));
}

fn register(k: &Kernel, asset: &str, area: &str) -> Decimal {
    assets::report::register(&k.config, &k.state, asset, area).map(|t| t.apc()).unwrap_or_else(|e| panic!("{e:?}"))
}

fn area_values(doc: &Document) -> Vec<(String, String, Decimal)> {
    doc.assets.as_ref().map(|a| a.values.iter().map(|v| (v.asset.clone(), v.area.clone(), v.amount)).collect()).unwrap_or_default()
}

#[test]
fn assets_b15_settlement_of_investment_order_to_asset() {
    let mut k = kernel_with_assets();
    release(&mut k, Obj::order("IO-A"), d(2026, 5, 1));
    // Costs 40,000 and interest 10,000 on the order, settled in full to machine M-1.
    cost(&mut k, "IO-A", d(2026, 6, 10), "40000", "10000");
    let doc = ok(&mut k, &settle(Obj::order("IO-A"), d(2026, 6, 30), true));
    // Dr plant and machinery 50,000 / Cr settlement of orders 50,000.
    assert_eq!(by_account(&doc), amounts(&[("140710", "50000"), ("736600", "-50000")]));
    assert!(doc.lines.iter().any(|x| x.account == "140710" && x.asset.as_deref() == Some("M-1")));
    // Capitalised in every area the machine is managed in; the group area 30 keeps USD
    // (50,000 / 83 = 602.41).
    assert_eq!(area_values(&doc), vec![(s("M-1"), s("01"), dec("50000")), (s("M-1"), s("15"), dec("50000")), (s("M-1"), s("30"), dec("602.41"))]);
    assert_eq!(register(&k, "M-1", "01"), dec("50000"));
    assert_eq!(register(&k, "M-1", "15"), dec("50000"));
    assert_eq!(obj_bal(&k, &Obj::order("IO-A")), Decimal::ZERO);
    // Reversal takes the value out of the register again.
    ok(&mut k, &reverse(&doc.number, d(2026, 6, 30)));
    assert_eq!(register(&k, "M-1", "01"), Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::order("IO-A")), dec("50000"));
    // An unknown receiving asset is refused.
    let mut c = k.config.clone();
    if let Some(o) = c.controlling.orders.get_mut("IO-A") {
        o.settlement = vec![pct(Receiver::Asset(s("NO-SUCH")), "100")];
    }
    let mut k2 = Kernel { config: c, state: k.state.clone() };
    let e = refused(&mut k2, &settle(Obj::order("IO-A"), d(2026, 7, 31), true));
    assert_eq!(e, Rejection::Asset(assets::AssetError::UnknownAsset(s("NO-SUCH"))));
}

#[test]
fn assets_b55_values_per_area_interest_only_in_book() {
    let mut k = kernel_with_assets();
    release(&mut k, Obj::order("IO-B"), d(2026, 5, 1));
    cost(&mut k, "IO-B", d(2026, 6, 10), "40000", "10000");
    let doc = ok(&mut k, &settle(Obj::order("IO-B"), d(2026, 6, 30), true));
    // The book area takes 50,000 (borrowing cost capitalised, Ind AS 23); the income-tax area
    // only the 40,000 without the interest.
    assert_eq!(area_values(&doc), vec![(s("M-1"), s("01"), dec("50000")), (s("M-1"), s("15"), dec("40000")), (s("M-1"), s("30"), dec("602.41"))]);
    assert_eq!(by_account(&doc), amounts(&[("140710", "50000"), ("736600", "-50000")]));
    assert_eq!(register(&k, "M-1", "15"), dec("40000"));
    // Keeping the interest out of the leading area 01 is refused with a reason.
    let mut c = k.config.clone();
    if let Some(p) = c.controlling.settlement_profiles.get_mut("SPA") {
        p.area_exclusions.insert(s("01"), [s("662100")].into_iter().collect::<BTreeSet<String>>());
    }
    let mut k2 = Kernel { config: c, state: k.state.clone() };
    release(&mut k2, Obj::order("IO-A"), d(2026, 7, 1));
    if let Some(o) = k2.config.controlling.orders.get_mut("IO-A") {
        o.settlement_profile = Some(s("SPA"));
    }
    cost(&mut k2, "IO-A", d(2026, 7, 10), "1000", "500");
    let e = refused(&mut k2, &settle(Obj::order("IO-A"), d(2026, 7, 31), true));
    assert_eq!(controlling_refusal(e), ControllingRejection::Invalid("cost types cannot be kept out of the leading asset depreciation book"));
}

#[test]
fn assets_044_cwip_fed_by_investment_order_then_capitalised() {
    let mut k = kernel_with_assets();
    release(&mut k, Obj::order("IO-C"), d(2026, 5, 1));
    // Periodic settlement of the order to the asset under construction: June 30,000, July
    // 20,000.
    cost(&mut k, "IO-C", d(2026, 6, 10), "30000", "0");
    let june = ok(&mut k, &settle(Obj::order("IO-C"), d(2026, 6, 30), false));
    assert_eq!(by_account(&june), amounts(&[("148400", "30000"), ("736600", "-30000")]));
    cost(&mut k, "IO-C", d(2026, 7, 10), "20000", "0");
    ok(&mut k, &settle(Obj::order("IO-C"), d(2026, 7, 31), false));
    assert_eq!(register(&k, "C-1", "01"), dec("50000"));
    assert_eq!(bal(&k, "148400"), dec("50000"));
    // Final settlement of the asset under construction to machine M-2.
    let r = assets::Settlement {
        cwip: s("C-1"),
        date: d(2026, 8, 31),
        value_date: None,
        lines: Vec::new(),
        rules: vec![assets::SettleRule { receiver: assets::Receiver::Asset(s("M-2")), pct: Some(dec("100")), equivalence: None, amount: None }],
        text: String::new(),
    };
    let fin = ok(&mut k, &Request::Asset(assets::AssetRequest::Settlement(r)));
    assert_eq!(by_account(&fin), amounts(&[("140710", "50000"), ("148400", "-50000")]));
    assert_eq!(register(&k, "C-1", "01"), Decimal::ZERO);
    assert_eq!(register(&k, "M-2", "01"), dec("50000"));
    assert_eq!(register(&k, "M-2", "15"), dec("50000"));
}
