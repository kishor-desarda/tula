//! Group consolidation, follow-ups (the consolidation spec CON-085..088): the
//! net-investment hedge reserve on a disposal or partial disposal of the hedged foreign unit
//! (CON-085), a partial transfer of a unit's shares inside the group, so that two group units
//! hold it (CON-086), capital changes of joint operations, associates and hyperinflationary
//! subsidiaries (CON-087) and deferred tax on consolidation entries at the enacted rates of the
//! units' income-tax configuration (CON-088).
//!
//! Group of the consolidation tests (tests/cons_common): parent GP01 (INR, group currency
//! USD in its ledger), GS01 (USD, 100 %, bought on 31 March 2026 for 40,000 at 80), GS02 (INR,
//! 80 %), GS03 (INR, 75 % held by GS02), GA01 (INR associate, 30 %), GJ01 (INR joint operation,
//! 50 %). Presentation currency INR. USD to INR in the ledgers: 80 from 1 January 2026, 83 from
//! 1 April 2026 (sample company). Every amount worked out by hand below.

mod cons_common;

use ledger_kernel::consol::{
    consolidate, Acquisition, CapitalChange, ConsConfig, ConsEntry, ConsError, ConsResult, CurrencyRates, DeferredTax, Disposal, FairValue,
    HedgingInstrument, Hyperinflation, InventoryProfit, Item, ItemKind, Level, MapRule, Margin, Method, NetInvestmentHedge, ShareTransfer,
    StakeChange, Unit,
};
use ledger_kernel::income_tax::{Authority, IncomeTaxAccounts, IncomeTaxConfig, RateFrom};
use ledger_kernel::*;
use cons_common::post;
use cons_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

const APR: Date = Date::new(2026, 4, 1);
const KEY2: Date = Date::new(2028, 3, 31);
const JAN2: Date = Date::new(2028, 1, 31);

fn add_item(cfg: &mut ConsConfig, id: &str, kind: ItemKind) {
    cfg.items.insert(s(id), Item { name: s(id), kind, partner_required: false, oci: false, not_reclassified: false, cash_flow: None });
}

fn control_items(cfg: &mut ConsConfig) {
    add_item(cfg, "PL-DISP", ItemKind::Income);
    add_item(cfg, "PL-RECL", ItemKind::Income);
    cfg.special.disposal_result = Some(s("PL-DISP"));
    cfg.special.reclassification = Some(s("PL-RECL"));
}

/// (account, document currency, company currency, group currency) per line.
fn amounts(d: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    d.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn a(acc: &str, doc: &str, local: &str, group: &str) -> (String, Decimal, Decimal, Decimal) {
    (s(acc), n(doc), n(local), n(group))
}

fn entry<'a>(r: &'a ConsResult, text: &str) -> &'a ConsEntry {
    r.entries
        .iter()
        .find(|e| e.text == text)
        .unwrap_or_else(|| panic!("no entry '{text}': {:?}", r.entries.iter().map(|e| &e.text).collect::<Vec<_>>()))
}

fn with_acq(cfg: &mut ConsConfig, unit: &str, f: impl FnOnce(&mut Acquisition)) {
    let u = cfg.units.iter_mut().find(|u| u.company == unit).unwrap_or_else(|| panic!("no unit {unit}"));
    f(u.acquisition.as_mut().unwrap_or_else(|| panic!("no acquisition of {unit}")));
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

// ---------------------------------------------------------------- CON-085 hedge reserve on disposal

fn usd_rate(valid_from: Date, rate: &str) -> Rate {
    Rate {
        rate_type: s("M"),
        from: s("USD"),
        to: s("INR"),
        valid_from,
        rate: n(rate),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    }
}

/// The world of the hedge tests (tests/try_nih.rs): the parent borrows USD 600 at 80 on 31
/// March 2026 and values the loan at 84 (31 March 2027) and 86 (31 March 2028); GS01 bought for
/// 40,000.
fn hedge_world() -> World {
    let mut c = company("GP01", "INR");
    c.rates.push(usd_rate(KEY, "84"));
    c.rates.push(usd_rate(KEY2, "86"));
    c.fx_accounts.push(FxAccountRule { account: s("340700"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    let mut p = Kernel::new(c);
    post(&mut p, ACQ, "INR", None, &[("111400", "1000000", None), ("452400", "-1000000", None)]);
    let mut w = World { kernels: BTreeMap::new() };
    w.kernels.insert(s("GP01"), p);
    w.gs01("40000");
    let loan = post(w.k("GP01"), ACQ, "USD", Some("80"), &[("111400", "600", None), ("340700", "-600", None)]);
    assert_eq!(amounts(&loan), vec![a("111400", "600", "48000", "600"), a("340700", "-600", "-48000", "-600")]);
    w
}

fn value(k: &mut Kernel, key: Date) -> Document {
    let req = Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        account: s("340700"),
        currency: s("USD"),
    });
    k.execute(&req).unwrap_or_else(|e| panic!("{e:?}"))
}

fn hedge_cfg() -> ConsConfig {
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    add_item(&mut cfg, "PL-FX", ItemKind::Expense);
    cfg.mapping.push(MapRule { company: None, from: s("331200"), to: s("331500"), item: s("PL-FX") });
    control_items(&mut cfg);
    cfg.net_investment_hedges.push(NetInvestmentHedge {
        id: s("NIH1"),
        unit: s("GS01"),
        holder: None,
        hedged: n("500"),
        designated: ACQ,
        rate: n("80"),
        opening_rate: None,
        instrument: HedgingInstrument::Borrowing(n("600")),
        result_item: s("PL-FX"),
        recycled: None,
    });
    cfg
}

/// Year 1 as in TRY-059 (effective -2,000: reserve Dr 2,000), then year 2 with the rates 86 /
/// 85 and the previous closing rate 84. The valuation in year 2: 600 x (86 - 84) = 1,200 loss.
fn year_two(w: &mut World) -> ConsConfig {
    let v1 = value(w.k("GP01"), KEY);
    assert_eq!(amounts(&v1), vec![a("340700", "0", "-2400", "0"), a("331200", "0", "2400", "0")]);
    let cfg1 = hedge_cfg();
    let y1 = run(&cfg1, w);
    assert_eq!(lines(entry(&y1, "Net-investment hedge NIH1 of GS01")), vec![l("GP01", "PL-FX", "-2000"), l("GP01", "EQ-FCTR", "2000")]);
    let v2 = value(w.k("GP01"), KEY2);
    assert_eq!(amounts(&v2), vec![a("340700", "0", "-1200", "0"), a("331200", "0", "1200", "0")]);
    let mut cfg2 = cfg1.with_opening(y1.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg2.net_investment_hedges[0].opening_rate = Some(n("84"));
    cfg2
}

/// GS01 is sold on 31 January 2028 (rate 85) for 60,000. The parent's sale in INR (group USD
/// at 84): cash 60,000 = USD 714.29, investment -40,000 = USD -476.19, gain -20,000 = USD
/// -238.10.
///
/// Hedge to the disposal date: hedged 500 x (85 - 80) = +2,500, borrowing 600 x (80 - 85) =
/// -3,000: effective -2,500; at the previous year end -2,000. Entry as every year: exchange
/// differences Cr 500, retained earnings Cr 2,000, reserve Dr 2,500. The unit is gone, so the
/// whole reserve of the hedge is reclassified: reserve Cr 2,500, reclassification Dr 2,500
/// (Ind AS 109 6.5.14, Ind AS 21.48).
///
/// GS01's own reserve at 85: cash 85,000 - loan 34,000 - capital 40,000 - earlier profit 8,200
/// = Cr 2,800, reclassified by the deconsolidation (Cr 2,800 to profit). Reclassified in all:
/// -2,800 + 2,500 = Cr 300; no reserve left. Exchange differences 1,200 - 500 = 700.
#[test]
fn con_085_hedge_reserve_reclassified_on_disposal() {
    let mut w = hedge_world();
    let mut cfg = year_two(&mut w);
    let sale = post(w.k("GP01"), JAN2, "INR", None, &[("111400", "60000", None), ("202800", "-40000", None), ("894900", "-20000", None)]);
    assert_eq!(
        amounts(&sale),
        vec![a("111400", "60000", "60000", "714.29"), a("202800", "-40000", "-40000", "-476.19"), a("894900", "-20000", "-20000", "-238.10")]
    );
    cfg.units[1].disposal = Some(Disposal { date: JAN2, rate: Some(n("85")), retained: None });
    let r = run_at(&cfg, &w, KEY2);
    assert_eq!(
        lines(entry(&r, "Net-investment hedge NIH1 of GS01")),
        vec![l("GP01", "PL-FX", "-500"), l("GP01", "EQ-RE", "-2000"), l("GP01", "EQ-FCTR", "2500")]
    );
    let e = entry(&r, "Net-investment hedge NIH1: reserve reclassified on the disposal of GS01");
    assert_eq!(e.level, Level::Translation);
    assert_eq!(lines(e), vec![l("GP01", "EQ-FCTR", "-2500"), l("GP01", "PL-RECL", "2500")]);
    assert_eq!(r.value(Level::Translation, "GS01", "EQ-FCTR"), n("-2800"));
    assert_eq!(r.total("EQ-FCTR"), Decimal::ZERO);
    assert_eq!(r.total("PL-RECL"), n("-300"));
    assert_eq!(r.total("PL-FX"), n("700"));
    // Without a reclassification item the run is refused.
    cfg.special.reclassification = None;
    cfg.items.remove("PL-RECL");
    match consolidate(&cfg, &w.kernels, KEY2) {
        Err(ConsError::Problems(p)) => {
            assert!(p.contains(&s("net-investment hedge NIH1: recycling the reserve needs a reclassification item")), "{p:?}")
        }
        Ok(_) => panic!("expected a refusal"),
    }
}

/// Partial disposal of a subsidiary that stays controlled: the parent sells 40 % of GS01 at the
/// start of year 2 (share 60 %). Ind AS 21.48C: the proportionate part of the reserve then is
/// re-attributed to the NCI, not reclassified: 40 % of the effective -2,000 = -800: reserve
/// Cr 800, NCI Dr 800. The hedge itself goes on (closing 86): hedged 500 x 6 = +3,000,
/// borrowing 600 x (80 - 86) = -3,600: effective -3,000; entry exchange differences Cr 1,000,
/// retained earnings Cr 2,000, reserve Dr 3,000. The parent's hedge reserve: Dr 3,000 - 800
/// = Dr 2,200.
#[test]
fn con_085_partial_disposal_of_a_subsidiary_reattributes_the_reserve_to_the_nci() {
    let mut w = hedge_world();
    let mut cfg = year_two(&mut w);
    let sold = StakeChange { share: n("60"), consideration: n("-16000"), net_assets: n("40000"), date: None, gain: None, holder: None };
    with_acq(&mut cfg, "GS01", |a| a.changes.push(sold.clone()));
    let r = run_at(&cfg, &w, KEY2);
    assert_eq!(
        lines(entry(&r, "Net-investment hedge NIH1 of GS01")),
        vec![l("GP01", "PL-FX", "-1000"), l("GP01", "EQ-RE", "-2000"), l("GP01", "EQ-FCTR", "3000")]
    );
    let e = entry(&r, "Net-investment hedge NIH1: reserve re-attributed to the NCI on the partial disposal of GS01");
    assert_eq!(e.level, Level::Investment);
    assert_eq!(lines(e), vec![l("GP01", "EQ-FCTR", "-800"), l("GS01", "EQ-NCI", "800")]);
    assert_eq!(r.value(Level::Translation, "GP01", "EQ-FCTR") + r.value(Level::Investment, "GP01", "EQ-FCTR"), n("2200"));
    assert_eq!(r.total("PL-RECL"), Decimal::ZERO);

    // The same sale on 1 March 2027 (year 1, after the designation): in year 2 the part then
    // re-attributed must be given; with it, it stays with the NCI.
    let mut earlier = cfg.clone();
    with_acq(&mut earlier, "GS01", |a| a.changes[0].date = Some(Date::new(2027, 3, 1)));
    match consolidate(&earlier, &w.kernels, KEY2) {
        Err(ConsError::Problems(p)) => assert!(
            p.contains(&s(
                "net-investment hedge NIH1: the share of the unit was reduced in an earlier year: give the part of the reserve recycled then"
            )),
            "{p:?}"
        ),
        Ok(_) => panic!("expected a refusal"),
    }
    earlier.net_investment_hedges[0].recycled = Some(n("-800"));
    let r = run_at(&earlier, &w, KEY2);
    assert_eq!(
        lines(entry(&r, "Net-investment hedge NIH1: reserve re-attributed to the NCI of GS01 in earlier years")),
        vec![l("GP01", "EQ-FCTR", "-800"), l("GS01", "EQ-NCI", "800")]
    );
}

/// Partial disposal of an associate (significant influence kept): GS01 accounted for by the
/// equity method at 30 %, reduced to 20 % at the start of year 2. Ind AS 21.48C: the
/// proportionate part, 10/30 of the effective -2,000 = -666.67, is reclassified to profit or
/// loss: reserve Cr 666.67, reclassification Dr 666.67.
#[test]
fn con_085_partial_disposal_of_an_associate_reclassifies_to_profit() {
    let mut w = hedge_world();
    value(w.k("GP01"), KEY);
    value(w.k("GP01"), KEY2);
    let mut cfg = hedge_cfg();
    cfg.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg.net_investment_hedges[0].opening_rate = Some(n("84"));
    cfg.units[1] = Unit { acquisition: Some(acquisition("12000", "BS-INVA", "80", &[("EQ-CAP", "-500")])), ..unit("GS01", Method::Equity, "30") };
    with_acq(&mut cfg, "GS01", |a| {
        a.changes.push(StakeChange { share: n("20"), consideration: n("-4000"), net_assets: Decimal::ZERO, date: None, gain: None, holder: None })
    });
    let r = run_at(&cfg, &w, KEY2);
    let e = entry(&r, "Net-investment hedge NIH1: reserve reclassified on the partial disposal of GS01");
    assert_eq!(lines(e), vec![l("GP01", "EQ-FCTR", "-666.67"), l("GP01", "PL-RECL", "666.67")]);
    assert_eq!(r.total("PL-RECL"), n("666.67"));
}

// ---------------------------------------------------------------- CON-086 partial transfer

/// GS02 (80 % held by the parent) holds 75 % of GS03 (cost 1,50,000) and sells a third of it,
/// 25 % of GS03, to the parent at the start of the year for 58,100; its cost of the part sold
/// 1,50,000 x 25 / 75 = 50,000, gain 8,100. GS03 is now held 25 % by the parent and 50 % by
/// GS02: group share 25 + 50 x 80 % = 65 %, NCI 35 %.
///
/// Ledgers (INR; group USD at 83): GS02 cash 58,100 = USD 700, investment -50,000 = USD
/// -602.41, gain -8,100 = USD -97.59; parent investment 58,100 = USD 700, cash the same.
///
/// The first consolidation of GS03 is unchanged (capital 2,00,000 against 1,50,000 on the new
/// holder, NCI 25 % = 50,000, no goodwill). The transfer entry: the parent's price eliminated,
/// the whole original cost (1,50,000) back on the parent, where the first consolidation took
/// it out, GS02's remaining investment (1,00,000) eliminated, GS02's gain eliminated; GS02's
/// NCI got 20 % of the gain (1,620) through its profit: moved to the owners.
///
/// NCI: GS02 1,40,000 + 20 % of 1,08,100 = 1,61,620; GS03 50,000 + 35 % of 40,000 = 64,000;
/// total 2,25,620. NCI profit 21,620 - 1,620 + 14,000 = 34,000; group profit 1,40,000.
#[test]
fn con_086_partial_transfer_leaves_the_unit_with_two_holders() {
    let mut w = World::new();
    w.gs02("600000");
    w.gs03();
    let sold = post(w.k("GS02"), APR, "INR", None, &[("111400", "58100", None), ("202800", "-50000", None), ("894900", "-8100", None)]);
    assert_eq!(
        amounts(&sold),
        vec![a("111400", "58100", "58100", "700"), a("202800", "-50000", "-50000", "-602.41"), a("894900", "-8100", "-8100", "-97.59")]
    );
    let bought = post(w.k("GP01"), APR, "INR", None, &[("202800", "58100", None), ("111400", "-58100", None)]);
    assert_eq!(amounts(&bought), vec![a("202800", "58100", "58100", "700"), a("111400", "-58100", "-58100", "-700")]);
    let mut u3 = u_gs03();
    u3.held_by = None;
    let mut cfg = config(vec![parent(), u_gs02("600000"), u3]);
    with_acq(&mut cfg, "GS03", |a| {
        a.transfer = Some(ShareTransfer {
            from: s("GS02"),
            price: n("58100"),
            cost: None,
            gain_item: s("PL-GAIN"),
            investment_item: None,
            date: None,
            share: Some(n("25")),
        });
    });
    let r = run(&cfg, &w);
    let inv = r.entries_at(Level::Investment);
    assert_eq!(lines(inv[1]), vec![l("GS03", "EQ-CAP", "200000"), l("GP01", "BS-INV", "-150000"), l("GS03", "EQ-NCI", "-50000")]);
    assert_eq!(inv[2].text, "transfer of 25 % of the shares in GS03 from GS02 to GP01");
    assert_eq!(
        lines(inv[2]),
        vec![
            l("GP01", "BS-INV", "-58100"),
            l("GP01", "BS-INV", "150000"),
            l("GS02", "BS-INV", "-100000"),
            l("GS02", "PL-GAIN", "8100"),
            l("GS02", "EQ-NCIP", "-1620"),
            l("GP01", "EQ-RE", "1620"),
        ]
    );
    assert_eq!(lines(entry(&r, "non-controlling interest in GS03 (35 %)")), vec![l("GS03", "EQ-NCIP", "14000"), l("GS03", "EQ-NCI", "-14000")]);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("PL-GAIN"), Decimal::ZERO);
    assert_eq!(r.total("EQ-NCI"), n("-225620"));
    assert_eq!((r.profit, r.profit_nci), (n("140000"), n("34000")));

    // More than the unit's share cannot be transferred.
    with_acq(&mut cfg, "GS03", |a| a.transfer.as_mut().into_iter().for_each(|t| t.share = Some(n("80"))));
    assert!(refused(&cfg, &w).contains(&s("unit GS03: the share transferred must be above 0 and at most the unit's share")));
}

/// The CON-086 group: GS02 has sold 25 % of GS03 to the parent at the start of the year for
/// 58,100 (cost 50,000, gain 8,100; ledgers as in the test above).
fn partial_transfer_group() -> (World, ConsConfig) {
    let mut w = World::new();
    w.gs02("600000");
    w.gs03();
    post(w.k("GS02"), APR, "INR", None, &[("111400", "58100", None), ("202800", "-50000", None), ("894900", "-8100", None)]);
    post(w.k("GP01"), APR, "INR", None, &[("202800", "58100", None), ("111400", "-58100", None)]);
    let mut u3 = u_gs03();
    u3.held_by = None;
    let mut cfg = config(vec![parent(), u_gs02("600000"), u3]);
    with_acq(&mut cfg, "GS03", |a| {
        a.transfer = Some(ShareTransfer {
            from: s("GS02"),
            price: n("58100"),
            cost: None,
            gain_item: s("PL-GAIN"),
            investment_item: None,
            date: None,
            share: Some(n("25")),
        });
    });
    (w, cfg)
}

fn stake(share: &str, consideration: &str, holder: Option<&str>) -> StakeChange {
    StakeChange { share: n(share), consideration: n(consideration), net_assets: Decimal::ZERO, date: None, gain: None, holder: holder.map(s) }
}

/// CON-086 with stake changes of both holders in the year of the partial transfer. At the
/// start of the year, after the transfer (parent 25 %, GS02 50 %): the parent buys 5 % of GS03
/// from outside holders for 12,000 (ledger: investment 12,000 = USD 144.58 / cash); GS02 sells
/// 10 % to outside holders for 20,000, its carrying amount (cash 20,000 = USD 240.96 /
/// investment). Direct shares: parent 30 %, GS02 40 %, together 70 %; group share 30 + 40 x
/// 80 % = 62 %, NCI 38 %.
///
/// First consolidation unchanged (direct minority 25 %: NCI 50,000). Parent's purchase: NCI
/// moved 50,000 x 5 / 25 = 10,000, the price 12,000 eliminated, 2,000 from retained earnings.
/// GS02's sale: NCI moved 50,000 x -10 / 25 = -20,000 against GS02's investment 20,000, no
/// difference. The transfer entry is unchanged (the original investment 1,50,000: 50,000 sold,
/// 1,00,000 kept). NCI of GS03: 38 % of the profit 40,000 = 15,200. Investments eliminated in
/// full: parent 6,00,000 + 58,100 + 12,000 and GS02 1,50,000 - 50,000 - 20,000 = 7,50,100 =
/// 6,00,000 + 1,50,000 + 12,000 - 20,000 + 58,100 - 1,50,000 + 1,00,000.
#[test]
fn con_086_partial_transfer_with_stake_changes_of_both_holders() {
    let (mut w, mut cfg) = partial_transfer_group();
    let bought = post(w.k("GP01"), APR, "INR", None, &[("202800", "12000", None), ("111400", "-12000", None)]);
    assert_eq!(amounts(&bought), vec![a("202800", "12000", "12000", "144.58"), a("111400", "-12000", "-12000", "-144.58")]);
    let sold = post(w.k("GS02"), APR, "INR", None, &[("111400", "20000", None), ("202800", "-20000", None)]);
    assert_eq!(amounts(&sold), vec![a("111400", "20000", "20000", "240.96"), a("202800", "-20000", "-20000", "-240.96")]);
    with_acq(&mut cfg, "GS03", |a| {
        a.changes.push(stake("80", "12000", None));
        a.changes.push(stake("70", "-20000", Some("GS02")));
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(entry(&r, "change of stake in GS03 from 75 % to 80 %")),
        vec![l("GS03", "EQ-NCI", "10000"), l("GP01", "BS-INV", "-12000"), l("GP01", "EQ-RE", "2000")]
    );
    assert_eq!(lines(entry(&r, "change of stake in GS03 from 80 % to 70 %")), vec![l("GS03", "EQ-NCI", "-20000"), l("GS02", "BS-INV", "20000")]);
    assert_eq!(
        lines(entry(&r, "transfer of 25 % of the shares in GS03 from GS02 to GP01")),
        vec![
            l("GP01", "BS-INV", "-58100"),
            l("GP01", "BS-INV", "150000"),
            l("GS02", "BS-INV", "-100000"),
            l("GS02", "PL-GAIN", "8100"),
            l("GS02", "EQ-NCIP", "-1620"),
            l("GP01", "EQ-RE", "1620"),
        ]
    );
    assert_eq!(lines(entry(&r, "non-controlling interest in GS03 (38 %)")), vec![l("GS03", "EQ-NCIP", "15200"), l("GS03", "EQ-NCI", "-15200")]);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("PL-GAIN"), Decimal::ZERO);

    // A change by a unit that holds none of GS03 is refused; so is a seller selling more than it holds.
    let mut bad = cfg.clone();
    with_acq(&mut bad, "GS03", |a| a.changes[1].holder = Some(s("GS01")));
    assert!(refused(&bad, &w)
        .contains(&s("unit GS03: a stake or capital change is made by its holder GP01, or after a partial transfer by the seller, not by GS01")));
    let mut bad = cfg.clone();
    with_acq(&mut bad, "GS03", |a| a.changes[1] = stake("20", "-20000", Some("GS02")));
    assert!(refused(&bad, &w).contains(&s("unit GS03: after a change each of its two holders must hold between 0 and the unit's whole share")));
}

/// CON-086 with a capital increase subscribed by one holder: after the transfer GS03 issues
/// 2,00,000 of new capital at the start of the year, all taken by GS02 (ledgers: GS03 cash
/// 2,00,000 = USD 2,409.64 / capital; GS02 investment 2,00,000 / cash). Capital 4,00,000: the
/// parent's 50,000 of it is 12.5 %, GS02's 3,00,000 75 %, together 87.5 %
/// (`seller_share` 75). Group share 12.5 + 75 x 80 % = 72.5 %, NCI 27.5 %.
///
/// Capital entry: the group's 72.5 % of the new capital, 1,45,000, eliminated; GS02's NCI keeps
/// its 15 % (87.5 - 72.5) of it through GS02, 30,000 taken back from the unit's NCI; the
/// direct minority falls from 25 % to 12.5 %: NCI of the first consolidation moved 50,000 x 12.5
/// / 25 = 25,000; GS02's subscription 2,00,000 eliminated; nothing left. NCI step at 27.5 %:
/// profit 11,000, new capital 55,000. GS03's NCI -50,000 + 30,000 + 25,000 - 55,000 - 11,000 =
/// -61,000 = 12.5 % of 4,40,000 + 15 % of the profit 40,000.
#[test]
fn con_086_partial_transfer_with_a_capital_increase_of_one_holder() {
    let (mut w, mut cfg) = partial_transfer_group();
    let issue = post(w.k("GS03"), APR, "INR", None, &[("111400", "200000", None), ("452400", "-200000", None)]);
    assert_eq!(amounts(&issue), vec![a("111400", "200000", "200000", "2409.64"), a("452400", "-200000", "-200000", "-2409.64")]);
    let paid = post(w.k("GS02"), APR, "INR", None, &[("202800", "200000", None), ("111400", "-200000", None)]);
    assert_eq!(amounts(&paid), vec![a("202800", "200000", "200000", "2409.64"), a("111400", "-200000", "-200000", "-2409.64")]);
    with_acq(&mut cfg, "GS03", |a| {
        let mut c = capital(&[("EQ-CAP", "-200000")], "200000", Some("87.5"), None, None);
        c.holder = Some(s("GS02"));
        c.seller_share = Some(n("75"));
        a.capital.push(c);
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(entry(&r, "capital increase in GS03 (87.5 % held)")),
        vec![l("GS03", "EQ-CAP", "145000"), l("GS03", "EQ-NCI", "30000"), l("GS03", "EQ-NCI", "25000"), l("GS02", "BS-INV", "-200000")]
    );
    assert_eq!(
        lines(entry(&r, "non-controlling interest in GS03 (27.5 %)")),
        vec![l("GS03", "EQ-NCIP", "11000"), l("GS03", "EQ-NCI", "-11000"), l("GS03", "EQ-CAP", "55000"), l("GS03", "EQ-NCI", "-55000")]
    );
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    let gs03_nci: Decimal = r.entries.iter().flat_map(|e| e.lines.iter()).filter(|x| x.unit == "GS03" && x.item == "EQ-NCI").map(|x| x.amount).sum();
    assert_eq!(gs03_nci, n("-61000"));
}

/// CON-086 with the disposal of GS03 in the year of the partial transfer: on 31 January 2027
/// the parent sells its 25 % for 70,000 (USD at 85 then: cash 70,000 = USD 823.53 / investment
/// 58,100 = USD 683.53 / gain 11,900 = USD 140) and GS02 its 50 % for 1,40,000 (cash = USD
/// 1,647.06 / investment 1,00,000 = USD 1,176.47 / gain 40,000 = USD 470.59).
///
/// Deconsolidation: GS03's cash 2,40,000 (capital 2,00,000 + profit 40,000) and its NCI
/// 64,000 (50,000 + 35 % of 40,000) removed; what the consolidation eliminated on each holder
/// restored: the parent's 58,100 (1,50,000 at the first consolidation, -58,100 and +1,50,000 by
/// the transfer), GS02's kept 1,00,000. Result: -2,40,000 + 64,000 + 58,100 + 1,00,000 =
/// -17,900, a loss adjustment of 17,900 to the holders' gains of 51,900: group gain 34,000 =
/// 2,10,000 - (2,40,000 - 64,000).
#[test]
fn con_086_partial_transfer_and_disposal_in_the_same_year() {
    let (mut w, mut cfg) = partial_transfer_group();
    control_items(&mut cfg);
    let jan = Date::new(2027, 1, 31);
    let p = post(w.k("GP01"), jan, "INR", None, &[("111400", "70000", None), ("202800", "-58100", None), ("894900", "-11900", None)]);
    assert_eq!(
        amounts(&p),
        vec![a("111400", "70000", "70000", "823.53"), a("202800", "-58100", "-58100", "-683.53"), a("894900", "-11900", "-11900", "-140")]
    );
    let g = post(w.k("GS02"), jan, "INR", None, &[("111400", "140000", None), ("202800", "-100000", None), ("894900", "-40000", None)]);
    assert_eq!(
        amounts(&g),
        vec![a("111400", "140000", "140000", "1647.06"), a("202800", "-100000", "-100000", "-1176.47"), a("894900", "-40000", "-40000", "-470.59")]
    );
    cfg.units[2].disposal = Some(Disposal { date: jan, rate: None, retained: None });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(entry(&r, "deconsolidation of GS03")),
        vec![
            l("GS03", "BS-CASH", "-240000"),
            l("GS03", "EQ-NCI", "64000"),
            l("GP01", "BS-INV", "58100"),
            l("GS02", "BS-INV", "100000"),
            l("GP01", "PL-DISP", "17900"),
        ]
    );
    let d = &r.disposals[0];
    assert_eq!((d.net_assets, d.nci, d.investment, d.adjustment), (n("240000"), n("64000"), n("158100"), n("-17900")));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("PL-GAIN") + r.total("PL-DISP"), n("-34000"));
}

// ---------------------------------------------------------------- CON-087 capital changes

/// Joint operation GJ01 (50 %) issues 40,000 of capital at the start of the year; the parent
/// pays 24,900 for its half (20,000), 4,900 above its share of the new equity. GJ01's lines are
/// taken at 50 %: the 20,000 of new capital is eliminated against the payment and, with no
/// owners' transaction in a joint operation, the 4,900 is goodwill as at the first
/// consolidation. Ledgers (group USD at 83): GJ01 cash 40,000 = USD 481.93; parent 24,900 =
/// USD 300.
#[test]
fn con_087_capital_increase_of_a_joint_operation() {
    let mut w = World::new();
    w.gj01();
    let issue = post(w.k("GJ01"), APR, "INR", None, &[("111400", "40000", None), ("452400", "-40000", None)]);
    assert_eq!(amounts(&issue), vec![a("111400", "40000", "40000", "481.93"), a("452400", "-40000", "-40000", "-481.93")]);
    let paid = post(w.k("GP01"), APR, "INR", None, &[("202800", "24900", None), ("111400", "-24900", None)]);
    assert_eq!(amounts(&paid), vec![a("202800", "24900", "24900", "300"), a("111400", "-24900", "-24900", "-300")]);
    let mut cfg = config(vec![parent(), u_gj01("50")]);
    with_acq(&mut cfg, "GJ01", |a| a.capital.push(capital(&[("EQ-CAP", "-40000")], "24900", None, None, None)));
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "capital increase in GJ01 (50 % held)");
    assert_eq!(lines(e), vec![l("GJ01", "EQ-CAP", "20000"), l("GP01", "BS-INV", "-24900"), l("GJ01", "BS-GW", "4900")]);
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    assert_eq!(r.total("BS-GW"), n("4900"));
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    // A new share is refused: the joint operation's lines are taken at the unit's share.
    with_acq(&mut cfg, "GJ01", |a| a.capital[0].share = Some(n("60")));
    assert_eq!(
        refused(&cfg, &w),
        vec![s(
            "unit GJ01: a joint operation's lines are taken at its share; give the new share as the unit's share instead of a capital change with a new share"
        )]
    );
}

/// Associate GA01 (30 %, cost 1,00,000 for capital 3,00,000) issues new shares to outside
/// holders for 1,50,000 at the start of the year; the parent's share falls to 25 %. Its share
/// of the net assets goes from 30 % of 3,00,000 = 90,000 to 25 % of 4,50,000 = 1,12,500: a
/// gain on dilution of 22,500 (Ind AS 28.22, 28.25) in the share of profit of associates. The
/// new capital is not a post-acquisition change of the equity method. Profit 50,000 at 25 % =
/// 12,500. Investment 1,00,000 + 12,500 + 22,500 = 1,35,000 = 25 % of 5,00,000 + goodwill
/// 10,000. Ledger: GA01 cash 1,50,000 = USD 1,807.23.
#[test]
fn con_087_capital_increase_of_an_associate_dilutes_the_share() {
    let mut w = World::new();
    w.ga01();
    let issue = post(w.k("GA01"), APR, "INR", None, &[("111400", "150000", None), ("452400", "-150000", None)]);
    assert_eq!(amounts(&issue), vec![a("111400", "150000", "150000", "1807.23"), a("452400", "-150000", "-150000", "-1807.23")]);
    let mut cfg = config(vec![parent(), u_ga01()]);
    with_acq(&mut cfg, "GA01", |a| a.capital.push(capital(&[("EQ-CAP", "-150000")], "0", Some("25"), None, None)));
    let r = run(&cfg, &w);
    let em = r.entries_at(Level::EquityMethod);
    assert_eq!(em[0].text, "equity method GA01 (25 %)");
    assert_eq!(lines(em[0]), vec![l("GA01", "BS-INVA", "12500"), l("GA01", "PL-ASSOC", "-12500")]);
    assert_eq!(em[1].text, "capital changes of GA01: share of the new equity against the subscriptions");
    assert_eq!(lines(em[1]), vec![l("GA01", "BS-INVA", "22500"), l("GA01", "PL-ASSOC", "-22500")]);
    assert_eq!(r.total("BS-INVA"), n("135000"));
    assert_eq!(r.total("PL-ASSOC"), n("-35000"));
}

/// GA01 issues 1,50,000 and the parent subscribes its 30 % for 50,000, 5,000 above 30 % of the
/// new equity (45,000): goodwill inside the carrying amount, no entry. Investment 1,00,000 +
/// 50,000 + 30 % of 50,000 = 1,65,000. Parent's payment: USD 602.41.
#[test]
fn con_087_proportional_subscription_of_an_associate_keeps_the_premium_as_goodwill() {
    let mut w = World::new();
    w.ga01();
    post(w.k("GA01"), APR, "INR", None, &[("111400", "150000", None), ("452400", "-150000", None)]);
    let paid = post(w.k("GP01"), APR, "INR", None, &[("203200", "50000", None), ("111400", "-50000", None)]);
    assert_eq!(amounts(&paid), vec![a("203200", "50000", "50000", "602.41"), a("111400", "-50000", "-50000", "-602.41")]);
    let mut cfg = config(vec![parent(), u_ga01()]);
    with_acq(&mut cfg, "GA01", |a| a.capital.push(capital(&[("EQ-CAP", "-150000")], "50000", None, None, None)));
    let r = run(&cfg, &w);
    let em = r.entries_at(Level::EquityMethod);
    assert_eq!(em.len(), 1);
    assert_eq!(lines(em[0]), vec![l("GA01", "BS-INVA", "15000"), l("GA01", "PL-ASSOC", "-15000")]);
    assert_eq!(r.total("BS-INVA"), n("165000"));
}

/// IAS 28.25 / Ind AS 28.25, the associate's OCI on a dilution (CON-087): GA01 (30 %) also
/// records in November a hedge reserve gain of 20,000 (OCI later reclassified) and a
/// remeasurement gain of 10,000 (OCI never reclassified). Ledger (USD at 83): cash 20,000 =
/// USD 240.96 / hedge reserve 340000 -20,000; cash 10,000 = USD 120.48 / remeasurement reserve
/// 341000 -10,000. As in the dilution test the share falls from 30 % to 25 % at the start of
/// the year: dilution gain 22,500.
///
/// Equity method at 25 %: profit 50,000 -> 12,500; hedge reserve 25 % of 20,000 = 5,000;
/// remeasurement 25 % of 10,000 = 2,500. Investment 1,00,000 + 12,500 + 22,500 + 5,000 +
/// 2,500 = 1,42,500. The share given up, 5 % of the OCI: hedge reserve 1,000 reclassified from
/// the share of profit of associates to the reclassification item (the dilution gain on the
/// whole carrying amount is 22,500 - 1,000 = 21,500, plus 1,000 reclassified);
/// remeasurement 500 to retained earnings (share of profit of associates 22,500 - 500).
/// Share of profit of associates: -12,500 - 22,500 + 1,000 + 500 = -33,500.
#[test]
fn con_087_dilution_of_an_associate_reclassifies_its_oci() {
    let mut w = World::new();
    w.ga01();
    for (no, name) in [("340000", "Hedge reserve"), ("341000", "Remeasurement reserve")] {
        w.k("GA01").config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
    }
    let hedge = post(w.k("GA01"), NOV, "INR", None, &[("111400", "20000", None), ("340000", "-20000", None)]);
    assert_eq!(amounts(&hedge), vec![a("111400", "20000", "20000", "240.96"), a("340000", "-20000", "-20000", "-240.96")]);
    let remeasured = post(w.k("GA01"), NOV, "INR", None, &[("111400", "10000", None), ("341000", "-10000", None)]);
    assert_eq!(amounts(&remeasured), vec![a("111400", "10000", "10000", "120.48"), a("341000", "-10000", "-10000", "-120.48")]);
    post(w.k("GA01"), APR, "INR", None, &[("111400", "150000", None), ("452400", "-150000", None)]);
    let mut cfg = config(vec![parent(), u_ga01()]);
    control_items(&mut cfg);
    cfg.items.insert(
        s("EQ-HEDGE"),
        Item { name: s("Hedge reserve"), kind: ItemKind::Equity, partner_required: false, oci: true, not_reclassified: false, cash_flow: None },
    );
    cfg.items.insert(
        s("EQ-REMEAS"),
        Item {
            name: s("Remeasurement reserve"),
            kind: ItemKind::Equity,
            partner_required: false,
            oci: true,
            not_reclassified: true,
            cash_flow: None,
        },
    );
    cfg.mapping.push(MapRule { company: None, from: s("340000"), to: s("340000"), item: s("EQ-HEDGE") });
    cfg.mapping.push(MapRule { company: None, from: s("341000"), to: s("341000"), item: s("EQ-REMEAS") });
    with_acq(&mut cfg, "GA01", |a| a.capital.push(capital(&[("EQ-CAP", "-150000")], "0", Some("25"), None, None)));
    let r = run(&cfg, &w);
    let em = r.entries_at(Level::EquityMethod);
    assert_eq!(
        lines(em[0]),
        vec![
            l("GA01", "BS-INVA", "12500"),
            l("GA01", "PL-ASSOC", "-12500"),
            l("GA01", "BS-INVA", "5000"),
            l("GA01", "EQ-HEDGE", "-5000"),
            l("GA01", "BS-INVA", "2500"),
            l("GA01", "EQ-REMEAS", "-2500"),
        ]
    );
    assert_eq!(lines(em[1]), vec![l("GA01", "BS-INVA", "22500"), l("GA01", "PL-ASSOC", "-22500")]);
    assert_eq!(em[2].text, "other comprehensive income of GA01: share given up on the dilution reclassified");
    assert_eq!(
        lines(em[2]),
        vec![l("GA01", "PL-ASSOC", "1000"), l("GA01", "PL-RECL", "-1000"), l("GA01", "PL-ASSOC", "500"), l("GA01", "EQ-RE", "-500")]
    );
    assert_eq!(r.total("BS-INVA"), n("142500"));
    assert_eq!(r.total("PL-ASSOC"), n("-33500"));
    assert_eq!(r.total("PL-RECL"), n("-1000"));
    assert_eq!((r.total("EQ-HEDGE"), r.total("EQ-REMEAS")), (n("-5000"), n("-2500")));

    // Without a reclassification item the reclassification is refused.
    cfg.special.reclassification = None;
    assert_eq!(refused(&cfg, &w), vec![s("unit GA01: reclassifying its other comprehensive income on a dilution needs a reclassification item")]);
}

/// Hyperinflationary GS01 (CON-019 indices: capital 100, start of year 140, end 150) issues USD
/// 100 of capital on 10 November 2026 at index 125; the parent pays INR 8,300 (83 that day).
/// Ledgers: GS01 cash USD 100 = INR 8,300 in its group currency; parent 8,300 = USD 100.
/// The run restates the new capital to 100 x 150 / 125 = 120 and translates it at 84: 10,080,
/// eliminated; at the rate of the day it was 8,300, so 1,780 goes to the translation reserve,
/// as for the capital at acquisition. Capital of GS01 in the statements: -50,400 reported -
/// 22,680 restated ((750 + 120 - 600) x 84) + 23,000 (acquisition restatement to the reserve)
/// + 40,000 + 10,080 eliminated = 0.
#[test]
fn con_087_capital_increase_of_a_hyperinflationary_subsidiary() {
    let mut w = World::new();
    w.gs01("40000");
    let issue = post(w.k("GS01"), NOV, "USD", None, &[("111400", "100", None), ("452400", "-100", None)]);
    assert_eq!(amounts(&issue), vec![a("111400", "100", "100", "8300"), a("452400", "-100", "-100", "-8300")]);
    let paid = post(w.k("GP01"), NOV, "INR", None, &[("202800", "8300", None), ("111400", "-8300", None)]);
    assert_eq!(amounts(&paid), vec![a("202800", "8300", "8300", "100"), a("111400", "-8300", "-8300", "-100")]);
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    cfg.units[1].hyperinflation = Some(Hyperinflation {
        closing_index: n("150"),
        opening_index: n("140"),
        indices: [(s("EQ-CAP"), n("100"))].into_iter().collect(),
        movement_indices: [(s("EQ-CAP"), n("125")), (s("PL-REV"), n("144")), (s("PL-OPEX"), n("144"))].into_iter().collect(),
        monetary_result: s("PL-MONET"),
    });
    with_acq(&mut cfg, "GS01", |a| a.capital.push(capital(&[("EQ-CAP", "-100")], "8300", None, Some("83"), Some(NOV))));
    let r = run(&cfg, &w);
    let e = r.entries_at(Level::Investment)[1];
    assert_eq!(e.text, "capital increase in GS01 (100 % held)");
    assert_eq!(lines(e), vec![l("GS01", "EQ-CAP", "10080"), l("GS01", "EQ-FCTR", "-1780"), l("GP01", "BS-INV", "-8300")]);
    assert_eq!(r.value(Level::Adjustment, "GS01", "EQ-CAP"), n("-22680"));
    assert_eq!(r.total("EQ-CAP"), n("-1000000"));
    assert_eq!(r.total("BS-INV"), Decimal::ZERO);
    // Without the rate of the day the run is refused.
    with_acq(&mut cfg, "GS01", |a| a.capital[0].rate = None);
    assert_eq!(
        refused(&cfg, &w),
        vec![s("unit GS01: a capital change of a hyperinflationary unit needs the rate of its day (the restated amount is eliminated at that rate)")]
    );
}

// ---------------------------------------------------------------- CON-088 rates from income tax

/// Income tax of GS02's company: one authority, 25 % from 1 April 2020 and 30 % enacted from 1
/// October 2026.
fn with_income_tax(k: &mut Kernel) {
    let auth = Authority {
        name: s("Income tax"),
        rates: vec![RateFrom { from: Date::new(2020, 4, 1), percent: n("25") }, RateFrom { from: Date::new(2026, 10, 1), percent: n("30") }],
        offset: true,
        accounts: IncomeTaxAccounts::default(),
    };
    k.config.income_tax = Some(IncomeTaxConfig { doc_type: s("JE"), authorities: [(s("IT"), auth)].into_iter().collect() });
}

fn from_income_tax() -> DeferredTax {
    DeferredTax { rates: BTreeMap::new(), rate: None, liability: Some(s("BS-DTL")), fair_values: true, eliminations: true, income_tax: true }
}

/// CON-084's step-up (1,20,000 over 60 months, 24,000 depreciated this year), the rate read from
/// GS02's income-tax configuration: 25 % at the acquisition (liability 30,000, goodwill 68,000
/// as before) and 30 % at the key date. Liability now 30 % of the 96,000 left = 28,800; this
/// year's tax expense 30,000 - 28,800 = Cr 1,200 (release 6,000 less remeasurement 4,800).
/// NCI profit 20 % of (1,00,000 - 24,000 + 1,200) = 15,440; NCI 1,58,000 + 15,440.
#[test]
fn con_088_deferred_tax_on_fair_values_at_the_enacted_rates() {
    let mut w = World::new();
    w.gs02("700000");
    with_income_tax(w.k("GS02"));
    let mut u = u_gs02("700000");
    if let Some(a) = u.acquisition.as_mut() {
        a.fair_value.push(FairValue { item: s("BS-PPE"), amount: n("120000"), life_months: Some(60), depreciation_item: Some(s("PL-DEP")) });
    }
    let mut cfg = config(vec![parent(), u]);
    add_item(&mut cfg, "BS-DTL", ItemKind::Liability);
    cfg.deferred_tax = Some(from_income_tax());
    let r = run(&cfg, &w);
    let fv = r.entries_at(Level::FairValue);
    assert_eq!(lines(fv[1]), vec![l("GS02", "BS-DTL", "-28800"), l("GS02", "EQ-REVAL", "30000"), l("GS02", "PL-TAX", "-1200")]);
    assert_eq!(r.total("BS-GW"), n("68000"));
    assert_eq!(r.total("EQ-NCI"), n("-173440"));
    assert_eq!(r.profit_nci, n("15440"));
    // A rate given for the unit wins: CON-084's 25 % throughout.
    cfg.deferred_tax = Some(DeferredTax { rates: [(s("GS02"), n("25"))].into_iter().collect(), ..from_income_tax() });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::FairValue)[1]),
        vec![l("GS02", "BS-DTL", "-24000"), l("GS02", "EQ-REVAL", "30000"), l("GS02", "PL-TAX", "-6000")]
    );
    // Switched off, without a default rate: no deferred tax.
    cfg.deferred_tax = Some(DeferredTax { income_tax: false, ..from_income_tax() });
    assert_eq!(run(&cfg, &w).entries_at(Level::FairValue).len(), 1);
}

/// Unrealised profit in GS02's stock: closing 1,20,000 and opening 60,000 at a 20 % mark-up:
/// 20,000 and 10,000. Deferred tax at GS02's enacted rates: 30 % now (6,000 asset), 25 % at the
/// end of the previous year (2,500 from retained earnings); tax expense Cr 3,500.
#[test]
fn con_088_deferred_tax_on_eliminations_at_the_enacted_rates() {
    let mut w = World::new();
    w.gs02("600000");
    with_income_tax(w.k("GS02"));
    let mut cfg = config(vec![parent(), u_gs02("600000")]);
    cfg.deferred_tax = Some(DeferredTax { liability: None, ..from_income_tax() });
    cfg.inventory.push(InventoryProfit {
        seller: s("GP01"),
        buyer: s("GS02"),
        closing: n("120000"),
        opening: n("60000"),
        margin: Margin::OnCost(n("20")),
        opening_margin: None,
    });
    let r = run(&cfg, &w);
    assert_eq!(
        lines(r.entries_at(Level::Unrealised)[0]),
        vec![
            l("GP01", "PL-COGS", "10000"),
            l("GP01", "BS-STOCK", "-20000"),
            l("GP01", "EQ-RE", "10000"),
            l("GP01", "BS-DTA", "6000"),
            l("GP01", "PL-TAX", "-3500"),
            l("GP01", "EQ-RE", "-2500"),
        ]
    );
}
