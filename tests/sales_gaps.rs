//! Sales gaps (the sales spec): reporting dimensions on sales lines (SAL-005),
//! inclusive free goods (SAL-028), tax collected at source on the invoice (SAL-033),
//! retroactive billing (SAL-041), letters of credit checked before delivery (SAL-120) and
//! customer self-billing (SAL-122). Amounts in INR unless stated.

mod sales_common;
use sales_common::*;

use ledger_kernel::controlling::{CostElement, ElementCategory};
use ledger_kernel::sales::freegoods::FreeGoodsRule;
use ledger_kernel::sales::guarantee::{FinancialDocument, GuaranteeConfig, GuaranteeKind};
use ledger_kernel::sales::retro::{self, RetroBilling, RetroConfig};
use ledger_kernel::sales::selfbill::{SelfBilling, SelfBillingConfig};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use rust_decimal::Decimal;

// ---------------------------------------------------------------- SAL-005

/// SAL-005: 2 headboxes at 1,00,000 less 10 % customer discount = 1,80,000 + CGST/SGST 9 %
/// (16,200 each). With profitability derivation the revenue (-2,00,000), the deduction (20,000)
/// and the cost of sales of the delivery (2 x 70,000 = 1,40,000) carry the segment of the sale:
/// customer C-1, product FG-1, the sales order, account groups; margin per order -40,000
/// (credit balance = profit 40,000). Revenue lines also carry material and plant.
#[test]
fn sales_005_sales_lines_carry_order_and_profitability_segment() {
    let mut k = kernel();
    k.config.controlling.market_derivation = true;
    for (a, c) in [("860500", ElementCategory::Revenue), ("862000", ElementCategory::SalesDeduction), ("664900", ElementCategory::Primary)] {
        k.config.controlling.cost_elements.insert(s(a), CostElement { name: s(a), category: c });
    }
    stock(&mut k, "FG-1", "2", "140000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(taxed(item(10, "FG-1", "2", "STD"), "G18L"), "DISC_PCT", "10")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "140000"), ("840900", "-140000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "212400"), ("860500", "-200000"), ("862000", "20000"), ("232500", "-16200"), ("233010", "-16200")])
    );
    let rev = inv.lines.iter().find(|l| l.account == "860500").unwrap_or_else(|| panic!("no revenue line"));
    assert_eq!((rev.material.as_deref(), rev.plant.as_deref()), (Some("FG-1"), Some(PLANT)));
    let seg = rev.controlling.as_ref().map(|c| c.market.clone()).unwrap_or_default();
    assert_eq!(seg.get("sales_order"), Some(&o.number));
    assert_eq!(seg.get("customer_group").map(String::as_str), Some("domestic"));
    assert_eq!(seg.get("material_group").map(String::as_str), Some("machines"));
    let by = |c: &str| ledger_kernel::controlling::market_report(&k.state, c);
    assert_eq!(by("sales_order"), amounts(&[(o.number.as_str(), "-40000")]));
    assert_eq!(by("product"), amounts(&[("FG-1", "-40000")]));
    assert_eq!(by("customer"), amounts(&[("C-1", "-40000")]));
    assert_eq!(by("sold_to"), amounts(&[("C-1", "-40000")]));
    assert_eq!(by("customer_group"), amounts(&[("domestic", "-40000")]));
}

// ---------------------------------------------------------------- SAL-028

fn with_free_goods(k: &mut Kernel) {
    let sc = &mut k.config.sales;
    sc.conditions
        .insert(s("FREE"), ConditionType { description: s("Free goods (inclusive)"), class: ConditionClass::FreeGoods, ..ConditionType::default() });
    if let Some(p) = sc.procedures.get_mut("STD") {
        p.steps.push(Step { step: 12, condition: s("FREE"), from: Some(10), account_key: Some(s("deduction")), ..Step::default() });
    }
    sc.free_goods.push(FreeGoodsRule {
        material: s("FG-1"),
        customer: None,
        valid_from: d(2026, 4, 1),
        valid_to: None,
        minimum: dec("3"),
        per: dec("3"),
        free: dec("1"),
    });
}

/// SAL-028: of every 3 headboxes 1 is free (inclusive). 6 ordered at 1,00,000: price 6,00,000,
/// free goods 2 x 1,00,000 = 2,00,000 to sales deductions, net 4,00,000, CGST/SGST 36,000 each,
/// customer 4,72,000. All 6 are issued at 60,000 each (cost 3,60,000). 2 ordered: below the
/// minimum, nothing free.
#[test]
fn sales_028_inclusive_free_goods_by_rule() {
    let mut k = kernel();
    with_free_goods(&mut k);
    stock(&mut k, "FG-1", "8", "480000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "FG-1", "6", "STD"), "G18L")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "6")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "360000"), ("840900", "-360000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "472000"), ("860500", "-600000"), ("862000", "200000"), ("232500", "-36000"), ("233010", "-36000")])
    );
    let free = record(&inv).items[0].conditions.iter().find(|c| c.condition == "FREE").cloned().unwrap_or_else(|| panic!("no free goods"));
    assert_eq!((free.rate, free.value), (dec("2"), dec("-200000")));
    let o2 = order(&mut k, so(d(2026, 6, 5), "C-1", vec![item(10, "FG-1", "2", "STD")]));
    let dl2 = deliver(&mut k, &o2, d(2026, 6, 5), &[(10, "2")]);
    let inv2 = bill(&mut k, "INV", d(2026, 6, 5), vec![of_delivery(&dl2)]);
    assert_eq!(by_account(&inv2), amounts(&[("180300", "200000"), ("860500", "-200000")]));
}

// ---------------------------------------------------------------- SAL-033

fn tcs_type() -> WhtType {
    WhtType {
        description: s("TCS 206C(1) scrap"),
        section: s("206C"),
        at: WhtTime::Invoice,
        base: WhtBase::Gross,
        base_tax_keys: vec![],
        base_pct: Decimal::ONE_HUNDRED,
        rate: dec("1"),
        rate_individual: None,
        no_pan_rate: None,
        single_limit: None,
        aggregate_limit: None,
        accumulation: Accumulation::FiscalYear,
        exempt_base: None,
        min_amount: None,
        max_amount: None,
        rounding: ledger_kernel::tax::TaxRounding::Commercial,
        unit: None,
        posting: WhtPosting::Reduce,
        collect: true,
        customer: false,
        depends_on: None,
        manual_allowed: false,
        rate_type: None,
        after_discount: false,
        partial: PartialRule::Proportional,
        form: None,
    }
}

/// SAL-033 (illustrative collection type at 1 % of the gross; section and rate are company
/// configuration of the withholding area): scrap sale 10 x 10,000 = 1,00,000 + CGST/SGST 9,000 each = 1,18,000; TCS 1 % of
/// 1,18,000 = 1,180 collected on the invoice when billing collects (company setting, off by
/// default: without it the invoice is unchanged at 1,18,000): customer 1,19,180, TCS payable 1,180. The
/// cancellation takes the collection back.
#[test]
fn sales_033_tax_collected_at_source_on_the_invoice() {
    let mut k = kernel();
    k.config.accounts.insert(s("388100"), Account::new("TCS payable", AccountKind::Gl, false));
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Withholding,
        valuation_class: None,
        account: s("388100"),
        credit_account: None,
        modifier: Some(s("206C")),
    });
    k.config.tax.withholding.types.insert(s("206C"), tcs_type());
    k.config.tax.partners.entry(s("C-1")).or_default().wht = vec![PartnerWht { wtype: s("206C"), recipient: Recipient::Company, exemption: None }];
    // An existing company that posts the collection by journal: billing leaves it alone.
    let o0 = order(&mut k, so(d(2026, 9, 1), "C-1", vec![taxed(item(10, "SV-1", "10", "SRV"), "G18L")]));
    let inv0 = bill(&mut k, "INV", d(2026, 9, 1), vec![of_order(&o0)]);
    assert_eq!(by_account(&inv0), amounts(&[("180300", "118000"), ("865000", "-100000"), ("232500", "-9000"), ("233010", "-9000")]));
    assert!(inv0.wht_items.is_empty());
    k.config.sales.collect_at_source = true;
    let o = order(&mut k, so(d(2026, 9, 1), "C-1", vec![taxed(item(10, "SV-1", "10", "SRV"), "G18L")]));
    let inv = bill(&mut k, "INV", d(2026, 9, 1), vec![of_order(&o)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "119180"), ("865000", "-100000"), ("232500", "-9000"), ("233010", "-9000"), ("388100", "-1180")])
    );
    assert_eq!(inv.wht_items.len(), 1);
    assert!(inv.wht_items[0].collected);
    assert_eq!(inv.wht_items[0].amount_local, dec("-1180"));
    let cn = ok(&mut k, &cancel_req("S1", d(2026, 9, 2), &inv));
    assert_eq!(by_account(&cn).get("388100").copied(), Some(dec("1180")));
    assert_eq!(bal(&k, "388100"), Decimal::ZERO);
    // A customer without a collection type pays no TCS.
    let o2 = order(&mut k, so(d(2026, 9, 3), "C-4", vec![item(10, "SV-1", "1", "SRV")]));
    let inv2 = bill(&mut k, "INV", d(2026, 9, 3), vec![of_order(&o2)]);
    assert_eq!(by_account(&inv2), amounts(&[("180300", "10000"), ("865000", "-10000")]));
}

// ---------------------------------------------------------------- SAL-041

/// SAL-041: 2 erection services invoiced on 1 Jun at 10,000 (20,000 + CGST/SGST 1,800). A price
/// agreement signed later sets 12,500 for C-1 from 1 Apr: the difference 2 x 2,500 = 5,000 +
/// 450 + 450 is billed by a debit memo referring to the invoice; billing again finds nothing.
/// The price is then cut to 9,000: billed so far 25,000, now 18,000, a credit memo of 7,000
/// + 630 + 630 = 8,260.
#[test]
fn sales_041_retroactive_billing_of_changed_prices() {
    let mut k = kernel();
    k.config.sales.retro = Some(RetroConfig { debit_type: s("DRM"), credit_type: s("CRM") });
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "SV-1", "2", "SRV"), "G18L")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "23600"), ("865000", "-20000"), ("232500", "-1800"), ("233010", "-1800")]));
    assert!(retro::affected(&k.config, &k.state, "C-1", d(2026, 6, 1), d(2026, 6, 30)).unwrap_or_default().is_empty());
    k.config.sales.prices.push(PriceRecord { customer: Some(s("C-1")), ..price("PRICE", Some("SV-1"), "12500") });
    assert_eq!(retro::affected(&k.config, &k.state, "C-1", d(2026, 6, 1), d(2026, 6, 30)).ok(), Some(vec![(inv.number.clone(), dec("5000"))]));
    let req = sales(SalesRequest::Retro(RetroBilling { invoice: inv.number.clone(), date: d(2026, 8, 1) }));
    let dm = ok(&mut k, &req);
    assert_eq!(by_account(&dm), amounts(&[("180300", "5900"), ("865000", "-5000"), ("232500", "-450"), ("233010", "-450")]));
    assert_eq!((record(&dm).category, record(&dm).reference.clone()), (Category::DebitMemo, Some(inv.number.clone())));
    let cust = dm.lines.iter().find(|l| l.account == "180300").and_then(|l| l.invoice_ref.clone()).map(|r| r.document);
    assert_eq!(cust, Some(inv.number.clone()));
    assert_eq!(sales_refusal(refused(&mut k, &req)), SalesRejection::NothingToBill);
    for p in k.config.sales.prices.iter_mut().filter(|p| p.customer.as_deref() == Some("C-1")) {
        p.rate = dec("9000");
    }
    let req2 = sales(SalesRequest::Retro(RetroBilling { invoice: inv.number.clone(), date: d(2026, 9, 1) }));
    let cm = ok(&mut k, &req2);
    assert_eq!(by_account(&cm), amounts(&[("180300", "-8260"), ("865000", "7000"), ("232500", "630"), ("233010", "630")]));
    assert_eq!(record(&cm).category, Category::CreditMemo);
    assert_eq!(bal(&k, "865000"), dec("-18000"));
    assert!(retro::affected(&k.config, &k.state, "C-1", d(2026, 6, 1), d(2026, 6, 30)).unwrap_or_default().is_empty());
}

// ---------------------------------------------------------------- SAL-120

/// SAL-120: export customer C-2 sells only against a letter of credit. LC-1 for USD 10,000 valid
/// April to September. 3 headboxes at USD 4,000 (12,000) on LC-1: 2 are delivered (USD 8,000,
/// cost 2 x 1,00,000 = 2,00,000), USD 2,000 stays open, the third (USD 4,000) is refused. An
/// order without a financial document is refused at delivery; after September the LC has
/// expired.
#[test]
fn sales_120_letter_of_credit_checked_before_delivery() {
    let mut k = kernel();
    let lc = FinancialDocument {
        kind: GuaranteeKind::LetterOfCredit,
        customer: s("C-2"),
        currency: s("USD"),
        amount: dec("10000"),
        valid_from: d(2026, 4, 1),
        valid_to: d(2026, 9, 30),
        bank: Some(s("Opening bank")),
    };
    k.config.sales.guarantees =
        Some(GuaranteeConfig { required: [s("C-2")].into_iter().collect(), documents: [(s("LC-1"), lc)].into_iter().collect() });
    stock(&mut k, "FG-1", "3", "300000");
    let usd = |o: SalesOrder| SalesOrder { currency: s("USD"), ..o };
    let items = || vec![manual(item(10, "FG-1", "3", "STD"), "PRICE", "4000")];
    let bare = order(&mut k, usd(so(d(2026, 7, 1), "C-2", items())));
    let e = sales_refusal(refused(&mut k, &delivery_req(&bare, d(2026, 7, 2), &[(10, "1")])));
    assert_eq!(e, SalesRejection::GuaranteeMissing(bare.number.clone()));
    let o = order(&mut k, SalesOrder { financial_document: Some(s("LC-1")), ..usd(so(d(2026, 7, 1), "C-2", items())) });
    let dl = deliver(&mut k, &o, d(2026, 7, 2), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "200000"), ("840900", "-200000")]));
    assert_eq!(guarantee_open(&k), dec("2000"));
    let e = sales_refusal(refused(&mut k, &delivery_req(&o, d(2026, 7, 3), &[(10, "1")])));
    assert_eq!(e, SalesRejection::GuaranteeExceeded { document: s("LC-1"), open: dec("2000"), needed: dec("4000") });
    // The LC is amended to USD 12,000 but has expired by October.
    if let Some(x) = k.config.sales.guarantees.as_mut().and_then(|g| g.documents.get_mut("LC-1")) {
        x.amount = dec("12000");
    }
    let e = sales_refusal(refused(&mut k, &delivery_req(&o, d(2026, 10, 1), &[(10, "1")])));
    assert!(matches!(e, SalesRejection::GuaranteeInvalid { .. }), "{e:?}");
    let dl3 = deliver(&mut k, &o, d(2026, 9, 30), &[(10, "1")]);
    assert_eq!(by_account(&dl3), amounts(&[("664900", "100000"), ("840900", "-100000")]));
    assert_eq!(guarantee_open(&k), Decimal::ZERO);
}

fn guarantee_open(k: &Kernel) -> Decimal {
    ledger_kernel::sales::guarantee::open(&k.config, &k.state, "LC-1").unwrap_or_else(|e| panic!("{e:?}"))
}

// ---------------------------------------------------------------- SAL-122

fn self_bill(dl: &Document, number: &str, amount: &str) -> Request {
    sales(SalesRequest::SelfBilling(Box::new(SelfBilling {
        billing: billing("INV", d(2026, 6, 10), vec![of_delivery(dl)]),
        customer_document: s(number),
        amount: dec(amount),
    })))
}

/// SAL-122: the customer settles our delivery by its own document. Our invoice: 1,00,000 +
/// CGST/SGST 9,000 each = 1,18,000. Settlement SB-1 says 1,17,990: the 10 is within the
/// tolerance of 100 and written off. Settlement SB-2 says 1,12,100: the customer item is
/// 1,12,100 and the 5,900 difference stays open as a second item; revenue stays 1,00,000.
#[test]
fn sales_122_customer_self_billing_with_differences() {
    let mut k = kernel();
    k.config.accounts.insert(s("628800"), Account { pl_type: Some(s("X")), ..Account::new("Self-billing differences", AccountKind::Gl, false) });
    k.config.sales.self_billing = Some(SelfBillingConfig { tolerance: dec("100"), difference_account: s("628800") });
    stock(&mut k, "FG-1", "2", "140000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "FG-1", "2", "STD"), "G18L")]));
    let dl1 = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    let dl2 = deliver(&mut k, &o, d(2026, 6, 3), &[(10, "1")]);
    let a = ok(&mut k, &self_bill(&dl1, "SB-1", "117990"));
    assert_eq!(by_account(&a), amounts(&[("180300", "117990"), ("860500", "-100000"), ("232500", "-9000"), ("233010", "-9000"), ("628800", "10")]));
    assert_eq!(a.reference.as_deref(), Some("SB-1"));
    assert_eq!(sales_refusal(refused(&mut k, &self_bill(&dl1, "SB-1", "117990"))), SalesRejection::NothingToBill);
    let b = ok(&mut k, &self_bill(&dl2, "SB-2", "112100"));
    let mut items: Vec<Decimal> = b.lines.iter().filter(|l| l.account == "180300").map(|l| l.local).collect();
    items.sort();
    assert_eq!(items, vec![dec("5900"), dec("112100")]);
    assert_eq!(by_account(&b).get("860500").copied(), Some(dec("-100000")));
    assert_eq!(bal(&k, "180300"), dec("235990"));
}

// ---------------------------------------------------------------- SAL-107

/// SAL-107: a headbox sold for 1,50,000 each (2 units) is bought for this order only. The
/// purchase order is created from the sales item: 2 units at 60,000 into the sales-order stock
/// of the item. Receipt Dr stock 1,20,000 / Cr GR/IR; the delivery issues the order's stock
/// (cost 1,20,000); the invoice bills 3,00,000.
#[test]
fn sales_107_individual_purchase_order_from_the_sales_item() {
    use ledger_kernel::logistics::LogisticsRequest;
    use ledger_kernel::po_receipt::{OrderReceipt, ReceiptAction, ReceiptLine};
    use ledger_kernel::sales::individual::{purchase_order, stock_key, IndividualPurchase};
    let mut k = kernel();
    k.config.sales.item_categories.insert(
        s("TIND"),
        ItemCategory {
            billing: BillingRelevance::Delivery,
            movement_type: Some(s("GI_DELIVERY")),
            special: Some(ledger_kernel::special_stock::SalesSpecial::SalesOrderStock),
            ..ItemCategory::default()
        },
    );
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "FG-1", "2", "TIND"), "PRICE", "150000")]));
    let ip = IndividualPurchase {
        order: o.number.clone(),
        item: 10,
        po: s("PO-SO-1"),
        vendor: s("V-1"),
        date: d(2026, 6, 2),
        price: dec("60000"),
        currency: None,
        tax_code: None,
    };
    let po = purchase_order(&k.config, &k.state, &ip).unwrap_or_else(|e| panic!("{e:?}"));
    let key = stock_key(PLANT, &o.number, 10);
    assert_eq!((po.lines[0].plant.clone(), po.lines[0].quantity), (key.clone(), dec("2")));
    ok(&mut k, &Request::Logistics(LogisticsRequest::PurchaseOrder(Box::new(po))));
    let line = ReceiptLine {
        po: s("PO-SO-1"),
        item: 10,
        quantity: dec("2"),
        unit: None,
        action: ReceiptAction::Receipt,
        stock_type: None,
        storage_location: None,
        delivery_completed: false,
        receipt: None,
        reason: None,
    };
    let gr = ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::Receipt(Box::new(OrderReceipt {
            date: d(2026, 6, 5),
            delivery_note: None,
            bill_of_lading: None,
            text: None,
            lines: vec![line],
        }))),
    );
    assert_eq!(by_account(&gr), amounts(&[("840900", "120000"), ("270200", "-120000")]));
    assert_eq!(k.state.stock_of("FG-1", &key).quantity, dec("2"));
    let dl = deliver(&mut k, &o, d(2026, 6, 6), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "120000"), ("840900", "-120000")]));
    assert_eq!(k.state.stock_of("FG-1", &key).quantity, Decimal::ZERO);
    let inv = bill(&mut k, "INV", d(2026, 6, 7), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "300000"), ("860500", "-300000")]));
}
