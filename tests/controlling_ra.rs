//! Controlling WP10 (the assets and controlling spec part B): project result valuation on customer projects:
//! cost-based percentage of completion with contract asset / liability and the reserve for an
//! onerous contract, down payments netted, work in process at actual cost with capitalisation
//! categories, the reserve for unrealised costs and a warranty reserve, cancellation at
//! technical completion and latest-first reversal.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn ra(wbs: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::ResultsAnalysis(RaRun { wbs: s(wbs), date }))
}

fn cost(k: &mut Kernel, wbs: &str, account: &str, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &journal(date, vec![l(account, amount).wbs(wbs), l("111400", &neg)]));
}

fn bill(k: &mut Kernel, wbs: &str, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &journal(date, vec![l("111400", amount), l("860500", &neg).wbs(wbs)]));
}

#[test]
fn co_b28_b29_poc_contract_asset_and_onerous_contract() {
    let mut k = kernel();
    release(&mut k, Obj::wbs("C-1"), d(2026, 4, 1));
    // Contract 50,00,000, planned cost 40,00,000; cost 10,00,000 (25 %), billed 8,00,000.
    cost(&mut k, "C-1", "600500", "1000000", d(2026, 5, 10));
    bill(&mut k, "C-1", "800000", d(2026, 5, 20));
    let v = ra::calculate(&k.config, &k.state, "C-1", (2026, 2)).expect("values");
    assert_eq!(v.poc, dec("0.25"));
    assert_eq!(v.revenue, dec("1250000"));
    let may = ok(&mut k, &ra("C-1", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "450000"), ("861500", "-450000")]));
    assert_eq!(controlling_refusal(refused(&mut k, &ra("C-1", d(2026, 5, 31)))), ControllingRejection::NothingToPost);
    // Planned cost rises to 52,00,000: completion 10/52, revenue 9,61,538.46, and the whole
    // expected loss of 2,00,000 is recognised (realised 38,461.54 + reserve 1,61,538.46).
    k.config.controlling.projects.get_mut("C-1").and_then(|w| w.results_analysis.as_mut()).expect("key").planned_cost = dec("5200000");
    let june = ok(&mut k, &ra("C-1", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-288461.54"), ("861500", "288461.54"), ("495400", "-161538.46"), ("772400", "161538.46")]));
    let recognised = -(bal(&k, "860500") + bal(&k, "861500")) - bal(&k, "600500") - bal(&k, "772400");
    assert_eq!(recognised, dec("-200000"));
    // Only the latest run is reversed.
    assert_eq!(controlling_refusal(refused(&mut k, &reverse(&may.number, d(2026, 6, 30)))), ControllingRejection::NotLatest(Obj::wbs("C-1")));
    ok(&mut k, &reverse(&june.number, d(2026, 6, 30)));
    assert_eq!(bal(&k, "842700"), dec("450000"));
    // Technically complete: final project result valuation cancels everything.
    ok(&mut k, &status(Obj::wbs("C-1"), d(2026, 7, 1), StatusAction::TechnicallyComplete));
    let fin = ok(&mut k, &ra("C-1", d(2026, 7, 31)));
    assert_eq!(by_account(&fin), amounts(&[("842700", "-450000"), ("861500", "450000")]));
}

#[test]
fn co_b28_b30_b59_billings_in_excess_and_down_payments() {
    let mut k = kernel();
    release(&mut k, Obj::wbs("C-1"), d(2026, 4, 1));
    cost(&mut k, "C-1", "600500", "1000000", d(2026, 5, 10));
    bill(&mut k, "C-1", "1500000", d(2026, 5, 20));
    // Billed 15,00,000 against revenue 12,50,000: contract liability 2,50,000.
    let doc = ok(&mut k, &ra("C-1", d(2026, 5, 31)));
    assert_eq!(by_account(&doc), amounts(&[("843000", "-250000"), ("861500", "250000")]));

    let mut k = kernel();
    release(&mut k, Obj::wbs("C-1"), d(2026, 4, 1));
    cost(&mut k, "C-1", "600500", "1000000", d(2026, 5, 10));
    bill(&mut k, "C-1", "800000", d(2026, 5, 20));
    // Advance of 3,00,000 received for the project: shown against the contract asset.
    ok(&mut k, &journal(d(2026, 5, 25), vec![l("111400", "300000"), l("230530", "-300000").wbs("C-1")]));
    let doc = ok(&mut k, &ra("C-1", d(2026, 5, 31)));
    assert_eq!(by_account(&doc), amounts(&[("842700", "150000"), ("861500", "-450000"), ("231010", "300000")]));
    assert_eq!(bal(&k, "842700"), dec("150000"));
}

#[test]
fn co_b27_b29_wip_at_actual_cost_and_reserves() {
    let mut k = kernel();
    release(&mut k, Obj::wbs("W-1"), d(2026, 4, 1));
    // Costs 3,00,000 plus selling costs 50,000 (not capitalised); nothing billed.
    cost(&mut k, "W-1", "600500", "300000", d(2026, 5, 10));
    cost(&mut k, "W-1", "606010", "50000", d(2026, 5, 11));
    let may = ok(&mut k, &ra("W-1", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("843900", "300000"), ("978400", "-300000")]));
    // Billed 2,00,000: cost of sales 1,60,000 (80 %), WIP 1,40,000; warranty 1 %.
    bill(&mut k, "W-1", "200000", d(2026, 6, 10));
    let june = ok(&mut k, &ra("W-1", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("843900", "-160000"), ("978400", "160000"), ("498100", "-2000"), ("777200", "2000")]));
    // Billed 5,00,000 in all: cost of sales 4,00,000 exceeds the cost of 3,50,000: no WIP,
    // reserve for unrealised costs 50,000.
    bill(&mut k, "W-1", "300000", d(2026, 7, 10));
    let july = ok(&mut k, &ra("W-1", d(2026, 7, 31)));
    assert_eq!(
        by_account(&july),
        amounts(&[("843900", "-140000"), ("978400", "140000"), ("497200", "-50000"), ("774800", "50000"), ("498100", "-3000"), ("777200", "3000")])
    );
    ok(&mut k, &status(Obj::wbs("W-1"), d(2026, 8, 1), StatusAction::TechnicallyComplete));
    ok(&mut k, &ra("W-1", d(2026, 8, 31)));
    for a in ["843900", "497200", "498100"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
}

#[test]
fn issue_113_down_payments_netted_up_to_the_period_only() {
    let mut k = kernel();
    release(&mut k, Obj::wbs("C-1"), d(2026, 4, 1));
    // Cost 10,00,000 and billing 8,00,000 in May (period 2); the advance of 3,00,000 arrives
    // on 2 June (period 3), before the May project result valuation is run.
    cost(&mut k, "C-1", "600500", "1000000", d(2026, 5, 10));
    bill(&mut k, "C-1", "800000", d(2026, 5, 20));
    ok(&mut k, &journal(d(2026, 6, 2), vec![l("111400", "300000"), l("230530", "-300000").wbs("C-1")]));
    // May: revenue 12,50,000 (25 %), contract asset 4,50,000; no advance netted at May end.
    let v = ra::calculate(&k.config, &k.state, "C-1", (2026, 2)).expect("values");
    assert_eq!(v.targets.get(&RaCategory::DownPaymentOffset), None);
    let may = ok(&mut k, &ra("C-1", d(2026, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("842700", "450000"), ("861500", "-450000")]));
    // June: the advance is netted against the contract asset (4,50,000 - 3,00,000 = 1,50,000).
    let june = ok(&mut k, &ra("C-1", d(2026, 6, 30)));
    assert_eq!(by_account(&june), amounts(&[("842700", "-300000"), ("231010", "300000")]));
    assert_eq!(bal(&k, "842700"), dec("150000"));
}
