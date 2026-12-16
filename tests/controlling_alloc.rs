//! Controlling (the assets and controlling spec part B): the allocation cost module. Assessment and
//! distribution cycles (portions and statistical quantities), direct activity allocation at
//! the plan price with actual price revaluation, manual reposting; the ledger is touched only
//! where a flow crosses a profit centre or segment (B50).

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn expense(k: &mut Kernel, cc: &str, amount: &str, date: Date) {
    let neg = (-dec(amount)).to_string();
    ok(k, &journal(date, vec![l("600500", amount).cc(cc), l("111400", &neg)]));
}

fn segment(name: &str, sender: &str, receivers: &[&str], tracing: Tracing, element: Option<&str>) -> Segment {
    Segment {
        name: s(name),
        senders: vec![s(sender)],
        elements: Default::default(),
        percent: dec("100"),
        assessment_element: element.map(s),
        receivers: receivers.iter().map(|r| AllocReceiver { object: Obj::cc(r) }).collect(),
        tracing,
    }
}

fn run(cycle: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s(cycle), date }))
}

#[test]
fn co_b18_b19_b50_assessment_cycle() {
    let mut k = kernel();
    k.config.controlling.cycles.insert(
        s("ASSESS"),
        Cycle {
            kind: AllocKind::Assessment,
            segments: vec![segment("Overheads", "CC-OH", &["CC-100", "CC-300"], Tracing::Portions(vec![dec("2"), dec("1")]), Some("942000"))],
        },
    );
    expense(&mut k, "CC-OH", "4500", d(2026, 5, 10));
    let doc = ok(&mut k, &run("ASSESS", d(2026, 5, 31)));
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("942000", "3000")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[("942000", "1500")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), Decimal::ZERO);
    // Only the flow into the other profit centre / segment reaches the ledger, as a debit and
    // credit on the reconciliation account at the two profit centres.
    assert_eq!(doc.lines.len(), 2);
    assert!(doc.lines.iter().all(|x| x.account == "972400"));
    assert_eq!(doc.lines.iter().map(|x| x.local.abs()).collect::<Vec<_>>(), vec![dec("1500"), dec("1500")]);
    assert_eq!(by_account(&doc), amounts(&[]));
    // The debit carries the receiver's profit centre and segment, the credit the sender's, in
    // the ledger-dimension fields of the lines (not only in the text).
    let dims: Vec<(Decimal, Option<&str>, Option<&str>)> =
        doc.lines.iter().map(|x| (x.local, x.profit_center.as_deref(), x.segment.as_deref())).collect();
    assert_eq!(dims, vec![(dec("1500"), Some("PC2"), Some("SEG2")), (dec("-1500"), Some("PC1"), Some("SEG1"))]);
    // A cycle runs once per period; after a reversal it can run again.
    assert!(matches!(controlling_refusal(refused(&mut k, &run("ASSESS", d(2026, 5, 31)))), ControllingRejection::AlreadyRun { .. }));
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 31)));
    assert_eq!(obj_values(&k, &Obj::cc("CC-OH")), amounts(&[("600500", "4500")]));
    expense(&mut k, "CC-OH", "1500", d(2026, 5, 20));
    ok(&mut k, &run("ASSESS", d(2026, 5, 31)));
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("942000", "4000")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[("942000", "2000")]));
}

#[test]
fn co_b18_b57_distribution_by_key_figure() {
    let mut k = kernel();
    k.config.controlling.cycles.insert(
        s("DIST"),
        Cycle { kind: AllocKind::Distribution, segments: vec![segment("Rent", "CC-200", &["CC-100", "CC-300"], Tracing::KeyFigure(s("EMP")), None)] },
    );
    expense(&mut k, "CC-200", "30000", d(2026, 5, 10));
    // No key figures yet: no tracing factor.
    assert!(matches!(controlling_refusal(refused(&mut k, &run("DIST", d(2026, 5, 31)))), ControllingRejection::NoTracingFactor(_)));
    for (cc, n) in [("CC-100", "30"), ("CC-300", "10")] {
        ok(&mut k, &ctrl_req(ControllingRequest::KeyFigure(KeyFigure { object: Obj::cc(cc), key: s("EMP"), date: d(2026, 5, 31), value: dec(n) })));
    }
    let doc = ok(&mut k, &run("DIST", d(2026, 5, 31)));
    // Distribution keeps the primary element.
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("600500", "22500")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[("600500", "7500")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-200")), Decimal::ZERO);
    // Crossing line on the original account, with the cost centres.
    assert_eq!(doc.lines.len(), 2);
    let dr = doc.lines.iter().find(|x| x.local > Decimal::ZERO).expect("debit");
    assert_eq!((dr.account.as_str(), dr.local, dr.cost_center.as_deref()), ("600500", dec("7500"), Some("CC-300")));
    assert_eq!(bal(&k, "600500"), dec("30000"));
}

#[test]
fn co_b21_b22_b61_activity_allocation_and_actual_price() {
    let mut k = kernel();
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    let alloc = |receiver: Obj, qty: &str| {
        ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 20),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver,
            quantity: dec(qty),
        }))
    };
    let doc = ok(&mut k, &alloc(Obj::cc("CC-100"), "10"));
    assert!(doc.lines.is_empty());
    ok(&mut k, &alloc(Obj::order("IO-1"), "2.5"));
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("943000", "6000")]));
    assert_eq!(obj_values(&k, &Obj::order("IO-1")), amounts(&[("943000", "1500")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-PROD")), amounts(&[("943000", "-7500")]));
    // Actual costs of the cost centre 9,000 for 12.5 hours: actual price 720.
    expense(&mut k, "CC-PROD", "9000", d(2026, 5, 25));
    let reval = ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        date: d(2026, 5, 31),
    }));
    ok(&mut k, &reval);
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("943000", "7200")]));
    assert_eq!(obj_values(&k, &Obj::order("IO-1")), amounts(&[("943000", "1800")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), Decimal::ZERO);
    assert_eq!(controlling_refusal(refused(&mut k, &reval)), ControllingRejection::NothingToPost);
}

#[test]
fn co_b20_b50_reposting() {
    let mut k = kernel();
    expense(&mut k, "CC-100", "2500", d(2026, 5, 10));
    let rp = |to: &str, el: &str| {
        ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
            date: d(2026, 5, 15),
            from: Obj::cc("CC-100"),
            to: Obj::cc(to),
            element: s(el),
            amount: dec("1000"),
        }))
    };
    // Within the profit centre: cost module only.
    let same = ok(&mut k, &rp("CC-200", "600500"));
    assert!(same.lines.is_empty());
    // Across profit centres: the ledger line moves too.
    let cross = ok(&mut k, &rp("CC-300", "600500"));
    assert_eq!(cross.lines.len(), 2);
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("600500", "500")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[("600500", "1000")]));
    // Secondary elements are not reposted.
    assert!(matches!(controlling_refusal(refused(&mut k, &rp("CC-200", "942000"))), ControllingRejection::Invalid(_)));
}

/// P&L of the expense and reconciliation accounts per profit centre, from the ledger lines.
fn pl_by_profit_center(k: &Kernel) -> BTreeMap<Option<String>, Decimal> {
    let mut m: BTreeMap<Option<String>, Decimal> = BTreeMap::new();
    for doc in k.state.documents.values() {
        for x in doc.lines.iter().filter(|x| x.account == "600500" || x.account == "972400") {
            *m.entry(x.profit_center.clone()).or_default() += x.local;
        }
    }
    m.retain(|_, v| !v.is_zero());
    m
}

#[test]
fn issue_96_profit_centre_crossing_moves_profit_centre_balances() {
    // Profit centres and segments only in the ledger-dimension master data: the cost-module
    // links of the cost centres carry none.
    let mut k = kernel();
    for cc in ["CC-OH", "CC-100", "CC-300"] {
        let link = k.config.controlling.cost_centers.get_mut(cc).expect("cost centre");
        link.profit_center = None;
        link.segment = None;
    }
    let year = (d(2026, 4, 1), d(2027, 3, 31));
    for (cc, pc) in [("CC-OH", "PC1"), ("CC-100", "PC1"), ("CC-300", "PC2")] {
        k.config.dims.cost_centers.insert(s(cc), dims::CostCenter::new(year.0, year.1, Some(pc)));
    }
    for (pc, seg) in [("PC1", "SEG1"), ("PC2", "SEG2")] {
        k.config.dims.profit_centers.insert(s(pc), dims::ProfitCenter { segment: Some(s(seg)), ..Default::default() });
    }
    k.config.controlling.cycles.insert(
        s("ASSESS"),
        Cycle {
            kind: AllocKind::Assessment,
            segments: vec![segment("Overheads", "CC-OH", &["CC-100", "CC-300"], Tracing::Portions(vec![dec("2"), dec("1")]), Some("942000"))],
        },
    );
    // 4,500 of expense on CC-OH (PC1), assessed 2:1 to CC-100 (PC1) and CC-300 (PC2).
    expense(&mut k, "CC-OH", "4500", d(2026, 5, 10));
    assert_eq!(pl_by_profit_center(&k), [(Some(s("PC1")), dec("4500"))].into_iter().collect());
    let doc = ok(&mut k, &run("ASSESS", d(2026, 5, 31)));
    let dims: Vec<(&str, Decimal, Option<&str>, Option<&str>)> =
        doc.lines.iter().map(|x| (x.account.as_str(), x.local, x.profit_center.as_deref(), x.segment.as_deref())).collect();
    assert_eq!(dims, vec![("972400", dec("1500"), Some("PC2"), Some("SEG2")), ("972400", dec("-1500"), Some("PC1"), Some("SEG1"))]);
    // PC1 keeps 4,500 - 1,500 = 3,000; PC2 carries 1,500.
    assert_eq!(pl_by_profit_center(&k), [(Some(s("PC1")), dec("3000")), (Some(s("PC2")), dec("1500"))].into_iter().collect());
    // The reversal mirrors the profit centres.
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 31)));
    assert_eq!(pl_by_profit_center(&k), [(Some(s("PC1")), dec("4500"))].into_iter().collect());
}

#[test]
fn issue_95_cost_only_documents_within_amount_limit() {
    let mut k = kernel();
    let act = |qty: Decimal| {
        ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 20),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: Obj::cc("CC-100"),
            quantity: qty,
        }))
    };
    // Quantity 10^28 at 600: refused instead of overflowing; 10^16 hours at 600 = 6 x 10^18,
    // above the amount limit of a line (10^18).
    assert!(matches!(refused(&mut k, &act(dec("10000000000000000000000000000"))), Rejection::Overflow));
    assert!(matches!(refused(&mut k, &act(dec("10000000000000000"))), Rejection::Overflow));
    // Reposting of the largest decimal: refused (twice, so the state never adds them up).
    let rp = ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
        date: d(2026, 5, 15),
        from: Obj::cc("CC-100"),
        to: Obj::cc("CC-200"),
        element: s("600500"),
        amount: Decimal::MAX,
    }));
    assert!(matches!(refused(&mut k, &rp), Rejection::Overflow));
    assert!(matches!(refused(&mut k, &rp), Rejection::Overflow));
    // Key figures: above the limit refused; at the limit and then at minus the limit accepted.
    let kf =
        |v: Decimal| ctrl_req(ControllingRequest::KeyFigure(KeyFigure { object: Obj::cc("CC-100"), key: s("EMP"), date: d(2026, 5, 31), value: v }));
    assert!(matches!(refused(&mut k, &kf(Decimal::MAX)), Rejection::Overflow));
    assert!(matches!(refused(&mut k, &kf(Decimal::MIN)), Rejection::Overflow));
    let limit = dec("1000000000000000000");
    ok(&mut k, &kf(limit));
    ok(&mut k, &kf(-limit));
    assert_eq!(k.state.controlling.key_figures.get(&(Obj::cc("CC-100"), s("EMP"), 2026, 2)).copied(), Some(-limit));
    // An allocation within the limit still posts: 10 hours at 600.
    ok(&mut k, &act(dec("10")));
    assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("943000", "6000")]));
}

/// CC-PROD with LAB (plan 600) and MCH (plan 400, on `mch_element`); 10 h LAB to CC-100
/// (6,000), 5 h MCH to CC-300 (2,000), primary costs 9,000; then revalued in `order`.
fn two_activity_types(mch_element: &str, order: &[&str]) -> Kernel {
    let mut k = kernel();
    k.config.controlling.cost_elements.insert(s("944000"), CostElement { name: s("Machine"), category: ElementCategory::ActivityAllocation });
    k.config.controlling.activity_types.insert(s("MCH"), ActivityType { description: s("Machine hours"), element: s(mch_element) });
    k.config.controlling.activity_prices.push(ActivityPrice { cost_center: s("CC-PROD"), activity: s("MCH"), fiscal_year: 2026, price: dec("400") });
    for (act, receiver, qty) in [("LAB", "CC-100", "10"), ("MCH", "CC-300", "5")] {
        ok(
            &mut k,
            &ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
                date: d(2026, 5, 20),
                cost_center: s("CC-PROD"),
                activity: s(act),
                receiver: Obj::cc(receiver),
                quantity: dec(qty),
            })),
        );
    }
    expense(&mut k, "CC-PROD", "9000", d(2026, 5, 25));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), dec("1000"));
    for act in order {
        ok(
            &mut k,
            &ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
                cost_center: s("CC-PROD"),
                activity: s(act),
                date: d(2026, 5, 31),
            })),
        );
    }
    k
}

#[test]
fn issue_111_price_revaluation_with_several_activity_types() {
    // Costs 9,000 split by plan value 6,000 : 2,000: LAB 6,750 (675/h), MCH 2,250 (450/h),
    // whichever type is revalued first and whether the types share an element.
    for (mch_element, order) in [("943000", ["LAB", "MCH"]), ("943000", ["MCH", "LAB"]), ("944000", ["LAB", "MCH"]), ("944000", ["MCH", "LAB"])] {
        let mut k = two_activity_types(mch_element, &order);
        assert_eq!(obj_values(&k, &Obj::cc("CC-100")), amounts(&[("943000", "6750")]), "{mch_element} {order:?}");
        assert_eq!(obj_values(&k, &Obj::cc("CC-300")), amounts(&[(mch_element, "2250")]), "{mch_element} {order:?}");
        // Credited exactly its costs: the cost centre is cleared, never over-credited.
        assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), Decimal::ZERO, "{mch_element} {order:?}");
        for act in order {
            let again = ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
                cost_center: s("CC-PROD"),
                activity: s(act),
                date: d(2026, 5, 31),
            }));
            assert_eq!(controlling_refusal(refused(&mut k, &again)), ControllingRejection::NothingToPost);
        }
    }
    // After the first run only, the cost centre keeps the other type's share of the variance:
    // LAB first credits 750 (1,000 - 750 = 250 left), MCH first credits 250 (750 left).
    assert_eq!(obj_bal(&two_activity_types("943000", &["LAB"]), &Obj::cc("CC-PROD")), dec("250"));
    assert_eq!(obj_bal(&two_activity_types("943000", &["MCH"]), &Obj::cc("CC-PROD")), dec("750"));
}
