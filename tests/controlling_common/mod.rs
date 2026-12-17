//! Test company for the controlling tests (the assets and controlling spec part B): the sample
//! company plus cost types, cost centres, internal orders, project elements, activity prices,
//! a overhead sheet, a product with bill of material and routing, production settings and
//! project-result-valuation keys. Amounts in INR; April-March year.
#![allow(dead_code)]

use ledger_kernel::controlling::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

pub const PLANT: &str = "P1";

fn el(name: &str, category: ElementCategory) -> CostElement {
    CostElement { name: s(name), category }
}

fn mt(description: &str, kind: MovementKind, modifier: &str) -> MovementType {
    MovementType {
        description: s(description),
        kind,
        modifier: Some(s(modifier)),
        reason_required: false,
        account_override_allowed: false,
        cost_center_required: false,
    }
}

pub fn pct(receiver: Receiver, p: &str) -> Distribution {
    Distribution { receiver, share: SettleShare::Percent(dec(p)), kind: RuleKind::Periodic, from: None, to: None }
}

pub fn order_master(description: &str, kind: OrderKind) -> OrderMaster {
    OrderMaster { description: s(description), kind, settlement_profile: Some(s("SP")), ..OrderMaster::default() }
}

pub fn wbs(description: &str, parent: Option<&str>) -> WbsElement {
    WbsElement {
        description: s(description),
        parent: parent.map(s),
        account_assignment: true,
        billing: false,
        profit_center: None,
        budget: Budget::default(),
        settlement: vec![],
        settlement_profile: Some(s("SP")),
        costing_sheet: None,
        results_analysis: None,
    }
}

pub fn ra_accounts() -> RaAccounts {
    RaAccounts {
        wip: s("843900"),
        wip_change: s("978400"),
        contract_asset: s("842700"),
        contract_liability: s("843000"),
        revenue_adjustment: s("861500"),
        loss_reserve: s("495400"),
        loss_expense: s("772400"),
        unrealised_reserve: s("497200"),
        unrealised_expense: s("774800"),
        down_payment_offset: Some(s("231010")),
    }
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    use AccountKind::Gl;
    for (no, name, auto, pl) in [
        ("840900", "Finished goods stock", true, false),
        ("840600", "Work in process (production)", true, false),
        ("843900", "Work in process (projects)", true, false),
        ("842700", "Contract assets", true, false),
        ("843000", "Contract liabilities", true, false),
        ("495400", "Provision for onerous contracts", true, false),
        ("497200", "Provision for unrealised costs", true, false),
        ("498100", "Provision for warranty claims", true, false),
        ("230530", "Advances from customers (projects)", false, false),
        ("231010", "Advances shown against contract assets", true, false),
        ("255700", "Deferred expenses", false, false),
        ("976600", "Factory output of production", false, true),
        ("973000", "Change in work in process (production)", true, true),
        ("978400", "Change in work in process (projects)", true, true),
        ("861500", "Revenue adjustment from project result valuation", true, true),
        ("772400", "Loss on onerous contracts", true, true),
        ("774800", "Unrealised costs", true, true),
        ("777200", "Warranty expense", true, true),
        ("736600", "Settlement of orders", false, true),
        ("972400", "Cost accounting reconciliation", true, true),
        ("993300", "Internal settlement (secondary)", false, true),
        ("606010", "Selling costs", false, true),
    ] {
        let mut a = Account::new(name, Gl, auto);
        if pl {
            a.pl_type = Some(s("X"));
        }
        c.accounts.insert(s(no), a);
    }
    c.series.insert(s("CO"), Series::new("CO", 8, false, None));
    c.materials.insert(
        s("FG-5"),
        Material {
            description: s("Machine"),
            valuation_class: s("FINISHED"),
            price_control: PriceControl::Standard,
            standard_price: Some(dec("5500")),
        },
    );
    c.materials.insert(
        s("SF-1"),
        Material { description: s("Sub-assembly"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    let rule = |key: AutoKey, class: Option<&str>, account: &str, modifier: Option<&str>| AccountRule {
        key,
        valuation_class: class.map(s),
        account: s(account),
        credit_account: None,
        modifier: modifier.map(s),
    };
    c.account_determination.push(rule(AutoKey::Stock, Some("FINISHED"), "840900", None));
    c.account_determination.push(rule(AutoKey::Offsetting, None, "976600", Some("ORDER")));
    c.movement_types.insert(s("GI_ORDER"), mt("Issue to order", MovementKind::Issue, "CONS"));
    c.movement_types.insert(s("GR_ORDER"), mt("Return from order", MovementKind::Receipt, "CONS"));
    c.movement_types.insert(s("101P"), mt("Receipt from production order", MovementKind::Receipt, "ORDER"));

    let mut co = ControllingConfig { doc_type: s("CO"), ..ControllingConfig::default() };
    use ElementCategory::*;
    for (no, name, cat) in [
        ("510900", "Material consumption", Primary),
        ("600500", "Office expenses", Primary),
        ("606010", "Selling costs", Primary),
        ("860500", "Sales revenue", Revenue),
        ("976600", "Factory output", Primary),
        ("736600", "Settlement of orders", ExternalSettlement),
        ("993300", "Internal settlement", InternalSettlement),
        ("941000", "Overhead", Overhead),
        ("942000", "Assessment", Assessment),
        ("943000", "Labour", ActivityAllocation),
    ] {
        co.cost_elements.insert(s(no), el(name, cat));
    }
    for (cc, pc, seg) in
        [("CC-100", "PC1", "SEG1"), ("CC-200", "PC1", "SEG1"), ("CC-300", "PC2", "SEG2"), ("CC-PROD", "PC1", "SEG1"), ("CC-OH", "PC1", "SEG1")]
    {
        co.cost_centers.insert(s(cc), CostCenterLink { profit_center: Some(s(pc)), segment: Some(s(seg)), lock_secondary: false });
    }
    co.budget_profiles.insert(
        s("B1"),
        BudgetProfile {
            tolerances: vec![
                BudgetTolerance { percent: dec("90"), action: BudgetAction::Warning },
                BudgetTolerance { percent: dec("110"), action: BudgetAction::Error },
            ],
            exempt: BTreeSet::new(),
            annual: true,
        },
    );
    co.budget_profiles.insert(
        s("OVERALL"),
        BudgetProfile {
            tolerances: vec![BudgetTolerance { percent: dec("100"), action: BudgetAction::Error }],
            exempt: BTreeSet::new(),
            annual: false,
        },
    );
    co.settlement_profiles.insert(
        s("SP"),
        SettlementProfile { internal_element: s("993300"), external_account: s("736600"), by_cost_element: false, area_exclusions: BTreeMap::new() },
    );
    co.settlement_profiles.insert(
        s("SPE"),
        SettlementProfile { internal_element: s("993300"), external_account: s("736600"), by_cost_element: true, area_exclusions: BTreeMap::new() },
    );

    let mut io1 = order_master("Trade fair stall", OrderKind::Overhead);
    io1.budget = Budget { annual: [(2026, dec("100000"))].into_iter().collect(), overall: None, profile: Some(s("B1")) };
    io1.settlement = vec![pct(Receiver::CostCenter(s("CC-100")), "70"), pct(Receiver::Account(s("255700")), "30")];
    co.orders.insert(s("IO-1"), io1);
    let mut io_s = order_master("Statistical: vehicle KA-01", OrderKind::Overhead);
    io_s.statistical = true;
    co.orders.insert(s("IO-S"), io_s);
    let mut io3 = order_master("Refurbish stock", OrderKind::Overhead);
    io3.settlement = vec![pct(Receiver::Material { material: s("M-100"), plant: s(PLANT) }, "100")];
    co.orders.insert(s("IO-3"), io3);
    let mut io4 = order_master("Repairs", OrderKind::Maintenance);
    io4.profit_center = Some(s("PC2"));
    io4.costing_sheet = Some(s("CS1"));
    io4.settlement = vec![
        Distribution {
            receiver: Receiver::Account(s("255700")),
            share: SettleShare::Amount(dec("1000")),
            kind: RuleKind::Periodic,
            from: None,
            to: None,
        },
        Distribution {
            receiver: Receiver::CostCenter(s("CC-100")),
            share: SettleShare::Equivalence(dec("2")),
            kind: RuleKind::Periodic,
            from: None,
            to: None,
        },
        Distribution {
            receiver: Receiver::Order(s("IO-1")),
            share: SettleShare::Equivalence(dec("1")),
            kind: RuleKind::Periodic,
            from: None,
            to: None,
        },
    ];
    co.orders.insert(s("IO-4"), io4);
    let mut io5 = order_master("Half rule", OrderKind::Overhead);
    io5.settlement = vec![pct(Receiver::CostCenter(s("CC-100")), "50")];
    co.orders.insert(s("IO-5"), io5);

    // Project P-1 with an overall budget at the top; C-1 customer project (percentage of
    // completion); W-1 customer project (work in process at actual cost).
    let mut p1 = wbs("Plant extension", None);
    p1.account_assignment = false;
    p1.budget = Budget { annual: BTreeMap::new(), overall: Some(dec("100000")), profile: Some(s("OVERALL")) };
    co.projects.insert(s("P-1"), p1);
    let mut p11 = wbs("Civil works", Some("P-1"));
    p11.settlement = vec![pct(Receiver::Account(s("255700")), "100")];
    co.projects.insert(s("P-1.1"), p11);
    co.projects.insert(s("P-1.2"), wbs("Machines", Some("P-1")));
    let mut c1 = wbs("Paper machine for customer C-1", None);
    c1.billing = true;
    c1.results_analysis = Some(ResultsAnalysisKey {
        method: RaMethod::Poc,
        planned_revenue: dec("5000000"),
        planned_cost: dec("4000000"),
        accounts: ra_accounts(),
        capitalisation: BTreeMap::new(),
        capitalise_optional: false,
        reserves: vec![],
        down_payment_accounts: [s("230530")].into_iter().collect(),
    });
    co.projects.insert(s("C-1"), c1);
    let mut w1 = wbs("Headbox rebuild", None);
    w1.billing = true;
    w1.results_analysis = Some(ResultsAnalysisKey {
        method: RaMethod::WipActualCost,
        planned_revenue: dec("1000000"),
        planned_cost: dec("800000"),
        accounts: ra_accounts(),
        capitalisation: [(s("606010"), Capitalisation::Prohibited)].into_iter().collect(),
        capitalise_optional: false,
        reserves: vec![RaReserve { name: s("WARRANTY"), percent: dec("1"), expense: s("777200"), provision: s("498100") }],
        down_payment_accounts: BTreeSet::new(),
    });
    co.projects.insert(s("W-1"), w1);

    co.activity_types.insert(s("LAB"), ActivityType { description: s("Machine hours"), element: s("943000") });
    co.activity_prices.push(ActivityPrice { cost_center: s("CC-PROD"), activity: s("LAB"), fiscal_year: 2026, price: dec("600") });
    co.costing_sheets.insert(
        s("CS1"),
        CostingSheet {
            rows: vec![OverheadRow { base: [s("510900")].into_iter().collect(), percent: dec("10"), credit: s("CC-OH"), element: s("941000") }],
        },
    );
    co.structures.push(ProductStructure {
        material: s("FG-5"),
        plant: s(PLANT),
        components: vec![production::BomItem { material: s("M-100"), quantity: dec("2") }],
        operations: vec![production::Operation { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec("2") }],
        costing_sheet: None,
    });
    co.production = Some(ProductionSettings {
        issue_movement: s("GI_ORDER"),
        return_movement: s("GR_ORDER"),
        receipt_movement: s("101P"),
        wip_account: s("840600"),
        wip_change_account: s("973000"),
        overdelivery_pct: Decimal::ZERO,
    });
    co.reconciliation_accounts = [
        (ControllingKind::Assessment, s("972400")),
        (ControllingKind::Settlement, s("972400")),
        (ControllingKind::ActivityAllocation, s("972400")),
        (ControllingKind::Overhead, s("972400")),
        (ControllingKind::Confirmation, s("972400")),
        (ControllingKind::ActivityPriceRevaluation, s("972400")),
    ]
    .into_iter()
    .collect();
    for a in
        ["333300", "336000", "336300", "330300", "337200", "330600", "330900", "564900", "952400", "406400", "408010", "621100", "516300", "672400"]
    {
        co.exempt_accounts.insert(s(a));
    }
    for a in ["331200", "331500", "973000", "978400", "861500", "772400", "774800", "777200", "972400", "993300"] {
        co.exempt_accounts.insert(s(a));
    }
    c.controlling = co;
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

/// Post and return the posting messages too.
pub fn ok_msgs(k: &mut Kernel, r: &Request) -> (Document, Vec<String>) {
    let p = engine::post(&k.config, &k.state, r).unwrap_or_else(|e| panic!("{e:?}"));
    let msgs = p.messages.iter().map(|m| format!("{} {}", m.rule, m.text)).collect();
    let doc = p.document.clone();
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    (doc, msgs)
}

/// The request is refused and nothing changes.
pub fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    e
}

pub fn controlling_refusal(e: Rejection) -> ControllingRejection {
    match e {
        Rejection::Controlling(x) => x,
        other => panic!("not a controlling rejection: {other:?}"),
    }
}

pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.balance(account).local
}

/// Local amount per account (summed).
pub fn by_account(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

pub fn amounts(pairs: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

pub fn ctrl_req(r: ControllingRequest) -> Request {
    Request::Controlling(r)
}

/// Balance of a cost object (company currency).
pub fn obj_bal(k: &Kernel, o: &Obj) -> Decimal {
    k.state.controlling.balance(o, None).local
}

/// Values of a cost object by element.
pub fn obj_values(k: &Kernel, o: &Obj) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = controlling::values(&k.state, o, None).into_iter().map(|(e, v)| (e, v.local)).collect();
    m.retain(|_, v| !v.is_zero());
    m
}

/// One journal line with optional cost objects.
pub struct L<'a> {
    pub account: &'a str,
    pub amount: &'a str,
    pub cc: Option<&'a str>,
    pub assign: Option<ControllingAssign>,
    pub partner: Option<&'a str>,
}

pub fn l<'a>(account: &'a str, amount: &'a str) -> L<'a> {
    L { account, amount, cc: None, assign: None, partner: None }
}

impl<'a> L<'a> {
    pub fn cc(mut self, c: &'a str) -> Self {
        self.cc = Some(c);
        self
    }
    pub fn order(mut self, o: &str) -> Self {
        self.assign = Some(ControllingAssign { order: Some(s(o)), ..self.assign.unwrap_or_default() });
        self
    }
    pub fn wbs(mut self, w: &str) -> Self {
        self.assign = Some(ControllingAssign { wbs: Some(s(w)), ..self.assign.unwrap_or_default() });
        self
    }
    pub fn partner(mut self, p: &'a str) -> Self {
        self.partner = Some(p);
        self
    }
}

pub fn journal(date: Date, lines: Vec<L>) -> Request {
    Request::Journal(Journal {
        doc_type: s("JE"),
        date,
        currency: s("INR"),
        text: s("test"),
        lines: lines
            .into_iter()
            .map(|x| JournalLine {
                account: s(x.account),
                partner: x.partner.map(s),
                amount: dec(x.amount),
                cost_center: x.cc.map(s),
                controlling: x.assign,
                ..Default::default()
            })
            .collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

pub fn status(o: Obj, date: Date, action: StatusAction) -> Request {
    ctrl_req(ControllingRequest::Status(StatusChange { object: o, date, action }))
}

pub fn release(k: &mut Kernel, o: Obj, date: Date) -> Document {
    ok(k, &status(o, date, StatusAction::Release))
}

pub fn settle(o: Obj, date: Date, full: bool) -> Request {
    ctrl_req(ControllingRequest::Settle(Settle { sender: o, date, full }))
}

pub fn reverse(document: &str, date: Date) -> Request {
    Request::Reversal(Reversal { document: s(document), date, reason: s("02") })
}

/// Initial stock entry (movement 561) of a material in the plant.
pub fn stock_in(k: &mut Kernel, material: &str, qty: &str, value: &str, date: Date) -> Document {
    ok(
        k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date,
            material: s(material),
            plant: s(PLANT),
            quantity: dec(qty),
            value: Some(dec(value)),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    )
}
