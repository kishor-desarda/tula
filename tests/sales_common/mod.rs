//! Test company for the sales tests (the sales spec): the sample company plus sales
//! accounts, customers, materials, pricing, sales account rules, billing types and item
//! categories. Amounts in INR unless stated; USD 83 INR from April, 84 from 1 Dec.
#![allow(dead_code)]

use ledger_kernel::sales::plans::BillingPlan;
use ledger_kernel::sales::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

pub const PLANT: &str = "P1";

fn customer(name: &str, terms: &str, limit: &str) -> Partner {
    Partner {
        name: s(name),
        kind: AccountKind::Customer,
        account: Some(s("180300")),
        tolerance_group: None,
        payment_terms: Some(s(terms)),
        bank_account: None,
        credit: Some(CreditData { limit: dec(limit), risk_category: Some(s("LOW")), blocked: false, next_review: None, seasonal: None }),
        interest: None,
    }
}

fn cond(description: &str, class: ConditionClass, calc: Calc) -> ConditionType {
    ConditionType { description: s(description), class, calc, ..ConditionType::default() }
}

fn step(step: u32, condition: &str, key: Option<&str>) -> Step {
    Step { step, condition: s(condition), account_key: key.map(s), ..Step::default() }
}

fn rule(key: &str, cg: Option<&str>, mg: Option<&str>, account: &str, accrual: Option<&str>) -> SalesAccountRule {
    SalesAccountRule {
        key: s(key),
        customer_group: cg.map(s),
        material_group: mg.map(s),
        sales_org: None,
        account: s(account),
        accrual_account: accrual.map(s),
    }
}

pub fn bt(category: Category, doc_type: &str) -> BillingType {
    BillingType {
        category,
        doc_type: s(doc_type),
        accounting: true,
        negative_posting: NegativeRule::Never,
        posting_block: false,
        export_fields: vec![],
        authority: None,
        pricing: PricingDate::Order,
        rate_source: RateSource::BillingDate,
        hold_on_error: true,
        cancel_cleared_as_open_credit: true,
        cash: false,
        reversal_reason: Some(s("02")),
    }
}

fn icat(billing: BillingRelevance, movement: Option<&str>) -> ItemCategory {
    ItemCategory { billing, movement_type: movement.map(s), ..ItemCategory::default() }
}

pub fn price(condition: &str, material: Option<&str>, rate: &str) -> PriceRecord {
    PriceRecord { condition: s(condition), material: material.map(s), valid_from: d(2026, 4, 1), rate: dec(rate), ..PriceRecord::default() }
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    let auto = |name: &str| Account::new(name, AccountKind::Gl, true);
    for (no, a) in [
        ("115600", gl("Cash (shop)")),
        ("128400", Account { open_items: true, ..gl("Card company clearing") }),
        ("184500", Account::new("Advances from customers", AccountKind::Customer, false)),
        ("200410", auto("Contract assets (unbilled receivables)")),
        ("272600", auto("Deferred revenue")),
        ("842400", auto("Deferred cost of sales")),
        ("840900", auto("Finished goods stock")),
        ("232500", gl("Output CGST")),
        ("233010", gl("Output SGST")),
        ("233500", gl("Output IGST")),
        ("234000", gl("GST paid on advances")),
        ("272000", gl("Accrued rebates")),
        ("272200", Account { open_items: true, ..gl("Accrued commission") }),
        ("272400", Account { open_items: true, ..gl("Accrued outbound freight") }),
        ("664900", pl("Cost of goods sold")),
        ("862000", pl("Sales deductions")),
        ("863500", pl("Freight revenue")),
        ("864000", pl("Export sales")),
        ("865000", pl("Service revenue")),
        ("881200", pl("Rebate expense")),
        ("887200", pl("Commission expense")),
        ("888400", pl("Outbound freight expense")),
        ("584900", pl("Round off")),
        ("623300", pl("Card fees")),
        ("607000", pl("Samples (marketing)")),
        ("843600", pl("Warranty replacements")),
    ] {
        c.accounts.insert(s(no), a);
    }
    for (k, desc, net) in [("IMM", "Due at once", 0), ("N60", "Net 60", 60), ("N365", "Retention, 12 months", 365)] {
        c.payment_terms.insert(
            s(k),
            PaymentTerm {
                description: s(desc),
                baseline: BaselineRule::DocumentDate,
                entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1: None, discount2: None, net_days: net }],
                customers_only: false,
                vendors_only: false,
                payment_block: false,
            },
        );
    }
    if let Some(x) = c.partners.get_mut("C-1").and_then(|p| p.credit.as_mut()) {
        x.limit = dec("10000000000");
    }
    c.partners.insert(s("C-2"), customer("Nordic Board AB (export)", "N60", "10000000000"));
    c.partners.insert(s("C-4"), customer("Andhra Board Mills (projects)", "N30", "10000000000"));
    c.partners.insert(s("C-5"), customer("Shree Paper Mills, Unit 2 (branch)", "N30", "10000000000"));
    c.partners.insert(s("C-6"), customer("Small Mill (credit managed)", "N30", "10000000"));
    c.partners.insert(
        s("V-AG"),
        Partner {
            name: s("Sales agent"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    for (k, v) in [
        ("DN", Series::new("DN", 7, true, Some("CN"))),
        ("SO", Series::new("SO", 8, false, None)),
        ("SR", Series::new("SR", 8, false, None)),
        ("VH", Series::new("VH", 8, false, None)),
        ("PF", Series::new("PF", 8, false, None)),
        ("CI", Series::new("CI", 8, false, None)),
        ("CR", Series::new("CR", 8, false, None)),
        ("RR", Series::new("RR", 8, false, None)),
    ] {
        c.series.insert(s(k), v);
    }
    let mat = |description: &str, pc: PriceControl, sp: Option<&str>| Material {
        description: s(description),
        valuation_class: s("FINISHED"),
        price_control: pc,
        standard_price: sp.map(dec),
    };
    c.materials.insert(s("FG-1"), mat("Headbox HB-1200", PriceControl::Moving, None));
    c.materials.insert(s("FG-2"), mat("Refiner plate (standard price)", PriceControl::Standard, Some("50000")));
    c.materials.insert(s("SP-1"), mat("Doctor blade (spare)", PriceControl::Moving, None));
    c.materials.insert(s("SV-1"), mat("Erection service", PriceControl::Moving, None));
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("FINISHED")),
        account: s("840900"),
        credit_account: None,
        modifier: None,
    });
    for (m, acc) in [("COGS", "664900"), ("COGS_DEF", "842400"), ("SMP", "607000"), ("WAR", "843600")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Offsetting,
            valuation_class: None,
            account: s(acc),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    for (k, desc, kind, m) in [
        ("GI_DELIVERY", "Delivery to customer", MovementKind::Issue, "COGS"),
        ("GI_DELIVERY_DEFER", "Delivery, cost deferred", MovementKind::Issue, "COGS_DEF"),
        ("GR_CUST_RETURN", "Return from customer", MovementKind::Receipt, "COGS"),
        ("GR_FREE", "Free sample", MovementKind::Issue, "SMP"),
        ("GR_WARRANTY", "Warranty replacement", MovementKind::Issue, "WAR"),
    ] {
        c.movement_types.insert(
            s(k),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s(m)),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.reversal_reasons.insert(s("03"), ReversalReason { description: s("negative"), alternative_date: true, negative_posting: true });
    c.negative_postings_allowed = true;
    for t in ["SI", "CN", "DN"] {
        if let Some(x) = c.series.get_mut(t) {
            x.negative_postings = true;
        }
    }

    let sc = &mut c.sales;
    for (k, g, h) in
        [("C-1", "domestic", None), ("C-2", "export", None), ("C-4", "domestic", None), ("C-5", "domestic", Some("C-1")), ("C-6", "domestic", None)]
    {
        sc.customers.insert(s(k), CustomerSales { account_group: Some(s(g)), price_group: None, head_office: h.map(s) });
    }
    for (m, g, w) in [("FG-1", "machines", "1200"), ("FG-2", "machines", "40"), ("SP-1", "spares", "2"), ("SV-1", "services", "0")] {
        sc.materials.insert(s(m), MaterialSales { account_group: Some(s(g)), price_group: None, weight: dec(w), tax_class: None });
    }
    let mut ct = |k: &str, t: ConditionType| {
        sc.conditions.insert(s(k), t);
    };
    ct("PRICE", ConditionType { manual: ManualRule::Allowed, ..cond("Price", ConditionClass::Price, Calc::PerQuantity) });
    ct("DISC_PCT", cond("Customer discount", ConditionClass::Discount, Calc::Percent));
    ct(
        "GRDS",
        ConditionType { group: true, scale_base: ScaleBase::Value, ..cond("Group quantity discount", ConditionClass::Discount, Calc::Percent) },
    );
    ct("PALLET_DISC", ConditionType { manual: ManualRule::NotAllowed, ..cond("Small order surcharge", ConditionClass::Surcharge, Calc::Fixed) });
    ct("FREIGHT", ConditionType { no_cash_discount: true, ..cond("Freight", ConditionClass::Freight, Calc::Fixed) });
    ct("KW00", cond("Freight per weight", ConditionClass::Freight, Calc::PerWeight));
    ct("HF00", ConditionType { header: true, manual: ManualRule::Only, ..cond("Header freight", ConditionClass::Freight, Calc::Fixed) });
    ct(
        "HW00",
        ConditionType {
            header: true,
            manual: ManualRule::Only,
            distribution: Distribution::Weight,
            ..cond("Header packing by weight", ConditionClass::Freight, Calc::Fixed)
        },
    );
    ct("PI00", cond("Tax included in price", ConditionClass::Surcharge, Calc::PercentIncluded));
    ct("COST", cond("Cost", ConditionClass::Cost, Calc::PerQuantity));
    ct("SKTV", cond("Expected cash discount", ConditionClass::Discount, Calc::Percent));
    ct("PROV", cond("Commission", ConditionClass::Surcharge, Calc::Percent));
    ct("FRAC", cond("Freight cost", ConditionClass::Surcharge, Calc::PerQuantity));
    let stat = |mut x: Step| {
        x.statistical = true;
        x
    };
    sc.procedures.insert(
        s("STD"),
        Procedure {
            steps: vec![
                Step { mandatory: true, ..step(10, "PRICE", Some("revenue")) },
                step(15, "PI00", Some("revenue")),
                step(20, "DISC_PCT", Some("deduction")),
                step(25, "GRDS", Some("deduction")),
                step(30, "PALLET_DISC", Some("revenue")),
                step(40, "FREIGHT", Some("freight")),
                step(41, "KW00", Some("freight")),
                step(45, "HF00", Some("freight")),
                step(46, "HW00", Some("freight")),
                stat(step(50, "COST", None)),
                stat(Step { from: Some(46), ..step(60, "SKTV", None) }),
                stat(Step { accrual_key: Some(s("commission")), from: Some(25), ..step(70, "PROV", None) }),
                stat(Step { accrual_key: Some(s("freight_acc")), ..step(80, "FRAC", None) }),
            ],
            rounding: None,
        },
    );
    sc.default_procedure = s("STD");
    sc.account_rules = vec![
        rule("revenue", Some("domestic"), Some("machines"), "860500", None),
        rule("revenue", Some("export"), Some("machines"), "864000", None),
        rule("revenue", Some("domestic"), Some("services"), "865000", None),
        rule("revenue", Some("export"), Some("services"), "865000", None),
        rule("deduction", None, None, "862000", None),
        rule("freight", None, None, "863500", None),
        rule("rounding", None, None, "584900", None),
        rule("commission", None, None, "887200", Some("272200")),
        rule("freight_acc", None, None, "888400", Some("272400")),
        rule("rebate", None, None, "881200", Some("272000")),
    ];
    for (k, t) in [
        ("INV", bt(Category::Invoice, "SI")),
        ("S1", bt(Category::Cancellation, "CN")),
        ("CRM", bt(Category::CreditMemo, "CN")),
        ("DRM", bt(Category::DebitMemo, "DN")),
        ("PI", bt(Category::Returns, "CN")),
        ("G3", bt(Category::Correction, "DN")),
        ("PROFORMA", BillingType { accounting: false, ..bt(Category::ProForma, "PF") }),
        ("DPR", bt(Category::DownPaymentRequest, "CI")),
        ("CASH", BillingType { cash: true, ..bt(Category::Invoice, "SI") }),
        ("FX", BillingType { export_fields: vec![s("shipping_bill")], rate_source: RateSource::Order, ..bt(Category::Invoice, "SI") }),
        ("FB", BillingType { posting_block: true, ..bt(Category::Invoice, "SI") }),
        ("FA", BillingType { authority: Some(s("BILLING")), ..bt(Category::Invoice, "SI") }),
        ("F2N", BillingType { pricing: PricingDate::Billing, ..bt(Category::Invoice, "SI") }),
    ] {
        sc.billing_types.insert(s(k), t);
    }
    let rec = |billing: BillingRelevance, r: Recognition, movement: Option<&str>| ItemCategory { recognition: r, ..icat(billing, movement) };
    for (k, v) in [
        ("STD", icat(BillingRelevance::Delivery, Some("GI_DELIVERY"))),
        ("SRV", icat(BillingRelevance::Order, None)),
        ("FREE", ItemCategory { free_of_charge: true, ..icat(BillingRelevance::None, Some("GI_DELIVERY")) }),
        ("FREE_IN", ItemCategory { free_of_charge: true, ..icat(BillingRelevance::None, Some("GR_FREE")) }),
        ("TAW", ItemCategory { free_of_charge: true, ..icat(BillingRelevance::None, Some("GR_WARRANTY")) }),
        ("RETURN", icat(BillingRelevance::Delivery, Some("GR_CUST_RETURN"))),
        ("PLAN", icat(BillingRelevance::Plan, None)),
        ("ACCEPT", rec(BillingRelevance::Delivery, Recognition::Event(s("acceptance")), Some("GI_DELIVERY_DEFER"))),
        ("TIME", rec(BillingRelevance::Order, Recognition::Time, None)),
        ("MILESTONE", rec(BillingRelevance::Plan, Recognition::BillingTime, None)),
        ("TPR", rec(BillingRelevance::Plan, Recognition::Progress, None)),
        ("NO_DISC", ItemCategory { no_cash_discount: true, ..icat(BillingRelevance::Order, None) }),
    ] {
        sc.item_categories.insert(s(k), v);
    }
    sc.order_doc_type = s("SO");
    sc.record_doc_type = s("SR");
    sc.held_doc_type = s("VH");
    sc.rebate_doc_type = s("CN");
    sc.tax_codes.insert(s("G18"), InterimTax { parts: vec![(s("233500"), dec("18"))] });
    sc.tax_codes.insert(s("G18L"), InterimTax { parts: vec![(s("232500"), dec("9")), (s("233010"), dec("9"))] });
    sc.down_payment_accounts.insert(s("180300"), s("184500"));
    sc.down_payments = Some(DownPaymentConfig { doc_type: s("CR"), tax_clearing_account: Some(s("234000")), indicator: None });
    sc.installments.insert(
        s("INST"),
        vec![
            Installment { percent: dec("10"), terms: s("IMM") },
            Installment { percent: dec("80"), terms: s("N30") },
            Installment { percent: dec("10"), terms: s("N365") },
        ],
    );
    sc.revenue = Some(RevenueConfig {
        doc_type: s("RR"),
        deferred_account: s("272600"),
        unbilled_account: s("200410"),
        deferred_cost_account: Some(s("842400")),
        cost_account: Some(s("664900")),
    });
    sc.cash_accounts.insert(s("SHOP"), s("115600"));
    sc.card_accounts.insert(s("VISA"), s("128400"));
    sc.prices = vec![price("PRICE", Some("FG-1"), "100000"), price("PRICE", Some("SV-1"), "10000")];
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

// ---------------------------------------------------------------- helpers

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

pub fn ok_with(k: &mut Kernel, r: &Request, ctx: &Context) -> Document {
    let doc = k.execute_with(r, ctx).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// The request is refused and nothing changes.
pub fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    e
}

pub fn sales_refusal(e: Rejection) -> SalesRejection {
    match e {
        Rejection::Sales(x) => x,
        other => panic!("not a sales rejection: {other:?}"),
    }
}

pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.balance(account).local
}

/// (account, partner, local amount) of each line, in order.
pub fn rows(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect()
}

/// Local amount per account (summed).
pub fn by_account(doc: &Document) -> std::collections::BTreeMap<String, Decimal> {
    let mut m = std::collections::BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m
}

pub fn amounts(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

pub fn sales(r: SalesRequest) -> Request {
    Request::Sales(Box::new(r))
}

pub fn item(no: u32, material: &str, qty: &str, category: &str) -> OrderItem {
    OrderItem { item: no, material: s(material), quantity: dec(qty), category: s(category), plant: Some(s(PLANT)), ..OrderItem::default() }
}

pub fn taxed(mut i: OrderItem, code: &str) -> OrderItem {
    i.tax_code = Some(s(code));
    i
}

pub fn manual(mut i: OrderItem, condition: &str, rate: &str) -> OrderItem {
    i.manual.push(ManualCondition { condition: s(condition), rate: dec(rate) });
    i
}

pub fn planned(mut i: OrderItem, plan: BillingPlan) -> OrderItem {
    i.plan = Some(plan);
    i
}

pub fn so(date: Date, sold_to: &str, items: Vec<OrderItem>) -> SalesOrder {
    SalesOrder { date, sold_to: s(sold_to), currency: s("INR"), items, ..SalesOrder::default() }
}

pub fn order_req(o: SalesOrder) -> Request {
    sales(SalesRequest::Order(Box::new(o)))
}

pub fn order(k: &mut Kernel, o: SalesOrder) -> Document {
    ok(k, &order_req(o))
}

pub fn delivery_req(order: &Document, date: Date, items: &[(u32, &str)]) -> Request {
    sales(SalesRequest::Delivery(Box::new(Delivery {
        order: order.number.clone(),
        date,
        plant: Some(s(PLANT)),
        items: items.iter().map(|(i, q)| DeliveryItem { item: *i, quantity: dec(q) }).collect(),
    })))
}

pub fn deliver(k: &mut Kernel, order: &Document, date: Date, items: &[(u32, &str)]) -> Document {
    ok(k, &delivery_req(order, date, items))
}

pub fn billing(t: &str, date: Date, sources: Vec<Source>) -> BillingRequest {
    BillingRequest {
        billing_type: s(t),
        date,
        sources,
        reference: None,
        corrections: vec![],
        export: Default::default(),
        sales_point: None,
        card: None,
        clear_down_payments: false,
        posting_date: None,
    }
}

pub fn bill_req(b: BillingRequest) -> Request {
    sales(SalesRequest::Billing(Box::new(b)))
}

pub fn bill(k: &mut Kernel, t: &str, date: Date, sources: Vec<Source>) -> Document {
    ok(k, &bill_req(billing(t, date, sources)))
}

pub fn of_order(o: &Document) -> Source {
    Source::Order(o.number.clone())
}

pub fn of_delivery(dl: &Document) -> Source {
    Source::Delivery(dl.number.clone())
}

pub fn cancel_req(t: &str, date: Date, invoice: &Document) -> Request {
    bill_req(BillingRequest { reference: Some(invoice.number.clone()), ..billing(t, date, vec![]) })
}

/// Put `qty` units of a material into stock at a total value (initial entry, 561).
pub fn stock(k: &mut Kernel, material: &str, qty: &str, value: &str) {
    let r = Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 1),
        material: s(material),
        plant: s(PLANT),
        quantity: dec(qty),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    });
    ok(k, &r);
}

pub fn record(doc: &Document) -> &BillingRecord {
    match doc.sales.as_deref() {
        Some(SalesRecord::Billing(b)) => b,
        other => panic!("not a billing: {other:?}"),
    }
}

pub fn customer_item(doc: &Document) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.role == LineRole::Customer && l.open_item).unwrap_or_else(|| panic!("no customer item in {}", doc.number));
    ItemRef { document: doc.number.clone(), line: l.no }
}

pub fn release_req(held: &Document, date: Option<Date>) -> Request {
    sales(SalesRequest::Release(ReleaseBilling { billing: held.number.clone(), date, export: Default::default() }))
}

pub fn event_req(order: &Document, item: u32, event: &str, date: Date, percent: Option<&str>) -> Request {
    sales(SalesRequest::Event(SalesEvent { order: order.number.clone(), item, event: s(event), date, percent: percent.map(dec) }))
}

pub fn run_req(date: Date) -> Request {
    sales(SalesRequest::RevenueRun(ledger_kernel::sales::revrec::RevenueRun { date }))
}

pub fn held_record(doc: &Document) -> &HeldRecord {
    match doc.sales.as_deref() {
        Some(SalesRecord::Held(h)) => h,
        other => panic!("not a held billing: {other:?}"),
    }
}

pub fn line_of(doc: &Document, account: &str) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.account == account).unwrap_or_else(|| panic!("no {account} line in {}", doc.number));
    ItemRef { document: doc.number.clone(), line: l.no }
}

pub fn journal(date: Date, lines: &[(&str, Option<&str>, &str)]) -> Request {
    sample::journal("JE", date, "INR", lines)
}

/// Clear open items of one account against each other (no bank).
pub fn clear(account: &str, partner: Option<&str>, date: Date, items: Vec<ItemRef>) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("AJ"),
        currency: s("INR"),
        account: s(account),
        partner: partner.map(s),
        items,
        bank: None,
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

/// Customer payment through the bank clearing the items.
pub fn pay(customer: &str, date: Date, items: Vec<ItemRef>, amount: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        bank: Some((s("111400"), dec(amount))),
        ..match clear("180300", Some(customer), date, items) {
            Request::Clearing(c) => c,
            _ => unreachable!(),
        }
    })
}
