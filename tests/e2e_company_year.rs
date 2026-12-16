//! End to end: a generic mid-size Indian machinery manufacturer (MF01, INR, group currency USD) through the
//! fiscal year April 2026 - March 2027 with the modules on main working together, then a second
//! company (SV01) and the consolidation of both with the inter-company sale eliminated.
//!
//! The configuration is the union of the module test companies (assets, tax, materials,
//! sales, controlling), merged field by field (`merge`), so each module keeps the set-up its own
//! area tests prove. Every request is posted by a user under an authorisation policy, and the
//! audit (`check::audit`: balances, open items, stock, quality lots, controls trail, ...) runs
//! after every step. Expected figures are worked out by hand in the comments.
//!
//! Year in brief (amounts in INR):
//! * April: share capital 1,00,00,000; steel plates bought with GST and received into quality
//!   inspection; inspection decision; contract work with GST and TDS 194C; TDS deposited; annual
//!   maintenance contract billed (time-based revenue); asset A2 bought; project C-1 released.
//! * May: project costs and billing; project result valuation.
//! * August: machine A1 bought; production order for 10 machines; overhead; work in process.
//! * September: receipt at standard, variances settled; 8 machines sold with GST; delivery.
//! * October-December: customer pays; USD purchase revalued at 31 December; A2 sold.
//! * March: accrual, GR/IR regrouping, last runs, statutory reports, carry forward to 2027.

#[path = "cons_common/mod.rs"]
mod cons_c;
#[path = "controlling_common/mod.rs"]
mod controlling_c;
#[path = "materials_common/mod.rs"]
mod materials_c;
#[path = "sales_common/mod.rs"]
mod sales_c;
#[path = "tax_common/mod.rs"]
mod tax_c;

use ledger_kernel::assets::{sample as ax, AssetRequest};
use ledger_kernel::closing;
use ledger_kernel::consol::{self, ConsConfig, Item, ItemKind, MapRule, Method};
use ledger_kernel::controlling::{self, ControllingRequest, Obj, StatusAction, VarianceCategory};
use ledger_kernel::controls::{Activity, Controls, Grant, Range, Role, RoleAssignment, User};
use ledger_kernel::gl::model::{Entry, GlRequest};
use ledger_kernel::logistics::StockType;
use ledger_kernel::quality::{self, Bucket, DecisionMovement, InspectionSetup, LotOrigin, QualityRequest};
use ledger_kernel::sample::dec;
use ledger_kernel::statutory;
use ledger_kernel::tax::{LineTax, PartnerTax, TaxRequest};
use ledger_kernel::withholding::{self, Challan, PartnerWht, Recipient};
use ledger_kernel::*;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeMap;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn z() -> Decimal {
    Decimal::ZERO
}

// ---------------------------------------------------------------- configuration

/// Merge `m` (a module's test company) into `acc`, both derived from `base` (the sample
/// company): what `m` changed against the base is taken over; maps are merged key by key,
/// lists get the elements `m` added. A value both changed differently is reported.
fn merge(base: &Value, acc: &mut Value, m: &Value, path: &str, conflicts: &mut Vec<String>) {
    match (base, acc, m) {
        (Value::Object(b), Value::Object(a), Value::Object(mm)) => {
            for (k, mv) in mm {
                let p = format!("{path}/{k}");
                match (b.get(k), a.get_mut(k)) {
                    (Some(bv), Some(av)) => merge(bv, av, mv, &p, conflicts),
                    (None, Some(av)) => {
                        if av != mv {
                            if let (Value::Object(_), Value::Object(_)) = (&*av, mv) {
                                merge(&Value::Object(Default::default()), av, mv, &p, conflicts);
                            } else {
                                conflicts.push(p);
                                *av = mv.clone();
                            }
                        }
                    }
                    (_, None) => {
                        a.insert(k.clone(), mv.clone());
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(a), Value::Array(mm)) => {
            for x in mm {
                if !b.contains(x) && !a.contains(x) {
                    a.push(x.clone());
                }
            }
        }
        (b, a, mm) => {
            if mm != b {
                if a != b && a != mm {
                    conflicts.push(s(path));
                }
                *a = mm.clone();
            }
        }
    }
}

fn json(c: &Config) -> Value {
    serde_json::to_value(c).unwrap_or_else(|e| panic!("config to json: {e}"))
}

/// Accounts of the profit and loss statement (their balances go to retained earnings).
const PL: &[&str] = &[
    "510900", "516300", "517200", "600500", "603000", "605000", "605500", "621100", "641600", "664900", "672400", "333300", "336000", "336300",
    "337200", "330300", "330600", "330900", "331200", "331500", "406400", "408010", "564900", "952400", "860500", "861500", "865000", "736600",
    "772400", "774800", "777200", "957200", "972400", "973000", "973600", "976600", "978400", "993300", "648000", "606010", "623300", "690100",
    "954800", "841200", "841500", "841800", "974200", "974800", "975400",
];

/// The company: the module test companies merged; extra master data for the year.
fn company_config() -> (Config, Vec<String>) {
    let base = json(&ledger_kernel::sample::config());
    let mut acc = base.clone();
    let mut conflicts = Vec::new();
    // The modules take their account numbers and names from the standard chart, so no account
    // or material is defined twice differently (asserted in `run_year`).
    for c in [ax::config(), tax_c::cfg(), materials_c::cfg(), sales_c::cfg(), controlling_c::cfg()] {
        merge(&base, &mut acc, &json(&c), "", &mut conflicts);
    }
    let mut c: Config = serde_json::from_value(acc).unwrap_or_else(|e| panic!("merged config: {e}"));
    c.company = s("MF01");

    // A whole year open for every account kind, and the next year for the carry forward.
    c.periods = vec![];
    for y in [2026, 2027] {
        c.periods.push(PeriodRule::new(None, y, 1, 16));
        for k in [PeriodKind::Gl, PeriodKind::Vendor, PeriodKind::Customer, PeriodKind::Material] {
            c.periods.push(PeriodRule::new(Some(k), y, 1, 16));
        }
    }
    // Accounts of the year itself, named as in the standard chart (src/sample/chart.rs).
    let chart = |no: &str| ledger_kernel::sample::chart::account(no).unwrap_or_else(|| panic!("{no} not in the chart"));
    for no in ["452400", "202800", "421200"] {
        c.accounts.insert(s(no), chart(no));
    }
    for no in ["648000", "608000"] {
        c.accounts.insert(s(no), Account { pl_type: Some(s("X")), ..chart(no) });
    }
    // Contract work is a cost type of the projects too.
    c.controlling
        .cost_elements
        .insert(s("605000"), controlling::CostElement { name: s("Contract work"), category: controlling::ElementCategory::Primary });
    for a in PL {
        if let Some(x) = c.accounts.get_mut(*a) {
            x.pl_type = Some(s("X"));
        }
    }
    // The machine of production (FG-5, controlling) is sold like the headbox FG-1 of sales.
    if let Some(m) = c.sales.materials.get("FG-1").cloned() {
        c.sales.materials.insert(s("FG-5"), m);
    }
    // Machines and services: tax class G18, determined by the tax module at billing.
    for m in ["FG-1", "FG-5", "SV-1"] {
        if let Some(x) = c.sales.materials.get_mut(m) {
            x.tax_class = Some(s("G18"));
        }
    }
    // Contractor V-2 (Maharashtra): TDS 194C 2 %.
    c.partners.insert(
        s("V-2"),
        Partner {
            name: s("Erection contractor"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    c.tax.withholding.types.insert(s("194C"), tax_c::wtype("194C", "2"));
    c.tax.partners.insert(
        s("V-2"),
        PartnerTax {
            gstin: Some(s("27AABCV3333V1Z3")),
            state: Some(s("27")),
            pan: Some(s("AABCV3333V")),
            wht: vec![PartnerWht { wtype: s("194C"), recipient: Recipient::Company, exemption: None }],
            ..Default::default()
        },
    );
    // Overseas supplier in USD (no GST registration).
    c.partners.insert(
        s("V-US"),
        Partner {
            name: s("Precision bearings Inc."),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    // The subsidiary SV01 as a customer, trading partner SV01.
    c.partners.insert(
        s("C-SV01"),
        Partner {
            name: s("Machine services subsidiary"),
            kind: AccountKind::Customer,
            account: Some(s("180300")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: Some(CreditData { limit: dec("10000000"), risk_category: Some(s("LOW")), blocked: false, next_review: None, seasonal: None }),
            interest: None,
        },
    );
    c.tax.partners.insert(s("C-SV01"), PartnerTax { gstin: Some(s("27AABCP5555P1Z5")), state: Some(s("27")), ..Default::default() });
    c.sales
        .customers
        .insert(s("C-SV01"), ledger_kernel::sales::CustomerSales { account_group: Some(s("domestic")), price_group: None, head_office: None });
    c.gl.trading_partners.insert(s("C-SV01"), s("SV01"));

    // Quality: plates from purchase orders go to quality inspection.
    c.quality.setup.push(InspectionSetup {
        material: s("M-100"),
        plant: s("P1"),
        origin: LotOrigin::PurchaseReceipt,
        post_to_quality: true,
        skip: false,
        certificate: quality::CertificateControl::None,
        cost_center: Some(s("CC-100")),
    });
    for (b, mt) in [(Bucket::Unrestricted, "TR_QI_FREE"), (Bucket::Scrap, "GI_SCRAP"), (Bucket::Blocked, "TR_QI_BLOCKED")] {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from: StockType::Quality, movement: s(mt) });
    }
    // Assets: two machines in cost centre CC-100.
    c.assets.assets.insert(s("A1"), ax::machine("Paper machine line 2"));
    c.assets.assets.insert(s("A2"), ax::machine("Slitter rewinder"));

    c.controls = Some(Box::new(policy()));
    (c, conflicts)
}

/// Authorisations: the accountant (all postings), a clerk (journals on expense and vendor
/// accounts up to 50,000).
fn policy() -> Controls {
    let grant = |activity: Activity, f: &dyn Fn(&mut Grant)| {
        let mut g = Grant::new(activity);
        f(&mut g);
        g
    };
    let role = |grants: Vec<Grant>| Role { text: String::new(), grants, groups: vec![] };
    let user = |roles: &[&str]| User { roles: roles.iter().map(|r| RoleAssignment::always(r)).collect(), ..Default::default() };
    let roles = [
        ("ALL", role(vec![grant(Activity::Post, &|_: &mut Grant| {}), grant(Activity::Park, &|_: &mut Grant| {})])),
        (
            "CLERK",
            role(vec![grant(Activity::Post, &|g: &mut Grant| {
                g.transactions = vec![s("Journal")];
                g.doc_types = vec![s("JE")];
                g.accounts = vec![Range::new("510900", "664883"), Range::one("220900"), Range::one("421200")];
                g.max_document = Some(dec("50000"));
            })]),
        ),
    ];
    Controls {
        roles: roles.into_iter().map(|(n, r)| (s(n), r)).collect(),
        users: [("ACCT", user(&["ALL"])), ("CLERK1", user(&["CLERK"]))].into_iter().map(|(n, u)| (s(n), u)).collect(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------- posting

struct Co {
    k: Kernel,
}

fn ctx(user: &str, date: Date) -> Context {
    Context {
        user: Some(s(user)),
        today: Some(date),
        entered_at: Some(format!("{:04}-{:02}-{:02}T10:00:00+05:30", date.y, date.m, date.d)),
        ..Default::default()
    }
}

/// Posting date of a request (for the user context); the fiscal year's last day otherwise.
fn date_of(r: &Request) -> Date {
    serde_json::to_value(r).ok().and_then(|v| find_date(&v)).unwrap_or(d(2027, 3, 31))
}

fn find_date(v: &Value) -> Option<Date> {
    match v {
        Value::Object(m) => {
            for key in ["date", "key_date"] {
                if let Some(x) = m.get(key).and_then(|x| serde_json::from_value::<Date>(x.clone()).ok()) {
                    return Some(x);
                }
            }
            m.values().find_map(find_date)
        }
        Value::Array(a) => a.iter().find_map(find_date),
        _ => None,
    }
}

impl Co {
    fn new(c: Config) -> Self {
        Co { k: Kernel::new(c) }
    }

    fn audit(&self) {
        check::audit(&self.k.config, &self.k.state).unwrap_or_else(|e| panic!("audit: {e}"));
    }

    /// Post as the accountant; the audit must pass afterwards.
    fn ok(&mut self, r: &Request) -> Document {
        self.ok_as("ACCT", r)
    }

    fn ok_as(&mut self, user: &str, r: &Request) -> Document {
        let c = ctx(user, date_of(r));
        let doc = self.k.execute_with(r, &c).unwrap_or_else(|e| panic!("refused: {e:?}\nrequest: {r:?}"));
        self.audit();
        doc
    }

    fn refused_as(&mut self, user: &str, r: &Request) -> Rejection {
        let before = self.k.state.clone();
        let e = self.k.execute_with(r, &ctx(user, date_of(r))).err().unwrap_or_else(|| panic!("expected a refusal: {r:?}"));
        assert_eq!(self.k.state, before, "a refusal changed the state");
        e
    }

    fn bal(&self, account: &str) -> Decimal {
        self.k.state.balance(account).local
    }

    /// Sum of all balances (zero for balanced books).
    fn tb_total(&self) -> Decimal {
        self.k.config.accounts.keys().map(|a| self.bal(a)).sum()
    }

    fn profit(&self) -> Decimal {
        // Credit balances are negative: profit is minus the sum of the P&L balances.
        -self.k.config.accounts.iter().filter(|(_, a)| a.pl_type.is_some()).map(|(n, _)| self.bal(n)).sum::<Decimal>()
    }
}

fn by_account(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

fn amounts(pairs: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

fn item_on(doc: &Document, account: &str) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.account == account && l.open_item).unwrap_or_else(|| panic!("no open item on {account} in {}", doc.number));
    ItemRef { document: doc.number.clone(), line: l.no }
}

fn jl(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount: dec(amount), ..Default::default() }
}

fn journal(doc_type: &str, date: Date, currency: &str, lines: Vec<JournalLine>) -> Journal {
    Journal {
        doc_type: s(doc_type),
        date,
        currency: s(currency),
        text: String::new(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }
}

fn jr(doc_type: &str, date: Date, lines: Vec<JournalLine>) -> Request {
    Request::Journal(journal(doc_type, date, "INR", lines))
}

fn taxed(mut l: JournalLine, code: &str) -> JournalLine {
    l.tax = Some(LineTax::code(code));
    l
}

fn on_wbs(mut l: JournalLine, wbs: &str) -> JournalLine {
    l.controlling = Some(controlling::ControllingAssign { wbs: Some(s(wbs)), ..Default::default() });
    l
}

fn qreq(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn pay_bank(date: Date, account: &str, partner: &str, items: Vec<ItemRef>, bank: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: Some((s("111400"), dec(bank))),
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

// ---------------------------------------------------------------- the year

fn controlling_req(r: ControllingRequest) -> Request {
    Request::Controlling(r)
}

fn asset(r: AssetRequest) -> Request {
    Request::Asset(r)
}

/// Production order on FG-5 in plant P1 with the overhead overhead sheet CS1.
fn production_order(order: &str, qty: &str, date: Date) -> Request {
    controlling_req(ControllingRequest::ProductionOrder(Box::new(controlling::production::ProductionOrderCreate {
        order: s(order),
        material: s("FG-5"),
        plant: s("P1"),
        quantity: dec(qty),
        date,
        costing_sheet: Some(s("CS1")),
        profit_center: None,
        plan: vec![],
        plan_overhead: Decimal::ZERO,
    })))
}

fn estimate(action: controlling::EstimateAction, date: Date) -> Request {
    controlling_req(ControllingRequest::CostEstimate(controlling::CostEstimate { material: s("FG-5"), plant: s("P1"), date, action }))
}

/// A sales order of one item with a manual price (tax determined from the material's class).
fn sales_order(date: Date, customer: &str, material: &str, qty: &str, category: &str, price: &str) -> ledger_kernel::sales::SalesOrder {
    sales_c::so(date, customer, vec![sales_c::manual(sales_c::item(10, material, qty, category), "PRICE", price)])
}

/// Results of the year that later steps (company SV01, consolidation) need.
struct Year {
    a: Co,
    ic_invoice: Document,
}

fn run_year() -> Year {
    let (c, conflicts) = company_config();
    // The module test companies draw their accounts and materials from the standard chart
    // (src/sample/chart.rs, issue #266): none defines an account or a material differently.
    eprintln!("configuration conflicts: {conflicts:?}");
    let clashes: Vec<&String> = conflicts.iter().filter(|p| p.starts_with("/accounts/") || p.starts_with("/materials/")).collect();
    assert!(clashes.is_empty(), "accounts or materials defined differently by the module test companies: {clashes:?}");
    let mut a = Co::new(c);

    // ================================================================ April
    // Share capital 1,00,00,000; 50,00,000 invested in the subsidiary SV01.
    a.ok(&jr("JE", d(2026, 4, 1), vec![jl("111400", None, "10000000"), jl("452400", None, "-10000000")]));
    a.ok(&jr("JE", d(2026, 4, 1), vec![jl("202800", None, "5000000"), jl("111400", None, "-5000000")]));
    // Controls: the clerk may not post to share capital.
    let e = a.refused_as("CLERK1", &jr("JE", d(2026, 4, 1), vec![jl("111400", None, "1000"), jl("452400", None, "-1000")]));
    assert!(matches!(e, Rejection::NotAuthorised(_)), "{e:?}");

    // Service contract: annual maintenance for C-1, 1,20,000 for April 2026 - March 2027,
    // billed in advance with CGST 9 % + SGST 9 % (S1, intra-state): Dr C-1 1,41,600 / Cr
    // deferred revenue 1,20,000 / Cr CGST 10,800 / Cr SGST 10,800; recognised 10,000 a month.
    let mut amc_item = sales_c::manual(sales_c::item(10, "SV-1", "1", "TIME"), "PRICE", "120000");
    amc_item.service = Some((d(2026, 4, 1), 12));
    let amc = a.ok(&sales_c::order_req(sales_c::so(d(2026, 4, 1), "C-1", vec![amc_item])));
    let amc_inv = a.ok(&sales_c::bill_req(sales_c::billing("INV", d(2026, 4, 1), vec![sales_c::of_order(&amc)])));
    assert_eq!(by_account(&amc_inv), amounts(&[("180300", "141600"), ("272600", "-120000"), ("380900", "-10800"), ("381800", "-10800")]));

    // Projects released: customer project C-1 (percentage of completion) and civil works P-1.1.
    a.ok(&controlling_c::status(Obj::wbs("C-1"), d(2026, 4, 1), StatusAction::Release));
    a.ok(&controlling_c::status(Obj::wbs("P-1.1"), d(2026, 4, 1), StatusAction::Release));

    // Asset A2 (slitter) bought from V-1 for 1,20,000.
    let a2 = a.ok(&asset(AssetRequest::Acquisition(ax::acquisition("A2", d(2026, 4, 2), "120000"))));
    assert_eq!(by_account(&a2), amounts(&[("140710", "120000"), ("220900", "-120000")]));

    // Purchase: 100 steel plates (M-100) at 2,400 from V-1 (Maharashtra), input CGST 9 % +
    // SGST 9 % (P1) on the order line.
    a.ok(&materials_c::po_req(materials_c::order(
        "PO-100",
        "V-1",
        "INR",
        d(2026, 4, 5),
        vec![materials_c::with_line(materials_c::ol(10, "M-100", "100", "2400"), |l| l.tax_code = Some(s("P1")))],
    )));
    // Receipt into quality inspection: Dr stock 2,40,000 / Cr GR/IR 2,40,000; a lot opens.
    let g = a.ok(&materials_c::gr(d(2026, 4, 10), vec![materials_c::rl("PO-100", 10, "100")]));
    assert_eq!(by_account(&g), amounts(&[("441400", "240000"), ("270200", "-240000")]));
    let lot = ItemRef { document: g.number.clone(), line: 1 };
    assert_eq!(a.k.state.logistics.of_type(&a.k.state, "M-100", "P1", StockType::Quality), dec("100"));
    // Inspection decision: 98 accepted (quantity only), 2 scrapped at 2,400 to cost centre CC-100.
    let lp = |date: Date, bucket: Bucket, qty: &str| {
        qreq(QualityRequest::Post(quality::LotPosting {
            date,
            lot: lot.clone(),
            bucket,
            quantity: dec(qty),
            cost_center: None,
            reason: Some(s("inspection")),
            to_storage_location: None,
            to_material: None,
            order: None,
        }))
    };
    assert!(a.ok(&lp(d(2026, 4, 12), Bucket::Unrestricted, "98")).lines.is_empty());
    let scrap = a.ok(&lp(d(2026, 4, 12), Bucket::Scrap, "2"));
    assert_eq!(by_account(&scrap), amounts(&[("516300", "4800"), ("441400", "-4800")]));
    a.ok(&qreq(QualityRequest::Decide(quality::Decision {
        date: d(2026, 4, 12),
        lot: lot.clone(),
        code: s("A1"),
        valuation: quality::Valuation::Accepted,
        change: false,
    })));
    assert_eq!(a.k.state.logistics.of_type(&a.k.state, "M-100", "P1", StockType::Unrestricted), dec("98"));
    // Invoice for all 100: Dr GR/IR 2,40,000 / Dr CGST 21,600 / Dr SGST 21,600 / Cr V-1 2,83,200.
    let steel = a.ok(&materials_c::iv(d(2026, 4, 15), vec![materials_c::il("PO-100", 10, "100", "240000")]));
    assert_eq!(by_account(&steel), amounts(&[("270200", "240000"), ("232010", "21600"), ("235000", "21600"), ("220900", "-283200")]));

    // Contract work on project C-1 by V-2: 1,00,000 + GST 18,000, TDS 194C 2 % = 2,000 on the
    // value without GST: Dr contract work 1,00,000 / Dr CGST 9,000 / Dr SGST 9,000 / Cr V-2
    // 1,16,000 / Cr TDS payable 2,000.
    let cw = a.ok(&jr("PI", d(2026, 4, 20), vec![jl("220900", Some("V-2"), "-118000"), on_wbs(taxed(jl("605000", None, "100000"), "P1"), "C-1")]));
    assert_eq!(by_account(&cw), amounts(&[("605000", "100000"), ("232010", "9000"), ("235000", "9000"), ("220900", "-116000"), ("387200", "-2000")]));
    assert_eq!(cw.wht_items.len(), 1);

    // ================================================================ May - July
    // TDS deposited by challan on 7 May.
    let tds_item = ledger_kernel::tax::TaxRef { document: cw.number.clone(), index: 0 };
    let ch = a.ok(&Request::Tax(TaxRequest::Challan(Box::new(Challan {
        date: d(2026, 5, 7),
        doc_type: s("PY"),
        account: s("387200"),
        items: vec![tds_item],
        bank: s("111400"),
        challan: s("0510032-07052026-00011"),
        user_group: None,
    }))));
    assert_eq!(by_account(&ch), amounts(&[("387200", "2000"), ("111400", "-2000")]));
    // Suppliers paid.
    a.ok(&pay_bank(d(2026, 5, 10), "220900", "V-1", vec![item_on(&steel, "220900")], "283200"));
    a.ok(&pay_bank(d(2026, 5, 10), "220900", "V-2", vec![item_on(&cw, "220900")], "116000"));

    // Project C-1: materials and work from V-1, 9,00,000 + GST; billed 8,00,000 + GST.
    a.ok(&jr("PI", d(2026, 5, 12), vec![jl("220900", Some("V-1"), "-1062000"), on_wbs(taxed(jl("600500", None, "900000"), "P1"), "C-1")]));
    let pbill = a.ok(&jr("SI", d(2026, 5, 20), vec![jl("180300", Some("C-1"), "944000"), on_wbs(taxed(jl("860500", None, "-800000"), "S1"), "C-1")]));
    assert_eq!(by_account(&pbill), amounts(&[("180300", "944000"), ("860500", "-800000"), ("380900", "-72000"), ("381800", "-72000")]));
    // Project result valuation: cost 10,00,000 of 40,00,000 planned = 25 %: revenue 12,50,000, billed
    // 8,00,000: contract asset 4,50,000.
    let ra = a.ok(&controlling_req(ControllingRequest::ResultsAnalysis(controlling::RaRun { wbs: s("C-1"), date: d(2026, 5, 31) })));
    assert_eq!(by_account(&ra), amounts(&[("842700", "450000"), ("861500", "-450000")]));
    // C-1 pays the maintenance contract and the project invoice: 1,41,600 + 9,44,000.
    a.ok(&pay_bank(d(2026, 6, 15), "180300", "C-1", vec![item_on(&amc_inv, "180300"), item_on(&pbill, "180300")], "1085600"));
    // Civil works P-1.1: 50,000 + GST, settled to deferred expenses at the end of June.
    a.ok(&jr("PI", d(2026, 6, 20), vec![jl("220900", Some("V-1"), "-59000"), on_wbs(taxed(jl("600500", None, "50000"), "P1"), "P-1.1")]));
    let set = a.ok(&controlling_c::settle(Obj::wbs("P-1.1"), d(2026, 6, 30), false));
    assert_eq!(by_account(&set), amounts(&[("255700", "50000"), ("736600", "-50000")]));

    // ================================================================ August - September
    // Standard cost estimate of the machine: 2 plates at 2,400 + 2 hours at 600 = 6,000.
    a.ok(&estimate(controlling::EstimateAction::Mark, d(2026, 8, 1)));
    a.ok(&estimate(controlling::EstimateAction::Release, d(2026, 8, 1)));
    assert_eq!(a.k.config.materials.get("FG-5").and_then(|m| m.standard_price), Some(dec("5500")));
    // Machine A1 bought for 12,00,000.
    a.ok(&asset(AssetRequest::Acquisition(ax::acquisition("A1", d(2026, 8, 15), "1200000"))));
    // Production order for 10 machines.
    a.ok(&production_order("PO-1", "10", d(2026, 8, 3)));
    a.ok(&controlling_c::status(Obj::order("PO-1"), d(2026, 8, 3), StatusAction::Release));
    let iss = a.ok(&controlling_req(ControllingRequest::Issue(controlling::production::ComponentMovement {
        order: s("PO-1"),
        date: d(2026, 8, 4),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec("20"),
    })));
    assert_eq!(by_account(&iss), amounts(&[("510900", "48000"), ("441400", "-48000")]));
    // 22 machine hours at 600 (cost accounting only).
    let conf = a.ok(&controlling_req(ControllingRequest::Confirm(Box::new(controlling::Confirmation {
        order: s("PO-1"),
        date: d(2026, 8, 20),
        activities: vec![controlling::ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec("22") }],
        yield_quantity: dec("10"),
        scrap: Decimal::ZERO,
        final_confirmation: false,
        backflush: vec![],
    }))));
    assert!(conf.lines.is_empty());
    // Overhead 10 % of material 48,000 = 4,800; order 48,000 + 13,200 + 4,800 = 66,000.
    a.ok(&controlling_req(ControllingRequest::Overhead(controlling::OverheadRun { object: Obj::order("PO-1"), date: d(2026, 8, 31) })));
    assert_eq!(a.k.state.controlling.balance(&Obj::order("PO-1"), None).local, dec("66000"));
    let wip = a.ok(&controlling_req(ControllingRequest::Wip(controlling::WipRun { order: s("PO-1"), date: d(2026, 8, 31) })));
    assert_eq!(by_account(&wip), amounts(&[("840600", "66000"), ("973000", "-66000")]));
    // Receipt of 10 machines at the standard 6,000.
    let rec =
        a.ok(&controlling_req(ControllingRequest::Receipt(controlling::OrderReceipt { order: s("PO-1"), date: d(2026, 9, 2), quantity: dec("10") })));
    assert_eq!(by_account(&rec), amounts(&[("840900", "60000"), ("976600", "-60000")]));
    // Month end: work in process cancelled; variances 1,200 quantity (2 hours more) and 4,800
    // remaining (overhead not in the standard) settled to price differences.
    let wip = a.ok(&controlling_req(ControllingRequest::Wip(controlling::WipRun { order: s("PO-1"), date: d(2026, 9, 30) })));
    assert_eq!(by_account(&wip), amounts(&[("840600", "-66000"), ("973000", "66000")]));
    let v = controlling::production::variances(&a.k.config, &a.k.state, "PO-1").unwrap_or_else(|e| panic!("{e:?}"));
    let want: BTreeMap<VarianceCategory, Decimal> =
        [(VarianceCategory::InputQuantity, dec("1200")), (VarianceCategory::RemainingInput, dec("4800"))].into_iter().collect();
    assert_eq!(v, want);
    let st = a.ok(&controlling_c::settle(Obj::order("PO-1"), d(2026, 9, 30), true));
    assert_eq!(by_account(&st), amounts(&[("333300", "6000"), ("976600", "-6000")]));
    assert_eq!(a.k.state.controlling.balance(&Obj::order("PO-1"), None).local, Decimal::ZERO);
    a.ok(&controlling_c::status(Obj::order("PO-1"), d(2026, 9, 30), StatusAction::Close));

    // Sales: 8 machines to C-1 at 9,000. Delivery at the standard: Dr cost of sales 48,000 /
    // Cr finished goods 48,000; invoice Dr C-1 84,960 / Cr sales 72,000 / Cr CGST 6,480 / Cr
    // SGST 6,480.
    let so = a.ok(&sales_c::order_req(sales_order(d(2026, 9, 10), "C-1", "FG-5", "8", "STD", "9000")));
    let dl = a.ok(&sales_c::delivery_req(&so, d(2026, 9, 15), &[(10, "8")]));
    assert_eq!(by_account(&dl), amounts(&[("664900", "48000"), ("840900", "-48000")]));
    let sinv = a.ok(&sales_c::bill_req(sales_c::billing("INV", d(2026, 9, 15), vec![sales_c::of_delivery(&dl)])));
    assert_eq!(by_account(&sinv), amounts(&[("180300", "84960"), ("860500", "-72000"), ("380900", "-6480"), ("381800", "-6480")]));
    // Inter-company: 2 machines to the subsidiary SV01 at 9,000: 18,000 + GST 3,240.
    let ic = a.ok(&sales_c::order_req(sales_order(d(2026, 9, 18), "C-SV01", "FG-5", "2", "STD", "9000")));
    let icd = a.ok(&sales_c::delivery_req(&ic, d(2026, 9, 20), &[(10, "2")]));
    assert_eq!(by_account(&icd), amounts(&[("664900", "12000"), ("840900", "-12000")]));
    let ic_invoice = a.ok(&sales_c::bill_req(sales_c::billing("INV", d(2026, 9, 20), vec![sales_c::of_delivery(&icd)])));
    assert_eq!(by_account(&ic_invoice), amounts(&[("180300", "21240"), ("860500", "-18000"), ("380900", "-1620"), ("381800", "-1620")]));
    assert!(ic_invoice.lines.iter().filter(|l| l.account == "180300" || l.account == "860500").all(|l| l.trading_partner.as_deref() == Some("SV01")));

    // ================================================================ October - December
    a.ok(&pay_bank(d(2026, 10, 14), "180300", "C-1", vec![item_on(&sinv, "180300")], "84960"));
    // Project C-1: another 10,00,000 of cost (50 % complete), 12,00,000 billed in December.
    a.ok(&jr("PI", d(2026, 11, 5), vec![jl("220900", Some("V-1"), "-1180000"), on_wbs(taxed(jl("600500", None, "1000000"), "P1"), "C-1")]));
    a.ok(&jr("SI", d(2026, 12, 15), vec![jl("180300", Some("C-1"), "1416000"), on_wbs(taxed(jl("860500", None, "-1200000"), "S1"), "C-1")]));
    // Technical services from the USA: USD 1,000 at 83 = 83,000.
    let usd = a.ok(&Request::Journal(journal("PI", d(2026, 11, 10), "USD", vec![jl("220900", Some("V-US"), "-1000"), jl("608000", None, "1000")])));
    assert_eq!(by_account(&usd), amounts(&[("220900", "-83000"), ("608000", "83000")]));

    // ================================================================ month ends
    // Revenue of the maintenance contract (10,000 a month) and the depreciation run, every
    // month; A1 9,500 a month from August (9.5 % of 12,00,000), A2 950 a month (9.5 % of
    // 1,20,000).
    let mut month_ends = vec![];
    for (i, (y, m)) in
        [(2026, 4), (2026, 5), (2026, 6), (2026, 7), (2026, 8), (2026, 9), (2026, 10), (2026, 11), (2026, 12), (2027, 1), (2027, 2), (2027, 3)]
            .into_iter()
            .enumerate()
    {
        let last = Date::new(y, m, 1).add_days(31);
        let last = Date::new(last.y, last.m, 1).add_days(-1);
        month_ends.push((i as u32 + 1, last));
    }
    let mut depreciation = Decimal::ZERO;
    for (period, last) in &month_ends {
        let rr = a.ok(&sales_c::run_req(*last));
        assert_eq!(by_account(&rr), amounts(&[("272600", "10000"), ("865000", "-10000")]), "revenue run {last:?}");
        // (The December run comes before A2 is sold.)
        let run = a.ok(&asset(AssetRequest::Run(ax::run(2026, *period))));
        depreciation += run.lines.iter().filter(|l| l.account == "641600").map(|l| l.local).sum::<Decimal>();
        if *period == 9 {
            // FX valuation of the USD payable at 85 (31 December): loss 2,000, reversed 1 January.
            let fx = a.ok(&Request::FxValuation(FxValuation {
                method: s("INDAS"),
                key_date: *last,
                posting_date: None,
                reversal_date: None,
                account: s("220900"),
                currency: s("USD"),
            }));
            assert_eq!(by_account(&fx), amounts(&[("331200", "2000"), ("221800", "-2000")]));
            // A2 sold to C-1 for 1,00,000 after nine months.
            a.ok(&asset(AssetRequest::Retirement(ax::sale("A2", *last, "100000"))));
            for r in closing::due_reversals(&a.k.state, d(2027, 1, 1), "02") {
                a.ok(&r);
            }
            // The supplier paid in January at 85: realised loss 2,000.
            let pay = a.ok(&Request::Clearing(Clearing {
                currency: s("USD"),
                bank: Some((s("111400"), dec("1000"))),
                ..match pay_bank(d(2027, 1, 15), "220900", "V-US", vec![item_on(&usd, "220900")], "1000") {
                    Request::Clearing(c) => c,
                    _ => unreachable!(),
                }
            }));
            assert_eq!(by_account(&pay).get("111400"), Some(&dec("-85000")));
        }
    }
    // A1: 8 x 9,500 = 76,000; A2: 9 x 950 = 8,550 (to its sale).
    assert_eq!(depreciation, dec("84550"));

    // ================================================================ March: year end
    // A receipt not yet invoiced: 10 plates at 2,500 (into quality inspection).
    a.ok(&materials_c::po_req(materials_c::order(
        "PO-101",
        "V-1",
        "INR",
        d(2027, 3, 20),
        vec![materials_c::with_line(materials_c::ol(10, "M-100", "10", "2500"), |l| l.tax_code = Some(s("P1")))],
    )));
    a.ok(&materials_c::gr(d(2027, 3, 25), vec![materials_c::rl("PO-101", 10, "10")]));
    // Project result valuation at the year end: 20,00,000 of 40,00,000 = 50 %: revenue 25,00,000,
    // billed 20,00,000: contract asset 5,00,000, 50,000 more.
    let ra = a.ok(&controlling_req(ControllingRequest::ResultsAnalysis(controlling::RaRun { wbs: s("C-1"), date: d(2027, 3, 31) })));
    assert_eq!(by_account(&ra), amounts(&[("842700", "50000"), ("861500", "-50000")]));
    // Accrued audit fee 50,000 by the clerk (within the limit), reversed on 1 April; more than
    // 50,000 is refused.
    let accrual = |amount: &str| {
        let neg = format!("-{amount}");
        Request::Gl(GlRequest::Entry(Entry {
            reverse_on: Some(d(2027, 4, 1)),
            reverse_reason: Some(s("02")),
            ..Entry::new(journal("JE", d(2027, 3, 31), "INR", vec![jl("648000", None, amount), jl("421200", None, &neg)]))
        }))
    };
    let e = a.refused_as("CLERK1", &accrual("60000"));
    assert!(matches!(e, Rejection::AmountAboveUserLimit { .. }), "{e:?}");
    a.ok_as("CLERK1", &accrual("50000"));
    // GR/IR regrouping: the 25,000 received but not invoiced.
    let rg = a.ok(&Request::GrirRegroup(KeyDate { date: d(2027, 3, 31) }));
    assert_eq!(rg.lines.iter().filter(|l| l.account == "270800").map(|l| l.local).sum::<Decimal>(), dec("-25000"));

    Year { a, ic_invoice }
}

/// Profit of MF01 for the year, by hand:
/// income: maintenance 1,20,000; sales 72,000 + 18,000; project billing 8,00,000 + 12,00,000;
/// project result valuation 4,50,000 + 50,000; production (absorbed labour and overhead 18,000 less
/// variance 6,000) 12,000 = 27,22,000.
/// expenses: scrap 4,800; cost of sales 60,000; project costs 20,00,000 (P-1.1's 50,000 is
/// settled to the balance sheet); depreciation A1 76,000; A2 cost less proceeds 20,000
/// (depreciation and loss on sale together); exchange loss 2,000; audit fee 50,000;
/// technical services 83,000 = 22,95,800.
const PROFIT_A: &str = "426200";

#[test]
fn e2e_company_year() {
    let y = run_year();
    let a = &y.a;
    let cfg = &a.k.config;
    let st = &a.k.state;

    // Trial balance: the sum of all balances is zero, debits equal credits.
    assert_eq!(a.tb_total(), z());
    let tb = closing::trial_balance(cfg, st, 2026, d(2027, 3, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    let debit: Decimal = tb.iter().map(|r| r.debit).sum();
    let credit: Decimal = tb.iter().map(|r| r.credit).sum();
    assert_eq!(debit, credit);
    assert_eq!(tb.iter().map(|r| r.closing).sum::<Decimal>(), z());

    // Key figures.
    assert_eq!(a.profit(), dec(PROFIT_A));
    // Bank: 1,00,00,000 - 50,00,000 - 2,83,200 - 1,16,000 - 2,000 + 10,85,600 + 84,960 - 85,000.
    assert_eq!(a.bal("111400"), dec("5684360"));
    // Inventory: 78 plates at 2,400 and 10 at 2,500 (in inspection); no machines left.
    assert_eq!(a.bal("441400"), dec("212200"));
    assert_eq!(a.bal("840900"), z());
    assert_eq!(a.bal("840600"), z());
    // Customers: C-1 (A2 1,00,000; December billing 14,16,000) and SV01 21,240.
    assert_eq!(a.bal("180300"), dec("1537240"));
    // Vendors: V-1 1,20,000 + 10,62,000 + 59,000 + 12,00,000 + 11,80,000.
    assert_eq!(a.bal("220900"), dec("-3621000"));
    // Fixed assets: A1 12,00,000 less 76,000.
    assert_eq!(a.bal("140710") + a.bal("141400"), dec("1124000"));
    // GST: output CGST 10,800 + 72,000 + 6,480 + 1,620 + 1,08,000 = 1,98,900; input CGST
    // 21,600 + 9,000 + 81,000 + 4,500 + 90,000 = 2,06,100: a net credit of 7,200 per head.
    assert_eq!(a.bal("380900"), dec("-198900"));
    assert_eq!(a.bal("232010"), dec("206100"));
    assert_eq!(a.bal("381800") + a.bal("235000"), dec("7200"));
    // TDS deducted and deposited.
    assert_eq!(a.bal("387200"), z());
    // Maintenance revenue fully recognised; contract asset of the project.
    assert_eq!(a.bal("272600"), z());
    assert_eq!(a.bal("842700"), dec("500000"));

    // Statutory: GST summary return of April (3.1 (a) outward, 4 (A)(5) credit).
    let apr = statutory::gst::Period { registration: None, from: d(2026, 4, 1), to: d(2026, 4, 30) };
    let sum = statutory::gst::summary(cfg, st, &apr);
    assert_eq!((sum.outward_taxable.taxable, sum.outward_taxable.cgst, sum.outward_taxable.sgst), (dec("120000"), dec("10800"), dec("10800")));
    assert_eq!((sum.itc_other.taxable, sum.itc_other.cgst, sum.itc_other.sgst), (dec("340000"), dec("30600"), dec("30600")));
    // The whole year: outward 22,10,000, credit 22,90,000; return and ledger agree.
    let fy = statutory::gst::Period { registration: None, from: d(2026, 4, 1), to: d(2027, 3, 31) };
    let sum = statutory::gst::summary(cfg, st, &fy);
    assert_eq!((sum.outward_taxable.taxable, sum.outward_taxable.cgst), (dec("2210000"), dec("198900")));
    assert_eq!((sum.itc_other.taxable, sum.itc_other.cgst), (dec("2290000"), dec("206100")));
    for (head, statement, summary, ledger) in statutory::gst::reconcile(cfg, st, &fy) {
        assert_eq!((statement, summary), (ledger, ledger), "GST {head}: statement, summary and ledger differ");
    }
    // TDS return 26Q of the first quarter: one deduction, 2,000 on 1,00,000, with its challan.
    let q1 = withholding::quarterly_return(cfg, st, "26Q", 2026, 1).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(q1.len(), 1);
    let r = q1.first().unwrap_or_else(|| panic!("no row"));
    assert_eq!((r.section.as_str(), r.base, r.amount.abs(), r.challan.is_some()), ("194C", dec("100000"), dec("2000"), true));

    // Schedule III (Division II): balance sheet and profit from the ledger; it balances.
    let mut c2 = cfg.clone();
    c2.gl.statement_versions.insert(s("DIV2"), statutory::sch3::division_ii(sch3_assignments(cfg)));
    let (rows, check) = statutory::sch3::statement(&c2, st, "DIV2", 2026, d(2027, 3, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(check.balanced, "{check:?}");
    assert_eq!(check.profit, dec(PROFIT_A));
    // Assets: bank 56,84,360 + investment 50,00,000 + receivables 15,37,240 + inventories
    // 2,12,200 + fixed assets 11,24,000 + contract asset 5,00,000 + deferred expense 50,000 +
    // input GST 4,12,200 (output GST 3,97,800 is a liability; each account on its own) + GR/IR
    // adjustment 25,000 (against GR/IR 25,000 and goods received not invoiced 25,000) =
    // 1,45,45,000.
    assert_eq!(check.assets, dec("14545000"));
    let node = |n: &str| rows.iter().find(|r| r.node == n).map_or(z(), |r| r.amount);
    assert_eq!(node("A.C.INV"), dec("212200"));
    assert_eq!(node("EL.EQ.SH"), dec("-10000000"));

    // Year end: carry forward to 2027; the profit opens in retained earnings.
    let open = closing::carry_forward(cfg, st, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let re: Decimal = open.lines.iter().filter(|l| l.account == "473310").map(|l| l.local).sum();
    assert_eq!(re, -dec(PROFIT_A));
    assert!(open.lines.iter().all(|l| cfg.accounts.get(&l.account).is_some_and(|x| x.pl_type.is_none())));
    assert_eq!(open.lines.iter().map(|l| l.local).sum::<Decimal>(), z());
    let bank: Decimal = open.lines.iter().filter(|l| l.account == "111400").map(|l| l.local).sum();
    assert_eq!(bank, dec("5684360"));
}

/// Every account of the chart on a Division II node.
fn sch3_assignments(cfg: &Config) -> Vec<ledger_kernel::gl::model::StatementAssignment> {
    let one = |a: &str, debit: &str, credit: Option<&str>, by_partner: bool| ledger_kernel::gl::model::StatementAssignment {
        from_account: s(a),
        to_account: s(a),
        debit_node: s(debit),
        credit_node: credit.map(s),
        by_partner,
    };
    cfg.accounts
        .iter()
        .map(|(no, acc)| {
            let n = no.as_str();
            if acc.pl_type.is_some() {
                let node = match n {
                    "860500" | "861500" | "865000" => "PL.REV",
                    "510900" | "516300" | "664900" => "PL.MAT",
                    "641600" => "PL.DEP",
                    "973000" | "976600" => "PL.CHG",
                    _ => "PL.OTH",
                };
                return one(n, node, None, false);
            }
            match n {
                "111400" => one(n, "A.C.CASH", None, false),
                "180300" => one(n, "A.C.TR", Some("EL.CL.OTH"), true),
                "220900" => one(n, "A.C.OTH", Some("EL.CL.TP.OTH"), true),
                "202800" => one(n, "A.NC.FIN", None, false),
                "452400" => one(n, "EL.EQ.SH", None, false),
                "473310" => one(n, "EL.EQ.OTH", None, false),
                "441400" | "840300" | "840900" | "840600" | "842400" => one(n, "A.C.INV", Some("A.C.INV"), false),
                _ if n.starts_with("14") || n.starts_with("12") => one(n, "A.NC.PPE", Some("A.NC.PPE"), false),
                _ => one(n, "A.C.OTH", Some("EL.CL.OTH"), false),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- second company, group

/// SV01: a service company in Maharashtra, 100 % owned by MF01 from 1 April 2026: capital
/// 50,00,000; services sold 5,00,000 + GST; costs 3,00,000 + GST; the two machines bought
/// from MF01 (18,000 + GST) expensed. Profit 1,82,000.
fn company_b() -> Co {
    let mut c = tax_c::cfg();
    c.company = s("SV01");
    c.periods = vec![];
    for y in [2026, 2027] {
        c.periods.push(PeriodRule::new(None, y, 1, 16));
        for k in [PeriodKind::Gl, PeriodKind::Vendor, PeriodKind::Customer, PeriodKind::Material] {
            c.periods.push(PeriodRule::new(Some(k), y, 1, 16));
        }
    }
    c.accounts.insert(s("452400"), ledger_kernel::sample::chart::account("452400").unwrap_or_else(|| panic!("310000 not in the chart")));
    c.partners.insert(
        s("V-MF01"),
        Partner {
            name: s("Parent: machinery manufacturer"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    c.tax.partners.insert(s("V-MF01"), PartnerTax { gstin: Some(s("27AAACP1234A1Z5")), state: Some(s("27")), ..Default::default() });
    c.gl.trading_partners.insert(s("V-MF01"), s("MF01"));
    let mut b = Co { k: Kernel::new(c) };
    let ok = |b: &mut Co, r: &Request| {
        let doc = b.k.execute(r).unwrap_or_else(|e| panic!("SV01 refused: {e:?}"));
        b.audit();
        doc
    };
    ok(&mut b, &jr("JE", d(2026, 4, 1), vec![jl("111400", None, "5000000"), jl("452400", None, "-5000000")]));
    ok(&mut b, &jr("SI", d(2026, 6, 30), vec![jl("180300", Some("C-1"), "590000"), taxed(jl("860500", None, "-500000"), "S1")]));
    ok(&mut b, &jr("PI", d(2026, 7, 31), vec![jl("220900", Some("V-1"), "-354000"), taxed(jl("600500", None, "300000"), "P1")]));
    let ic = ok(&mut b, &jr("PI", d(2026, 9, 22), vec![jl("220900", Some("V-MF01"), "-21240"), taxed(jl("600500", None, "18000"), "P1")]));
    assert!(ic.lines.iter().filter(|l| l.account == "220900" || l.account == "600500").all(|l| l.trading_partner.as_deref() == Some("MF01")));
    assert_eq!(b.tb_total(), z());
    assert_eq!(b.profit(), dec("182000"));
    b
}

fn item(name: &str, kind: ItemKind) -> Item {
    Item { name: s(name), kind, partner_required: false, oci: false, not_reclassified: false, cash_flow: None }
}

/// Group chart: every account of both companies mapped to an item.
fn group_item(cfg: &Config, no: &str) -> &'static str {
    let pl = cfg.accounts.get(no).is_some_and(|a| a.pl_type.is_some());
    match no {
        "860500" | "861500" | "865000" => "PL-REV",
        _ if pl => "PL-OPEX",
        "111400" => "BS-CASH",
        "180300" => "BS-REC",
        "220900" => "BS-PAY",
        "202800" => "BS-INV",
        "452400" => "EQ-CAP",
        "473310" => "EQ-RE",
        "441400" | "840300" | "840900" | "840600" => "BS-STOCK",
        _ if no.starts_with("14") || no.starts_with("12") => "BS-PPE",
        _ => "BS-OTH",
    }
}

#[test]
fn e2e_group_consolidation() {
    let y = run_year();
    let b = company_b();
    let profit_a = y.a.profit();
    assert_eq!(profit_a, dec(PROFIT_A));
    assert_eq!(y.ic_invoice.lines.iter().find(|l| l.account == "860500").map(|l| l.local), Some(dec("-18000")));

    let mut cc: ConsConfig = cons_c::config(vec![
        cons_c::unit("MF01", Method::Parent, "100"),
        consol::Unit {
            acquisition: Some(consol::Acquisition {
                date: d(2026, 4, 1),
                ..cons_c::acquisition("5000000", "BS-INV", "1", &[("EQ-CAP", "-5000000")])
            }),
            ..cons_c::unit("SV01", Method::Full, "100")
        },
    ]);
    for (k, it) in [("BS-REC", item("Trade receivables", ItemKind::Asset)), ("BS-PAY", item("Trade payables", ItemKind::Liability))] {
        cc.items.insert(s(k), it);
    }
    cc.items.insert(s("BS-OTH"), item("Other assets and liabilities", ItemKind::Asset));
    cc.mapping = vec![];
    for (code, k) in [("MF01", &y.a.k), ("SV01", &b.k)] {
        for no in k.config.accounts.keys() {
            cc.mapping.push(MapRule { company: Some(s(code)), from: no.clone(), to: no.clone(), item: s(group_item(&k.config, no)) });
        }
    }
    cc.eliminations = vec![cons_c::set("IC-BAL", &["BS-REC"], &["BS-PAY"]), cons_c::set("IC-PL", &["PL-REV"], &["PL-OPEX"])];
    let kernels: BTreeMap<String, Kernel> = [(s("MF01"), y.a.k.clone()), (s("SV01"), b.k.clone())].into_iter().collect();
    let r = consol::consolidate(&cc, &kernels, d(2027, 3, 31)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r.statement.iter().map(|x| x.total).sum::<Decimal>(), z(), "consolidated statement does not balance");
    // Inter-company sale eliminated: group revenue 27,10,000 + 5,00,000 - 18,000.
    assert_eq!(r.total("PL-REV"), dec("-3192000"));
    // Receivable 21,240 against SV01's payable: group receivables 15,37,240 - 21,240 + 5,90,000.
    assert_eq!(r.total("BS-REC"), dec("2106000"));
    // Investment against SV01's capital: no goodwill; group capital is MF01's.
    assert_eq!(r.total("BS-INV"), z());
    assert_eq!(r.total("BS-GW"), z());
    assert_eq!(r.total("EQ-CAP"), dec("-10000000"));
    // Consolidated profit 4,26,200 + 1,82,000; equity 1,00,00,000 + 6,08,200 (credit).
    let profit_group = dec(PROFIT_A) + dec("182000");
    let equity: Decimal = r
        .statement
        .iter()
        .filter(|x| cc.items.get(&x.item).is_some_and(|i| matches!(i.kind, ItemKind::Equity | ItemKind::Income | ItemKind::Expense)))
        .map(|x| x.total)
        .sum();
    assert_eq!(equity, -(dec("10000000") + profit_group));
}
