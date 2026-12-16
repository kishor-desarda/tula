//! Test company for the revenue-accounting tests (the revenue spec): the sales
//! test company plus a project sales unit PRJ whose billings post to the billing
//! clearing account 274800, contract asset 201200, contract liability 843300, revenue
//! accounts per obligation, financing and contract-cost accounts. Amounts in INR.
#![allow(dead_code)]

#[path = "../sales_common/mod.rs"]
pub mod salesc;

pub use salesc::*;

use ledger_kernel::revenue::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

pub fn rcfg() -> Config {
    let mut c = salesc::cfg();
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    let auto = |name: &str| Account::new(name, AccountKind::Gl, true);
    for (no, a) in [
        ("274800", auto("Billing clearing (revenue contracts)")),
        ("201200", auto("Contract assets")),
        ("843300", auto("Contract liabilities")),
        ("207200", auto("Capitalised cost of obtaining contracts")),
        ("207600", auto("Capitalised cost of fulfilling contracts")),
        ("867000", pl("Erection and commissioning revenue")),
        ("867500", pl("Training revenue")),
        ("868000", pl("Spares revenue")),
        ("752200", pl("Interest on customer advances")),
        ("820800", pl("Interest income")),
        ("757700", pl("Amortisation of contract costs")),
        ("758800", pl("Impairment of contract costs")),
        ("865500", pl("Commission on arranged supplies (agent)")),
        ("204000", Account::new("Equipment taken from customers (fair value)", AccountKind::Gl, false)),
        ("842100", auto("Deferred cost of contract goods delivered")),
        ("275010", Account::new("Agent clearing (supplier invoices of arranged items)", AccountKind::Gl, false)),
        ("495400", auto("Provision for onerous contracts")),
        ("772400", Account { pl_type: Some(s("X")), ..auto("Loss on onerous contracts") }),
        ("201600", auto("Allowance for expected credit loss on contract assets")),
        ("787200", pl("Impairment loss on contract assets")),
        ("275210", auto("Refund liabilities (right of return)")),
        ("202000", auto("Right to recover returned goods")),
        ("275400", Account::new("Refund clearing (customer refunds)", AccountKind::Gl, false)),
        ("275600", auto("Repurchase liabilities")),
        ("202400", auto("Goods under repurchase agreements")),
        ("828800", pl("Lease income from repurchase agreements")),
    ] {
        c.accounts.insert(s(no), a);
    }
    for k in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        c.periods.push(PeriodRule::new(k, 2027, 1, 16));
    }
    for (k, v) in [("RA", Series::new("RA", 8, false, None)), ("RC", Series::new("RC", 8, false, None))] {
        c.series.insert(s(k), v);
    }
    // Contract orders (sales unit PRJ): every line key goes to the clearing account.
    c.sales.access = vec![
        AccessLevel { sales_org: true, ..AccessLevel::default() },
        AccessLevel { customer_group: true, material_group: true, sales_org: false },
        AccessLevel { customer_group: true, ..AccessLevel::default() },
        AccessLevel { material_group: true, ..AccessLevel::default() },
        AccessLevel::default(),
    ];
    for key in ["revenue", "deduction", "freight"] {
        c.sales.account_rules.push(SalesAccountRule {
            key: s(key),
            customer_group: None,
            material_group: None,
            sales_org: Some(s("PRJ")),
            account: s("274800"),
            accrual_account: None,
        });
    }
    // Contract machines whose goods issue waits as deferred cost (842100, apart from the sales
    // deferral 841200) until the contract's revenue: movement type 603, item type TAK.
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("842100"),
        credit_account: None,
        modifier: Some(s("VAK")),
    });
    c.movement_types.insert(
        s("603"),
        MovementType {
            description: s("Delivery of a contract item, cost deferred"),
            kind: MovementKind::Issue,
            modifier: Some(s("VAK")),
            reason_required: false,
            account_override_allowed: false,
            cost_center_required: false,
        },
    );
    if let Some(tan) = c.sales.item_categories.get("STD").cloned() {
        c.sales.item_categories.insert(s("NO_DISC"), ItemCategory { movement_type: Some(s("603")), ..tan });
    }
    c.contracts = ContractConfig {
        doc_type: s("RA"),
        record_doc_type: s("RC"),
        billing_clearing: s("274800"),
        contract_asset: s("201200"),
        contract_liability: s("843300"),
        financing_expense: Some(s("752200")),
        financing_income: Some(s("820800")),
        obtain_asset: Some(s("207200")),
        fulfil_asset: Some(s("207600")),
        amortisation: Some(s("757700")),
        impairment: Some(s("758800")),
        expedient_months: 12,
        deferred_cost: Some(s("842100")),
        onerous_provision: Some(s("495400")),
        onerous_expense: Some(s("772400")),
        asset_allowance: Some(s("201600")),
        allowance_expense: Some(s("787200")),
        refund_liability: Some(s("275210")),
        return_asset: Some(s("202000")),
        repurchase_liability: Some(s("275600")),
        repurchase_asset: Some(s("202400")),
        lease_income: Some(s("828800")),
    };
    c
}

pub fn rkernel() -> Kernel {
    Kernel::new(rcfg())
}

pub fn rev(r: RevenueRequest) -> Request {
    Request::Revenue(Box::new(r))
}

pub fn rev_refusal(e: Rejection) -> RevenueRejection {
    match e {
        Rejection::Revenue(x) => x,
        other => panic!("not a revenue rejection: {other:?}"),
    }
}

/// A sales order of the project sales unit.
pub fn prj(date: Date, customer: &str, items: Vec<OrderItem>) -> SalesOrder {
    SalesOrder { sales_org: Some(s("PRJ")), ..so(date, customer, items) }
}

pub fn ob(id: &str, ssp: &str, method: Method, account: &str) -> Obligation {
    Obligation {
        id: s(id),
        description: String::new(),
        ssp: dec(ssp),
        method,
        revenue_account: s(account),
        items: vec![],
        price: None,
        expected_end: None,
        agent: None,
        cost_account: None,
        returns: None,
        repurchase: None,
        breakage: None,
    }
}

pub fn with_items(mut o: Obligation, items: &[(&Document, u32)]) -> Obligation {
    o.items = items.iter().map(|(d, i)| (d.number.clone(), *i)).collect();
    o
}

pub fn priced(mut o: Obligation, price: &str) -> Obligation {
    o.price = Some(dec(price));
    o
}

pub fn at(event: &str) -> Method {
    Method::PointInTime { event: s(event) }
}

pub fn contract(id: &str, customer: &str, date: Date, obligations: Vec<Obligation>) -> Contract {
    Contract {
        id: s(id),
        customer: s(customer),
        date,
        orders: vec![],
        obligations,
        price: None,
        discount_to: vec![],
        variable: vec![],
        financing: None,
        collectable: true,
        currency: None,
        origin: None,
        fees: vec![],
    }
}

pub fn create(k: &mut Kernel, c: Contract) -> Document {
    ok(k, &rev(RevenueRequest::Create(Box::new(c))))
}

pub fn run_of(date: Date) -> Request {
    rev(RevenueRequest::Run(RevenueRun { date, contract: None }))
}

pub fn fulfil_req(contract: &str, obligation: &str, date: Date, progress: Progress) -> Request {
    rev(RevenueRequest::Fulfil(Fulfilment { contract: s(contract), obligation: s(obligation), date, progress }))
}

pub fn fulfil(k: &mut Kernel, contract: &str, obligation: &str, date: Date, progress: Progress) -> Document {
    ok(k, &fulfil_req(contract, obligation, date, progress))
}

pub fn pct(p: &str) -> Progress {
    Progress::Percent(dec(p))
}

pub fn event(e: &str) -> Progress {
    Progress::Event(s(e))
}

pub fn modification(contract: &str, date: Date, kind: ModKind) -> Modification {
    Modification {
        contract: s(contract),
        date,
        kind,
        price: None,
        add: vec![],
        change: vec![],
        orders: vec![],
        variable: vec![],
        collectable: None,
        discount_to: None,
        new_contract: None,
    }
}

pub fn modify(k: &mut Kernel, m: Modification) -> Document {
    ok(k, &rev(RevenueRequest::Modify(Box::new(m))))
}
