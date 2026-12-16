//! CTL-062 (the controls spec): the tolerance profile for physical inventory differences
//! comes from the user master; a posting naming another group is refused. Amounts in INR.

mod materials_common;

use ledger_kernel::controls::{Activity, Controls, Grant, Role, RoleAssignment, User};
use ledger_kernel::logistics::*;
use ledger_kernel::phys_inventory::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;

fn with_inventory_types(mut c: Config) -> Config {
    if !c.accounts.contains_key("233000") {
        let mut a = Account::new("Inventory differences", AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s("233000"), a);
    }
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
    c
}

fn as_user(name: &str) -> Context {
    Context { user: Some(s(name)), today: Some(nov(30)), entered_at: Some(s("2026-11-30T10:00:00+05:30")), ..Default::default() }
}

fn store_user(group: Option<&str>) -> User {
    User { roles: vec![RoleAssignment::always("STORE")], inventory_group: group.map(s), ..Default::default() }
}

fn post_diff(doc: &Document, group: Option<&str>) -> Request {
    Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: doc.number.clone(), date: None, user_group: group.map(s) }))
}

/// Plates M-100: book 20 at 1,200 (24,000), counted 18: loss 2 x 1,200 = 2,400. Group WH may
/// write off 1,000 per item, group MGR without limit. Storekeeper WH1 is in WH, manager MGR1
/// in MGR.
#[test]
fn ctl_062_inventory_difference_tolerance_group_from_user_master() {
    let mut c = with_inventory_types(cfg());
    c.inventory.count_tolerances.insert(s("WH"), CountTolerance { max_value: Some(dec("1000")), max_quantity: None });
    c.inventory.count_tolerances.insert(s("MGR"), CountTolerance::default());
    let mut k = Kernel::new(c);
    initial(&mut k, nov(1), "M-100", "20", "24000");
    let mut p = Controls::default();
    p.roles.insert(s("STORE"), Role { text: String::new(), grants: vec![Grant::new(Activity::Post)], groups: vec![] });
    p.users.insert(s("WH1"), store_user(Some("WH")));
    p.users.insert(s("MGR1"), store_user(Some("MGR")));
    p.users.insert(s("OLD1"), store_user(None));
    k.config.controls = Some(Box::new(p));
    let run = |k: &mut Kernel, r: &Request, u: &str| k.execute_with(r, &as_user(u));
    let create = Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount {
        date: nov(30),
        items: vec![StockKey::new("M-100", "P1", "", StockType::Unrestricted)],
        freeze: true,
        posting_block: false,
    })));
    let d = run(&mut k, &create, "WH1").unwrap_or_else(|e| panic!("{e:?}"));
    let enter = Request::Logistics(LogisticsRequest::CountEnter(Box::new(EnterCount {
        document: d.number.clone(),
        date: nov(30),
        counts: vec![(1, dec("18"))],
        recount: vec![],
        skip: vec![],
    })));
    run(&mut k, &enter, "WH1").unwrap_or_else(|e| panic!("{e:?}"));
    // WH1 cannot borrow the manager's group, nor post without a group.
    let before = k.state.clone();
    assert!(matches!(run(&mut k, &post_diff(&d, Some("MGR")), "WH1"), Err(Rejection::NotAuthorised(m)) if m.contains("inventory tolerance profile")));
    assert_eq!(run(&mut k, &post_diff(&d, None), "WH1").err(), Some(Rejection::HeaderFieldRequired { field: "tolerance profile" }));
    // In its own group the 2,400 is above the 1,000 limit.
    assert_eq!(
        run(&mut k, &post_diff(&d, Some("WH")), "WH1").err(),
        Some(Rejection::StockRule { key: s("M-100"), reason: "difference above the user group's tolerance" })
    );
    // A user without an inventory group is not held by the check: the materials area decides
    // (2,400 above the named group's 1,000).
    assert_eq!(
        run(&mut k, &post_diff(&d, Some("WH")), "OLD1").err(),
        Some(Rejection::StockRule { key: s("M-100"), reason: "difference above the user group's tolerance" })
    );
    assert_eq!(k.state, before, "a refusal must not change the state");
    // The manager posts it: inventory differences 2,400 Dr, stock 2,400 Cr.
    // Naming another group, the manager is held by that group's limit first.
    assert_eq!(
        run(&mut k, &post_diff(&d, Some("WH")), "MGR1").err(),
        Some(Rejection::StockRule { key: s("M-100"), reason: "difference above the user group's tolerance" })
    );
    let p = run(&mut k, &post_diff(&d, Some("MGR")), "MGR1").unwrap_or_else(|e| panic!("{e:?}"));
    same(&p, vec![row(LineRole::Offsetting, "233000", "2400"), row(LineRole::Stock, "441400", "-2400")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("18"), dec("21600")));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}
