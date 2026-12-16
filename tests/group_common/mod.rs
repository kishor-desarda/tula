//! Shared group for the multi-company and inter-company tests (the group design spec):
//! two companies PM01 and PM02 built from the sample company (INR, group currency USD,
//! USD 83 INR in November 2026), with company-pair clearing accounts, each other as customer
//! and vendor (trading partner from the partner master), inter-company billing settings,
//! stock in transit, asset accounts and the group's movement types.
#![allow(dead_code)]

use ledger_kernel::gl::model::{ChangeField, ChangeRule};
use ledger_kernel::group::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub const NOV10: Date = Date::new(2026, 11, 10);
pub const NOV20: Date = Date::new(2026, 11, 20);

/// Pair accounts: receivable from and payable to each affiliated company (PM01, PM02).
pub fn receivable(partner: &str) -> String {
    match &partner[2..] {
        "01" => s("272800"),
        "02" => s("273000"),
        x => panic!("no receivable account for company {x}"),
    }
}

pub fn payable(partner: &str) -> String {
    match &partner[2..] {
        "01" => s("276010"),
        "02" => s("276210"),
        x => panic!("no payable account for company {x}"),
    }
}

fn movement(description: &str, kind: MovementKind, modifier: &str) -> MovementType {
    MovementType {
        description: s(description),
        kind,
        modifier: Some(s(modifier)),
        reason_required: false,
        account_override_allowed: true,
        cost_center_required: false,
    }
}

/// One company of the group; `other` is the partner company; `usd` the USD -> INR rate.
pub fn company(code: &str, other: &str, usd: Option<&str>) -> Config {
    use AccountKind::*;
    let mut c = sample::config();
    c.company = s(code);
    if let Some(rate) = usd {
        for r in c.rates.iter_mut().filter(|r| r.from == "USD" && r.to == "INR") {
            r.rate = dec(rate);
        }
    }
    let gl = |name: &str| Account::new(name, Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, Gl, false) };
    for no in ["510900", "600500", "860500"] {
        if let Some(a) = c.accounts.get_mut(no) {
            a.pl_type = Some(s("X"));
        }
    }
    for (no, a) in [
        (receivable(other), Account { open_items: true, ..gl("Receivable from affiliated company") }),
        (payable(other), Account { open_items: true, ..gl("Payable to affiliated company") }),
        (s("976000"), pl("Inter-company revenue")),
        (s("894900"), pl("Gain on sale of assets")),
        (s("841200"), pl("Loss on sale of assets")),
        (s("293300"), gl("Plant and machinery")),
        (s("296600"), gl("Accumulated depreciation plant and machinery")),
        (s("448400"), gl("Stock in transit")),
    ] {
        c.accounts.insert(no, a);
    }
    let partner = |name: String, kind: AccountKind| Partner {
        name,
        kind,
        account: Some(s(if kind == Vendor { "220900" } else { "180300" })),
        tolerance_group: None,
        payment_terms: Some(s("N30")),
        bank_account: None,
        credit: None,
        interest: None,
    };
    c.partners.insert(format!("C-{other}"), partner(format!("{other} as customer"), Customer));
    c.partners.insert(format!("V-{other}"), partner(format!("{other} as vendor"), Vendor));
    c.gl.trading_partners.insert(format!("C-{other}"), s(other));
    c.gl.trading_partners.insert(format!("V-{other}"), s(other));
    c.gl.change_rules.push(ChangeRule { field: ChangeField::HeaderText, kind: None, not_if_cleared: false, not_if_period_closed: false });
    c.gl.change_rules.push(ChangeRule { field: ChangeField::Reference, kind: None, not_if_cleared: false, not_if_period_closed: false });
    for (code, m) in [
        ("Z41", movement("Issue to affiliated company", MovementKind::Issue, "CONS")),
        ("Z42", movement("Receipt from affiliated company", MovementKind::Receipt, "NOPO")),
        ("Z43", movement("Delivery (cost of sales)", MovementKind::Issue, "CONS")),
        ("Z44", movement("Return receipt (cost of sales)", MovementKind::Receipt, "CONS")),
    ] {
        c.movement_types.insert(s(code), m);
    }
    c
}

fn billing(seller: &str, buyer: &str) -> BillingSettings {
    BillingSettings {
        seller: s(seller),
        buyer: s(buyer),
        billing_doc_type: s("JE"),
        credit_doc_type: None,
        customer_account: s("180300"),
        customer: format!("C-{buyer}"),
        revenue: s("976000"),
        invoice_doc_type: s("JE"),
        vendor_account: s("220900"),
        vendor: format!("V-{seller}"),
        cost: s("510900"),
        transit: Some(s("448400")),
    }
}

pub fn group_config() -> GroupConfig {
    let pair = |c: &str, p: &str| PairAccounts {
        company: s(c),
        partner_company: s(p),
        receivable: receivable(p),
        payable: payable(p),
        receivable_partner: None,
        payable_partner: None,
    };
    GroupConfig {
        companies: [(s("PM01"), CompanySettings::default()), (s("PM02"), CompanySettings::default())].into_iter().collect(),
        clearing: vec![pair("PM01", "PM02"), pair("PM02", "PM01")],
        doc_type: s("JE"),
        billing: vec![billing("PM01", "PM02"), billing("PM02", "PM01")],
        stock: StockSettings { transfer_issue: s("Z41"), transfer_receipt: s("Z42"), delivery_issue: s("Z43"), return_receipt: s("Z44") },
    }
}

/// PM01 and PM02 (PM02 optionally with another USD rate).
pub fn group_with(pm02_usd: Option<&str>) -> Group {
    Group::new(group_config(), vec![Kernel::new(company("PM01", "PM02", None)), Kernel::new(company("PM02", "PM01", pm02_usd))])
}

pub fn group() -> Group {
    group_with(None)
}

pub fn audited(g: &Group) {
    audit::audit(g).unwrap_or_else(|e| panic!("{e}"));
}

/// Run a group function; on success audit the group.
pub fn ok<T>(g: &mut Group, f: impl FnOnce(&mut Group) -> Result<T, GroupRejection>) -> T {
    let out = f(g).unwrap_or_else(|e| panic!("{e:?}"));
    audited(g);
    out
}

/// A group function is refused and no company changes.
pub fn refused<T: std::fmt::Debug>(g: &mut Group, f: impl FnOnce(&mut Group) -> Result<T, GroupRejection>) -> GroupRejection {
    let before: Vec<State> = g.companies.values().map(|k| k.state.clone()).collect();
    let index = g.index.clone();
    let e = f(g).err().unwrap_or_else(|| panic!("expected a rejection"));
    let after: Vec<State> = g.companies.values().map(|k| k.state.clone()).collect();
    assert_eq!(before, after, "a refused group transaction changed a company");
    assert_eq!(index, g.index);
    e
}

pub fn jl(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount: dec(amount), ..Default::default() }
}

pub fn jr(doc_type: &str, date: Date, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: s(doc_type),
        date,
        currency: s("INR"),
        text: String::new(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// (account, partner, trading partner, document-currency amount) of every line.
pub fn lines(doc: &Document) -> Vec<(String, Option<String>, Option<String>, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.trading_partner.clone(), l.doc)).collect()
}

pub fn row(account: &str, partner: Option<&str>, tp: Option<&str>, amount: &str) -> (String, Option<String>, Option<String>, Decimal) {
    (s(account), partner.map(s), tp.map(s), dec(amount))
}

pub fn doc_of<'a>(docs: &'a [(String, Document)], company: &str, n: usize) -> &'a Document {
    docs.iter().filter(|(c, _)| c == company).map(|(_, d)| d).nth(n).unwrap_or_else(|| panic!("no document {n} of {company}"))
}

pub fn link(doc: &Document) -> &GroupLink {
    doc.group.as_deref().unwrap_or_else(|| panic!("document {} has no group link", doc.number))
}

pub fn stock(g: &Group, company: &str, material: &str, plant: &str) -> StockBalance {
    g.companies[company].state.stock_of(material, plant)
}

pub fn bal(g: &Group, company: &str, account: &str) -> Decimal {
    g.companies[company].state.balance(account).local
}

/// Initial stock: `qty` pieces of M-100 worth `value` in a plant of a company.
pub fn initial_stock(g: &mut Group, company: &str, plant: &str, qty: &str, value: &str) {
    let r = Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 11, 1),
        material: s("M-100"),
        plant: s(plant),
        quantity: dec(qty),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    });
    ok(g, |g| g.execute(company, &r));
}
