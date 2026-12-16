//! Settlement documents (`commerce`): shipment costs and agency business on the sample company
//! (company currency INR, group currency USD; USD 1 = INR 83 from 1 April, 84 from 1 December,
//! 85 from 10 December). Every amount is worked out by hand in the test's comment, in document,
//! company and group currency.

use ledger_kernel::commerce::agency::*;
use ledger_kernel::commerce::freight::*;
use ledger_kernel::commerce::*;
use ledger_kernel::sample::{self, chart, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn kernel() -> Kernel {
    let mut c = sample::config();
    for no in ["186300", "272400", "273200", "866000", "866500", "888400"] {
        let a = chart::account(no).unwrap_or_else(|| panic!("{no} not in the chart"));
        c.accounts.insert(s(no), a);
    }
    c.commerce = Some(Box::new(CommerceConfig {
        freight: Some(FreightConfig {
            inbound_accrual: s("273200"),
            outbound_accrual: s("272400"),
            inbound_cost: Some(s("672400")),
            outbound_cost: Some(s("888400")),
        }),
        agency: Some(AgencyConfig { commission_income: s("866000"), del_credere_income: Some(s("866500")), commission_receivable: s("186300") }),
        profit: None,
    }));
    Kernel::new(c)
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before);
    e
}

fn com(r: CommerceRequest) -> Request {
    Request::Commerce(Box::new(r))
}

/// (account, document, company, group currency) of every line, in order.
fn rows(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn want(v: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    v.iter().map(|(a, x, y, z)| (s(a), dec(x), dec(y), dec(z))).collect()
}

fn invalid(e: Rejection) -> String {
    match e {
        Rejection::CommerceInvalid(t) => t,
        other => panic!("expected a settlement-document refusal, got {other:?}"),
    }
}

fn shipment(id: &str, date: Date, cur: &str, direction: Direction, items: Vec<ShipmentItem>) -> Request {
    com(CommerceRequest::Shipment(ShipmentCost { shipment: s(id), doc_type: s("JE"), date, currency: s(cur), carrier: s("V-1"), direction, items }))
}

fn to_account(reference: &str, amount: &str, account: Option<&str>) -> ShipmentItem {
    ShipmentItem {
        reference: s(reference),
        amount: dec(amount),
        target: FreightTarget::Account { account: account.map(s), cost_center: None, controlling: None },
    }
}

fn settle(id: &str, date: Date, amount: Option<&str>) -> Request {
    com(CommerceRequest::CarrierSettlement(CarrierSettlement {
        shipment: s(id),
        doc_type: s("JE"),
        date,
        amount: amount.map(dec),
        items: vec![],
        vendor_account: None,
        reference: Some(s("CARRIER-INV-1")),
    }))
}

/// Inbound freight in USD (SAL-089a, SAL-089c, MAT-015 by shipment). Ten M-100 received on 2 Nov
/// at INR 2,000 (stock 20,000). Shipment S-1 on 2 Nov, rate 83:
/// * item "GR PO-1" USD 100 on the material (10 of 10 in stock): stock 100 / 8,300 / 100;
/// * item "PO-2" USD 50 to the inbound default account 672400: 50 / 4,150 / 50;
/// * freight accrual 273200 credited per item.
///
/// Four M-100 are issued on 20 Nov (stock 6). The carrier bills USD 180 on 12 Dec (rate 85):
/// carrier 180 / 15,300 / 180, split 100 : 50 = 120 / 10,200 / 120 and 60 / 5,100 / 60.
/// * GR PO-1: accrual cleared 100 / 8,300 / 100; difference 20 / 1,900 / 20, of which 6 / 10
///   is still in stock: stock 12 / 1,140 / 12, price difference 8 / 760 / 8;
/// * PO-2: accrual cleared 50 / 4,150 / 50; difference 10 / 950 / 10 to 672400.
///
/// Checks: document 100 + 12 + 8 + 50 + 10 = 180; company 8,300 + 1,140 + 760 + 4,150 + 950 =
/// 15,300.
#[test]
fn sales_089a_089c_inbound_freight_accrued_at_receipt_and_settled_by_the_carrier() {
    let mut k = kernel();
    ok(&mut k, &sample::receipt(d(2026, 11, 2), "PO-1", "M-100", "P1", "10", "2000", "INR"));
    let items = vec![
        ShipmentItem {
            reference: s("GR PO-1"),
            amount: dec("100"),
            target: FreightTarget::Material { material: s("M-100"), plant: s("P1"), quantity: dec("10") },
        },
        to_account("PO-2", "50", None),
    ];
    let acc = ok(&mut k, &shipment("S-1", d(2026, 11, 2), "USD", Direction::Inbound, items.clone()));
    assert_eq!(
        rows(&acc),
        want(&[
            ("441400", "100", "8300", "100"),
            ("273200", "-100", "-8300", "-100"),
            ("672400", "50", "4150", "50"),
            ("273200", "-50", "-4150", "-50"),
        ])
    );
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("28300"));
    assert_eq!(open_accruals(&k.state).get("S-1").map(|x| (x.2, x.3)), Some((dec("150"), dec("12450"))));
    // One accrual per shipment.
    assert!(invalid(refused(&mut k, &shipment("S-1", d(2026, 11, 3), "USD", Direction::Inbound, items))).contains("already accrued"));
    // Four issued at the moving average 2,830: six left.
    ok(&mut k, &sample::issue(d(2026, 11, 20), "M-100", "P1", "4"));
    let inv = ok(&mut k, &settle("S-1", d(2026, 12, 12), Some("180")));
    assert_eq!(
        rows(&inv),
        want(&[
            ("273200", "100", "8300", "100"),
            ("441400", "12", "1140", "12"),
            ("333300", "8", "760", "8"),
            ("273200", "50", "4150", "50"),
            ("672400", "10", "950", "10"),
            ("220900", "-180", "-15300", "-180"),
        ])
    );
    assert_eq!(inv.lines.last().and_then(|l| l.partner.as_deref()), Some("V-1"));
    assert!(open_accruals(&k.state).is_empty());
    assert!(invalid(refused(&mut k, &settle("S-1", d(2026, 12, 12), Some("180")))).contains("already settled"));
    // The accrual stays while its settlement counts.
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 12, 12), &acc.number)), Rejection::ReversalBlocked { .. }));
}

/// Outbound freight in INR settled by evaluated receipt (SAL-089a, SAL-089b). Shipment S-2 on
/// 10 Nov (rate 83) of two deliveries: DL-1 3,000 to the outbound default 888400 (group 3,000 /
/// 83 = 36.14), DL-2 1,660 to 888400 (group 20.00); accrual 272400.
///
/// Self-billing on 2 Dec (rate 84): the carrier is credited the accrued 4,660 (group 4,660 / 84
/// = 55.48), split 3,000 : 1,660 = 35.72 and 19.76. The accrual is cleared at its own amounts;
/// the group-currency difference goes to the items' account: 35.72 - 36.14 = -0.42 and 19.76 -
/// 20.00 = -0.24.
#[test]
fn sales_089b_outbound_freight_by_evaluated_receipt() {
    let mut k = kernel();
    let acc = ok(
        &mut k,
        &shipment(
            "S-2",
            d(2026, 11, 10),
            "INR",
            Direction::Outbound,
            vec![to_account("DL-1", "3000", None), to_account("DL-2", "1660", Some("888400"))],
        ),
    );
    assert_eq!(
        rows(&acc),
        want(&[
            ("888400", "3000", "3000", "36.14"),
            ("272400", "-3000", "-3000", "-36.14"),
            ("888400", "1660", "1660", "20.00"),
            ("272400", "-1660", "-1660", "-20.00"),
        ])
    );
    // Outbound freight is not put on stock.
    let to_stock = ShipmentItem {
        reference: s("DL-3"),
        amount: dec("10"),
        target: FreightTarget::Material { material: s("M-100"), plant: s("P1"), quantity: dec("1") },
    };
    assert!(invalid(refused(&mut k, &shipment("S-3", d(2026, 11, 10), "INR", Direction::Outbound, vec![to_stock]))).contains("cost of the sale"));
    let ers = ok(&mut k, &settle("S-2", d(2026, 12, 2), None));
    assert_eq!(
        rows(&ers),
        want(&[
            ("272400", "3000", "3000", "36.14"),
            ("888400", "0", "0", "-0.42"),
            ("272400", "1660", "1660", "20.00"),
            ("888400", "0", "0", "-0.24"),
            ("220900", "-4660", "-4660", "-55.48"),
        ])
    );
    match ers.commerce.as_deref() {
        Some(CommerceRecord::CarrierSettlement(r)) => assert!(r.self_billing),
        other => panic!("{other:?}"),
    }
    // Reversing the settlement opens the accrual again; then the shipment may be reversed.
    ok(&mut k, &sample::reverse(d(2026, 12, 2), &ers.number));
    assert_eq!(open_accruals(&k.state).get("S-2").map(|x| x.2), Some(dec("4660")));
    ok(&mut k, &sample::reverse(d(2026, 12, 2), &acc.number));
    assert!(open_accruals(&k.state).is_empty());
}

#[allow(clippy::too_many_arguments)]
fn agency(id: &str, date: Date, cur: &str, mode: AgencyMode, volume: &str, pct: &str, dc: Option<&str>, handling: CommissionHandling) -> Request {
    com(CommerceRequest::AgencySettlement(AgencySettlement {
        settlement: s(id),
        doc_type: s("JE"),
        date,
        currency: s(cur),
        supplier: s("V-1"),
        supplier_account: None,
        customer: (mode == AgencyMode::CentralPayment).then(|| s("C-1")),
        customer_account: None,
        mode,
        volume: dec(volume),
        commission_pct: dec(pct),
        del_credere_pct: dc.map(dec),
        handling,
        reference: None,
    }))
}

/// Agency business (AGY-001 to AGY-004).
///
/// AG-1, 5 Nov, USD (rate 83), central payment with del credere, commission deducted: volume
/// 1,000, commission 5 % = 50, del credere 1 % = 10. Customer 1,000 / 83,000 / 1,000; supplier
/// owed 940 / 78,020 / 940; commission 50 / 4,150 / 50; del credere 10 / 830 / 10.
///
/// AG-2, 6 Nov, INR, central payment, commission listed: volume 50,000 (group 50,000 / 83 =
/// 602.41) to customer and supplier; commission 4 % = 2,000 (group 24.10) accrued on 186300.
///
/// AG-3, 20 Nov, INR, commission only: 3 % of 20,000 = 600 (group 7.23). AG-4, 5 Dec, INR,
/// commission only: 2 % of 10,000 = 200 (group 2.38).
///
/// Remuneration list RL-1 of 1 Dec through 30 Nov bills AG-2 and AG-3 to the supplier at their
/// own amounts: supplier 2,600 / 2,600 / 31.33 (24.10 + 7.23); AG-4 stays open.
#[test]
fn agy_001_to_004_agency_settlements_commission_del_credere_and_remuneration_list() {
    let mut k = kernel();
    let a1 = ok(&mut k, &agency("AG-1", d(2026, 11, 5), "USD", AgencyMode::CentralPayment, "1000", "5", Some("1"), CommissionHandling::Deducted));
    assert_eq!(
        rows(&a1),
        want(&[
            ("180300", "1000", "83000", "1000"),
            ("220900", "-940", "-78020", "-940"),
            ("866000", "-50", "-4150", "-50"),
            ("866500", "-10", "-830", "-10"),
        ])
    );
    assert_eq!(a1.lines.first().and_then(|l| l.partner.as_deref()), Some("C-1"));
    assert!(a1.lines.first().is_some_and(|l| l.open_item));
    let a2 = ok(&mut k, &agency("AG-2", d(2026, 11, 6), "INR", AgencyMode::CentralPayment, "50000", "4", None, CommissionHandling::Listed));
    assert_eq!(
        rows(&a2),
        want(&[
            ("180300", "50000", "50000", "602.41"),
            ("220900", "-50000", "-50000", "-602.41"),
            ("186300", "2000", "2000", "24.10"),
            ("866000", "-2000", "-2000", "-24.10"),
        ])
    );
    let a3 = ok(&mut k, &agency("AG-3", d(2026, 11, 20), "INR", AgencyMode::CommissionOnly, "20000", "3", None, CommissionHandling::Listed));
    assert_eq!(rows(&a3), want(&[("186300", "600", "600", "7.23"), ("866000", "-600", "-600", "-7.23")]));
    ok(&mut k, &agency("AG-4", d(2026, 12, 5), "INR", AgencyMode::CommissionOnly, "10000", "2", None, CommissionHandling::Listed));
    // Del credere needs central payment; a number is settled once.
    assert!(invalid(refused(
        &mut k,
        &agency("AG-5", d(2026, 11, 20), "INR", AgencyMode::CommissionOnly, "100", "1", Some("1"), CommissionHandling::Listed)
    ))
    .contains("central payment"));
    assert!(invalid(refused(
        &mut k,
        &agency("AG-1", d(2026, 11, 20), "INR", AgencyMode::CommissionOnly, "100", "1", None, CommissionHandling::Listed)
    ))
    .contains("already posted"));
    let list = com(CommerceRequest::RemunerationList(RemunerationList {
        list: s("RL-1"),
        doc_type: s("JE"),
        date: d(2026, 12, 1),
        supplier: s("V-1"),
        currency: s("INR"),
        through: d(2026, 11, 30),
        supplier_account: None,
    }));
    let rl = ok(&mut k, &list);
    assert_eq!(rows(&rl), want(&[("220900", "2600", "2600", "31.33"), ("186300", "-2000", "-2000", "-24.10"), ("186300", "-600", "-600", "-7.23")]));
    let open = open_commissions(&k.state, "V-1", "INR", d(2026, 12, 31));
    assert_eq!(open.into_iter().map(|(id, (_, x))| (id, x)).collect::<Vec<_>>(), vec![(s("AG-4"), dec("200"))]);
    // Posting list of November: three settlements, two billed by RL-1.
    let pl = posting_list(&k.state, d(2026, 11, 1), d(2026, 11, 30));
    assert_eq!(
        pl.iter().map(|r| (r.settlement.as_str(), r.commission, r.del_credere, r.list.as_deref())).collect::<Vec<_>>(),
        vec![("AG-1", dec("50"), dec("10"), None), ("AG-2", dec("2000"), dec("0"), Some("RL-1")), ("AG-3", dec("600"), dec("0"), Some("RL-1"))]
    );
    // A billed settlement is reversed only after its list.
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 12, 1), &a2.number)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &sample::reverse(d(2026, 12, 1), &rl.number));
    ok(&mut k, &sample::reverse(d(2026, 12, 1), &a2.number));
    assert_eq!(open_commissions(&k.state, "V-1", "INR", d(2026, 11, 30)).len(), 1);
}

/// Off unless configured: a company without the setting refuses the requests.
#[test]
fn commerce_off_unless_configured() {
    let mut k = Kernel::new(sample::config());
    let r = shipment("S-9", d(2026, 11, 2), "INR", Direction::Inbound, vec![to_account("X", "10", Some("672400"))]);
    assert!(invalid(refused(&mut k, &r)).contains("not configured"));
}
