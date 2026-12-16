//! Network costing (the project system spec PROJ-038): planned costs of network N1 from internal work,
//! general costs, external processing and material components, per activity and in total.

mod projects_common;
use ledger_kernel::projects::network::{network_costs, plan_by_activity, Activity, ActivityKind, Component};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;

/// PROJ-038: N1 at the 2026 activity price of 600 an hour. Design 0010: 120 h x 600 = 72,000 plus
/// 50 shafts M-400 at the standard price of 10 = 500 -> 72,500. Erection supervision 0020: 200 h
/// x 600 = 1,20,000 plus 4 plates M-100 at the agreed 1,500 = 6,000 -> 1,26,000. Freight 0030:
/// general costs 50,000. Erection subcontract 0040: external, 1 lot x 2,50,000. Network plan
/// 4,98,500. A component without any price is refused.
#[test]
fn projects_038_network_costing_with_external_activities_and_components() {
    let mut c = cfg();
    if let Some(n) = c.projects.networks.get_mut("N1") {
        n.activities.insert(
            s("A40"),
            Activity {
                description: s("Erection subcontract"),
                kind: ActivityKind::External { quantity: dec("1"), price: dec("250000") },
                element: Some(s("PM7.3")),
            },
        );
    }
    c.projects.components.insert(
        s("N1"),
        vec![
            Component { activity: s("A10"), material: s("M-400"), plant: s("P1"), quantity: dec("50"), price: None },
            Component { activity: s("A20"), material: s("M-100"), plant: s("P1"), quantity: dec("4"), price: Some(dec("1500")) },
        ],
    );
    let k = Kernel::new(c.clone());
    let plan = plan_by_activity(&k.config, &k.state, "N1", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(plan, amounts(&[("A10", "72500"), ("A20", "126000"), ("A30", "50000"), ("A40", "250000")]));
    let total = network_costs(&k.config, &k.state, "N1", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(total.plan, dec("498500"));
    // M-100 has no standard price and no stock: no price for the component.
    c.projects
        .components
        .insert(s("N1"), vec![Component { activity: s("A10"), material: s("M-100"), plant: s("P1"), quantity: dec("1"), price: None }]);
    let k = Kernel::new(c);
    assert!(matches!(plan_by_activity(&k.config, &k.state, "N1", 2026), Err(Rejection::NoStandardPrice(_))));
}
