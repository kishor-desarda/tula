//! Customer deductions against a rebate agreement (the payables and receivables spec APAR-192): a trade
//! deduction accepted against the agreement consumes its accrual and counts as paid to the
//! customer, so the final settlement neither pays nor expenses it again.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::deductions::{
    ApplyPayment, Charge, DeductionCategory, DeductionLine, DeductionReason, DeductionRequest, DeductionSettings, Outcome, ResolveDeduction,
};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sales::rebates::{RebateSettlement, SettlementKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Rebate agreement R1 for C-1: 2 % accrued with every invoice, 2 % at settlement. Invoice of
/// 10,00,000 (1 June) accrues 20,000 (Dr 881200 · Cr 272000). The customer pays 9,85,000 on 1
/// July and deducts 15,000 for the rebate (deduction RB-1, reason PRO). Accepted against R1
/// (5 July): the accrual covers it: Cr C-1 15,000 · Dr 272000 15,000 (no expense). Final
/// settlement (31 March): 2 % of 10,00,000 = 20,000, of which 15,000 counts as paid: pays 5,000
/// and takes back the remaining accrual 5,000 (Dr 272000 5,000 · Cr C-1 5,000), no expense.
/// The rebate expense stays 20,000 and the accrual ends at zero.
#[test]
fn apar_192_rebate_deduction_consumes_the_accrual_and_counts_as_paid() {
    let mut c = cfg();
    c.sales.rebates.insert(
        s("R1"),
        RebateAgreement {
            customer: s("C-1"),
            material: None,
            valid_from: d(2026, 4, 1),
            valid_to: d(2027, 3, 31),
            accrual_pct: dec("2"),
            scales: vec![(Decimal::ZERO, dec("2"))],
            account_key: s("rebate"),
        },
    );
    c.difference_reasons.insert(s("PRO"), DifferenceReason { text: s("Trade deduction"), account: None, disputed: false });
    let mut set = DeductionSettings::default();
    set.reasons.insert(s("PRO"), DeductionReason { category: DeductionCategory::Promotion, ..Default::default() });
    c.apar.deductions = Some(set);
    let mut k = Kernel::new(c);

    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    assert_eq!(bal(&k, "272000"), dec("-20000"));

    let mut clearing = match pay("C-1", d(2026, 7, 1), vec![customer_item(&inv)], "985000") {
        Request::Clearing(x) => x,
        _ => unreachable!(),
    };
    clearing.mode = ClearingMode::Residual;
    let line = DeductionLine { id: Some(s("RB-1")), reason: s("PRO"), amount: dec("15000"), ..Default::default() };
    let apply = ApplyPayment { clearing, deductions: vec![line], user: s("CASH") };
    let p = ok(&mut k, &Request::Items(ItemRequest::Deduction(DeductionRequest::Apply(Box::new(apply)))));
    assert_eq!(by_account(&p), amounts(&[("111400", "985000"), ("180300", "-985000")]));

    let resolve = ResolveDeduction {
        deduction: s("RB-1"),
        date: d(2026, 7, 5),
        doc_type: s("AJ"),
        outcome: Outcome::Accept { charge: Charge::Rebate(s("R1")) },
        user: s("CLERK"),
        text: String::new(),
    };
    let acc = ok(&mut k, &Request::Items(ItemRequest::Deduction(DeductionRequest::Resolve(resolve))));
    assert_eq!(rows(&acc), vec![(s("180300"), Some(s("C-1")), dec("-15000")), (s("272000"), None, dec("15000"))]);
    assert_eq!(bal(&k, "272000"), dec("-5000"));

    let fin = ok(&mut k, &sales(SalesRequest::Rebate(RebateSettlement { agreement: s("R1"), date: d(2027, 3, 31), kind: SettlementKind::Final })));
    assert_eq!(rows(&fin), vec![(s("272000"), None, dec("5000")), (s("180300"), Some(s("C-1")), dec("-5000"))]);
    assert_eq!(bal(&k, "272000"), Decimal::ZERO);
    assert_eq!(bal(&k, "881200"), dec("20000"));
}
