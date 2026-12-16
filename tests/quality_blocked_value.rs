//! QUA-044: rejected goods held in blocked stock at period end, written down to their
//! recoverable value (claim or scrap value) and written back (the quality spec). The
//! allowance is the materials one (MAT-092): expense 518100 against allowance 300900; stock
//! value and price stay. The audit runs after every step.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::quality::blocked_value::{blocked_stock_proposals, RecoverablePrices};
use ledger_kernel::sample::dec;
use ledger_kernel::valuation_run::*;
use ledger_kernel::*;
use materials_common::*;
use std::collections::BTreeMap;
use LineRole as L;

fn wd_kernel() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("518100"), Account::new("Inventory write-down", AccountKind::Gl, true));
    c.accounts.insert(s("300900"), Account::new("Inventory write-down allowance", AccountKind::Gl, true));
    if let Some(a) = c.accounts.get_mut("518100") {
        a.pl_type = Some(s("X"));
    }
    c.inventory.write_down_expense_account = Some(s("518100"));
    c.inventory.write_down_allowance_account = Some(s("300900"));
    Kernel::new(c)
}

fn wd(w: WriteDown) -> Request {
    Request::Logistics(LogisticsRequest::WriteDown(Box::new(w)))
}

fn prices(blocked: &str, market: Option<&str>) -> BTreeMap<(String, String), RecoverablePrices> {
    BTreeMap::from([((s("M-100"), s("P1")), RecoverablePrices { blocked: dec(blocked), market: market.map(dec) })])
}

/// 10 plates on hand at 1,200 (12,000); 4 more received at 1,200 (4,800) and rejected into
/// blocked stock: 14 for 16,800, of which 4 blocked.
///
/// 1. 30 Nov, scrap value 300 a plate: blocked part 16,800 x 4 / 14 = 4,800 against 4 x 300 =
///    1,200: allowance 3,600 (expense Dr 3,600, allowance Cr 3,600). The plain lowest-value
///    test at market 1,200 for the whole stock would see no loss (14 x 1,200 = 16,800) and
///    propose releasing it: blocked stock needs its own value.
/// 2. 31 Dec, the vendor accepts a claim of 800 a plate, market 1,100 for the 10 good plates:
///    blocked 4,800 - 3,200 = 1,600, the rest 12,000 - 11,000 = 1,000: 2,600 needed, 3,600
///    standing: write back 1,000 (allowance Dr 1,000, expense Cr 1,000).
/// 3. 31 Dec, the plates are repaired (worth 1,200) and the market recovers to 1,200: nothing
///    needed, write back the remaining 2,600; the allowance is cleared.
#[test]
fn quality_044_blocked_stock_written_down_to_recoverable_value_and_back() {
    let mut k = wd_kernel();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    ok(&mut k, &po("PO-610", nov(1), vec![ol(10, "M-100", "4", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl_with(rl("PO-610", 10, "4"), |l| l.stock_type = Some(StockType::Blocked))]));
    same(&g, vec![row(L::Stock, "441400", "4800"), row(L::GrIr, "270200", "-4800")]);
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("4"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("14"), dec("16800")));

    // 1. Write-down of the blocked plates to scrap value.
    let p = blocked_stock_proposals(&k.config, &k.state, nov(30), &prices("300", None)).expect("proposals");
    assert_eq!(p, vec![WriteDown { date: nov(30), material: s("M-100"), plant: s("P1"), amount: dec("3600") }]);
    let w = ok(&mut k, &wd(p[0].clone()));
    same(&w, vec![row(L::Offsetting, "518100", "3600"), row(L::WriteDownAllowance, "300900", "-3600")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("14"), dec("16800")));
    assert_eq!(of_type(&k, "M-100", StockType::Blocked), dec("4"));
    assert_eq!(bal(&k, "300900"), dec("-3600"));
    let whole = BTreeMap::from([((s("M-100"), s("P1")), dec("1200"))]);
    assert_eq!(lowest_value_proposals(&k.config, &k.state, nov(30), &whole).expect("proposals")[0].amount, dec("-3600"));
    // Proposed again: nothing to change.
    assert!(blocked_stock_proposals(&k.config, &k.state, nov(30), &prices("300", None)).expect("proposals").is_empty());

    // 2. Claim value 800 and market 1,100 for the rest: partial write-back.
    let p2 = blocked_stock_proposals(&k.config, &k.state, de(31), &prices("800", Some("1100"))).expect("proposals");
    assert_eq!(p2, vec![WriteDown { date: de(31), material: s("M-100"), plant: s("P1"), amount: dec("-1000") }]);
    let b = ok(&mut k, &wd(p2[0].clone()));
    same(&b, vec![row(L::Offsetting, "518100", "-1000"), row(L::WriteDownAllowance, "300900", "1000")]);
    assert_eq!(bal(&k, "300900"), dec("-2600"));

    // 3. Full value again: the rest of the allowance is written back.
    let p3 = blocked_stock_proposals(&k.config, &k.state, de(31), &prices("1200", Some("1200"))).expect("proposals");
    assert_eq!(p3[0].amount, dec("-2600"));
    let b2 = ok(&mut k, &wd(p3[0].clone()));
    same(&b2, vec![row(L::Offsetting, "518100", "-2600"), row(L::WriteDownAllowance, "300900", "2600")]);
    assert_eq!(bal(&k, "300900"), dec("0"));
    assert_eq!(bal(&k, "518100"), dec("0"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("14"), dec("16800")));
}
