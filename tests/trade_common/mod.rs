//! Shared set-up of the trade and statutory tests: the tax test company plus customs,
//! export incentive and statutory accounts.
//!
//! Import IGST code IG (input IGST 18 %, whole rupees), customs payable 426010, duty to
//! capital work in progress 694900 or to the material, export sales 864000 (no tax category).
#![allow(dead_code)]

use crate::tax_common::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::trade::*;
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn trade_cfg() -> Config {
    let mut c = cfg();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    for (no, name) in [
        ("426010", "Customs duty payable"),
        ("694900", "Capital work in progress"),
        ("864000", "Export sales"),
        ("204400", "Duty drawback receivable"),
        ("204800", "Remission of duties receivable"),
        ("205200", "IGST refund receivable"),
        ("205600", "Scrips held"),
        ("886000", "Duty drawback income"),
        ("882400", "Remission of duties income"),
        ("883600", "Refund differences"),
        ("884800", "Loss on sale of scrips"),
        ("823200", "Interest on customs duty"),
        ("824000", "Demurrage and port charges"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    for (t, p) in [("CU", "CU"), ("EX", "EX"), ("EW", "EW"), ("IR", "IR")] {
        c.series.insert(s(t), Series::new(p, 8, false, None));
    }
    c.tax
        .codes
        .insert(s("IG"), code("Import IGST 18", TaxKind::Input, vec![TaxComponent { unit: Some(Decimal::ONE), ..comp("IN-IGST", "IGST", "18") }]));
    c.trade.accounts = TradeAccounts {
        drawback_receivable: s("204400"),
        drawback_income: s("886000"),
        remission_receivable: s("204800"),
        remission_income: s("882400"),
        igst_refund_receivable: s("205200"),
        refund_difference: s("883600"),
        scrip: s("205600"),
        scrip_loss: s("884800"),
        interest_expense: s("823200"),
    };
    c
}

pub fn trade_kernel() -> Kernel {
    Kernel::new(trade_cfg())
}

pub fn treq(r: TradeRequest) -> Request {
    Request::Trade(Box::new(r))
}

/// The worked example: FOB USD 10,000, freight and insurance deemed, basic duty 10 %,
/// surcharge 10 %, import IGST 18 %, duty to capital work in progress.
pub fn boe_item() -> BoeItem {
    BoeItem {
        description: s("Headbox lip actuators"),
        hsn: Some(s("84399100")),
        fob: dec("10000"),
        freight: None,
        insurance: None,
        bcd_pct: dec("10"),
        sws_pct: None,
        other: vec![],
        igst_code: Some(s("IG")),
        cess_code: None,
        licence: None,
        licence_item: None,
        quantity: None,
        unit: None,
        target: DutyTarget::Account { account: s("694900"), cost_center: None },
    }
}

pub fn boe(number: &str, date: Date, items: Vec<BoeItem>) -> BillOfEntry {
    BillOfEntry {
        doc_type: s("CU"),
        date,
        number: s(number),
        be_date: date,
        port: s("INNSA1"),
        kind: BoeKind::HomeConsumption,
        currency: s("USD"),
        rate: Some(dec("84")),
        items,
        charges: vec![],
        payable_account: s("426010"),
        payable_partner: None,
        scrip: Decimal::ZERO,
        supplier_item: None,
        shipped: None,
        business_place: None,
    }
}

/// Export invoice in USD to C-1 (no tax category on export sales).
pub fn export_invoice(k: &mut Kernel, date: Date, usd: &str) -> Document {
    let neg = format!("-{usd}");
    ok(k, &jr("SI", date, "USD", &[("180300", Some("C-1"), usd, None), ("864000", None, &neg, None)]))
}

pub fn sb(number: &str, date: Date, invoices: Vec<ItemRef>, fob: &str) -> ShippingBill {
    ShippingBill {
        doc_type: s("EX"),
        date,
        number: s(number),
        sb_date: date,
        port: s("INNSA1"),
        destination: Destination::Export,
        invoices,
        currency: s("USD"),
        fob: dec(fob),
        rate: Some(dec("84")),
        licence: None,
        drawback_pct: None,
        drawback_cap: None,
        remission_pct: None,
        remission_cap: None,
        igst_refund: Decimal::ZERO,
        reexport: None,
    }
}

/// (account, local) of every line, in order.
pub fn local_lines(doc: &Document) -> Vec<(String, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.local)).collect()
}

pub fn ll(x: &[(&str, &str)]) -> Vec<(String, Decimal)> {
    x.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

pub fn trade_err(e: Rejection) -> String {
    match e {
        Rejection::TradeInvalid(t) => t,
        other => panic!("expected a trade refusal, got {other:?}"),
    }
}
