//! Inter-company sales and internal billing (the sales spec WP8), stock moved between
//! companies (the materials spec MAT-052, MAT-061) and inter-company asset transfer
//! (the assets and controlling spec AST-065, AST-066).

mod group_common;

use group_common::*;
use ledger_kernel::group::report::ReconStatus;
use ledger_kernel::group::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn item(qty: &str, amount: &str) -> IcItem {
    IcItem { material: Some(s("M-100")), plant: Some(s("PL02")), quantity: dec(qty), amount: dec(amount), cost_account: None }
}

fn billing(items: Vec<IcItem>) -> IcBilling {
    IcBilling {
        date: NOV10,
        seller: s("PM02"),
        buyer: s("PM01"),
        currency: s("INR"),
        items,
        goods_issue: true,
        credit_memo: false,
        return_goods: false,
        reference: Some(s("ICB-1")),
        text: s("Inter-company sale"),
    }
}

/// PM02 holds 10 pieces of M-100 worth 6,00,000 in plant PL02.
fn with_stock() -> Group {
    let mut g = group();
    initial_stock(&mut g, "PM02", "PL02", "10", "600000");
    g
}

#[test]
fn sales_108_to_111_inter_company_sale_with_delivery_from_the_other_company() {
    let mut g = with_stock();
    // PM01 sells to an outside customer for 10,00,000 (its own billing, SAL-109).
    ok(&mut g, |g| g.execute("PM01", &jr("JE", NOV10, vec![jl("180300", Some("C-1"), "1000000"), jl("860500", None, "-1000000")])));
    // PM02 delivers from its plant and bills PM01 at the transfer price 8,00,000.
    let docs = ok(&mut g, |g| g.ic_billing(&billing(vec![item("10", "800000")])));
    assert_eq!(docs.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), vec!["PM02", "PM02", "PM01"]);
    let (gi, inv, vinv) = (doc_of(&docs, "PM02", 0), doc_of(&docs, "PM02", 1), doc_of(&docs, "PM01", 0));
    // SAL-108: goods issue and cost of sales in the supplying company (no trading partner:
    // the cost is the group's own).
    assert_eq!(lines(gi), vec![row("510900", None, None, "600000.00"), row("441400", None, None, "-600000.00")]);
    assert_eq!(stock(&g, "PM02", "M-100", "PL02").quantity, dec("0"));
    // SAL-110: Dr PM01 as customer / Cr inter-company revenue, partner PM01.
    assert_eq!(lines(inv), vec![row("180300", Some("C-PM01"), Some("PM01"), "800000.00"), row("976000", None, Some("PM01"), "-800000.00")]);
    // SAL-111: PM01's payable and cost, partner PM02.
    assert_eq!(lines(vinv), vec![row("510900", None, Some("PM02"), "800000.00"), row("220900", Some("V-PM02"), Some("PM02"), "-800000.00")]);
    assert_eq!(link(gi).kind, GroupKind::Billing);
    assert_eq!(link(gi).parts, 3);
    // SAL-113: reconciliation agrees; the group view eliminates the 8,00,000 (USD at 83).
    let r = g.reconcile(NOV20);
    assert_eq!(r[0].items.len(), 1);
    assert_eq!(r[0].items[0].status, ReconStatus::Matched);
    assert_eq!((r[0].pl, r[0].partner_pl, r[0].pl_difference), (dec("9638.55"), dec("-9638.55"), dec("0.00")));
    let e = g.eliminated(NOV10, NOV20);
    // account: (total, inter-company, external)
    assert_eq!(e["860500"], (dec("-12048.19"), dec("0"), dec("-12048.19")));
    assert_eq!(e["976000"], (dec("-9638.55"), dec("-9638.55"), dec("0")));
    assert_eq!(e["510900"], (dec("16867.47"), dec("9638.55"), dec("7228.92")));
}

#[test]
fn sales_112_inter_company_credit_memo_with_return_and_full_cancellation() {
    let mut g = with_stock();
    let docs = ok(&mut g, |g| g.ic_billing(&billing(vec![item("10", "800000")])));
    let t = link(&docs[0].1).transaction.clone();
    // Two pieces come back: credit memo 1,60,000 and receipt into PM02's stock at its price.
    let credit = IcBilling { credit_memo: true, return_goods: true, goods_issue: false, ..billing(vec![item("2", "160000")]) };
    let cm = ok(&mut g, |g| g.ic_billing(&credit));
    let (rcpt, cn, vcn) = (doc_of(&cm, "PM02", 0), doc_of(&cm, "PM02", 1), doc_of(&cm, "PM01", 0));
    assert_eq!(link(rcpt).kind, GroupKind::CreditMemo);
    assert_eq!(rcpt.stock[0].quantity, dec("2"));
    assert_eq!(lines(cn), vec![row("180300", Some("C-PM01"), Some("PM01"), "-160000.00"), row("976000", None, Some("PM01"), "160000.00")]);
    assert_eq!(lines(vcn), vec![row("510900", None, Some("PM02"), "-160000.00"), row("220900", Some("V-PM02"), Some("PM02"), "160000.00")]);
    // A wrong invoice is cancelled as a whole: goods issue, invoice and vendor invoice.
    let c = ok(&mut g, |g| g.reverse(&cm_t(&cm), NOV10, "01"));
    assert_eq!(c.len(), 3);
    let rev = ok(&mut g, |g| g.reverse(&t, NOV10, "01"));
    assert_eq!(rev.len(), 3);
    assert_eq!(stock(&g, "PM02", "M-100", "PL02").quantity, dec("10"));
    assert_eq!(bal(&g, "PM01", "220900"), dec("0"));
    assert_eq!(bal(&g, "PM02", "976000"), dec("0"));
}

fn cm_t(docs: &[(String, Document)]) -> String {
    link(&docs[0].1).transaction.clone()
}

#[test]
fn sales_110_internal_billing_without_goods_and_missing_settings() {
    let mut g = group();
    let service = IcBilling {
        goods_issue: false,
        seller: s("PM01"),
        buyer: s("PM02"),
        ..billing(vec![IcItem { amount: dec("45000"), cost_account: Some(s("600500")), ..IcItem::default() }])
    };
    let docs = ok(&mut g, |g| g.ic_billing(&service));
    assert_eq!(docs.len(), 2);
    assert_eq!(lines(&docs[1].1), vec![row("600500", None, Some("PM01"), "45000.00"), row("220900", Some("V-PM01"), Some("PM01"), "-45000.00")]);
    g.config.billing.clear();
    let e = refused(&mut g, |g| g.ic_billing(&service));
    assert_eq!(e, GroupRejection::NoBillingSettings { seller: s("PM01"), buyer: s("PM02") });
}

#[test]
fn materials_052_stock_transfer_between_companies_at_the_issuing_value() {
    let mut g = with_stock();
    let t = StockTransfer {
        date: NOV10,
        from_company: s("PM02"),
        from_plant: s("PL02"),
        to_company: s("PM01"),
        to_plant: s("PL01"),
        material: s("M-100"),
        quantity: dec("4"),
    };
    let docs = ok(&mut g, |g| g.stock_transfer(&t));
    let (out, inn) = (doc_of(&docs, "PM02", 0), doc_of(&docs, "PM01", 0));
    assert_eq!(lines(out), vec![row("272800", None, Some("PM01"), "240000.00"), row("441400", None, None, "-240000.00")]);
    assert_eq!(lines(inn), vec![row("441400", None, None, "240000.00"), row("276210", None, Some("PM02"), "-240000.00")]);
    assert_eq!(stock(&g, "PM02", "M-100", "PL02").quantity, dec("6"));
    assert_eq!(stock(&g, "PM01", "M-100", "PL01"), StockBalance { quantity: dec("4"), local: dec("240000.00"), group: inn.stock[0].group });
    assert!(g.reconcile(NOV20)[0].differences().is_empty());
    // More than PM02 has: refused, nothing posted.
    let e = refused(&mut g, |g| g.stock_transfer(&StockTransfer { quantity: dec("7"), ..t.clone() }));
    assert!(matches!(e, GroupRejection::Part { rejection: Rejection::InsufficientStock { .. }, .. }), "{e:?}");
    ok(&mut g, |g| g.reverse("IC0000000001", NOV10, "01"));
    assert_eq!(stock(&g, "PM02", "M-100", "PL02").quantity, dec("10"));
}

#[test]
fn materials_061_sd_114_stock_transport_with_goods_in_transit() {
    let mut g = with_stock();
    let st = StockTransport {
        date: NOV10,
        seller: s("PM02"),
        buyer: s("PM01"),
        from_plant: s("PL02"),
        to_plant: s("PL01"),
        material: s("M-100"),
        quantity: dec("5"),
        currency: s("INR"),
        amount: dec("450000"),
        reference: None,
    };
    let docs = ok(&mut g, |g| g.stock_transport(&st));
    let t = link(&docs[0].1).transaction.clone();
    let (gi, inv, transit) = (doc_of(&docs, "PM02", 0), doc_of(&docs, "PM02", 1), doc_of(&docs, "PM01", 0));
    assert_eq!(lines(gi), vec![row("510900", None, None, "300000.00"), row("441400", None, None, "-300000.00")]);
    assert_eq!(lines(inv), vec![row("180300", Some("C-PM01"), Some("PM01"), "450000.00"), row("976000", None, Some("PM01"), "-450000.00")]);
    assert_eq!(lines(transit), vec![row("448400", None, None, "450000.00"), row("220900", Some("V-PM02"), Some("PM02"), "-450000.00")]);
    assert_eq!(g.in_transit(&t), Some((dec("5"), dec("450000.00"))));
    // Partial receipt: 2 pieces at 2/5 of the transit value.
    let r1 = ok(&mut g, |g| g.transport_receipt(&TransitReceipt { date: NOV20, transaction: t.clone(), quantity: Some(dec("2")) }));
    assert_eq!(lines(&r1[0].1), vec![row("441400", None, None, "180000.00"), row("448400", None, None, "-180000.00")]);
    assert_eq!(link(&r1[0].1).refers.as_deref(), Some(t.as_str()));
    assert_eq!(g.in_transit(&t), Some((dec("3"), dec("270000.00"))));
    // The transport cannot be cancelled while goods were received from it.
    let e = refused(&mut g, |g| g.reverse(&t, NOV10, "01"));
    assert_eq!(e, GroupRejection::FollowOnExists(link(&r1[0].1).transaction.clone()));
    let r2 = ok(&mut g, |g| g.transport_receipt(&TransitReceipt { date: NOV20, transaction: t.clone(), quantity: None }));
    assert_eq!(r2[0].1.stock[0].local, dec("270000.00"));
    assert_eq!(g.in_transit(&t), Some((dec("0"), dec("0.00"))));
    assert_eq!(bal(&g, "PM01", "448400"), dec("0"));
    assert_eq!(stock(&g, "PM01", "M-100", "PL01").quantity, dec("5"));
    let e = refused(&mut g, |g| g.transport_receipt(&TransitReceipt { date: NOV20, transaction: t.clone(), quantity: None }));
    assert_eq!(e, GroupRejection::NothingToReceive(t.clone()));
}

fn asset(variant: AssetVariant) -> AssetTransfer {
    let acc = || AssetAccounts { cost: s("293300"), accumulated: s("296600") };
    AssetTransfer {
        date: NOV10,
        sender: s("PM01"),
        receiver: s("PM02"),
        currency: s("INR"),
        asset: s("A-1001"),
        cost: dec("500000"),
        accumulated: dec("200000"),
        variant,
        sender_accounts: acc(),
        receiver_accounts: acc(),
        gain: Some(s("894900")),
        loss: Some(s("841200")),
        doc_type: None,
    }
}

#[test]
fn assets_065_inter_company_asset_transfer_gross_and_net() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.asset_transfer(&asset(AssetVariant::Gross)));
    let (s1, r1) = (doc_of(&docs, "PM01", 0), doc_of(&docs, "PM02", 0));
    assert_eq!(
        lines(s1),
        vec![row("293300", None, None, "-500000.00"), row("296600", None, None, "200000.00"), row("273000", None, Some("PM02"), "300000.00")]
    );
    assert_eq!(
        lines(r1),
        vec![row("293300", None, None, "500000.00"), row("296600", None, None, "-200000.00"), row("276010", None, Some("PM01"), "-300000.00")]
    );
    assert_eq!(s1.lines[0].assignment.as_deref(), Some("A-1001"));
    let docs = ok(&mut g, |g| g.asset_transfer(&asset(AssetVariant::Net)));
    assert_eq!(lines(doc_of(&docs, "PM02", 0)), vec![row("293300", None, None, "300000.00"), row("276010", None, Some("PM01"), "-300000.00")]);
}

#[test]
fn assets_066_inter_company_asset_sale_at_a_price_with_gain_or_loss() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.asset_transfer(&asset(AssetVariant::Price(dec("350000")))));
    assert_eq!(
        lines(doc_of(&docs, "PM01", 0)),
        vec![
            row("293300", None, None, "-500000.00"),
            row("296600", None, None, "200000.00"),
            row("273000", None, Some("PM02"), "350000.00"),
            row("894900", None, Some("PM02"), "-50000.00"),
        ]
    );
    assert_eq!(lines(doc_of(&docs, "PM02", 0)), vec![row("293300", None, None, "350000.00"), row("276010", None, Some("PM01"), "-350000.00")]);
    let docs = ok(&mut g, |g| g.asset_transfer(&asset(AssetVariant::Price(dec("280000")))));
    assert_eq!(lines(doc_of(&docs, "PM01", 0))[3], row("841200", None, Some("PM02"), "20000.00"));
    // The inter-company gain is eliminated in the group view.
    assert_eq!(g.eliminated(NOV10, NOV10)["894900"].2, dec("0"));
}
