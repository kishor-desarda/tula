//! SAL-121 (the sales spec): resource-related billing seen from sales. The project's actual
//! costs become a billing request (cost plus markup) that the standard sales billing invoices
//! with tax; revenue lands on the billing element. Built in the project system (PROJ-107).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::report;
use ledger_kernel::projects::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;

/// SAL-121: 10 hours of labour at 600 (6,000) billed at cost + 20 % = 7,200; expenses 30,000 +
/// 2,000 billed at cost = 32,000. Billing request 39,200 for C-4, invoiced with CGST/SGST 9 %
/// (3,528 each): customer 46,256, revenue 39,200 on SRV; margin 39,200 - 38,000 = 1,200.
#[test]
fn sales_121_resource_related_billing_cost_plus_markup() {
    let mut k = kernel();
    if let Some(p) = k.config.projects.rrb_profiles.get_mut("RRB") {
        p.tax_code = Some(s("G18L"));
    }
    start(&mut k, "SRV", d(2026, 5, 1));
    let alloc = ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
        date: d(2026, 5, 5),
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        receiver: wbs_obj("SRV.1"),
        quantity: dec("10"),
    }));
    ok(&mut k, &alloc);
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "30000", "SRV.1"));
    ok(&mut k, &cost(d(2026, 5, 7), "600500", "2000", "SRV.1"));
    let req = ok(
        &mut k,
        &proj_req(ProjectsRequest::ResourceBilling(Box::new(ResourceBilling {
            date: d(2026, 5, 31),
            element: s("SRV"),
            profile: s("RRB"),
            sold_to: s("C-4"),
            upto: d(2026, 5, 31),
            reject: Default::default(),
            postpone: Default::default(),
        }))),
    );
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 1), vec![Source::Order(req.number.clone())])));
    assert_eq!(by_account(&inv), amounts(&[("180300", "46256"), ("865000", "-39200"), ("232500", "-3528"), ("233010", "-3528")]));
    let m = report::margin(&k.config, &k.state, "SRV");
    assert_eq!((m.revenue, m.cost, m.margin), (dec("39200"), dec("38000"), dec("1200")));
}
