//! materials, package 4: planned delivery costs and landed cost (the materials spec MAT-015,
//! 121, 122, 123). Freight and customs are order conditions with their own clearing accounts
//! (273200, 273400) and their own vendors.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn cost(condition: &str, basis: CostBasis, rate: &str, vendor: Option<&str>) -> DeliveryCost {
    DeliveryCost { condition: s(condition), basis, rate: dec(rate), vendor: vendor.map(s), currency: None, tax_code: None, ..DeliveryCost::default() }
}

/// 100 plates at 1,250 = 1,25,000; freight 5 % to carrier V-9, customs 10 % to V-CUS.
fn landed(k: &mut Kernel) {
    let l = with_line(ol(10, "M-100", "100", "1250"), |l| {
        l.conditions = vec![cost("FRT", CostBasis::Percent, "5", Some("V-9")), cost("CUS", CostBasis::Percent, "10", Some("V-CUS"))];
    });
    ok(k, &po("PO-800", nov(1), vec![l]));
}

fn cost_line(po: &str, q: &str, amount: &str, condition: &str) -> ledger_kernel::po_invoice::InvoiceLine {
    il_with(il(po, 10, q, amount), |l| l.condition = Some(s(condition)))
}

#[test]
fn materials_015_121_122_worked_example() {
    let mut k = kernel();
    landed(&mut k);
    // Receipt: stock at landed cost; goods, freight and customs each on their own clearing.
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-800", 10, "100")]));
    same(
        &g,
        vec![
            row(L::Stock, "441400", "143750"),
            row(L::GrIr, "270200", "-125000"),
            row(L::DeliveryCost, "273200", "-6250"),
            row(L::DeliveryCost, "273400", "-12500"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("143750")));
    // The carrier bills 6,500 for the freight: 250 more, all goods still on hand.
    let f = ok(&mut k, &iv_req(invoice(nov(3), "V-9", "INR", vec![cost_line("PO-800", "100", "6500", "FRT")])));
    same(&f, vec![row(L::DeliveryCost, "273200", "6250"), row(L::Stock, "441400", "250"), row(L::Vendor, "220900", "-6500")]);
    assert_eq!(vendor_line(&f).partner.as_deref(), Some("V-9"));
    // Customs (import duty to the authority) exactly as planned.
    let c = ok(&mut k, &iv_req(invoice(nov(3), "V-CUS", "INR", vec![cost_line("PO-800", "100", "12500", "CUS")])));
    same(&c, vec![row(L::DeliveryCost, "273400", "12500"), row(L::Vendor, "220900", "-12500")]);
    // The goods from the supplier.
    let i = ok(&mut k, &iv(nov(4), vec![il("PO-800", 10, "100", "125000")]));
    same(&i, vec![row(L::GrIr, "270200", "125000"), row(L::Vendor, "220900", "-125000")]);
    for acc in ["270200", "273200", "273400"] {
        assert_eq!(bal(&k, acc), dec("0"), "{acc}");
    }
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("144000")));
    // The supplier cannot bill the carrier's freight.
    assert_eq!(
        k.execute(&iv(nov(4), vec![cost_line("PO-800", "1", "1", "FRT")])).err(),
        Some(Rejection::OrderLineRule { key: s("PO-800/10"), reason: "the delivery cost is billed by another vendor" })
    );
}

#[test]
fn materials_015_return_takes_the_costs_back() {
    let mut k = kernel();
    landed(&mut k);
    ok(&mut k, &gr(nov(2), vec![rl("PO-800", 10, "100")]));
    // 10 plates back: goods 12,500, freight 625, customs 1,250 = 14,375 out of stock.
    let r = ok(&mut k, &gr(nov(3), vec![rl_with(rl("PO-800", 10, "10"), |l| l.action = ReceiptAction::Return)]));
    same(
        &r,
        vec![
            row(L::GrIr, "270200", "12500"),
            row(L::DeliveryCost, "273200", "625"),
            row(L::DeliveryCost, "273400", "1250"),
            row(L::Stock, "441400", "-14375"),
        ],
    );
    assert_eq!(bal(&k, "273200"), dec("-5625"));
    // The carrier now bills 90 plates' freight: 5,625 as accrued.
    let f = ok(&mut k, &iv_req(invoice(nov(4), "V-9", "INR", vec![cost_line("PO-800", "90", "5625", "FRT")])));
    same(&f, vec![row(L::DeliveryCost, "273200", "5625"), row(L::Vendor, "220900", "-5625")]);
    assert_eq!(bal(&k, "273200"), dec("0"));
}

#[test]
fn materials_015_fixed_and_per_unit_conditions() {
    // Fixed 1,000 freight for the order of 10, per-unit customs 20 per plate (own vendor).
    let mut k = kernel();
    let l = with_line(ol(10, "M-100", "10", "1000"), |l| {
        l.conditions = vec![cost("FRT", CostBasis::Fixed, "1000", None), cost("CUS", CostBasis::PerUnit, "20", None)]
    });
    ok(&mut k, &po("PO-801", nov(1), vec![l]));
    // 4 received: freight 400, customs 80.
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-801", 10, "4")]));
    same(
        &g,
        vec![
            row(L::Stock, "441400", "4480"),
            row(L::GrIr, "270200", "-4000"),
            row(L::DeliveryCost, "273200", "-400"),
            row(L::DeliveryCost, "273400", "-80"),
        ],
    );
    // The supplier bills goods and both costs on one invoice; freight 380 (20 less).
    let i =
        ok(&mut k, &iv(nov(3), vec![il("PO-801", 10, "4", "4000"), cost_line("PO-801", "4", "380", "FRT"), cost_line("PO-801", "4", "80", "CUS")]));
    same(
        &i,
        vec![
            row(L::GrIr, "270200", "4000"),
            row(L::DeliveryCost, "273200", "400"),
            row(L::Stock, "441400", "-20"),
            row(L::DeliveryCost, "273400", "80"),
            row(L::Vendor, "220900", "-4460"),
        ],
    );
    // An unknown condition is refused.
    assert_eq!(k.execute(&iv(nov(3), vec![cost_line("PO-801", "1", "1", "INS")])).err(), Some(Rejection::UnknownCondition(s("INS"))));
}

#[test]
fn materials_121_freight_billed_after_part_was_consumed() {
    // 100 received, 60 issued; freight billed 6,500 instead of 6,250: 40 % of 250 to stock.
    let mut k = kernel();
    landed(&mut k);
    ok(&mut k, &gr(nov(2), vec![rl("PO-800", 10, "100")]));
    ok(&mut k, &sm_with("GI_CC", nov(2), "M-100", "60", |m| m.cost_center = Some(s("CC-100"))));
    let f = ok(&mut k, &iv_req(invoice(nov(3), "V-9", "INR", vec![cost_line("PO-800", "100", "6500", "FRT")])));
    same(
        &f,
        vec![
            row(L::DeliveryCost, "273200", "6250"),
            row(L::Stock, "441400", "100"),
            row(L::PriceDifference, "333300", "150"),
            row(L::Vendor, "220900", "-6500"),
        ],
    );
}

#[test]
fn materials_123_delivery_cost_variance_tolerance() {
    // Freight may be at most 100 above the accrual.
    let mut c = cfg();
    c.tolerances.push(Tolerance {
        key: ToleranceKey::DeliveryCostVariance,
        lower_abs: None,
        upper_abs: Some(dec("100")),
        lower_pct: None,
        upper_pct: None,
    });
    let mut k = Kernel::new(c);
    landed(&mut k);
    ok(&mut k, &gr(nov(2), vec![rl("PO-800", 10, "100")]));
    let f = ok(&mut k, &iv_req(invoice(nov(3), "V-9", "INR", vec![cost_line("PO-800", "100", "6500", "FRT")])));
    assert_eq!(blocks(&f), vec![BlockReason::Price]);
    let c = ok(&mut k, &iv_req(invoice(nov(3), "V-CUS", "INR", vec![cost_line("PO-800", "100", "12550", "CUS")])));
    assert!(blocks(&c).is_empty());
}
