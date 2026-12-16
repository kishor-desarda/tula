//! Project stock (the project system spec section C): valuated project stock on the customer project
//! PM7 (own valuation record per element, class 3010 on account 300100) and non-valuated
//! project stock on the service project SRV (quantity only, cost on the element). Steel plate
//! M-100 at 1,200 per piece in own stock.

mod projects_common;
use ledger_kernel::projects::pstock::{quantity, stock_key};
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

/// PROJ-032: valuated project stock. 4 plates from own stock to PM7.2: Dr project stock 300100
/// 4,800 / Cr 441400 4,800, nothing on the element; 2 received into it at 2,400 (Dr 300100,
/// Cr initial-entry clearing 278010); issue of 3 to the element: Dr consumption 510900 3,600 on
/// PM7.2 / Cr 300100 3,600. Non-valuated (SRV): 2 plates from own stock to SRV.1 put the cost
/// on the element at once (Dr 510900 2,400 on SRV.1 / Cr 441400); the issue of 1 moves
/// quantity only.
#[test]
fn projects_032_valuated_and_non_valuated_project_stock() {
    let mut k = kernel_stock();
    let t = ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.2", "4", None)));
    assert_eq!(lines(&t), want(&[("300100", "4800", None), ("441400", "-4800", None)]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), Decimal::ZERO);
    let r = ok(&mut k, &req(ProjectStockMovement { value: Some(dec("2400")), ..mv(ProjectStockAction::Receipt, "PM7.2", "2", Some("GR_INITIAL")) }));
    assert_eq!(lines(&r), want(&[("300100", "2400", None), ("278010", "-2400", None)]));
    assert_eq!(record(&k, "PM7.2"), (dec("6"), dec("7200")));
    let i = ok(&mut k, &req(mv(ProjectStockAction::Issue, "PM7.2", "3", Some("GI_PROJ"))));
    assert_eq!(lines(&i), want(&[("510900", "3600", Some("PM7.2")), ("300100", "-3600", None)]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("3600"));
    assert_eq!(record(&k, "PM7.2"), (dec("3"), dec("3600")));

    let n = ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "2", Some("GI_PROJ"))));
    assert_eq!(lines(&n), want(&[("510900", "2400", Some("SRV.1")), ("441400", "-2400", None)]));
    assert_eq!(obj_bal(&k, &wbs_obj("SRV.1")), dec("2400"));
    assert_eq!(quantity(&k.config, &k.state, "SRV.1", "M-100", "P1"), dec("2"));
    let x = ok(&mut k, &req(mv(ProjectStockAction::Issue, "SRV.1", "1", Some("GI_PROJ"))));
    assert!(x.lines.is_empty());
    assert_eq!(quantity(&k.config, &k.state, "SRV.1", "M-100", "P1"), dec("1"));
    assert_eq!(obj_bal(&k, &wbs_obj("SRV.1")), dec("2400"));
}

/// PROJ-033: transfer between elements. Valuated: 1 plate from PM7.2 to PM7.3 moves its value
/// (1,200) from one valuation record to the other, no cost on either element. Non-valuated:
/// 1 plate from SRV.1 to SRV moves the cost at the plant price: Dr 510900 1,200 on SRV, Cr
/// 510900 1,200 on SRV.1.
#[test]
fn projects_033_transfer_between_elements() {
    let mut k = kernel_stock();
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.2", "3", None)));
    ok(&mut k, &req(ProjectStockMovement { to: Some(s("PM7.3")), ..mv(ProjectStockAction::Transfer, "PM7.2", "1", None) }));
    assert_eq!(record(&k, "PM7.2"), (dec("2"), dec("2400")));
    assert_eq!(record(&k, "PM7.3"), (dec("1"), dec("1200")));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), Decimal::ZERO);

    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "2", Some("GI_PROJ"))));
    let t = ok(&mut k, &req(ProjectStockMovement { to: Some(s("SRV")), ..mv(ProjectStockAction::Transfer, "SRV.1", "1", None) }));
    assert_eq!(lines(&t), want(&[("510900", "1200", Some("SRV")), ("510900", "-1200", Some("SRV.1"))]));
    assert_eq!(obj_bal(&k, &wbs_obj("SRV.1")), dec("1200"));
    assert_eq!(obj_bal(&k, &wbs_obj("SRV")), dec("1200"));
    assert_eq!(quantity(&k.config, &k.state, "SRV", "M-100", "P1"), dec("1"));
    // More than the element holds: refused.
    let e = refused(&mut k, &req(ProjectStockMovement { to: Some(s("SRV")), ..mv(ProjectStockAction::Transfer, "SRV.1", "2", None) }));
    assert!(matches!(e, Rejection::InsufficientStock { .. }));
}

/// PROJ-034: delivery from project stock to the customer. Valuated: 1 plate of PM7.3 delivered
/// with movement 601: Dr cost of goods sold 664900 1,200 on the billing element PM7 / Cr
/// 300100. Non-valuated: the cost is on the element already; quantity only.
#[test]
fn projects_034_delivery_from_project_stock() {
    let mut k = kernel_stock();
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.3", "2", None)));
    let dl = ok(&mut k, &req(mv(ProjectStockAction::Deliver, "PM7.3", "1", Some("GI_DELIVERY"))));
    assert_eq!(lines(&dl), want(&[("664900", "1200", Some("PM7")), ("300100", "-1200", None)]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7")), dec("1200"));
    assert_eq!(record(&k, "PM7.3"), (dec("1"), dec("1200")));
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "1", Some("GI_PROJ"))));
    let n = ok(&mut k, &req(mv(ProjectStockAction::Deliver, "SRV.1", "1", Some("GI_DELIVERY"))));
    assert!(n.lines.is_empty());
    assert_eq!(quantity(&k.config, &k.state, "SRV.1", "M-100", "P1"), Decimal::ZERO);
}

/// PROJ-036: physical inventory difference. Valuated: 1 plate missing on PM7.2 is posted Dr
/// inventory difference 516300 1,200 / Cr 300100 (not to the element). Non-valuated: the value
/// is on the element already; the count changes the quantity only.
#[test]
fn projects_036_inventory_difference_on_project_stock() {
    let mut k = kernel_stock();
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.2", "2", None)));
    let x = ok(&mut k, &req(mv(ProjectStockAction::Difference, "PM7.2", "1", Some("PI_DIFF"))));
    assert_eq!(lines(&x), want(&[("516300", "1200", None), ("300100", "-1200", None)]));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), Decimal::ZERO);
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "2", Some("GI_PROJ"))));
    let n = ok(&mut k, &req(mv(ProjectStockAction::Difference, "SRV.1", "1", Some("PI_DIFF"))));
    assert!(n.lines.is_empty());
    assert_eq!(quantity(&k.config, &k.state, "SRV.1", "M-100", "P1"), dec("1"));
    assert_eq!(obj_bal(&k, &wbs_obj("SRV.1")), dec("2400"));
}

/// (account, document amount, INR, USD) per line, sorted.
fn postings(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn want3(rows: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = rows.iter().map(|(a, x, l, g)| (s(a), dec(x), dec(l), dec(g))).collect();
    v.sort();
    v
}

/// MAT-057 for projects: project stock back to own stock. Own stock: 10 plates at 12,000 INR
/// (12,000 / 83 = 144.58 USD). 4 to PM7.2's valuated project stock take 4,800 INR and
/// 144.58 x 4/10 = 57.83 USD into its record. 1 back to own stock leaves the record at its
/// own value: 4,800 x 1/4 = 1,200 INR, 57.83 x 1/4 = 14.4575 = 14.46 USD: Dr raw material
/// stock 441400 / Cr project stock 300100, 1,200 INR / 14.46 USD (document in INR); the plant
/// price is a moving price, so no price difference. Own stock 7 plates (8,400 INR, 144.58 -
/// 57.83 + 14.46 = 101.21 USD), the record 3 plates (3,600 INR, 43.37 USD); nothing on the
/// element. Non-valuated project stock (SRV) goes back by a receipt with value instead.
#[test]
fn materials_057_project_stock_back_to_own_stock_in_three_currencies() {
    let mut k = kernel_stock();
    let t = ok(&mut k, &req(mv(ProjectStockAction::ToProject, "PM7.2", "4", None)));
    assert_eq!(postings(&t), want3(&[("300100", "4800", "4800", "57.83"), ("441400", "-4800", "-4800", "-57.83")]));
    let b = ok(&mut k, &req(mv(ProjectStockAction::ToOwn, "PM7.2", "1", None)));
    assert_eq!(b.currency, "INR");
    assert_eq!(postings(&b), want3(&[("441400", "1200", "1200", "14.46"), ("300100", "-1200", "-1200", "-14.46")]));
    let own = k.state.stock_of("M-100", "P1");
    assert_eq!((own.quantity, own.local, own.group), (dec("7"), dec("8400"), dec("101.21")));
    let rec = k.state.stock_of("M-100", &stock_key("P1", "PM7.2"));
    assert_eq!((rec.quantity, rec.local, rec.group), (dec("3"), dec("3600"), dec("43.37")));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), Decimal::ZERO);
    // More than the record holds: refused.
    let e = refused(&mut k, &req(mv(ProjectStockAction::ToOwn, "PM7.2", "4", None)));
    assert!(matches!(e, Rejection::InsufficientStock { .. }), "{e:?}");
    // Non-valuated project stock: refused (its cost is on the element already).
    ok(&mut k, &req(mv(ProjectStockAction::ToProject, "SRV.1", "1", Some("GI_PROJ"))));
    let e = projects_refusal(refused(&mut k, &req(mv(ProjectStockAction::ToOwn, "SRV.1", "1", None))));
    assert!(matches!(e, ProjectsRejection::Invalid(_)), "{e:?}");
}
