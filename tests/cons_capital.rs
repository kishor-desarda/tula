//! Group consolidation, third part (the consolidation spec): capital changes in a
//! subsidiary (CON-080), transfers of shares inside the group (CON-081), common-control
//! combinations by pooling of interests (CON-082), impairment of investments and its reversal
//! (CON-083), deferred tax on fair-value adjustments and eliminations (CON-084) and the
//! automatic equity entry for the gain on a partial sale (CON-058). Amounts in INR (USD where
//! stated) computed by hand in the comments.

mod cons_common;

use ledger_kernel::consol::*;
use ledger_kernel::{Date, Kernel};
use cons_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

const APR: Date = Date::new(2026, 4, 1);
const JUN: Date = Date::new(2026, 6, 1);
const SEP: Date = Date::new(2026, 9, 30);

fn add_item(cfg: &mut ConsConfig, id: &str, kind: ItemKind) {
    cfg.items.insert(s(id), Item { name: s(id), kind, partner_required: false, oci: false, not_reclassified: false, cash_flow: None });
}

fn s2_only() -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs02("600000");
    (w, config(vec![parent(), u_gs02("600000")]))
}

fn capital(equity: &[(&str, &str)], subscription: &str, share: Option<&str>, rate: Option<&str>, date: Option<Date>) -> CapitalChange {
    CapitalChange {
        equity: equity.iter().map(|(i, x)| (s(i), n(x))).collect(),
        subscription: n(subscription),
        share: share.map(n),
        rate: rate.map(n),
        date,
        holder: None,
        seller_share: None,
    }
}

fn with_acq(cfg: &mut ConsConfig, unit: &str, f: impl FnOnce(&mut Acquisition)) {
    let u = cfg.units.iter_mut().find(|u| u.company == unit).unwrap_or_else(|| panic!("no unit {unit}"));
    f(u.acquisition.as_mut().unwrap_or_else(|| panic!("no acquisition of {unit}")));
}

// ---------------------------------------------------------------- CON-080 capital changes

/// GS02 (80 %) issues 1,00,000 of new capital on 1 June 2026; the parent subscribes its 80 %
/// (80,000), outside holders the other 20,000. The group's 80,000 of the new capital is
/// eliminated against the parent's investment; nothing is left over. The NCI step gives the
/// NCI 20 % of the post-acquisition capital (20,000) and of the profit (20,000):
/// NCI 1,40,000 + 40,000 = 1,80,000.
#[test]
fn con_080_proportional_capital_increase() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GS02"), JUN, "INR", None, &[("111400", "100000", None), ("452400", "-100000", None)]);
    post(w.k("GP01"), JUN, "INR", None, &[("202800", "80000", None), ("111400", "-80000", None)]);
    with_acq(&mut cfg, "GS02", |a| a.capital.push(capital(&[("EQ-CAP", "-100000")], "80000", None, None, Some(JUN))));
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "capital increase in GS02 (80 % held)");
    assert_eq!(lines(e), vec![l("GS02", "EQ-CAP", "80000"), l("GP01", "BS-INV", "-80000")]);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("EQ-NCI"), n("-180000"));
    assert_eq!(r.total("BS-GW"), n("40000"));
    assert_eq!(r.profit_nci, n("20000"));
}

/// GS02 (80 %, net assets 7,00,000 at the start of the year, NCI 1,40,000) issues 3,00,000 of
/// new capital at the start of the year; only the parent subscribes and holds 85 % after it.
/// NCI moved pro rata: 1,40,000 x 5 / 20 = 35,000. Eliminated: 85 % of 3,00,000 = 2,55,000
/// against the investment of 3,00,000; the 10,000 left is an equity transaction (Ind AS
/// 110.23): NCI after the issue 15 % of 10,00,000 = 1,50,000 = 1,40,000 + 10,000.
/// NCI at the end: 1,40,000 - 35,000 + 15 % of (3,00,000 + 1,00,000 profit) = 1,65,000.
#[test]
fn con_080_non_proportional_capital_increase_changes_the_nci() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GS02"), APR, "INR", None, &[("111400", "300000", None), ("452400", "-300000", None)]);
    post(w.k("GP01"), APR, "INR", None, &[("202800", "300000", None), ("111400", "-300000", None)]);
    with_acq(&mut cfg, "GS02", |a| a.capital.push(capital(&[("EQ-CAP", "-300000")], "300000", Some("85"), None, None)));
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "capital increase in GS02 (85 % held)");
    assert_eq!(
        lines(e),
        vec![l("GS02", "EQ-CAP", "255000"), l("GS02", "EQ-NCI", "35000"), l("GP01", "BS-INV", "-300000"), l("GP01", "EQ-RE", "10000")]
    );
    assert_eq!(r.total("EQ-NCI"), n("-165000"));
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.profit_nci, n("15000"));
    assert_eq!(r.entity("GS02").map(|x| x.kind), Some(EntityKind::IndianSubsidiary));
}

/// GS01 (USD, 100 %) issues USD 100 of capital on 10 November 2026; the parent pays INR 8,300
/// (rate 83 that day). The run translates the year's capital movement at the average rate 82
/// (8,200): 8,200 eliminated from capital, the 100 currency difference to the translation
/// reserve. Translation reserve of GS01: cash USD 1,100 x 84 = 92,400, loan -33,600, capital
/// -40,000 - 8,200, revenue -24,600, expense 16,400: plug -2,400; with the 100: -2,300.
#[test]
fn con_080_capital_increase_of_a_foreign_unit() {
    let mut w = World::new();
    w.gs01("40000");
    post(w.k("GS01"), NOV, "USD", None, &[("111400", "100", None), ("452400", "-100", None)]);
    post(w.k("GP01"), NOV, "INR", None, &[("202800", "8300", None), ("111400", "-8300", None)]);
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    with_acq(&mut cfg, "GS01", |a| a.capital.push(capital(&[("EQ-CAP", "-100")], "8300", None, Some("83"), Some(NOV))));
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Investment)[1]),
        vec![l("GS01", "EQ-CAP", "8200"), l("GS01", "EQ-FCTR", "100"), l("GP01", "BS-INV", "-8300")]
    );
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("EQ-FCTR"), n("-2300"));
}

/// A capital reduction: GS02 repays 1,00,000 of capital at the start of the year, 80,000 to
/// the parent (which reduces its investment) and 20,000 to outside holders. 80,000 of the
/// debit to capital is the group's and is eliminated against the investment; the NCI's 20,000
/// leaves the NCI through the NCI step: 1,40,000 - 20,000 + 20,000 profit = 1,40,000.
#[test]
fn con_080_capital_reduction() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GS02"), APR, "INR", None, &[("452400", "100000", None), ("111400", "-100000", None)]);
    post(w.k("GP01"), APR, "INR", None, &[("111400", "80000", None), ("202800", "-80000", None)]);
    with_acq(&mut cfg, "GS02", |a| a.capital.push(capital(&[("EQ-CAP", "100000")], "-80000", None, None, None)));
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "capital reduction in GS02 (80 % held)");
    assert_eq!(lines(e), vec![l("GS02", "EQ-CAP", "-80000"), l("GP01", "BS-INV", "80000")]);
    assert_eq!(r.total("EQ-NCI"), n("-140000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
}

/// Capital changes of an associate are modelled now (CON-087); a unit kept out of the
/// consolidation is not a unit of the run, so a not-consolidated unit is the only method left.
#[test]
fn con_080_capital_change_of_an_associate_accepted() {
    let mut w = World::new();
    w.ga01();
    let mut cfg = config(vec![parent(), u_ga01()]);
    with_acq(&mut cfg, "GA01", |a| a.capital.push(capital(&[("EQ-CAP", "-1000")], "300", None, None, None)));
    // 30 % of 1,000 = 300 = the subscription: no dilution entry.
    let r = run(&cfg, &w);
    assert_eq!(r.entries_at(Level::EquityMethod).len(), 1);
}

// ---------------------------------------------------------------- CON-058 gain to equity

/// The parent sells 10 % of GS02 (cost 75,000) for 90,000 and books a gain of 15,000. The
/// stake change moves 70,000 of NCI as before; the run itself now moves the 15,000 gain from
/// profit to retained earnings (no manual entry). Retained earnings at the investment level:
/// 2,00,000 (pre-acquisition reserves eliminated) - 5,000 - 15,000 = 1,80,000.
#[test]
fn con_058_gain_on_partial_sale_moved_to_equity_automatically() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GP01"), APR, "INR", None, &[("111400", "90000", None), ("202800", "-75000", None), ("894900", "-15000", None)]);
    with_acq(&mut cfg, "GS02", |a| {
        a.changes.push(StakeChange {
            share: n("70"),
            consideration: n("-75000"),
            net_assets: n("700000"),
            date: None,
            gain: Some(SaleGain { item: s("PL-GAIN"), amount: n("15000") }),
            holder: None,
        });
    });
    let r = run(&cfg, &w);
    let inv = r.entries_at(Level::Investment);
    assert_eq!(lines(inv[1]), vec![l("GS02", "EQ-NCI", "-70000"), l("GP01", "BS-INV", "75000"), l("GP01", "EQ-RE", "-5000")]);
    assert_eq!(inv[2].text, "gain on the sale of shares in GS02 moved to equity");
    assert_eq!(lines(inv[2]), vec![l("GP01", "PL-GAIN", "15000"), l("GP01", "EQ-RE", "-15000")]);
    assert!(r.entries_at(Level::Consolidation).is_empty());
    assert_eq!(r.total("PL-GAIN"), Decimal::ZERO);
    assert_eq!(r.level("EQ-RE", Level::Investment), n("180000"));
    assert_eq!(r.total("EQ-NCI"), n("-240000"));
    assert_eq!(r.profit, n("100000"));
}

// ---------------------------------------------------------------- CON-081 transfers

/// GS03 (75 % held by GS02, which the parent holds at 80 %) is sold by GS02 to the parent at
/// the start of the year for 1,60,000; GS02 books a gain of 10,000 (cost 1,50,000). Entry: the
/// parent's price eliminated against the carried cost, GS02's gain eliminated; GS02's NCI got
/// 20 % of the gain (2,000) through GS02's profit: moved out of NCI profit to the owners.
/// GS03 is now held 75 % directly: NCI 25 %. NCI: GS02 1,40,000 + 20 % of 1,10,000 = 1,62,000;
/// GS03 50,000 + 25 % of 40,000 = 60,000; total 2,22,000 (= 20 % of GS02's 8,10,000 own net
/// assets + 25 % of GS03's 2,40,000). NCI profit 22,000 - 2,000 + 10,000 = 30,000.
#[test]
fn con_081_transfer_from_a_subsidiary_to_the_parent() {
    let mut w = World::new();
    w.gs02("600000");
    w.gs03();
    post(w.k("GS02"), APR, "INR", None, &[("111400", "160000", None), ("202800", "-150000", None), ("894900", "-10000", None)]);
    post(w.k("GP01"), APR, "INR", None, &[("202800", "160000", None), ("111400", "-160000", None)]);
    let mut u3 = u_gs03();
    u3.held_by = None;
    let mut cfg = config(vec![parent(), u_gs02("600000"), u3]);
    with_acq(&mut cfg, "GS03", |a| {
        a.transfer = Some(ShareTransfer {
            from: s("GS02"),
            price: n("160000"),
            cost: None,
            gain_item: s("PL-GAIN"),
            investment_item: None,
            date: None,
            share: None,
        });
    });
    let r = run(&cfg, &w);
    let inv = r.entries_at(Level::Investment);
    assert_eq!(lines(inv[1]), vec![l("GS03", "EQ-CAP", "200000"), l("GP01", "BS-INV", "-150000"), l("GS03", "EQ-NCI", "-50000")]);
    assert_eq!(inv[2].text, "transfer of the shares in GS03 from GS02 to GP01");
    assert_eq!(
        lines(inv[2]),
        vec![
            l("GP01", "BS-INV", "-160000"),
            l("GP01", "BS-INV", "150000"),
            l("GS02", "PL-GAIN", "10000"),
            l("GS02", "EQ-NCIP", "-2000"),
            l("GP01", "EQ-RE", "2000"),
        ]
    );
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("PL-GAIN"), Decimal::ZERO);
    assert_eq!(r.total("EQ-NCI"), n("-222000"));
    assert_eq!((r.profit, r.profit_nci), (n("140000"), n("30000")));
}

/// The parent sells GS03 (75 %, cost 1,50,000) to GS02 (80 %) at the start of the year for
/// 1,60,000 and books a gain of 10,000. GS03 is now held through GS02: group share 60 %, NCI
/// 40 %. GS02's NCI holds 20 % of GS02's equity, which now carries the investment at the
/// price; only the carried cost stands for GS03's net assets, so 20 % of the 10,000 (2,000)
/// is taken from the NCI. NCI: GS02 1,40,000 + 20,000 = 1,60,000; GS03 50,000 + 40 % of
/// 40,000 = 66,000; less 2,000: 2,24,000 (= 20 % of GS02's 6,40,000 net assets without the
/// investment + 40 % of GS03's 2,40,000).
#[test]
fn con_081_transfer_from_the_parent_to_a_subsidiary() {
    let mut w = World::new();
    w.gs02("600000");
    let mut k = Kernel::new(company("GS03", "INR"));
    post(&mut k, ACQ, "INR", None, &[("111400", "200000", None), ("452400", "-200000", None)]);
    post(&mut k, NOV, "INR", None, &[("111400", "40000", None), ("860500", "-40000", None)]);
    w.kernels.insert(s("GS03"), k);
    post(w.k("GP01"), ACQ, "INR", None, &[("202800", "150000", None), ("111400", "-150000", None)]);
    post(w.k("GP01"), APR, "INR", None, &[("111400", "160000", None), ("202800", "-150000", None), ("894900", "-10000", None)]);
    post(w.k("GS02"), APR, "INR", None, &[("202800", "160000", None), ("111400", "-160000", None)]);
    let mut cfg = config(vec![parent(), u_gs02("600000"), u_gs03()]);
    with_acq(&mut cfg, "GS03", |a| {
        a.transfer = Some(ShareTransfer {
            from: s("GP01"),
            price: n("160000"),
            cost: None,
            gain_item: s("PL-GAIN"),
            investment_item: None,
            date: None,
            share: None,
        });
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Investment)[2]),
        vec![
            l("GS02", "BS-INV", "-160000"),
            l("GS02", "BS-INV", "150000"),
            l("GP01", "PL-GAIN", "10000"),
            l("GS02", "EQ-NCI", "2000"),
            l("GP01", "EQ-RE", "-2000"),
        ]
    );
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-NCI"), n("-224000"));
    assert_eq!((r.profit, r.profit_nci), (n("140000"), n("36000")));
}

#[test]
fn con_081_transfer_to_itself_refused() {
    let mut w = World::new();
    w.gs02("600000");
    w.gs03();
    let mut cfg = config(vec![parent(), u_gs02("600000"), u_gs03()]);
    with_acq(&mut cfg, "GS03", |a| {
        a.transfer = Some(ShareTransfer {
            from: s("GS02"),
            price: n("160000"),
            cost: None,
            gain_item: s("PL-GAIN"),
            investment_item: None,
            date: None,
            share: None,
        });
    });
    assert_eq!(refused(&cfg, &w), vec![s("unit GS03: the seller of its shares must be another unit than the new holder and the unit itself")]);
}

// ---------------------------------------------------------------- CON-082 pooling

/// GS02 under common control: its capital 5,00,000 and reserves 2,00,000 are combined at
/// carrying amounts; the parent pays 6,00,000 on 30 September 2026 for 80 %.
fn pooling_world() -> (World, ConsConfig) {
    let mut w = World::new();
    let mut k = Kernel::new(company("GS02", "INR"));
    post(&mut k, ACQ, "INR", None, &[("111400", "500000", None), ("452400", "-500000", None)]);
    post(&mut k, ACQ, "INR", None, &[("111400", "200000", None), ("860500", "-200000", None)]);
    post(&mut k, NOV, "INR", None, &[("111400", "300000", None), ("860500", "-300000", None)]);
    post(&mut k, NOV, "INR", None, &[("600500", "200000", None), ("111400", "-200000", None)]);
    w.kernels.insert(s("GS02"), k);
    post(w.k("GP01"), SEP, "INR", None, &[("202800", "600000", None), ("111400", "-600000", None)]);
    let mut u = u_gs02("600000");
    if let Some(a) = u.acquisition.as_mut() {
        a.date = SEP;
        a.common_control = Some(CommonControl { capital_items: vec![s("EQ-CAP")] });
    }
    (w, config(vec![parent(), u]))
}

/// Pooling at 80 %: capital 5,00,000 eliminated in full; the NCI takes 20 % of capital and
/// reserves (1,00,000 + 40,000 = 1,40,000); the investment 6,00,000 less the group's 80 % of
/// the capital (4,00,000) = 2,00,000 to the capital reserve (debit). No goodwill. The 1,60,000
/// group share of GS02's reserves stays in retained earnings; the whole year's profit
/// 1,00,000 is consolidated although the combination was on 30 September.
#[test]
fn con_082_common_control_pooling_of_interests() {
    let (w, cfg) = pooling_world();
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[0];
    assert_eq!(e.text, "pooling of interests with GS02 (common control)");
    assert_eq!(
        lines(e),
        vec![
            l("GS02", "EQ-CAP", "500000"),
            l("GS02", "EQ-RE", "40000"),
            l("GS02", "EQ-NCI", "-140000"),
            l("GP01", "BS-INV", "-600000"),
            l("GP01", "EQ-CAPRES", "200000"),
        ]
    );
    assert_eq!(r.total("BS-GW"), Decimal::ZERO);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("EQ-CAPRES"), n("200000"));
    assert_eq!(r.total("EQ-RE"), n("-160000"));
    assert_eq!(r.total("EQ-NCI"), n("-160000"));
    assert_eq!((r.profit, r.profit_nci), (n("100000"), n("20000")));
}

/// Restated comparatives (Ind AS 103 Appendix C 9(iii)): the run at 31 March 2026, before the
/// combination, consolidates GS02 as if always combined. The parent has not paid yet: the
/// group's 80 % of GS02's capital (4,00,000) stands in the capital reserve. GS02's profit of
/// that year 2,00,000: NCI 40,000. NCI 20 % of 7,00,000 = 1,40,000.
#[test]
fn con_082_restated_comparatives_before_the_combination() {
    let (w, cfg) = pooling_world();
    let r = run_at(&cfg, &w, ACQ);
    assert_eq!(
        lines(r.entries_at(Level::Investment)[0]),
        vec![l("GS02", "EQ-CAP", "500000"), l("GS02", "EQ-RE", "40000"), l("GS02", "EQ-NCI", "-140000"), l("GP01", "EQ-CAPRES", "-400000")]
    );
    assert_eq!(r.total("EQ-CAPRES"), n("-400000"));
    assert_eq!(r.total("EQ-NCI"), n("-140000"));
    assert_eq!((r.profit, r.profit_nci), (n("200000"), n("40000")));
}

#[test]
fn con_082_pooling_with_fair_values_refused() {
    let (w, mut cfg) = pooling_world();
    with_acq(&mut cfg, "GS02", |a| {
        a.fair_value.push(FairValue { item: s("BS-PPE"), amount: n("1000"), life_months: None, depreciation_item: None });
    });
    assert_eq!(
        refused(&cfg, &w),
        vec![s("unit GS02: pooling of interests is at carrying amounts: no fair-value adjustments, previously held interest or NCI at fair value")]
    );
}

// ---------------------------------------------------------------- CON-083 impairments

fn impairment(unit: &str) -> InvestmentImpairment {
    InvestmentImpairment {
        unit: s(unit),
        booked_current: Decimal::ZERO,
        booked_prior: Decimal::ZERO,
        booked_item: None,
        booked_investment_item: None,
        group_current: Decimal::ZERO,
        group_prior: Decimal::ZERO,
        group_item: None,
    }
}

/// The parent impaired its investment in GS02 by 20,000 last year and 50,000 this year (other
/// expenses). Consolidation takes both back: investment +70,000, expense -50,000, retained
/// earnings -20,000; goodwill stays 40,000 and group profit 1,00,000.
#[test]
fn con_083_impairment_of_an_eliminated_investment_taken_back() {
    let (mut w, mut cfg) = s2_only();
    post(w.k("GP01"), ACQ, "INR", None, &[("600500", "20000", None), ("202800", "-20000", None)]);
    post(w.k("GP01"), NOV, "INR", None, &[("600500", "50000", None), ("202800", "-50000", None)]);
    cfg.investment_impairments.push(InvestmentImpairment {
        booked_current: n("50000"),
        booked_prior: n("20000"),
        booked_item: Some(s("PL-OPEX")),
        ..impairment("GS02")
    });
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "impairment of the investment in GS02 taken back");
    assert_eq!(lines(e), vec![l("GP01", "BS-INV", "70000"), l("GP01", "PL-OPEX", "-50000"), l("GP01", "EQ-RE", "-20000")]);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("BS-GW"), n("40000"));
    assert_eq!(r.profit, n("100000"));
    assert_eq!(r.level("EQ-RE", Level::Investment), n("180000"));
}

/// GA01 (30 %): carrying amount 1,00,000 + 30 % of 50,000 = 1,15,000. The group impairs it by
/// 15,000 (1,00,000); next, with 15,000 recognised before, 10,000 of it is reversed (Ind AS
/// 28.42): investment 1,15,000 - 15,000 + 10,000 = 1,10,000, the 15,000 of earlier years from
/// retained earnings, the reversal 10,000 to profit.
#[test]
fn con_083_impairment_of_an_associate_and_its_reversal() {
    let mut w = World::new();
    w.ga01();
    let mut cfg = config(vec![parent(), u_ga01()]);
    cfg.investment_impairments.push(InvestmentImpairment { group_current: n("15000"), ..impairment("GA01") });
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::EquityMethod)[1];
    assert_eq!(e.text, "impairment of the investment in GA01");
    assert_eq!(lines(e), vec![l("GA01", "BS-INVA", "-15000"), l("GA01", "PL-IMP", "15000")]);
    assert_eq!(r.total("BS-INVA"), n("100000"));
    assert_eq!(r.profit, Decimal::ZERO);

    cfg.investment_impairments[0] = InvestmentImpairment { group_current: n("-10000"), group_prior: n("15000"), ..impairment("GA01") };
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::EquityMethod)[1];
    assert_eq!(e.text, "reversal of the impairment of the investment in GA01");
    assert_eq!(lines(e), vec![l("GA01", "BS-INVA", "-5000"), l("GA01", "PL-IMP", "-10000"), l("GA01", "EQ-RE", "15000")]);
    assert_eq!(r.total("BS-INVA"), n("110000"));
    assert_eq!(r.profit, n("25000"));
}

/// Goodwill impairment is never reversed (Ind AS 36.124), and an investment reversal cannot
/// exceed the impairment recognised before.
#[test]
fn con_083_goodwill_reversal_and_excess_reversal_refused() {
    let (w, mut cfg) = s2_only();
    cfg.impairments.push(Impairment { unit: s("GS02"), current: n("-5000"), prior: n("10000") });
    assert_eq!(refused(&cfg, &w), vec![s("goodwill impairment of GS02: an impairment of goodwill is never reversed")]);

    let mut w = World::new();
    w.ga01();
    let mut cfg = config(vec![parent(), u_ga01()]);
    cfg.investment_impairments.push(InvestmentImpairment { group_current: n("-20000"), group_prior: n("15000"), ..impairment("GA01") });
    assert_eq!(refused(&cfg, &w), vec![s("impairment of the investment in GA01: a reversal cannot exceed the impairment recognised before")]);
}

// ---------------------------------------------------------------- CON-084 deferred tax

fn deferred(unit: &str, rate: &str) -> DeferredTax {
    DeferredTax {
        rates: [(s(unit), n(rate))].into_iter().collect::<BTreeMap<_, _>>(),
        rate: None,
        liability: Some(s("BS-DTL")),
        fair_values: true,
        eliminations: true,
        income_tax: true,
    }
}

/// CON-052 with deferred tax at 25 %: fair value 1,20,000 over 60 months. Liability at
/// acquisition 30,000 against the fair-value reserve; 12 months' depreciation 24,000 releases
/// 6,000 to the tax expense; liability left 24,000. Net assets 7,00,000 + 1,20,000 - 30,000 =
/// 7,90,000; NCI 1,58,000; goodwill 7,00,000 + 1,58,000 - 7,90,000 = 68,000 (44,000 + 80 % of
/// 30,000). NCI profit 20 % of (1,00,000 - 24,000 + 6,000) = 16,400.
#[test]
fn con_084_deferred_tax_on_fair_value_adjustment() {
    let mut w = World::new();
    w.gs02("700000");
    let mut u = u_gs02("700000");
    if let Some(a) = u.acquisition.as_mut() {
        a.fair_value.push(FairValue { item: s("BS-PPE"), amount: n("120000"), life_months: Some(60), depreciation_item: Some(s("PL-DEP")) });
    }
    let mut cfg = config(vec![parent(), u]);
    add_item(&mut cfg, "BS-DTL", ItemKind::Liability);
    cfg.deferred_tax = Some(deferred("GS02", "25"));
    let r = run(&cfg, &w);
    let fv = r.entries_at(Level::FairValue);
    assert_eq!(lines(fv[0]), vec![l("GS02", "BS-PPE", "96000"), l("GS02", "EQ-REVAL", "-120000"), l("GS02", "PL-DEP", "24000")]);
    assert_eq!(fv[1].text, "deferred tax on fair-value adjustment BS-PPE of GS02");
    assert_eq!(lines(fv[1]), vec![l("GS02", "BS-DTL", "-24000"), l("GS02", "EQ-REVAL", "30000"), l("GS02", "PL-TAX", "-6000")]);
    assert_eq!(r.total("BS-GW"), n("68000"));
    assert_eq!(r.total("EQ-REVAL"), Decimal::ZERO);
    assert_eq!(r.total("BS-DTL"), n("-24000"));
    assert_eq!(r.total("EQ-NCI"), n("-174400"));
    assert_eq!(r.profit_nci, n("16400"));
}

/// GS01 (USD, 100 %, bought for 50,000) with a step-up of USD 100 over 60 months, tax 25 %:
/// tax USD 25 at acquisition (rate 80: 2,000), USD 5 released this year (average 82: 410),
/// USD 20 left at closing 84 (1,680); translation difference 90. Goodwill 50,000 - (40,000 +
/// 8,000 - 2,000) = 4,000 = USD 50, at closing 4,200.
#[test]
fn con_084_deferred_tax_on_fair_value_adjustment_of_a_foreign_unit() {
    let mut w = World::new();
    w.gs01("50000");
    let mut u = u_gs01("100", "50000");
    if let Some(a) = u.acquisition.as_mut() {
        a.fair_value.push(FairValue { item: s("BS-PPE"), amount: n("100"), life_months: Some(60), depreciation_item: Some(s("PL-DEP")) });
    }
    let mut cfg = config(vec![parent(), u]);
    add_item(&mut cfg, "BS-DTL", ItemKind::Liability);
    cfg.deferred_tax = Some(deferred("GS01", "25"));
    let r = run(&cfg, &w);
    let fv = r.entries_at(Level::FairValue);
    assert_eq!(
        lines(fv[0]),
        vec![l("GS01", "BS-PPE", "6720"), l("GS01", "EQ-REVAL", "-8000"), l("GS01", "PL-DEP", "1640"), l("GS01", "EQ-FCTR", "-360")]
    );
    assert_eq!(
        lines(fv[1]),
        vec![l("GS01", "BS-DTL", "-1680"), l("GS01", "EQ-REVAL", "2000"), l("GS01", "PL-TAX", "-410"), l("GS01", "EQ-FCTR", "90")]
    );
    assert_eq!(r.total("BS-GW"), n("4200"));
    assert_eq!(r.total("BS-DTL"), n("-1680"));
    assert_eq!(r.total("EQ-REVAL"), Decimal::ZERO);
}

/// Deferred tax on eliminated unrealised profit from the consolidation's rate when the buyer
/// has no rate of its own: as CON-039, 25.17 % of 20,000 = 5,034.
#[test]
fn con_084_deferred_tax_on_eliminations_from_the_consolidation_rate() {
    let (w, mut cfg) = s2_only();
    cfg.deferred_tax = Some(DeferredTax { liability: None, ..deferred("GS02", "25.17") });
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        closing: n("120000"),
        opening: Decimal::ZERO,
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Unrealised)[0]),
        vec![l("GP01", "PL-COGS", "20000"), l("GP01", "BS-STOCK", "-20000"), l("GP01", "BS-DTA", "5034"), l("GP01", "PL-TAX", "-5034")]
    );
    // Switched off for eliminations: no deferred tax.
    cfg.deferred_tax = Some(DeferredTax { liability: None, eliminations: false, ..deferred("GS02", "25.17") });
    let r = run(&cfg, &w);
    assert_eq!(r.total("BS-DTA"), Decimal::ZERO);
}
