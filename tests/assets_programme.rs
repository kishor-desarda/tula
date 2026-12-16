//! Investment programmes (the assets and controlling spec AST-B56, AST-B63, AST-B64): programme budget
//! distributed to capital orders and projects, availability control at the programme
//! position, settlement of the capital work in progress to assets and the capitalisation
//! report per position. Amounts in INR worked out by hand.

mod controlling_common;

use ledger_kernel::assets;
use ledger_kernel::controlling::*;
use ledger_kernel::programme::{self, Position, ProgrammeConfig};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use controlling_common::*;
use rust_decimal::Decimal;

/// Controlling test company with the asset register: investment orders IO-A (budget 60,000,
/// settles to machine M-1) and IO-C (budget 80,000, settles to the asset under construction
/// C-1). Programme CAPEX (2,50,000) with project P-1 (budget 1,00,000) and position PLANT
/// (1,50,000; orders IO-A and IO-C) below it; PLANT warns above 90 % and refuses above 100 %.
fn kernel_with_programme() -> Kernel {
    let mut c = cfg();
    let a = assets::sample::config();
    for (no, acc) in a.accounts {
        c.accounts.entry(no).or_insert(acc);
    }
    for (id, series) in a.series {
        c.series.entry(id).or_insert(series);
    }
    c.assets = a.assets;
    c.assets.assets.insert(s("M-1"), assets::sample::machine("Winder"));
    c.assets.assets.insert(s("C-1"), assets::sample::asset_of("CWIP", "Calender under construction"));
    for (id, to, budget) in [("IO-A", "M-1", "60000"), ("IO-C", "C-1", "80000")] {
        let mut o = order_master("Investment", OrderKind::Investment);
        o.settlement_profile = Some(s("SP"));
        o.settlement = vec![pct(Receiver::Asset(s(to)), "100")];
        o.budget = Budget { overall: Some(dec(budget)), ..Default::default() };
        c.controlling.orders.insert(s(id), o);
    }
    let tol = |p: &str, action: BudgetAction| BudgetTolerance { percent: dec(p), action };
    c.programmes = Some(ProgrammeConfig {
        positions: [
            (s("CAPEX"), Position { description: s("Capital expenditure 2026"), budget: dec("250000"), wbs: vec![s("P-1")], ..Default::default() }),
            (
                s("PLANT"),
                Position {
                    description: s("Plant"),
                    parent: Some(s("CAPEX")),
                    budget: dec("150000"),
                    orders: vec![s("IO-A"), s("IO-C")],
                    tolerances: vec![tol("90", BudgetAction::Warning), tol("100", BudgetAction::Error)],
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
    });
    Kernel::new(c)
}

fn cost(order: &str, date: Date, amount: &str) -> Request {
    journal(date, vec![l("600500", amount).order(order), l("111400", &(-dec(amount)).to_string())])
}

/// AST-B56: CAPEX distributes P-1 1,00,000 and PLANT 1,50,000 (nothing left); PLANT
/// distributes IO-A 60,000 and IO-C 80,000 (10,000 left). Cutting PLANT to 1,30,000 makes it
/// over-distributed (1,40,000) and the programme is refused; an order in two positions too.
#[test]
fn assets_b56_programme_budget_distributed_to_orders_and_projects() {
    let k = kernel_with_programme();
    programme::validate(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
    let capex = programme::distribution(&k.config, &k.state, "CAPEX").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(capex.objects, vec![(Obj::wbs("P-1"), dec("100000"))]);
    assert_eq!(capex.children, vec![(s("PLANT"), dec("150000"))]);
    assert_eq!((capex.distributed, capex.remaining), (dec("250000"), Decimal::ZERO));
    let plant = programme::distribution(&k.config, &k.state, "PLANT").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(plant.objects, vec![(Obj::order("IO-A"), dec("60000")), (Obj::order("IO-C"), dec("80000"))]);
    assert_eq!((plant.distributed, plant.remaining), (dec("140000"), dec("10000")));

    let mut c = k.config.clone();
    if let Some(p) = c.programmes.as_mut().and_then(|x| x.positions.get_mut("PLANT")) {
        p.budget = dec("130000");
    }
    assert!(
        matches!(programme::validate(&c, &k.state), Err(Rejection::Programme(t)) if t.starts_with("position CAPEX") || t.starts_with("position PLANT"))
    );
    let mut c = k.config.clone();
    if let Some(p) = c.programmes.as_mut().and_then(|x| x.positions.get_mut("CAPEX")) {
        p.orders.push(s("IO-A"));
    }
    assert!(matches!(programme::validate(&c, &k.state), Err(Rejection::Programme(t)) if t.contains("assigned to positions")));
    let mut c = k.config.clone();
    c.programmes = None;
    assert_eq!(programme::validate(&c, &k.state), Err(Rejection::Programme(s("investment programmes are not configured"))));
}

/// AST-B63, B64: costs on IO-A 40,000 and IO-C 30,000 (10 June) and IO-C 20,000 (10 July):
/// 90,000 of PLANT's 1,50,000. IO-A 50,000 on 15 July takes PLANT to 1,40,000 = 93.3 %: posted
/// with warning B56. IO-C 15,000 more would be 1,55,000 > 100 %: refused, nothing posted.
/// Settlement: IO-C June costs 30,000 to the asset under construction C-1 (30 June), IO-A
/// 90,000 to machine M-1 (31 July). Report of PLANT at 31 July: costs 1,40,000, settled
/// 1,20,000, still on the orders 20,000 (IO-C July), to assets C-1 30,000 and M-1 90,000,
/// available 10,000. Settlement credits do not free the programme budget.
#[test]
fn assets_b63_b64_programme_availability_control_and_capitalisation() {
    let mut k = kernel_with_programme();
    release(&mut k, Obj::order("IO-A"), d(2026, 5, 1));
    release(&mut k, Obj::order("IO-C"), d(2026, 5, 1));
    ok(&mut k, &cost("IO-A", d(2026, 6, 10), "40000"));
    ok(&mut k, &cost("IO-C", d(2026, 6, 10), "30000"));
    let june = ok(&mut k, &settle(Obj::order("IO-C"), d(2026, 6, 30), false));
    assert_eq!(by_account(&june), amounts(&[("148400", "30000"), ("736600", "-30000")]));
    let (_, msgs) = ok_msgs(&mut k, &cost("IO-C", d(2026, 7, 10), "20000"));
    assert!(!msgs.iter().any(|m| m.starts_with("B56")), "{msgs:?}");
    let (_, msgs) = ok_msgs(&mut k, &cost("IO-A", d(2026, 7, 15), "50000"));
    assert!(msgs.iter().any(|m| m.starts_with("B56 ") && m.contains("PLANT")), "{msgs:?}");
    let e = refused(&mut k, &cost("IO-C", d(2026, 7, 20), "15000"));
    assert!(matches!(&e, Rejection::Programme(t) if t.starts_with("programme position PLANT: assigned 155000")), "{e:?}");
    assert_eq!(programme::assigned(&k.config, &k.state, "PLANT", None), Ok(dec("140000")));

    let july = ok(&mut k, &settle(Obj::order("IO-A"), d(2026, 7, 31), true));
    assert_eq!(by_account(&july), amounts(&[("140710", "90000"), ("736600", "-90000")]));
    let r = programme::report(&k.config, &k.state, "PLANT", d(2026, 7, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((r.budget, r.costs, r.settled, r.on_objects, r.available), (dec("150000"), dec("140000"), dec("120000"), dec("20000"), dec("10000")));
    assert_eq!(r.to_assets.into_iter().collect::<Vec<_>>(), vec![(s("C-1"), dec("30000")), (s("M-1"), dec("90000"))]);
    // Still refused after the settlement: the budget counts costs, not what is left.
    assert!(matches!(refused(&mut k, &cost("IO-C", d(2026, 8, 5), "15000")), Rejection::Programme(_)));
    // The CAPEX report covers PLANT below it.
    let top = programme::report(&k.config, &k.state, "CAPEX", d(2026, 7, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((top.costs, top.available), (dec("140000"), dec("110000")));
    // Reversing the July settlement takes M-1 out of the report.
    ok(&mut k, &reverse(&july.number, d(2026, 7, 31)));
    let r = programme::report(&k.config, &k.state, "PLANT", d(2026, 7, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((r.settled, r.on_objects), (dec("30000"), dec("110000")));
    assert_eq!(r.to_assets.into_iter().collect::<Vec<_>>(), vec![(s("C-1"), dec("30000"))]);
}
