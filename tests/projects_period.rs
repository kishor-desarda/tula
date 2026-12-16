//! Actual postings and period-end runs on projects (the project system spec sections G, H, M, N):
//! invoices without order and non-valuated receipts on project elements, reposting between
//! elements, overhead by overhead sheet, revaluation at actual activity price, suspension of
//! borrowing-cost capitalisation, settlement reversal and the settlement period lock.
//! Amounts in INR, April-March year.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::matfx;
use rust_decimal::Decimal;

/// PROJ-070: a vendor invoice without order (Dr cost on erection, Cr vendor V-1) puts the cost on
/// the element; a non-valuated purchase order line keeps its commitment until the invoice.
#[test]
fn projects_070_invoice_without_order_and_non_valuated_receipt() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    let inv =
        ok(&mut k, &ctrlfx::journal(d(2026, 5, 5), vec![ctrlfx::l("600500", "35400").wbs("PM7.3"), ctrlfx::l("220900", "-35400").partner("V-1")]));
    assert_eq!(by_account(&inv), amounts(&[("600500", "35400"), ("220900", "-35400")]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), dec("35400"));
    // Non-valuated receipt: 5 x 2,000; the receipt leaves the commitment, the invoice takes it.
    ok(&mut k, &po_wbs("PO-9", d(2026, 5, 6), "PM7.3", "5", "2000", true));
    let commitment = |k: &Kernel| commit::commitment_of(&k.config, &k.state, "PM7.3", None);
    assert_eq!(commitment(&k), dec("10000"));
    ok(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-9", 10, "5")]));
    assert_eq!((commitment(&k), obj_bal(&k, &wbs_obj("PM7.3"))), (dec("10000"), dec("35400")));
    ok(&mut k, &matfx::iv(d(2026, 5, 12), vec![matfx::il("PO-9", 10, "5", "10000")]));
    assert_eq!((commitment(&k), obj_bal(&k, &wbs_obj("PM7.3"))), (Decimal::ZERO, dec("45400")));
}

/// PROJ-072: 40,000 of engineering cost reposted to manufacturing on the same account: cost
/// module only (same profit centre); both elements' statuses are checked.
#[test]
fn projects_072_reposting_between_elements() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "100000", "PM7.1"));
    let rp = |to: &str, day: u32| {
        ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
            date: d(2026, 5, day),
            from: wbs_obj("PM7.1"),
            to: wbs_obj(to),
            element: s("600500"),
            amount: dec("40000"),
        }))
    };
    let doc = ok(&mut k, &rp("PM7.2", 10));
    assert!(doc.lines.is_empty());
    assert_eq!((obj_bal(&k, &wbs_obj("PM7.1")), obj_bal(&k, &wbs_obj("PM7.2"))), (dec("60000"), dec("40000")));
    assert_eq!(bal(&k, "600500"), dec("100000"));
    // A receiver locked for account assignment refuses the reposting.
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Flag(FlagChange {
            element: s("PM7.3"),
            flag: Flag::Lock(LockKind::AccountAssignment),
            set: true,
            date: d(2026, 5, 11),
        })),
    );
    let e = projects_refusal(refused(&mut k, &rp("PM7.3", 12)));
    assert_eq!(
        e,
        ProjectsRejection::SystemStatusForbids { element: s("PM7.3"), status: "locked for account assignment", transaction: Business::Actual }
    );
}

/// PROJ-078: manufacturing carries overhead sheet CS1 (10 % on material 510900, credit CC-OH):
/// material 2,50,000 gives overhead 25,000 on the element; a second run posts nothing.
#[test]
fn projects_078_overhead_on_wbs_elements() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.2") {
        m.costing_sheet = Some(s("CS1"));
    }
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 6, 5), "510900", "250000", "PM7.2"));
    ok(&mut k, &cost(d(2026, 6, 6), "600500", "50000", "PM7.2"));
    let run = ctrl_req(ControllingRequest::Overhead(OverheadRun { object: wbs_obj("PM7.2"), date: d(2026, 6, 30) }));
    ok(&mut k, &run);
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&[("510900", "250000"), ("600500", "50000"), ("941000", "25000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-25000"));
    assert_eq!(controlling_refusal(refused(&mut k, &run)), ControllingRejection::NothingToPost);
}

/// PROJ-079: 10 hours of LAB at the plan price 600 charged to engineering (6,000); the work
/// centre's actual cost of 7,200 gives an actual price of 720: engineering is revalued by
/// +1,200 and the work centre is cleared.
#[test]
fn projects_079_revaluation_at_actual_activity_price() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 20),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: wbs_obj("PM7.1"),
            quantity: dec("10"),
        })),
    );
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.1")), dec("6000"));
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 25), vec![ctrlfx::l("600500", "7200").cc("CC-PROD"), ctrlfx::l("111400", "-7200")]));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            date: d(2026, 5, 31),
        })),
    );
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("943000", "7200")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), Decimal::ZERO);
}

/// PROJ-075 (Ind AS 23): 1,00,00,000 spent on 1 Apr; development suspended for May. For
/// 1 Apr - 30 Jun only 60 of 91 days count: specific 80,00,000 x 9 % x 60/365 = 1,18,356.16;
/// general (1,00,00,000 - 80,00,000) x 60/365 x 7.5 % = 24,657.53; total 1,43,013.69.
#[test]
fn projects_075_suspension_of_capitalisation() {
    let mut k = kernel();
    if let Some(b) = k.config.projects.borrowing.get_mut("CAP") {
        b.suspended.push((d(2026, 5, 1), d(2026, 5, 31)));
    }
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 4, 1), "600500", "10000000", "CAP.1"));
    let run = proj_req(ProjectsRequest::BorrowingCost(BorrowingRun {
        project: s("CAP"),
        from: d(2026, 4, 1),
        to: d(2026, 6, 30),
        investment_income: Decimal::ZERO,
        general_cost_cap: None,
    }));
    let doc = ok(&mut k, &run);
    assert_eq!(by_account(&doc), amounts(&[("606500", "143013.69"), ("751100", "-143013.69")]));
    let c = doc.projects.as_deref().and_then(|r| r.capitalised.first().cloned()).unwrap_or_else(|| panic!("no capitalisation"));
    assert_eq!((c.specific, c.general), (dec("118356.16"), dec("24657.53")));
}

/// PROJ-121: CAP.1 settles 1,00,000 in May and 50,000 in June to deferred expenses; the May run
/// cannot be reversed before June's; with settlement locked for July, July's run is refused
/// while costs still post.
#[test]
fn projects_121_settlement_reversal_and_period_lock() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
    }
    k.config.controlling.period_locks.push(PeriodLock { fiscal_year: 2026, period: 4, kinds: [ControllingKind::Settlement].into_iter().collect() });
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "100000", "CAP.1"));
    let may = ok(&mut k, &ctrlfx::settle(wbs_obj("CAP.1"), d(2026, 5, 31), false));
    ok(&mut k, &cost(d(2026, 6, 5), "600500", "50000", "CAP.1"));
    let june = ok(&mut k, &ctrlfx::settle(wbs_obj("CAP.1"), d(2026, 6, 30), false));
    assert_eq!(by_account(&june), amounts(&[("255700", "50000"), ("736600", "-50000")]));
    assert_eq!(controlling_refusal(refused(&mut k, &reverse(&may.number, d(2026, 6, 30)))), ControllingRejection::NotLatest(wbs_obj("CAP.1")));
    ok(&mut k, &reverse(&june.number, d(2026, 6, 30)));
    ok(&mut k, &reverse(&may.number, d(2026, 6, 30)));
    assert_eq!((obj_bal(&k, &wbs_obj("CAP.1")), bal(&k, "255700")), (dec("150000"), Decimal::ZERO));
    ok(&mut k, &cost(d(2026, 7, 5), "600500", "10000", "CAP.1"));
    let e = controlling_refusal(refused(&mut k, &ctrlfx::settle(wbs_obj("CAP.1"), d(2026, 7, 31), false)));
    assert!(matches!(e, ControllingRejection::PeriodLocked { .. }), "{e:?}");
}
