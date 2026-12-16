//! materials, package 7: transfers (the materials spec MAT-051, 053, 055, 056, 059, 060, 095,
//! 096). The audit runs after every step: buckets add up and stock accounts equal the
//! valuation records.

mod materials_common;
use ledger_kernel::inventory_state::SplitValuation;
use ledger_kernel::logistics::*;
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::IN_TRANSFER;
use ledger_kernel::stock_transfer::*;
use ledger_kernel::valuation;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn two_step(step: TransferStep, date: Date, mat: &str, qty: &str, f: impl FnOnce(&mut TwoStepTransfer)) -> Request {
    let mut t = TwoStepTransfer {
        step,
        date,
        material: s(mat),
        plant: s("P1"),
        quantity: dec(qty),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        to_plant: None,
        to_storage_location: None,
        to_stock_type: StockType::Unrestricted,
    };
    f(&mut t);
    Request::Logistics(LogisticsRequest::TwoStep(Box::new(t)))
}

fn key(mat: &str, plant: &str, sloc: &str) -> StockKey {
    StockKey::new(mat, plant, sloc, StockType::Unrestricted)
}

fn in_transfer(mat: &str, plant: &str, sloc: &str, from: &str) -> StockKey {
    StockKey { special: s(IN_TRANSFER), owner: s(from), ..key(mat, plant, sloc) }
}

fn qty(k: &Kernel, b: &StockKey) -> rust_decimal::Decimal {
    k.state.logistics.bucket(&k.state, b)
}

fn issue(date: Date, mat: &str, plant: &str, q: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GI_CC"),
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(q),
        value: None,
        cost_center: Some(s("CC-200")),
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn entry(date: Date, mat: &str, plant: &str, q: &str, value: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(q),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn mat_transfer(date: Date, mat: &str, plant: &str, q: &str, to_mat: Option<&str>, to_plant: Option<&str>) -> Request {
    Request::Logistics(LogisticsRequest::MaterialTransfer(Box::new(MaterialTransfer {
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(q),
        to_material: to_mat.map(s),
        to_plant: to_plant.map(s),
        storage_location: None,
        stock_type: StockType::Unrestricted,
    })))
}

fn transport_issue(date: Date, item: u32, q: &str, one_step: bool) -> Request {
    Request::Logistics(LogisticsRequest::TransportIssue(Box::new(TransportIssue {
        date,
        po: s("PO-900"),
        item,
        quantity: dec(q),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        one_step,
    })))
}

fn transport_line(item: u32, mat: &str, q: &str, freight: Option<&str>) -> OrderLine {
    with_line(ol(item, mat, q, "0"), |l| {
        l.category = ItemCategory::StockTransport;
        l.plant = s("P2");
        l.supplying_plant = Some(s("P1"));
        if let Some(f) = freight {
            l.conditions = vec![DeliveryCost {
                condition: s("FRT"),
                basis: CostBasis::Fixed,
                rate: dec(f),
                vendor: Some(s("V-9")),
                currency: None,
                tax_code: None,
                ..DeliveryCost::default()
            }];
        }
    })
}

#[test]
fn materials_051_two_step_between_plants() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "30", "36000");
    // Removal of 10 from P1: the value (10 x 1,200) moves to P2 at once; the quantity waits
    // in P2's stock in transfer and cannot be used there yet.
    let r = ok(&mut k, &two_step(TransferStep::Removal, nov(2), "M-100", "10", |t| t.to_plant = Some(s("P2"))));
    same(&r, vec![row(L::Stock, "441400", "-12000"), row(L::Stock, "441400", "12000")]);
    assert_eq!((stock(&k, "M-100", "P1"), stock(&k, "M-100", "P2")), ((dec("20"), dec("24000")), (dec("10"), dec("12000"))));
    assert_eq!(qty(&k, &in_transfer("M-100", "P2", "", "P1")), dec("10"));
    assert_eq!(qty(&k, &key("M-100", "P2", "")), dec("0"));
    assert!(matches!(no(&mut k, &issue(nov(3), "M-100", "P2", "1")), Rejection::InsufficientStock { .. }));
    // Placement: quantity from stock in transfer into unrestricted stock, no posting.
    let p = ok(&mut k, &two_step(TransferStep::Placement, nov(3), "M-100", "10", |t| t.to_plant = Some(s("P2"))));
    assert!(p.lines.is_empty());
    assert_eq!(qty(&k, &in_transfer("M-100", "P2", "", "P1")), dec("0"));
    assert_eq!(qty(&k, &key("M-100", "P2", "")), dec("10"));
    // Nothing left in transfer to place.
    assert!(matches!(
        no(&mut k, &two_step(TransferStep::Placement, nov(3), "M-100", "1", |t| t.to_plant = Some(s("P2")))),
        Rejection::InsufficientStock { .. }
    ));
    ok(&mut k, &issue(nov(4), "M-100", "P2", "1"));
    // A removal reversed: value and quantity go back to P1.
    let r2 = ok(&mut k, &two_step(TransferStep::Removal, nov(5), "M-100", "5", |t| t.to_plant = Some(s("P2"))));
    ok(&mut k, &reverse(nov(5), &r2));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("20"), dec("24000")));
    assert_eq!(qty(&k, &in_transfer("M-100", "P2", "", "P1")), dec("0"));
}

#[test]
fn materials_053_two_step_between_storage_locations() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "30", "36000");
    let r = ok(&mut k, &two_step(TransferStep::Removal, nov(2), "M-100", "4", |t| t.to_storage_location = Some(s("L2"))));
    assert!(r.lines.is_empty());
    assert_eq!(qty(&k, &key("M-100", "P1", "")), dec("26"));
    assert_eq!(qty(&k, &in_transfer("M-100", "P1", "L2", "")), dec("4"));
    assert_eq!(qty(&k, &key("M-100", "P1", "L2")), dec("0"));
    ok(&mut k, &two_step(TransferStep::Placement, nov(3), "M-100", "4", |t| t.to_storage_location = Some(s("L2"))));
    assert_eq!(qty(&k, &key("M-100", "P1", "L2")), dec("4"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("30"), dec("36000")));
    // Same location: nothing to transfer.
    assert_eq!(no(&mut k, &two_step(TransferStep::Removal, nov(3), "M-100", "1", |_| {})), Rejection::NothingToChange);
}

#[test]
fn materials_059_060_stock_transport_order_two_step_with_freight() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "30", "36000");
    // Transport order P1 -> P2 for 10 plates, freight 500 by the carrier V-9.
    ok(&mut k, &po("PO-900", nov(1), vec![transport_line(10, "M-100", "10", Some("500"))]));
    // Nothing issued yet: nothing to receive.
    assert!(matches!(no(&mut k, &gr(nov(2), vec![rl("PO-900", 10, "1")])), Rejection::InsufficientStock { .. }));
    // Issue 6: P1's value (6 x 1,200 = 7,200) moves to P2; the quantity is in transit.
    let i1 = ok(&mut k, &transport_issue(nov(2), 10, "6", false));
    same(&i1, vec![row(L::Stock, "441400", "-7200"), row(L::Stock, "441400", "7200")]);
    assert_eq!(i1.lines[0].po.as_deref(), Some("PO-900/10"));
    let transit = StockKey { special: s("in_transit"), owner: s("PO-900/10"), ..key("M-100", "P2", "") };
    assert_eq!(qty(&k, &transit), dec("6"));
    assert_eq!(qty(&k, &key("M-100", "P2", "")), dec("0"));
    assert_eq!(
        no(&mut k, &transport_issue(nov(2), 10, "5", false)),
        Rejection::OrderLineRule { key: s("PO-900/10"), reason: "issue beyond the ordered quantity" }
    );
    ok(&mut k, &transport_issue(nov(2), 10, "4", false));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("10"), dec("12000")));
    // Receipt of 6: out of transit; freight 500 x 6/10 = 300 accrued and added to P2's stock
    // (all 10 on hand cover it).
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-900", 10, "6")]));
    same(&g, vec![row(L::Stock, "441400", "300"), row(L::DeliveryCost, "273200", "-300")]);
    assert_eq!(qty(&k, &transit), dec("4"));
    assert_eq!(qty(&k, &key("M-100", "P2", "")), dec("6"));
    assert_eq!(line_status(&k, "PO-900/10").received, dec("6"));
    ok(&mut k, &gr(nov(3), vec![rl("PO-900", 10, "4")]));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("10"), dec("12500")));
    // A transport receipt is corrected by reversing it, not by a return.
    assert_eq!(
        no(&mut k, &gr(nov(3), vec![rl_with(rl("PO-900", 10, "1"), |l| l.action = ReceiptAction::Return)])),
        Rejection::OrderLineRule { key: s("PO-900/10"), reason: "a transport order receipt is corrected by reversing its document" }
    );
    // The carrier bills the freight as planned.
    let f = ok(&mut k, &iv_req(invoice(nov(4), "V-9", "INR", vec![il_with(il("PO-900", 10, "10", "500"), |l| l.condition = Some(s("FRT")))])));
    same(&f, vec![row(L::DeliveryCost, "273200", "500"), row(L::Vendor, "220900", "-500")]);
    assert_eq!(bal(&k, "273200"), dec("0"));
}

#[test]
fn materials_059_stock_transport_one_step_into_a_standard_price_plant() {
    let mut k = kernel();
    // 200 shafts at standard 10 in P1, P1's standard raised to 11 (2,200).
    initial(&mut k, nov(1), "M-400", "200", "2000");
    ok(&mut k, &Request::PriceChange(PriceChange { date: nov(1), material: s("M-400"), plant: s("P1"), price: dec("11") }));
    ok(&mut k, &po("PO-900", nov(1), vec![transport_line(10, "M-400", "20", None), transport_line(20, "M-400", "5", Some("50"))]));
    // One step: P1 -220, P2 at its standard 10 (+200), difference 20 to price differences;
    // received at once.
    let i = ok(&mut k, &transport_issue(nov(2), 10, "20", true));
    same(&i, vec![row(L::Stock, "441400", "-220"), row(L::Stock, "441400", "200"), row(L::PriceDifference, "333300", "20")]);
    assert_eq!(qty(&k, &key("M-400", "P2", "")), dec("20"));
    assert_eq!(line_status(&k, "PO-900/10").received, dec("20"));
    assert_eq!(
        no(&mut k, &transport_issue(nov(2), 10, "1", true)),
        Rejection::OrderLineRule { key: s("PO-900/10"), reason: "issue beyond the ordered quantity" }
    );
    // A line with freight is received in two steps; there the freight goes to price
    // differences (standard price).
    assert_eq!(
        no(&mut k, &transport_issue(nov(2), 20, "5", true)),
        Rejection::StockRule { key: s("PO-900/20"), reason: "a line with delivery costs is received in two steps" }
    );
    ok(&mut k, &transport_issue(nov(2), 20, "5", false));
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-900", 20, "5")]));
    same(&g, vec![row(L::PriceDifference, "333300", "50"), row(L::DeliveryCost, "273200", "-50")]);
    // A transport line needs another supplying plant.
    let bad = with_line(transport_line(10, "M-400", "1", None), |l| l.supplying_plant = Some(s("P2")));
    assert_eq!(
        no(&mut k, &po("PO-901", nov(1), vec![bad])),
        Rejection::OrderLineRule { key: s("PO-901/10"), reason: "a stock transport line is a stock line with another supplying plant" }
    );
}

#[test]
fn materials_055_material_to_material() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "30", "36000");
    // 5 plates regraded to M-300 (moving price, class 7900): value 6,000 moves to its account.
    let t = ok(&mut k, &mat_transfer(nov(2), "M-100", "P1", "5", Some("M-300"), None));
    same(&t, vec![row(L::Stock, "441400", "-6000"), row(L::Stock, "840300", "6000")]);
    assert_eq!(stock(&k, "M-300", "P1"), (dec("5"), dec("6000")));
    // 5 to M-400 (standard 10): 50 into stock, 5,950 to price differences.
    let u = ok(&mut k, &mat_transfer(nov(2), "M-100", "P1", "5", Some("M-400"), None));
    same(&u, vec![row(L::Stock, "441400", "-6000"), row(L::Stock, "441400", "50"), row(L::PriceDifference, "333300", "5950")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("20"), dec("24000")));
    assert_eq!(no(&mut k, &mat_transfer(nov(2), "M-100", "P1", "1", None, None)), Rejection::NothingToChange);
    assert!(matches!(no(&mut k, &mat_transfer(nov(2), "M-100", "P1", "21", Some("M-300"), None)), Rejection::InsufficientStock { .. }));
    assert_eq!(
        no(&mut k, &mat_transfer(nov(2), "M-100", "P1", "1", Some("M-300"), Some("P2"))),
        Rejection::StockRule { key: s("P2"), reason: "a material-to-material transfer stays in the plant" }
    );
}

fn split_kernel() -> Kernel {
    let mut c = cfg();
    c.inventory
        .split
        .insert(s("M-100"), SplitValuation { types: [(s("DOM"), None), (s("IMP"), Some(s("SEMI")))].into_iter().collect(), batch: false });
    c.inventory.split.insert(s("M-200"), SplitValuation { types: Default::default(), batch: true });
    Kernel::new(c)
}

#[test]
fn materials_056_095_split_valuation() {
    let mut k = split_kernel();
    // Domestic and imported plates, each its own record; imported on its own class (7900).
    let d = ok(&mut k, &entry(nov(1), "M-100", "P1#DOM", "10", "10000"));
    assert_eq!(d.lines.iter().find(|l| l.role == L::Stock).map(|l| l.account.as_str()), Some("441400"));
    let i = ok(&mut k, &entry(nov(1), "M-100", "P1#IMP", "5", "7000"));
    assert_eq!(i.lines.iter().find(|l| l.role == L::Stock).map(|l| l.account.as_str()), Some("840300"));
    // The material moves only with a known valuation type.
    assert_eq!(
        no(&mut k, &entry(nov(1), "M-100", "P1", "1", "1000")),
        Rejection::StockRule { key: s("P1"), reason: "a split-valued material needs its valuation type" }
    );
    assert_eq!(
        no(&mut k, &entry(nov(1), "M-100", "P1#XYZ", "1", "1000")),
        Rejection::StockRule { key: s("P1#XYZ"), reason: "unknown valuation type" }
    );
    assert_eq!(
        no(&mut k, &entry(nov(1), "M-300", "P1#DOM", "1", "1000")),
        Rejection::StockRule { key: s("P1#DOM"), reason: "the material is not split-valued" }
    );
    // Issue of 2 imported at their own price 1,400.
    let g = ok(&mut k, &issue(nov(2), "M-100", "P1#IMP", "2"));
    same(&g, vec![row(L::Offsetting, "510900", "2800"), row(L::Stock, "840300", "-2800")]);
    // Summary over the types: 13 pieces, 14,200.
    let sum = valuation::summary(&k.state, "M-100", "P1");
    assert_eq!((sum.quantity, sum.local), (dec("13"), dec("14200")));
    // MAT-056: 4 domestic to imported at the domestic value (moving price): accounts by type.
    let t = ok(&mut k, &mat_transfer(nov(3), "M-100", "P1#DOM", "4", None, Some("P1#IMP")));
    same(&t, vec![row(L::Stock, "441400", "-4000"), row(L::Stock, "840300", "4000")]);
    assert_eq!(stock(&k, "M-100", "P1#IMP"), (dec("7"), dec("8200")));
    // A purchase order line names the type; receipt and invoice hit the type's stock.
    ok(&mut k, &po("PO-910", nov(3), vec![with_line(ol(10, "M-100", "2", "1500"), |l| l.plant = s("P1#IMP"))]));
    let r = ok(&mut k, &gr(nov(4), vec![rl("PO-910", 10, "2")]));
    same(&r, vec![row(L::Stock, "840300", "3000"), row(L::GrIr, "270200", "-3000")]);
    let v = ok(&mut k, &iv(nov(5), vec![il("PO-910", 10, "2", "3100")]));
    same(&v, vec![row(L::GrIr, "270200", "3000"), row(L::Stock, "840300", "100"), row(L::Vendor, "220900", "-3100")]);
    assert_eq!(stock(&k, "M-100", "P1#IMP"), (dec("9"), dec("11300")));
}

#[test]
fn materials_096_batch_valuation() {
    let mut k = split_kernel();
    // Every batch its own price: B1 3 @ 100, B2 2 @ 130.
    ok(&mut k, &entry(nov(1), "M-200", "P1#B1", "3", "300"));
    ok(&mut k, &entry(nov(1), "M-200", "P1#B2", "2", "260"));
    let g = ok(&mut k, &issue(nov(2), "M-200", "P1#B2", "1"));
    same(&g, vec![row(L::Offsetting, "510900", "130"), row(L::Stock, "441400", "-130")]);
    let t = ok(&mut k, &mat_transfer(nov(2), "M-200", "P1#B1", "1", None, Some("P1#B2")));
    same(&t, vec![row(L::Stock, "441400", "-100"), row(L::Stock, "441400", "100")]);
    assert_eq!(stock(&k, "M-200", "P1#B2"), (dec("2"), dec("230")));
    assert_eq!(
        no(&mut k, &entry(nov(2), "M-200", "P1", "1", "100")),
        Rejection::StockRule { key: s("P1"), reason: "a split-valued material needs its valuation type" }
    );
}
