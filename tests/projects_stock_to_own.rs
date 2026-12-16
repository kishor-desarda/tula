//! MAT-057 (project mirror in the project system spec): valuated project stock back to own stock
//! (`ProjectStockAction::ToOwn`). Same company as `projects_stock.rs`: valuated project stock on
//! the customer project PM7 (own valuation record per element, class 3010 on account 300100),
//! non-valuated project stock on the service project SRV; steel plate M-100 at 1,200 per piece
//! in own stock (10 for 12,000, account 441400).

mod projects_common;
use ledger_kernel::projects::pstock::stock_key;
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;

fn kernel_stock() -> Kernel {
    let mut c = cfg();
    let mut a = Account::new("Project stock", AccountKind::Gl, true);
    a.pl_type = None;
    c.accounts.insert(s("300100"), a);
    c.inventory.project_classes.insert(s("M-100"), s("RAW_C"));
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("RAW_C")),
        account: s("300100"),
        credit_account: None,
        modifier: None,
    });
    for (mt, desc, modifier) in [("GI_PROJ", "Issue to project", "CONS"), ("PI_DIFF", "Inventory difference", "SCRAP")] {
        c.movement_types.insert(
            s(mt),
            MovementType {
                description: s(desc),
                kind: MovementKind::Issue,
                modifier: Some(s(modifier)),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.controlling.cost_elements.insert(
        s("664900"),
        ledger_kernel::controlling::CostElement { name: s("Cost of goods sold"), category: ledger_kernel::controlling::ElementCategory::Primary },
    );
    c.projects.project_stock.insert(s("PM7"), ProjectStockSettings { valuated: true });
    c.projects.project_stock.insert(s("SRV"), ProjectStockSettings { valuated: false });
    let mut k = Kernel::new(c);
    projects_common::matfx::initial(&mut k, d(2026, 5, 1), "M-100", "10", "12000");
    start(&mut k, "PM7", d(2026, 5, 2));
    start(&mut k, "SRV", d(2026, 5, 2));
    k
}

fn mv(action: ProjectStockAction, element: &str, qty: &str, mt: Option<&str>) -> ProjectStockMovement {
    ProjectStockMovement {
        action,
        element: s(element),
        date: d(2026, 5, 10),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec(qty),
        movement_type: mt.map(s),
        value: None,
        to: None,
    }
}

fn req(m: ProjectStockMovement) -> Request {
    proj_req(ProjectsRequest::ProjectStock(m))
}

fn lines(doc: &Document) -> Vec<(String, Decimal, Option<String>)> {
    let mut v: Vec<(String, Decimal, Option<String>)> =
        doc.lines.iter().map(|l| (l.account.clone(), l.local, l.controlling.as_ref().and_then(|c| c.wbs.clone()))).collect();
    v.sort();
    v
}

fn want(x: &[(&str, &str, Option<&str>)]) -> Vec<(String, Decimal, Option<String>)> {
    let mut v: Vec<(String, Decimal, Option<String>)> = x.iter().map(|(a, b, w)| (s(a), dec(b), w.map(s))).collect();
    v.sort();
    v
}

fn record(k: &Kernel, element: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of("M-100", &stock_key("P1", element));
    (b.quantity, b.local)
}

/// 4 plates from own stock to PM7.2 at 1,200 (Dr 300100 4,800 / Cr 441400 4,800); 2 more
/// received into PM7.2 at 2,600 (1,300 each): the element's record holds 6 for 7,400.
/// 3 back to own stock take the element record's value 7,400 x 3 / 6 = 3,700: Dr own stock
/// 441400 3,700 / Cr project stock 300100 3,700, no cost on the element and no price
/// difference (moving price: own stock takes the value as it comes). Element left 3 for 3,700;
/// own stock 6 for 7,200 + 3 for 3,700 = 9 for 10,900 (moving price 1,211.11). Back with more
/// than the element holds is refused; non-valuated project stock (SRV) cannot go back this way.
#[test]
fn materials_057_project_stock_back_to_own_stock() {
    let mut k = kernel_stock();
    let t = ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.2", "4", None)));
    assert_eq!(lines(&t), want(&[("300100", "4800", None), ("441400", "-4800", None)]));
    let r = ok(&mut k, &req(ProjectStockMovement { value: Some(dec("2600")), ..mv(ProjectStockAction::Receipt, "PM7.2", "2", Some("GR_INITIAL")) }));
    assert_eq!(lines(&r), want(&[("300100", "2600", None), ("278010", "-2600", None)]));
    assert_eq!(record(&k, "PM7.2"), (dec("6"), dec("7400")));
    assert_eq!(k.state.stock_of("M-100", "P1").quantity, dec("6"));

    let b = ok(&mut k, &req(mv(ProjectStockAction::ToOwn, "PM7.2", "3", None)));
    assert_eq!(lines(&b), want(&[("441400", "3700", None), ("300100", "-3700", None)]));
    assert_eq!(record(&k, "PM7.2"), (dec("3"), dec("3700")));
    let own = k.state.stock_of("M-100", "P1");
    assert_eq!((own.quantity, own.local), (dec("9"), dec("10900")));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), Decimal::ZERO);
    assert_eq!(bal(&k, "300100"), dec("3700"));

    let e = refused(&mut k, &req(mv(ProjectStockAction::ToOwn, "PM7.2", "4", None)));
    assert!(matches!(e, Rejection::InsufficientStock { .. }), "{e:?}");
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "1", Some("GI_PROJ"))));
    let e = refused(&mut k, &req(mv(ProjectStockAction::ToOwn, "SRV.1", "1", None)));
    assert!(matches!(e, Rejection::Projects(_)), "{e:?}");
}
