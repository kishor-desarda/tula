//! Treasury TRY-059: hedge of a net investment in a foreign operation, in the consolidation
//! (the treasury spec, build decision 16). Group of the consolidation tests: parent GP01
//! (INR, group currency USD in its own ledger) and GS01 (USD, 100 %, bought on 31 March 2026
//! for 40,000 at 80). Presentation currency INR; USD closing 84 and average 82 in the first
//! year (to 31 March 2027), closing 86 and average 85 in the second (to 31 March 2028).
//!
//! The parent borrows USD 600 at 80 on 31 March 2026 and designates the borrowing as hedge of
//! USD 500 of GS01's net assets (spot rate 80). Amounts worked out by hand below.

mod cons_common;

use cons_common::post;
use cons_common::*;
use ledger_kernel::consol::*;
use ledger_kernel::consol::{Item, Step};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

const KEY2: Date = Date::new(2028, 3, 31);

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

/// Parent with USD rates 84 (31 March 2027) and 86 (31 March 2028) and the borrowing valued
/// at closing rate (unrealised exchange gain 331500 / loss 331200), GS01 bought for 40,000.
fn world() -> World {
    let mut c = company("GP01", "INR");
    c.rates.push(usd_rate(KEY, "84"));
    c.rates.push(usd_rate(KEY2, "86"));
    c.fx_accounts.push(FxAccountRule { account: s("340700"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    let mut p = Kernel::new(c);
    post(&mut p, ACQ, "INR", None, &[("111400", "1000000", None), ("452400", "-1000000", None)]);
    let mut w = World { kernels: BTreeMap::new() };
    w.kernels.insert(s("GP01"), p);
    w.gs01("40000");
    w
}

fn cfg(instrument: HedgingInstrument) -> ConsConfig {
    let mut cfg = config(vec![parent(), u_gs01("100", "40000")]);
    cfg.items.insert(
        s("PL-FX"),
        Item {
            name: s("Exchange differences"),
            kind: ItemKind::Expense,
            partner_required: false,
            oci: false,
            not_reclassified: false,
            cash_flow: None,
        },
    );
    cfg.mapping.push(MapRule { company: None, from: s("331200"), to: s("331500"), item: s("PL-FX") });
    cfg.net_investment_hedges.push(hedge(instrument));
    cfg
}

fn hedge(instrument: HedgingInstrument) -> NetInvestmentHedge {
    NetInvestmentHedge {
        id: s("NIH1"),
        unit: s("GS01"),
        holder: None,
        hedged: n("500"),
        designated: ACQ,
        rate: n("80"),
        opening_rate: None,
        instrument,
        result_item: s("PL-FX"),
        recycled: None,
    }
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

/// (account, document currency, company currency, group currency) per line.
fn amounts(d: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    d.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn a(acc: &str, doc: &str, local: &str, group: &str) -> (String, Decimal, Decimal, Decimal) {
    (s(acc), n(doc), n(local), n(group))
}

fn hedge_entry(r: &ConsResult) -> Vec<(String, String, Decimal)> {
    let e = r.entries_at(Level::Translation);
    assert_eq!(e.len(), 1, "one hedge entry");
    assert_eq!(e[0].text, "Net-investment hedge NIH1 of GS01");
    lines(e[0])
}

/// Year 1 and year 2 of a borrowing that over-hedges (USD 600 against USD 500 hedged).
///
/// Parent's ledger (document USD, company INR, group USD):
/// - 31.03.2026 borrowing: cash Dr USD 600 = INR 48,000 (600 x 80) = USD 600; loan Cr the same.
/// - 31.03.2027 valuation at 84: 600 x 84 = 50,400; loan Cr INR 2,400, loss 331200 Dr 2,400
///   (no document or group amount: the group currency is the document currency).
/// - 31.03.2028 valuation at 86: 600 x 86 = 51,600 - 50,400 = loan Cr INR 1,200, loss Dr 1,200.
///
/// Consolidation, year 1: GS01 net assets USD 600 x 84 = 50,400 against capital 500 x 80 =
/// 40,000 and profit 100 x 82 = 8,200: translation reserve Cr 2,200.
/// Hedge: hedged item 500 x (84 - 80) = +2,000; borrowing 600 x (80 - 84) = -2,400. They
/// offset; effective = the lower, -2,000. Entry: exchange differences Cr 2,000, translation
/// reserve Dr 2,000. Reserve -2,200 + 2,000 = Cr 200; exchange differences 2,400 - 2,000 =
/// 400 left in profit (ineffective). Profit 24,600 - 16,400 - 400 = 7,800; OCI 200.
///
/// Year 2 (opening rate 84): GS01 net assets USD 600 x 86 = 51,600 against capital 40,000 and
/// earlier profit 8,200: reserve Cr 3,400. Hedge: hedged 500 x 6 = +3,000, borrowing 600 x
/// (80 - 86) = -3,600: effective -3,000; at the previous year end -2,000 (as above). Entry:
/// exchange differences Cr 1,000 (the year), retained earnings Cr 2,000 (earlier years: the
/// parent reports last year's 2,400 loss there), reserve Dr 3,000. Reserve -3,400 + 3,000 =
/// Cr 400; OCI of the year 400 - 200 = 200 (translation +1,200, hedge -1,000). Exchange
/// differences 1,200 - 1,000 = 200: profit -200.
#[test]
fn try_059_net_investment_hedge_with_a_borrowing() {
    let mut w = world();
    let loan = post(w.k("GP01"), ACQ, "USD", Some("80"), &[("111400", "600", None), ("340700", "-600", None)]);
    assert_eq!(loan.currency, "USD");
    assert_eq!(amounts(&loan), vec![a("111400", "600", "48000", "600"), a("340700", "-600", "-48000", "-600")]);
    let v1 = value(w.k("GP01"), KEY);
    assert_eq!(v1.currency, "USD");
    assert_eq!(amounts(&v1), vec![a("340700", "0", "-2400", "0"), a("331200", "0", "2400", "0")]);

    let cfg1 = cfg(HedgingInstrument::Borrowing(n("600")));
    let y1 = run(&cfg1, &w);
    assert_eq!(y1.currency, "INR");
    assert!(y1.steps.contains(&Step::NetInvestmentHedges));
    assert_eq!(hedge_entry(&y1), vec![l("GP01", "PL-FX", "-2000"), l("GP01", "EQ-FCTR", "2000")]);
    assert_eq!(y1.level("EQ-FCTR", Level::Translation), n("-200"));
    assert_eq!(y1.total("EQ-FCTR"), n("-200"));
    assert_eq!(y1.total("PL-FX"), n("400"));
    assert_eq!(y1.total("BS-LOAN"), n("-84000"), "parent 50,400 + GS01 400 x 84 = 33,600");
    assert_eq!(y1.profit, n("7800"));
    assert_eq!(y1.oci, n("200"));

    // Year 2.
    let v2 = value(w.k("GP01"), KEY2);
    assert_eq!(amounts(&v2), vec![a("340700", "0", "-1200", "0"), a("331200", "0", "1200", "0")]);
    let mut cfg2 = cfg1.clone().with_opening(y1.carry_forward());
    cfg2.rates.insert(s("USD"), CurrencyRates { closing: n("86"), average: n("85") });
    cfg2.net_investment_hedges[0].opening_rate = Some(n("84"));
    let y2 = run_at(&cfg2, &w, KEY2);
    assert_eq!(hedge_entry(&y2), vec![l("GP01", "PL-FX", "-1000"), l("GP01", "EQ-RE", "-2000"), l("GP01", "EQ-FCTR", "3000")]);
    assert_eq!(y2.total("EQ-FCTR"), n("-400"));
    assert_eq!(y2.total("PL-FX"), n("200"));
    assert_eq!(y2.profit, n("-200"));
    assert_eq!(y2.oci, n("200"));

    // Designated before the fiscal year: the previous closing rate is required.
    let mut no_rate = cfg2.clone();
    no_rate.net_investment_hedges[0].opening_rate = None;
    match consolidate(&no_rate, &w.kernels, KEY2) {
        Err(ConsError::Problems(p)) => {
            assert!(p.contains(&s("net-investment hedge NIH1: designated before the fiscal year: give the closing rate of the previous year")))
        }
        Ok(_) => panic!("expected a refusal"),
    }

    // Without hedges the run is unchanged: the whole 2,400 stays in profit, reserve Cr 2,200.
    let mut plain = cfg(HedgingInstrument::Borrowing(n("600")));
    plain.net_investment_hedges.clear();
    let r = run(&plain, &w);
    assert!(!r.steps.contains(&Step::NetInvestmentHedges));
    assert!(r.entries_at(Level::Translation).is_empty());
    assert_eq!(r.total("EQ-FCTR"), n("-2200"));
    assert_eq!(r.total("PL-FX"), n("2400"));
}

/// A derivative (forward sale of USD) whose fair-value change is given in INR.
/// Hedged item +2,000 (500 x 4). Under-hedge: change -1,500, all effective: exchange
/// differences Cr 1,500, reserve Dr 1,500. A change in the same direction (+500) does not
/// offset: nothing is moved, with a warning. A hedge of the parent (INR) is refused.
#[test]
fn try_059_net_investment_hedge_with_a_derivative() {
    let w = world();
    let r = run(&cfg(HedgingInstrument::Derivative { cumulative: n("-1500"), prior: Decimal::ZERO }), &w);
    assert_eq!(hedge_entry(&r), vec![l("GP01", "PL-FX", "-1500"), l("GP01", "EQ-FCTR", "1500")]);
    assert_eq!(r.total("EQ-FCTR"), n("-700"), "-2,200 + 1,500");

    let r = run(&cfg(HedgingInstrument::Derivative { cumulative: n("500"), prior: Decimal::ZERO }), &w);
    assert!(r.entries_at(Level::Translation).is_empty());
    assert!(r
        .warnings
        .contains(&s("net-investment hedge NIH1: the instrument does not offset the hedged net investment: its result stays in profit or loss")));

    let mut c = cfg(HedgingInstrument::Borrowing(n("600")));
    c.net_investment_hedges[0].unit = s("GP01");
    assert!(refused(&c, &w).contains(&s("net-investment hedge NIH1: unit GP01 reports in the presentation currency: nothing to hedge")));
}
