//! materials: the invoice payment block on a project budget (MAT-160, project company of
//! `projects_common`) and the purchasing side of third-party sales items (MAT-161, SAL-106, sales
//! company of `sales_common`). Amounts in INR; every number is worked out in the comments.

mod projects_common;

use ledger_kernel::logistics::*;
use ledger_kernel::projects::*;
use ledger_kernel::sales::{BillingRelevance, ItemCategory as SalesCategory};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::matfx;
use projects_common::sdfx as sdc;
use rust_decimal::Decimal;
use LineRole as L;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

// ---------------------------------------------------------------- MAT-160

/// MAT-160: PM7 has a budget of 1,00,000. An order of 10 at 9,000 on PM7.2 is received (90,000
/// actual). The invoice of 1,20,000 puts 30,000 more on PM7.2 (1,20,000 > 1,00,000): refused by
/// availability control as before; with the payment block option it is posted, the vendor
/// item blocked `Budget`. A supplement of 30,000 lets the release proposal free it.
#[test]
fn materials_160_invoice_over_the_project_budget_is_blocked_for_payment() {
    let mut k = projects_common::kernel();
    projects_common::start(&mut k, "PM7", d(2026, 4, 1));
    projects_common::ok(&mut k, &projects_common::budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "100000")]));
    projects_common::ok(&mut k, &projects_common::po_wbs("PO-1", d(2026, 5, 2), "PM7.2", "10", "9000", false));
    projects_common::ok(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-1", 10, "10")]));
    let inv = matfx::iv(d(2026, 5, 12), vec![matfx::il("PO-1", 10, "10", "120000")]);
    let e = projects_common::projects_refusal(projects_common::refused(&mut k, &inv));
    assert!(matches!(e, ProjectsRejection::BudgetExceeded { .. }), "{e:?}");
    k.config.materials_options.budget_payment_block = true;
    let (i, msgs) = projects_common::ok_msgs(&mut k, &inv);
    matfx::same(&i, vec![row(L::GrIr, "270200", "90000"), row(L::AccountAssignment, "600500", "30000"), row(L::Vendor, "220900", "-120000")]);
    // The price variance (30,000 above the order price) blocks too, as before.
    assert_eq!(matfx::blocks(&i), vec![BlockReason::Price, BlockReason::Budget]);
    assert!(msgs.iter().any(|m| m.starts_with("MAT-160")), "{msgs:?}");
    let release = |k: &Kernel| ledger_kernel::materials_ext::assign::budget_release_proposals(&k.config, &k.state, d(2026, 5, 20), "AP");
    assert!(release(&k).is_empty());
    projects_common::ok(&mut k, &projects_common::budget(BudgetKind::Supplement, d(2026, 5, 20), &[("PM7", None, "30000")]));
    let props = release(&k);
    assert_eq!(props.len(), 1);
    projects_common::ok(&mut k, &props[0]);
    assert_eq!(k.state.blocks_of(&matfx::vitem(&i)), vec![BlockReason::Price]);
}

fn row(role: LineRole, acc: &str, local: &str) -> matfx::Row {
    (role, s(acc), dec(local))
}

// ---------------------------------------------------------------- MAT-161, SAL-106

fn third_party_kernel() -> Kernel {
    let mut k = sdc::kernel();
    for c in ["TAS3", "TAS4"] {
        k.config.sales.item_categories.insert(s(c), SalesCategory { billing: BillingRelevance::ThirdParty, ..SalesCategory::default() });
    }
    k.config.materials_options.third_party_by_receipt.insert(s("TAS4"));
    k
}

/// Order of machines at 70,000 for the third-party sales item: cost of sales 664900, the
/// receipt only statistical (not valued).
fn tp_order(po: &str, so: &Document, qty: &str) -> Request {
    let line = OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("664900")), cost_center: None, object: Some(format!("{}/10", so.number)) }),
        gr_non_valuated: true,
        ..matfx::ol(10, "", qty, "70000")
    };
    matfx::po_req(matfx::order(po, "V-1", "INR", d(2026, 6, 1), vec![line]))
}

fn supplied(k: &Kernel, so: &Document) -> Decimal {
    k.state.sales.orders[&so.number].items[&10].supplied
}

/// MAT-161, SAL-106 by invoice (TAS3): the supplier's (statistical) receipt of 2 records nothing;
/// its invoice of 2 for 1,40,000 (Dr cost of sales 664900 / Cr vendor) records 2 supplied on
/// the sales item, which is billed for 2 at 1,00,000.
#[test]
fn materials_161_third_party_order_supplied_by_the_vendor_invoice() {
    let mut k = third_party_kernel();
    let so = sdc::order(&mut k, sdc::so(d(2026, 6, 1), "C-1", vec![sdc::item(10, "FG-1", "3", "TAS3")]));
    sdc::ok(&mut k, &tp_order("PO-TP3", &so, "3"));
    sdc::ok(&mut k, &matfx::gr(d(2026, 6, 3), vec![matfx::rl("PO-TP3", 10, "2")]));
    assert_eq!(supplied(&k, &so), Decimal::ZERO);
    let i = sdc::ok(&mut k, &matfx::iv(d(2026, 6, 5), vec![matfx::il("PO-TP3", 10, "2", "140000")]));
    matfx::same(&i, vec![row(L::AccountAssignment, "664900", "140000"), row(L::Vendor, "220900", "-140000")]);
    assert_eq!(supplied(&k, &so), dec("2"));
    let b = sdc::bill(&mut k, "INV", d(2026, 6, 6), vec![sdc::of_order(&so)]);
    assert_eq!(sdc::by_account(&b), sdc::amounts(&[("180300", "200000"), ("860500", "-200000")]));
}

/// SAL-106 by receipt quantity (TAS4, `materials.third_party_by_receipt`): the receipt of 2
/// records 2 supplied and the sales item is billed for 2 before the supplier invoices; the
/// invoice records nothing more. The order is for 4 (one spare); a receipt beyond the 3 sold
/// is refused.
#[test]
fn sales_106_third_party_billed_by_the_receipt_quantity() {
    let mut k = third_party_kernel();
    let so = sdc::order(&mut k, sdc::so(d(2026, 6, 1), "C-1", vec![sdc::item(10, "FG-1", "3", "TAS4")]));
    sdc::ok(&mut k, &tp_order("PO-TP4", &so, "4"));
    sdc::ok(&mut k, &matfx::gr(d(2026, 6, 3), vec![matfx::rl("PO-TP4", 10, "2")]));
    assert_eq!(supplied(&k, &so), dec("2"));
    let b = sdc::bill(&mut k, "INV", d(2026, 6, 4), vec![sdc::of_order(&so)]);
    assert_eq!(sdc::by_account(&b), sdc::amounts(&[("180300", "200000"), ("860500", "-200000")]));
    sdc::ok(&mut k, &matfx::iv(d(2026, 6, 5), vec![matfx::il("PO-TP4", 10, "2", "140000")]));
    assert_eq!(supplied(&k, &so), dec("2"));
    let e = sdc::refused(&mut k, &matfx::gr(d(2026, 6, 6), vec![matfx::rl("PO-TP4", 10, "2")]));
    assert!(matches!(e, Rejection::OrderLineRule { .. }), "{e:?}");
    sdc::ok(&mut k, &matfx::gr(d(2026, 6, 6), vec![matfx::rl("PO-TP4", 10, "1")]));
    assert_eq!(supplied(&k, &so), dec("3"));
}
