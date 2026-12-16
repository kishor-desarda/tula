//! materials: periodic weighted average (the materials spec MAT-181 to MAT-187; `materials_ext::wavg`).
//! Company: `materials_common` (local INR, group USD; 83 INR per USD until 30 Nov, 84 from 1
//! Dec). M-100 is valued at the periodic weighted average, moving price, class 3000 (stock
//! 441400, consumption 510900, scrapping 516300, price differences 333300, GR/IR 270200).
//! During the period issues post at the moving average (the provisional cost); the settlement
//! at the period end trues them up to (opening value + receipts) / (opening quantity +
//! receipts). Every number is worked out by hand in the comments; the audit runs after every
//! step.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_ext::layers::{CostFlow, CostFlowSettings};
use ledger_kernel::materials_ext::wavg::AverageRun;
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::phys_inventory::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::valuation_run::{lowest_value_proposals, WriteDown};
use ledger_kernel::*;
use materials_common::*;
use std::collections::BTreeMap;
use LineRole as L;

fn same3(doc: &Document, exp: Vec<Row3>) {
    let mut a: Vec<Row3> = rows3(doc).into_iter().filter(|r| !(r.3.is_zero() && r.4.is_zero())).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

/// Company-currency rows without the lines that carry a group-currency rounding only.
fn same_local(doc: &Document, exp: Vec<Row>) {
    let mut a: Vec<Row> = rows(doc).into_iter().filter(|r| !r.2.is_zero()).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

fn config() -> Config {
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("M-100"), CostFlow::PeriodicAverage)]), ..CostFlowSettings::default() });
    // Physical inventory differences (701 gain / 702 loss against 233000).
    let mut a = Account::new("Inventory differences", AccountKind::Gl, true);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("233000"), a);
    for (mt, desc, kind) in
        [("PI_GAIN", "Physical inventory gain", MovementKind::Receipt), ("PI_LOSS", "Physical inventory loss", MovementKind::Issue)]
    {
        c.movement_types.insert(
            s(mt),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("INV")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("233000"),
        credit_account: None,
        modifier: Some(s("INV")),
    });
    // Write-down allowance (MAT-092).
    let mut e = Account::new("Inventory write-down", AccountKind::Gl, true);
    e.pl_type = Some(s("X"));
    c.accounts.insert(s("518100"), e);
    c.accounts.insert(s("300900"), Account::new("Inventory write-down allowance", AccountKind::Gl, true));
    c.inventory.write_down_expense_account = Some(s("518100"));
    c.inventory.write_down_allowance_account = Some(s("300900"));
    c
}

fn kc() -> Kernel {
    Kernel::new(config())
}

fn mv(mt: &str, date: Date, plant: &str, q: &str) -> GoodsMovement {
    GoodsMovement {
        movement_type: s(mt),
        date,
        material: s("M-100"),
        plant: s(plant),
        quantity: dec(q),
        value: None,
        cost_center: Some(s("CC-100")),
        account: None,
        to_plant: None,
        reason: None,
    }
}

fn issue(date: Date, q: &str) -> Request {
    Request::GoodsMovement(mv("GI_CC", date, "P1", q))
}

fn settle(date: Date) -> Request {
    Request::Materials(Box::new(MaterialsRequest::PeriodicAverage(AverageRun { date, materials: vec![], plants: vec![] })))
}

/// Orders PO-1 (10 at 830) and PO-2 (10 at 1,660); PO-1 received on 2 Nov: 8,300 INR / 100 USD.
fn orders_and_first_receipt(k: &mut Kernel) {
    ok(k, &po("PO-1", nov(1), vec![ol(10, "M-100", "10", "830")]));
    ok(k, &po("PO-2", nov(1), vec![ol(10, "M-100", "10", "1660")]));
    ok(k, &gr(nov(2), vec![rl("PO-1", 10, "10")]));
}

const LOCKED: &str = "the period's weighted average of the material is settled: reverse the settlement first";

/// MAT-181: 10 received at 8,300 / 100 on 2 Nov; 4 issued on 4 Nov at the moving average 830:
/// 3,320 / 40. 10 received at 16,600 / 200 on 5 Nov: 16 on hand at 21,580 / 260. 8 scrapped
/// on 6 Nov at the moving average 1,348.75: 10,790 / 130. Settlement of November: opening 0,
/// receipts 20 at 24,900 / 300, average 1,245 / 15. The 12 issued take 12 x 1,245 = 14,940 /
/// 180: the issue 4/12 = 4,980 / 60 (+1,660 / +20 to its consumption), the scrapping the rest
/// 9,960 / 120 (-830 / -10 to scrapping); stock -830 / -10. Closing stock 8 at 9,960 / 120 =
/// 8 x 1,245. After the settlement nothing posts to November; December is open.
#[test]
fn materials_181_period_average_trues_up_issues_and_scrapping() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    let i = ok(&mut k, &issue(nov(4), "4"));
    same3(&i, vec![row3(L::Offsetting, "510900", "3320", "3320", "40"), row3(L::Stock, "441400", "-3320", "-3320", "-40")]);
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let mut sc = mv("GI_SCRAP", nov(6), "P1", "8");
    sc.reason = Some(s("damaged"));
    let x = ok(&mut k, &Request::GoodsMovement(sc));
    same3(&x, vec![row3(L::Offsetting, "516300", "10790", "10790", "130"), row3(L::Stock, "441400", "-10790", "-10790", "-130")]);
    let t = ok(&mut k, &settle(nov(30)));
    same3(
        &t,
        vec![
            row3(L::Offsetting, "510900", "1660", "1660", "20"),
            row3(L::Offsetting, "516300", "-830", "-830", "-10"),
            row3(L::Stock, "441400", "-830", "-830", "-10"),
        ],
    );
    let rec = &t.materials.as_ref().expect("settlement record").average[0];
    assert_eq!((rec.receipts, rec.closing), ((dec("20"), dec("24900"), dec("300")), (dec("8"), dec("9960"), dec("120"))));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9960")));
    assert_eq!(bal(&k, "441400"), dec("9960"));
    assert_eq!(no(&mut k, &issue(nov(29), "1")), Rejection::StockRule { key: s("M-100"), reason: LOCKED });
    assert_eq!(no(&mut k, &reverse(nov(29), &i)), Rejection::StockRule { key: s("M-100"), reason: LOCKED });
    // December: 1 issued at 9,960 / 8 = 1,245 / 15.
    let d = ok(&mut k, &issue(de(1), "1"));
    same3(&d, vec![row3(L::Offsetting, "510900", "1245", "1245", "15"), row3(L::Stock, "441400", "-1245", "-1245", "-15")]);
    // A second run for November finds nothing left to settle.
    assert_eq!(no(&mut k, &settle(nov(30))), Rejection::NothingToChange);
}

/// MAT-182: an invoice difference after receipt. 10 received at 8,300, 4 issued at 3,320; the
/// invoice at 9,300 (+1,000) puts the part on hand 6/10 = 600 on stock and the consumed part
/// 400 on price differences, as for the moving average. The settlement takes the 400 back
/// into the average: receipts 8,300 + 600 + 400 = 9,300, average 930; the issue takes 4 x 930 =
/// 3,720 (+400 to consumption), price differences -400; the stock (6 at 5,580 = 6 x 930) keeps
/// its value.
#[test]
fn materials_182_invoice_difference_enters_the_period_average() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &issue(nov(3), "4"));
    let v = ok(&mut k, &iv(nov(4), vec![il("PO-1", 10, "10", "9300")]));
    same(
        &v,
        vec![
            row(L::GrIr, "270200", "8300"),
            row(L::Stock, "441400", "600"),
            row(L::PriceDifference, "333300", "400"),
            row(L::Vendor, "220900", "-9300"),
        ],
    );
    let t = ok(&mut k, &settle(nov(30)));
    same_local(&t, vec![row(L::Offsetting, "510900", "400"), row(L::PriceDifference, "333300", "-400")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("6"), dec("5580")));
    assert_eq!(bal(&k, "333300"), dec("0"));
}

/// MAT-183: a return to the vendor leaves at its original receipt cost and counts with the
/// receipts. 10 at 8,300 / 100 (2 Nov) and 10 at 16,600 / 200 (3 Nov); 5 issued on 4 Nov at
/// 1,245: 6,225 / 75. 3 returned against PO-2 on 5 Nov at its receipt value 4,980 / 60.
/// Settlement: receipts 17 at 19,920 / 240; the issue takes 5/17: 5,858.82 / 70.59, so
/// -366.18 / -4.41 to consumption and +366.18 / +4.41 to stock (12 at 14,061.18 / 169.41).
#[test]
fn materials_183_return_to_vendor_at_the_original_receipt_cost() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &gr(nov(3), vec![rl("PO-2", 10, "10")]));
    ok(&mut k, &issue(nov(4), "5"));
    let r = ok(&mut k, &gr(nov(5), vec![rl_with(rl("PO-2", 10, "3"), |x| x.action = ReceiptAction::Return)]));
    same3(&r, vec![row3(L::GrIr, "270200", "4980", "4980", "60"), row3(L::Stock, "441400", "-4980", "-4980", "-60")]);
    let t = ok(&mut k, &settle(nov(30)));
    same3(&t, vec![row3(L::Offsetting, "510900", "-366.18", "-366.18", "-4.41"), row3(L::Stock, "441400", "366.18", "366.18", "4.41")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("12"), dec("14061.18")));
}

/// MAT-184: a transfer's difference goes with the goods. 10 at 8,300 / 100 in P1; 4 moved to
/// P2 on 3 Nov at 3,320 / 40; 10 at 16,600 / 200 received in P1 on 5 Nov. Settlement of P1:
/// average 1,245 / 15, the transfer takes 4,980 / 60: +1,660 / +20 to the P2 stock, -1,660 /
/// -20 from P1. P2: 4 at 4,980; P1: 16 at 19,920 (16 x 1,245). P2 had no issue: not settled.
#[test]
fn materials_184_transfer_difference_to_the_receiving_plant() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    let mut t = mv("TR_PLANT", nov(3), "P1", "4");
    t.cost_center = None;
    t.to_plant = Some(s("P2"));
    ok(&mut k, &Request::GoodsMovement(t));
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let x = ok(&mut k, &settle(nov(30)));
    same3(&x, vec![row3(L::Stock, "441400", "1660", "1660", "20"), row3(L::Stock, "441400", "-1660", "-1660", "-20")]);
    assert_eq!(stock(&k, "M-100", "P2"), (dec("4"), dec("4980")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("16"), dec("19920")));
    assert_eq!(x.materials.as_ref().expect("record").average.len(), 1);
}

/// MAT-185: a physical inventory loss is an issue of the period. 10 at 8,300 / 100; counted 8
/// on 3 Nov: loss 2 x 830 = 1,660 / 20 to inventory differences (233000). 10 at 16,600 / 200
/// on 5 Nov. Settlement: the loss takes 2 x 1,245 = 2,490 / 30: +830 / +10 to 233000.
#[test]
fn materials_185_physical_inventory_loss_trued_up() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    let c = ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount {
            date: nov(3),
            items: vec![StockKey::new("M-100", "P1", "", StockType::Unrestricted)],
            freeze: false,
            posting_block: false,
        }))),
    );
    ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::CountEnter(Box::new(EnterCount {
            document: c.number.clone(),
            date: nov(3),
            counts: vec![(1, dec("8"))],
            recount: vec![],
            skip: vec![],
        }))),
    );
    let p =
        ok(&mut k, &Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: c.number.clone(), date: None, user_group: None })));
    same(&p, vec![row(L::Offsetting, "233000", "1660"), row(L::Stock, "441400", "-1660")]);
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let t = ok(&mut k, &settle(nov(30)));
    same3(&t, vec![row3(L::Offsetting, "233000", "830", "830", "10"), row3(L::Stock, "441400", "-830", "-830", "-10")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("18"), dec("22410")));
}

/// MAT-186: lower of cost and net realisable value on the settled average. As MAT-181, 8 left
/// at 9,960 (1,245 each). Market price 1,200: 8 x 1,200 = 9,600, write-down 360 to the
/// allowance; the stock keeps its average cost (the allowance does not enter the average).
#[test]
fn materials_186_write_down_to_net_realisable_value() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &issue(nov(4), "4"));
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    ok(&mut k, &issue(nov(6), "8"));
    ok(&mut k, &settle(nov(30)));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9960")));
    let market = BTreeMap::from([((s("M-100"), s("P1")), dec("1200"))]);
    let p = lowest_value_proposals(&k.config, &k.state, nov(30), &market).expect("proposals");
    assert_eq!(p, vec![WriteDown { date: nov(30), material: s("M-100"), plant: s("P1"), amount: dec("360") }]);
    let w = ok(&mut k, &Request::Logistics(LogisticsRequest::WriteDown(Box::new(p[0].clone()))));
    same(&w, vec![row(L::Offsetting, "518100", "360"), row(L::WriteDownAllowance, "300900", "-360")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9960")));
}

/// MAT-187: periods in order, and the reversal of a settlement. November as in MAT-181 without
/// the scrapping (4 issued at 3,320, then 10 at 16,600: settlement +1,660 to consumption,
/// stock 16 at 19,920). December: 1 issued on 1 Dec at 1,245; 2 entered on 2 Dec at 3,000.
/// Settlement of December: opening 16 / 19,920, receipts 2 / 3,000, average 22,920 / 18 =
/// 1,273.33..; the issue takes 1/18 of 22,920 = 1,273.33 (+28.33). November cannot be reversed
/// while December is settled; reversing December first, then November, opens both again.
#[test]
fn materials_187_period_order_and_reversal_of_the_settlement() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &issue(nov(4), "4"));
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let n = ok(&mut k, &settle(nov(30)));
    same_local(&n, vec![row(L::Offsetting, "510900", "1660"), row(L::Stock, "441400", "-1660")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("16"), dec("19920")));
    let i = ok(&mut k, &issue(de(1), "1"));
    same_local(&i, vec![row(L::Offsetting, "510900", "1245"), row(L::Stock, "441400", "-1245")]);
    initial(&mut k, de(2), "M-100", "2", "3000");
    let d = ok(&mut k, &settle(Date::new(2026, 12, 31)));
    same_local(&d, vec![row(L::Offsetting, "510900", "28.33"), row(L::Stock, "441400", "-28.33")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("21646.67")));
    assert_eq!(
        no(&mut k, &reverse(nov(30), &n)),
        Rejection::ReversalBlocked { document: n.number.clone(), reason: "a later period is settled: reverse its settlement first" }
    );
    ok(&mut k, &reverse(Date::new(2026, 12, 31), &d));
    ok(&mut k, &reverse(nov(30), &n));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("23335")));
    ok(&mut k, &issue(nov(29), "1"));
}

fn transfer(date: Date, from: &str, to: &str, q: &str) -> Request {
    let mut t = mv("TR_PLANT", date, from, q);
    t.cost_center = None;
    t.to_plant = Some(s(to));
    Request::GoodsMovement(t)
}

/// MAT-201: the difference of a transfer enters the receiving plant's own average in the same
/// run. P1: 10 received at 8,300 / 100 on 2 Nov; 4 moved to P2 on 3 Nov at 3,320 / 40; 10 at
/// 16,600 / 200 on 5 Nov. P2 consumes 2 on 6 Nov at its moving average 830 / 10: 1,660 / 20.
/// Settlement of November, P1 (the sender) first: receipts 20 at 24,900 / 300, average 1,245 /
/// 15; the transfer takes 4,980 / 60: +1,660 / +20 to the P2 stock, -1,660 / -20 from P1 (16 at
/// 19,920). P2 then averages its transfer at 3,320 / 40 plus the 1,660 / 20 it received: 4 at
/// 4,980 / 60 = 1,245 / 15; the consumption takes 2,490 / 30: +830 / +10 to consumption, -830 /
/// -10 from the P2 stock (2 at 2,490 / 30 = 2 x 1,245). Settled one by one, P2 would have kept
/// its average at 830 and 2 units at 3,320 (1,660 each).
#[test]
fn materials_201_transfer_difference_enters_the_receivers_average() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &transfer(nov(3), "P1", "P2", "4"));
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let c = ok(&mut k, &Request::GoodsMovement(mv("GI_CC", nov(6), "P2", "2")));
    same3(&c, vec![row3(L::Offsetting, "510900", "1660", "1660", "20"), row3(L::Stock, "441400", "-1660", "-1660", "-20")]);
    let t = ok(&mut k, &settle(nov(30)));
    same3(
        &t,
        vec![
            row3(L::Stock, "441400", "1660", "1660", "20"),
            row3(L::Stock, "441400", "-1660", "-1660", "-20"),
            row3(L::Offsetting, "510900", "830", "830", "10"),
            row3(L::Stock, "441400", "-830", "-830", "-10"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("16"), dec("19920")));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("2"), dec("2490")));
    let recs = &t.materials.as_ref().expect("settlement record").average;
    assert_eq!(recs.len(), 2);
    assert_eq!((recs[1].key.as_str(), recs[1].transfers_in), ("P2", (dec("1660"), dec("20"))));
    assert_eq!(recs[1].closing, (dec("2"), dec("2490"), dec("30")));
}

/// MAT-201: transfers both ways between P1 and P2 in one period settle on a fixed point. P1: 10
/// at 8,300 / 100 on 2 Nov; 4 to P2 on 3 Nov at 3,320 / 40; P2 sends 1 back on 4 Nov at its
/// moving average 830 / 10 (P1: 7 at 5,810); P1 receives 10 at 16,600 / 200 on 5 Nov (17 at
/// 22,410); P2 consumes 2 on 6 Nov at 1,660 / 20 (1 left at 830). The averages depend on each
/// other: a1 = (8,300 + 830 + 16,600 + d21) / 21 with d21 = a2 - 830 the difference of the
/// transfer back, and a2 = (3,320 + d12) / 4 with d12 = 4 a1 - 3,320, so a2 = a1 and 21 a1 =
/// 24,900 + a1: a1 = a2 = 1,245 (group: 21 g = 300 + g, g = 15). The run repeats the records
/// until the transfer differences stop changing (1,580.95, 395.24, 1,656.24, ... 1,660 and
/// 415). Lines: transfer to P2 +1,660 / +20 to the P2 stock and -1,660 / -20 from P1; the
/// transfer back +415 / +5 to the P1 stock; the consumption 2 x 1,245 = 2,490: +830 / +10;
/// P2 stock -415 - 830 = -1,245 / -15. P1: 17 at 22,410 - 1,660 + 415 = 21,165 = 17 x 1,245;
/// P2: 1 at 830 + 1,660 - 1,245 = 1,245.
#[test]
fn materials_201_transfers_both_ways_settle_on_a_fixed_point() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    ok(&mut k, &transfer(nov(3), "P1", "P2", "4"));
    let back = ok(&mut k, &transfer(nov(4), "P2", "P1", "1"));
    same3(&back, vec![row3(L::Stock, "441400", "830", "830", "10"), row3(L::Stock, "441400", "-830", "-830", "-10")]);
    ok(&mut k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    ok(&mut k, &Request::GoodsMovement(mv("GI_CC", nov(6), "P2", "2")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("22410")));
    let t = ok(&mut k, &settle(nov(30)));
    same3(
        &t,
        vec![
            row3(L::Stock, "441400", "1660", "1660", "20"),
            row3(L::Stock, "441400", "-1660", "-1660", "-20"),
            row3(L::Stock, "441400", "415", "415", "5"),
            row3(L::Offsetting, "510900", "830", "830", "10"),
            row3(L::Stock, "441400", "-1245", "-1245", "-15"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("21165")));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("1"), dec("1245")));
    let recs = &t.materials.as_ref().expect("settlement record").average;
    assert_eq!((recs[0].transfers_in, recs[1].transfers_in), ((dec("415"), dec("5")), (dec("1660"), dec("20"))));
}

const FIRST: &str =
    "the first settlement of the material needs the earlier periods with issues settled: settle them first or set the start of the periodic average";

/// November and December movements for MAT-202: 10 received at 8,300 on 2 Nov, 4 issued on 4
/// Nov at 3,320, 10 received at 16,600 on 5 Nov (16 at 21,580, 1,348.75 each); 1 issued on 1
/// Dec at 1,348.75, 2 entered on 2 Dec at 3,000 (17 at 23,231.25).
fn november_and_december(k: &mut Kernel) {
    orders_and_first_receipt(k);
    ok(k, &issue(nov(4), "4"));
    ok(k, &gr(nov(5), vec![rl("PO-2", 10, "10")]));
    let d = ok(k, &issue(de(1), "1"));
    same_local(&d, vec![row(L::Offsetting, "510900", "1348.75"), row(L::Stock, "441400", "-1348.75")]);
    initial(k, de(2), "M-100", "2", "3000");
    assert_eq!(stock(k, "M-100", "P1"), (dec("17"), dec("23231.25")));
}

/// MAT-202: the first settlement of a record needs the earlier periods with issues settled.
/// December cannot be settled first: November has an issue. November is settled as in MAT-187
/// (+1,660 to consumption, stock -1,660: 17 at 21,571.25). December: opening 16 at 19,920,
/// receipts 2 at 3,000, average 22,920 / 18; the issue takes 1/18 of 22,920 = 1,273.33,
/// -75.42 against its 1,348.75; stock 17 at 21,646.67. With the periodic average starting on
/// 1 Dec (`periodic_start`), the November issue was valued by the method before and December
/// is settled directly: opening 16 at 21,580, receipts 2 at 3,000, the issue takes 1/18 of
/// 24,580 = 1,365.56 (+16.81); stock 17 at 23,214.44. A start on 1 Nov still needs November.
#[test]
fn materials_202_first_settlement_needs_the_earlier_periods_settled() {
    let mut k = kc();
    november_and_december(&mut k);
    let dec31 = Date::new(2026, 12, 31);
    assert_eq!(no(&mut k, &settle(dec31)), Rejection::StockRule { key: s("M-100"), reason: FIRST });
    let n = ok(&mut k, &settle(nov(30)));
    same_local(&n, vec![row(L::Offsetting, "510900", "1660"), row(L::Stock, "441400", "-1660")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("21571.25")));
    let d = ok(&mut k, &settle(dec31));
    same_local(&d, vec![row(L::Offsetting, "510900", "-75.42"), row(L::Stock, "441400", "75.42")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("21646.67")));

    let with_start = |day: Date| {
        let mut c = config();
        if let Some(f) = c.materials_options.cost_flow.as_mut() {
            f.periodic_start.insert(s("M-100"), day);
        }
        Kernel::new(c)
    };
    let mut k = with_start(nov(1));
    november_and_december(&mut k);
    assert_eq!(no(&mut k, &settle(dec31)), Rejection::StockRule { key: s("M-100"), reason: FIRST });
    let mut k = with_start(de(1));
    november_and_december(&mut k);
    let d = ok(&mut k, &settle(dec31));
    same_local(&d, vec![row(L::Offsetting, "510900", "16.81"), row(L::Stock, "441400", "-16.81")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("17"), dec("23214.44")));
    assert_eq!(no(&mut k, &issue(nov(30), "1")), Rejection::StockRule { key: s("M-100"), reason: LOCKED });
}

/// MAT-202: a period whose issues come out at their provisional cost is settled without lines,
/// and an issue reversed in its own period needs no settlement. 10 received at 8,300 / 100 on
/// 2 Nov; 4 issued on 4 Nov and reversed on 5 Nov (November needs no settlement). 1 issued on
/// 1 Dec at 830 / 10: the December average is 8,300 / 10 = 830, no difference. The settlement
/// records the period without lines and closes it; reversed on its own date, it opens December
/// again: 1 more issued on 30 Dec, 8 left at 6,640.
#[test]
fn materials_202_settlement_without_difference_is_recorded() {
    let mut k = kc();
    orders_and_first_receipt(&mut k);
    let i = ok(&mut k, &issue(nov(4), "4"));
    ok(&mut k, &reverse(nov(5), &i));
    ok(&mut k, &issue(de(1), "1"));
    let dec31 = Date::new(2026, 12, 31);
    let d = ok(&mut k, &settle(dec31));
    assert!(d.lines.is_empty(), "{:?}", d.lines);
    let rec = &d.materials.as_ref().expect("settlement record").average[0];
    assert_eq!((rec.issues[0].provisional, rec.issues[0].average), ((dec("830"), dec("10")), (dec("830"), dec("10"))));
    assert_eq!(no(&mut k, &issue(de(30), "1")), Rejection::StockRule { key: s("M-100"), reason: LOCKED });
    ok(&mut k, &reverse(dec31, &d));
    ok(&mut k, &issue(de(30), "1"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("6640")));
}
