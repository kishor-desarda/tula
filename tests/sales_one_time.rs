//! Sales (the sales spec SAL-050): one-time customer. Every expected number is worked
//! out in the comment above it.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::items::{OneTime, PartnerControl};
use ledger_kernel::sales::*;
use ledger_kernel::*;

fn walk_in() -> OneTime {
    OneTime { name: s("Ganesh Traders"), address: s("Kolhapur"), bank_account: None, tax_id: Some(s("27AAAPG1234G1Z9")) }
}

/// SAL-050: C-4 is used as a one-time account. An order without the buyer's name and address
/// is refused; with them, the invoice of 10 x 1,000 + 18 % = 11,800 debits C-4 with the
/// buyer's data on the customer item. A normal customer with one-time data is refused.
#[test]
fn sales_050_one_time_customer_data_on_the_document() {
    let mut k = kernel();
    k.config.apar.partner_controls.insert(s("C-4"), PartnerControl { one_time: true, ..Default::default() });
    let items = || vec![taxed(manual(item(10, "SV-1", "10", "SRV"), "PRICE", "1000"), "G18")];
    let e = refused(&mut k, &order_req(so(d(2026, 6, 1), "C-4", items())));
    assert!(matches!(e, Rejection::OneTimeData { .. }), "{e:?}");
    let o = order(&mut k, SalesOrder { one_time: Some(walk_in()), ..so(d(2026, 6, 1), "C-4", items()) });
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let c = inv.lines.iter().find(|l| l.role == LineRole::Customer).expect("customer line");
    assert_eq!((c.partner.as_deref(), c.local), (Some("C-4"), ledger_kernel::sample::dec("11800")));
    assert_eq!(c.ext.as_ref().and_then(|e| e.one_time.clone()), Some(walk_in()));
    assert_eq!(ledger_kernel::partners::one_time_of(&k.state, &customer_item(&inv)), Some(walk_in()));
    let e = refused(&mut k, &order_req(SalesOrder { one_time: Some(walk_in()), ..so(d(2026, 6, 1), "C-1", items()) }));
    assert!(matches!(e, Rejection::OneTimeData { reason: "not a one-time account", .. }), "{e:?}");
}
