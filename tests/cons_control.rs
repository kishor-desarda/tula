//! Group consolidation, second part (the consolidation spec): movement-wise translation,
//! disposals, step acquisitions, treasury shares, cash flow statement and segments. One test
//! per row, amounts in INR computed by hand in the comments.

mod cons_common;

use cons_common::*;
use ledger_kernel::consol::*;
use ledger_kernel::{Date, Kernel};
use rust_decimal::Decimal;

const SALE: Date = Date::new(2027, 1, 15);
const Y2: Date = Date::new(2028, 3, 31);

fn add_item(cfg: &mut ConsConfig, id: &str, kind: ItemKind) {
    cfg.items.insert(s(id), Item { name: s(id), kind, partner_required: false, oci: false, not_reclassified: false, cash_flow: None });
}

/// Items for disposals and step acquisitions.
fn control_items(cfg: &mut ConsConfig) {
    add_item(cfg, "PL-DISP", ItemKind::Income);
    add_item(cfg, "PL-RECL", ItemKind::Income);
    add_item(cfg, "PL-REMEAS", ItemKind::Income);
    cfg.special.disposal_result = Some(s("PL-DISP"));
    cfg.special.reclassification = Some(s("PL-RECL"));
    cfg.special.remeasurement = Some(s("PL-REMEAS"));
}

fn mv(r: &ConsResult, unit: &str, item: &str) -> (Decimal, Decimal, Decimal, Decimal, Decimal, Decimal) {
    let m = r.movement(unit, item).cloned().unwrap_or_else(|| panic!("no movement row {unit} {item}"));
    (m.opening, m.movement, m.closing, m.on_opening, m.on_movement, m.difference)
}

// ---------------------------------------------------------------- B. translation

#[test]
fn con_017_movement_wise_translation() {
    // GS01 (USD), bought for 40,000 at 80; previous closing rate 80, average 82, closing 84.
    let mut w = World::new();
    w.gs01("40000");
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    cfg.opening_rates.insert(s("USD"), n("80"));
    let r = run(&cfg, &w);
    // Cash: opening USD 500 at 80 = 40,000; movement USD 500 at 82 = 41,000; closing USD 1,000
    // at 84 = 84,000. Difference 3,000 = 500 x (84 - 80) on the opening + 500 x (84 - 82).
    assert_eq!(mv(&r, "GS01", "BS-CASH"), (n("40000"), n("41000"), n("84000"), n("2000"), n("1000"), n("3000")));
    // Loan: USD -400 raised in the year: -32,800 at 82, -33,600 at 84; difference -800.
    assert_eq!(mv(&r, "GS01", "BS-LOAN"), (Decimal::ZERO, n("-32800"), n("-33600"), Decimal::ZERO, n("-800"), n("-800")));
    // Capital at its historical rate, income and expense at the average rate: no difference.
    assert_eq!(mv(&r, "GS01", "EQ-CAP"), (n("-40000"), Decimal::ZERO, n("-40000"), Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(mv(&r, "GS01", "PL-REV").2, n("-24600"));
    assert_eq!(mv(&r, "GS01", "PL-OPEX").2, n("16400"));
    // Reserve: 0 -> -2,200, explained by 3,000 - 800.
    assert_eq!(mv(&r, "GS01", "EQ-FCTR"), (Decimal::ZERO, Decimal::ZERO, n("-2200"), Decimal::ZERO, n("-2200"), n("-2200")));
    let rows: Vec<&TranslationMovement> = r.movements.iter().filter(|m| m.unit == "GS01").collect();
    assert_eq!(rows.iter().map(|m| m.difference).sum::<Decimal>(), Decimal::ZERO);
    assert_eq!(rows.iter().map(|m| m.closing).sum::<Decimal>(), Decimal::ZERO);
    // Year 2 (closing 86, average 85, previous closing 84), no transactions: cash 1,000 x 2 =
    // 2,000 on the opening, loan -800; reserve -2,200 -> -3,400.
    let y1 = r.clone();
    let mut cfg2 = cfg.clone().with_opening(y1.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg2.opening_rates.insert(s("USD"), n("84"));
    let y2 = run_at(&cfg2, &w, Y2);
    assert_eq!(mv(&y2, "GS01", "BS-CASH"), (n("84000"), Decimal::ZERO, n("86000"), n("2000"), Decimal::ZERO, n("2000")));
    assert_eq!(mv(&y2, "GS01", "EQ-RE"), (n("-8200"), Decimal::ZERO, n("-8200"), Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(mv(&y2, "GS01", "EQ-FCTR"), (n("-2200"), Decimal::ZERO, n("-3400"), Decimal::ZERO, n("-1200"), n("-1200")));
    // Units in the presentation currency have no movement rows.
    assert!(y2.movement("GP01", "BS-CASH").is_none());
}

#[test]
fn con_018_translation_reserve_reclassified_on_disposal() {
    // GS01 (USD, 100 %, cost 40,000) sold on 15 January 2027 for 95,000; rate that day 83.
    let mut w = World::new();
    w.gs01("40000");
    post(w.k("GP01"), SALE, "INR", None, &[("111400", "95000", None), ("202800", "-40000", None), ("894900", "-55000", None)]);
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    control_items(&mut cfg);
    cfg.units[1].disposal = Some(Disposal { date: SALE, rate: Some(n("83")), retained: None });
    let r = run(&cfg, &w);
    assert!(r.steps.contains(&Step::Divestitures));
    // At 83: cash 83,000, loan -33,200; capital -40,000 (80), profit 8,200 (82): reserve
    // -(83,000 - 33,200 - 40,000 - 8,200) = -1,600.
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-1600"));
    let e = &r.entries_at(Level::Divestiture)[0];
    assert_eq!(
        lines(e),
        vec![
            l("GS01", "BS-CASH", "-83000"),
            l("GS01", "BS-LOAN", "33200"),
            l("GS01", "EQ-FCTR", "1600"),
            l("GS01", "PL-RECL", "-1600"),
            l("GP01", "BS-INV", "40000"),
            // Net assets 49,800 against the investment 40,000: 9,800 off the parent's gain.
            l("GP01", "PL-DISP", "9800"),
        ]
    );
    // Group gain 95,000 - 49,800 + 1,600 = 46,800 = parent's 55,000 - 9,800 + 1,600.
    let d = &r.disposals[0];
    assert_eq!((d.net_assets, d.goodwill, d.nci, d.reclassified, d.adjustment), (n("49800"), Decimal::ZERO, Decimal::ZERO, n("1600"), n("-9800")));
    assert_eq!(r.total("PL-GAIN") + r.total("PL-RECL") + r.total("PL-DISP"), n("-46800"));
    // Nothing of GS01 stays in the balance sheet; the reserve is gone; profit 8,200 + 46,800.
    for i in ["BS-CASH", "BS-LOAN", "BS-INV", "EQ-FCTR"] {
        assert_eq!(r.values.iter().filter(|(k, _)| k.1 == "GS01" && k.2 == i).map(|(_, v)| *v).sum::<Decimal>(), Decimal::ZERO, "{i}");
    }
    assert_eq!(r.total("EQ-FCTR"), Decimal::ZERO);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.profit, n("55000"));
    // Without a reclassification item the run is refused.
    cfg.special.reclassification = None;
    assert!(refused(&cfg, &w).contains(&s("unit GS01: reclassifying other comprehensive income needs a reclassification item")));
}

#[test]
fn con_059_loss_of_control_with_retained_interest() {
    // GS02: 80 % for 6,00,000 (net assets 7,00,000, NCI 1,40,000, goodwill 40,000), profit
    // 1,00,000. On 31 March 2027 the parent sells 50 % for 4,50,000 and keeps 30 % (cost
    // 2,25,000, fair value 2,70,000); in its books: investment -3,75,000, gain 75,000.
    let mut w = World::new();
    w.gs02("600000");
    post(w.k("GP01"), KEY, "INR", None, &[("111400", "450000", None), ("202800", "-375000", None), ("894900", "-75000", None)]);
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    control_items(&mut cfg);
    cfg.units[1].disposal = Some(Disposal { date: KEY, rate: None, retained: Some(RetainedInterest { cost: n("225000"), fair_value: n("270000") }) });
    let r = run(&cfg, &w);
    let e = &r.entries_at(Level::Divestiture)[0];
    assert_eq!(
        lines(e),
        vec![
            l("GS02", "BS-CASH", "-800000"),
            l("GS02", "BS-GW", "-40000"),
            // NCI 1,40,000 + 20 % of 1,00,000.
            l("GS02", "EQ-NCI", "160000"),
            l("GP01", "BS-INV", "600000"),
            l("GP01", "BS-INV", "45000"),
            l("GP01", "PL-DISP", "35000"),
        ]
    );
    // Ind AS 110.B98: 4,50,000 + 2,70,000 + 1,60,000 - (8,00,000 + 40,000) = 40,000 gain =
    // parent's 75,000 - 35,000.
    let d = &r.disposals[0];
    assert_eq!(
        (d.net_assets, d.goodwill, d.nci, d.investment, d.retained_remeasurement),
        (n("800000"), n("40000"), n("160000"), n("600000"), n("45000"))
    );
    assert_eq!(r.total("PL-GAIN") + r.total("PL-DISP"), n("-40000"));
    // The retained interest is at fair value; no NCI remains; GS02's profit stays.
    assert_eq!(r.total("BS-INV"), n("270000"));
    assert_eq!(r.total("EQ-NCI"), Decimal::ZERO);
    assert_eq!(r.profit, n("140000"));
    assert_eq!(r.profit_nci, n("20000"));
    // A disposal date outside the year is refused.
    cfg.units[1].disposal = Some(Disposal { date: Date::new(2026, 3, 1), rate: None, retained: None });
    assert!(refused(&cfg, &w).contains(&s("unit GS02: disposal date must be inside the year consolidated")));
}

// ---------------------------------------------------------------- D. investments

/// GS04 (INR): capital 5,00,000; profit 60,000 in the year. The parent held 30 % (cost
/// 1,20,000, equity-method carrying 1,35,000) and buys another 50 % on 1 April 2026 for
/// 3,25,000; fair value of the 30 % then 1,80,000.
fn step_world() -> (World, ConsConfig) {
    let mut w = World::new();
    let mut k = Kernel::new(company("GS04", "INR"));
    post(&mut k, ACQ, "INR", None, &[("111400", "500000", None), ("452400", "-500000", None)]);
    post(&mut k, NOV, "INR", None, &[("111400", "60000", None), ("860500", "-60000", None)]);
    w.kernels.insert(s("GS04"), k);
    post(w.k("GP01"), ACQ, "INR", None, &[("202800", "120000", None), ("111400", "-120000", None)]);
    post(w.k("GP01"), Date::new(2026, 4, 1), "INR", None, &[("202800", "325000", None), ("111400", "-325000", None)]);
    let mut a = acquisition("325000", "BS-INV", "1", &[("EQ-CAP", "-500000")]);
    a.date = Date::new(2026, 4, 1);
    a.previous = Some(PreviousInterest { share: n("30"), cost: n("120000"), carrying: Some(n("135000")), fair_value: n("180000") });
    let mut cfg = config(vec![parent(), Unit { acquisition: Some(a), ..unit("GS04", Method::Full, "80") }]);
    control_items(&mut cfg);
    (w, cfg)
}

#[test]
fn con_060_step_acquisition_remeasures_previous_interest() {
    let (w, cfg) = step_world();
    let r = run(&cfg, &w);
    let e = &r.entries_at(Level::Investment)[0];
    // Goodwill = 3,25,000 + 1,80,000 + NCI 1,00,000 - 5,00,000 = 1,05,000; investment
    // 3,25,000 + 1,20,000 eliminated; gain 1,80,000 - 1,35,000 = 45,000 in profit; the
    // equity-method profit of earlier years 15,000 to retained earnings.
    assert_eq!(
        lines(e),
        vec![
            l("GS04", "EQ-CAP", "500000"),
            l("GP01", "BS-INV", "-120000"),
            l("GP01", "PL-REMEAS", "-45000"),
            l("GP01", "EQ-RE", "-15000"),
            l("GP01", "BS-INV", "-325000"),
            l("GS04", "EQ-NCI", "-100000"),
            l("GS04", "BS-GW", "105000"),
        ]
    );
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("BS-GW"), n("105000"));
    // NCI 1,00,000 + 20 % of 60,000.
    assert_eq!(r.total("EQ-NCI"), n("-112000"));
    assert_eq!(r.profit, n("105000"));
    // Next year the gain of the acquisition year is part of retained earnings.
    let y2 = run_at(&cfg, &w, Y2);
    let e = &y2.entries_at(Level::Investment)[0];
    assert!(lines(e).contains(&l("GP01", "EQ-RE", "-45000")));
    assert_eq!(y2.total("PL-REMEAS"), Decimal::ZERO);
    // Without a remeasurement item the acquisition year is refused.
    let mut cfg = cfg;
    cfg.special.remeasurement = None;
    assert!(refused(&cfg, &w).contains(&s("a step acquisition needs a remeasurement item")));
}

#[test]
fn con_065_parent_shares_held_by_a_subsidiary_are_treasury_shares() {
    // GS02 (80 %) buys parent shares for 50,000 (its own investment account).
    let mut w = World::new();
    w.gs02("600000");
    post(w.k("GS02"), NOV, "INR", None, &[("203200", "50000", None), ("111400", "-50000", None)]);
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    add_item(&mut cfg, "BS-OWN", ItemKind::Asset);
    add_item(&mut cfg, "EQ-TREAS", ItemKind::Equity);
    cfg.mapping.insert(0, MapRule { company: Some(s("GS02")), from: s("203200"), to: s("203200"), item: s("BS-OWN") });
    let ts = TreasuryShares {
        holder: s("GS02"),
        investment_item: s("BS-OWN"),
        carrying: n("50000"),
        cost: n("50000"),
        item: s("EQ-TREAS"),
        remeasurement_item: None,
    };
    cfg.treasury.push(ts.clone());
    let r = run(&cfg, &w);
    assert!(r.steps.contains(&Step::TreasuryShares));
    let e = &r.entries_at(Level::TreasuryShares)[0];
    assert_eq!(lines(e), vec![l("GS02", "EQ-TREAS", "50000"), l("GS02", "BS-OWN", "-50000")]);
    // Group equity is reduced by the cost; the holding is not an asset of the group.
    assert_eq!(r.total("BS-OWN"), Decimal::ZERO);
    assert_eq!(r.total("EQ-TREAS"), n("50000"));
    // Holding remeasured to 56,000 in GS02's books: the 6,000 goes back to the named item.
    cfg.treasury = vec![TreasuryShares { carrying: n("56000"), remeasurement_item: Some(s("EQ-REVAL")), ..ts.clone() }];
    post(w.k("GS02"), KEY, "INR", None, &[("203200", "6000", None), ("860500", "-6000", None)]);
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::TreasuryShares)[0]),
        vec![l("GS02", "EQ-TREAS", "50000"), l("GS02", "BS-OWN", "-56000"), l("GS02", "EQ-REVAL", "6000")]
    );
    cfg.treasury = vec![TreasuryShares { carrying: n("56000"), ..ts }];
    assert!(refused(&cfg, &w).contains(&s("treasury shares held by GS02: carrying amount differs from cost and no remeasurement item is given")));
}

// ---------------------------------------------------------------- E. statements

fn classify(cfg: &mut ConsConfig) {
    for (i, c) in [
        ("BS-CASH", CashFlowClass::Cash),
        ("BS-STOCK", CashFlowClass::Operating),
        ("BS-PPE", CashFlowClass::Investing),
        ("BS-LOAN", CashFlowClass::Financing),
        ("PL-DEP", CashFlowClass::NonCash(s("BS-PPE"))),
    ] {
        if let Some(x) = cfg.items.get_mut(i) {
            x.cash_flow = Some(c);
        }
    }
}

#[test]
fn con_073_consolidated_cash_flow_statement() {
    // Year 1: parent and GS02 (80 %). Year 2 (April 2027 - March 2028), GS02: revenue 2,00,000
    // and expenses 50,000 in cash, plant 1,00,000, depreciation 10,000, stock 30,000, loan
    // 80,000; the parent pays a dividend of 20,000.
    let mut w = World::new();
    w.gs02("600000");
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    classify(&mut cfg);
    let y1 = run(&cfg, &w);
    let d = Date::new(2027, 6, 30);
    let gs = w.k("GS02");
    post(gs, d, "INR", None, &[("111400", "200000", None), ("860500", "-200000", None)]);
    post(gs, d, "INR", None, &[("600500", "50000", None), ("111400", "-50000", None)]);
    post(gs, d, "INR", None, &[("293300", "100000", None), ("111400", "-100000", None)]);
    post(gs, d, "INR", None, &[("641600", "10000", None), ("293300", "-10000", None)]);
    post(gs, d, "INR", None, &[("442800", "30000", None), ("111400", "-30000", None)]);
    post(gs, d, "INR", None, &[("111400", "80000", None), ("340700", "-80000", None)]);
    post(w.k("GP01"), d, "INR", None, &[("476600", "20000", None), ("111400", "-20000", None)]);
    let cfg2 = cfg.clone().with_opening(y1.carry_forward());
    let y2 = run_at(&cfg2, &w, Y2);
    let cf = cash_flow(&cfg2, &y1, &y2);
    // Operating: profit 1,40,000 + depreciation 10,000 - stock 30,000 = 1,20,000.
    assert_eq!((cf.profit, cf.non_cash, cf.operating), (n("140000"), n("10000"), n("120000")));
    // Investing: plant -(90,000 + 10,000) = -1,00,000. Financing: loan 80,000, dividend -20,000.
    assert_eq!((cf.investing, cf.financing), (n("-100000"), n("60000")));
    let ls: Vec<(CashFlowSection, String, Decimal)> = cf.lines.iter().map(|x| (x.section, x.item.clone(), x.amount)).collect();
    assert_eq!(
        ls,
        vec![
            (CashFlowSection::Operating, s("BS-STOCK"), n("-30000")),
            (CashFlowSection::Investing, s("BS-PPE"), n("-100000")),
            (CashFlowSection::Financing, s("BS-LOAN"), n("80000")),
            (CashFlowSection::Financing, s("EQ-DIV"), n("-20000")),
        ]
    );
    // Cash 12,00,000 -> 12,80,000, fully explained.
    assert_eq!((cf.opening_cash, cf.closing_cash, cf.fx_effect, cf.unexplained), (n("1200000"), n("1280000"), Decimal::ZERO, Decimal::ZERO));
    // A foreign unit: year 2 of GS01 without transactions; closing 84 -> 86. The cash change
    // 2,000 is the exchange difference on cash; the loan's -800 is no financing flow.
    let mut w = World::new();
    w.gs01("40000");
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    classify(&mut cfg);
    let y1 = run(&cfg, &w);
    let mut cfg2 = cfg.clone().with_opening(y1.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg2.opening_rates.insert(s("USD"), n("84"));
    let y2 = run_at(&cfg2, &w, Y2);
    let cf = cash_flow(&cfg2, &y1, &y2);
    assert_eq!(
        (cf.operating, cf.investing, cf.financing, cf.fx_effect, cf.unexplained),
        (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, n("2000"), Decimal::ZERO)
    );
    // Disposal: on 31 December 2027 the parent sells its 80 % of GS02 (cash 8,00,000,
    // goodwill 40,000, NCI 1,60,000) for 7,00,000; its own gain 1,00,000 on the cost
    // 6,00,000. Group gain 7,00,000 + 1,60,000 - 8,40,000 = 20,000 (consolidation adjustment
    // -80,000). The gain is not operating cash; the proceeds and the cash that left with
    // GS02 are investing flows: 20,000 + 6,80,000 net assets disposed - 8,00,000 cash
    // disposed = -1,00,000, the change in cash.
    let mut w = World::new();
    w.gs02("600000");
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    control_items(&mut cfg);
    classify(&mut cfg);
    for (i, c) in
        [("BS-INV", CashFlowClass::Investing), ("PL-GAIN", CashFlowClass::NonCash(s("BS-INV"))), ("PL-DISP", CashFlowClass::NonCash(s("BS-INV")))]
    {
        if let Some(x) = cfg.items.get_mut(i) {
            x.cash_flow = Some(c);
        }
    }
    let y1 = run(&cfg, &w);
    let sale = Date::new(2027, 12, 31);
    post(w.k("GP01"), sale, "INR", None, &[("111400", "700000", None), ("202800", "-600000", None), ("894900", "-100000", None)]);
    let mut cfg2 = cfg.clone().with_opening(y1.carry_forward());
    cfg2.units[1].disposal = Some(Disposal { date: sale, rate: None, retained: None });
    let y2 = run_at(&cfg2, &w, Y2);
    let cf = cash_flow(&cfg2, &y1, &y2);
    assert_eq!((cf.profit, cf.non_cash, cf.operating), (n("20000"), n("-20000"), Decimal::ZERO));
    let ls: Vec<(CashFlowSection, String, Decimal)> = cf.lines.iter().map(|x| (x.section, x.item.clone(), x.amount)).collect();
    assert_eq!(
        ls,
        vec![
            (CashFlowSection::Investing, s("BS-CASH"), n("-800000")),
            (CashFlowSection::Investing, s("BS-INV"), n("20000")),
            (CashFlowSection::Investing, s("disposal of GS02"), n("680000")),
        ]
    );
    assert_eq!((cf.investing, cf.financing, cf.unexplained), (n("-100000"), Decimal::ZERO, Decimal::ZERO));
    assert_eq!(cf.closing_cash - cf.opening_cash, n("-100000"));
}

#[test]
fn con_079_segment_information_by_unit() {
    // Parent in segment "Holding", GS02 in "Machines"; the parent invoices GS02 50,000.
    let mut w = World::new();
    w.gs02("600000");
    post(w.k("GP01"), NOV, "INR", None, &[("187500", "50000", Some("GS02")), ("860500", "-50000", Some("GS02"))]);
    post(w.k("GS02"), NOV, "INR", None, &[("600500", "50000", Some("GP01")), ("275800", "-50000", Some("GP01"))]);
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    cfg.eliminations.push(set("IC-PL", &["PL-REV"], &["PL-OPEX"]));
    cfg.eliminations.push(set("IC-BS", &["BS-ICREC"], &["BS-ICPAY"]));
    cfg.segments.insert(s("GP01"), s("Holding"));
    cfg.segments.insert(s("GS02"), s("Machines"));
    let r = run(&cfg, &w);
    let seg = |x: &str| r.segment(x).cloned().unwrap_or_else(|| panic!("no segment {x}"));
    let h = seg("Holding");
    // Holding: revenue 50,000 only from Machines, kept with its margin; cash 10,00,000 -
    // 6,00,000 and the receivable from Machines 50,000.
    assert_eq!(
        (h.external_revenue, h.inter_segment_revenue, h.profit, h.assets, h.liabilities),
        (Decimal::ZERO, n("50000"), n("50000"), n("450000"), Decimal::ZERO)
    );
    // Machines: external revenue 3,00,000, profit 3,00,000 - 2,00,000 - 50,000 bought from
    // Holding; cash 8,00,000 + goodwill 40,000; payable to Holding 50,000.
    let m = seg("Machines");
    assert_eq!(
        (m.external_revenue, m.inter_segment_revenue, m.profit, m.assets, m.liabilities),
        (n("300000"), Decimal::ZERO, n("50000"), n("840000"), n("50000"))
    );
    assert_eq!(m.units, vec![s("GS02")]);
    // Reconciliation: profit and external revenue add up; the inter-segment balances of
    // 50,000 are eliminated.
    assert_eq!(h.profit + m.profit, r.profit);
    assert_eq!(h.external_revenue + m.external_revenue, -r.total("PL-REV"));
    assert_eq!(h.assets + m.assets - n("50000"), r.total("BS-CASH") + r.total("BS-GW"));
    // Same segment: the revenue between the units is not inter-segment.
    cfg.segments.insert(s("GS02"), s("Holding"));
    let r = run(&cfg, &w);
    assert_eq!(r.segment("Holding").map(|x| x.inter_segment_revenue), Some(Decimal::ZERO));
    // Without segments no segment information.
    cfg.segments.clear();
    assert!(run(&cfg, &w).segments.is_empty());
}
