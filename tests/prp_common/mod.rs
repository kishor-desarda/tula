//! Shared helpers of the real-estate tests (tests/prp*.rs, the property spec).
//!
//! The sample company with asset accounting (INR, group currency USD; USD -> INR 83 from 1 Apr
//! 2026, 84 from 1 Dec 2026, 85 from 10 Dec 2026), lessor lease accounts, an output tax of 18 %
//! on rent and service charges ("RS"), an investment-property asset class ("IP", 30 years
//! straight line, no residual value) and the real-estate configuration: property TOWER
//! (investment property, cost model, asset IP-1) with units T-101 (600), T-102 (400) and T-103
//! (1,000), ANNEX (cost model, asset IP-2), STORE (cost model, asset IP-3), PARK, PARK2 and
//! PARK3 (fair value model).
#![allow(dead_code)]

use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{AssetAccountRule, AssetClass, AssetMaster, ClassKind, Terms};
use ledger_kernel::lease::{LRole, LeaseContract, LeaseRole, PaymentTax};
use ledger_kernel::property::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub const APR1: Date = Date::new(2026, 4, 1);

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

/// The first of the month `k` months after 1 April 2026.
pub fn month(k: u32) -> Date {
    APR1.add_months(k, Some(1))
}

fn component() -> TaxComponent {
    TaxComponent {
        key: s("OUT-RENT"),
        head: None,
        calc: Calc::Percent,
        rates: vec![(d(2020, 1, 1), dec("18"))],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

/// Straight-line 30 years in the book area, the class default elsewhere.
pub fn thirty_years() -> BTreeMap<String, Terms> {
    [(s("01"), Terms { key: s("SL"), life_years: 30, ..Terms::default() })].into_iter().collect()
}

/// An asset master of a class with 30 years straight line in the book area.
pub fn building(class: &str, description: &str) -> AssetMaster {
    AssetMaster { terms: thirty_years(), ..ax::asset_of(class, description) }
}

pub fn cfg() -> Config {
    let mut c = ax::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..gl(name) };
    for (no, name) in [("115000", "Investment property"), ("115900", "Investment property: accumulated depreciation")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
    }
    for (no, name) in [
        ("116000", "Investment property at fair value"),
        ("117000", "Assets held for sale"),
        ("117100", "Assets held for sale: reclassified from non-current assets"),
        ("117200", "Assets held for sale: write-down to fair value less costs to sell"),
        ("118000", "Goodwill"),
        ("141500", "Lease incentives granted to tenants"),
        ("146000", "Property held as inventory"),
        ("147000", "Inventories"),
        ("275500", "Output tax on rent"),
        ("282000", "Security deposits received"),
        ("282100", "Deferred rent (deposits)"),
        ("283000", "Service-charge advances received"),
        ("283100", "Sales-based rent advances received"),
        ("287200", "Liabilities held for sale"),
        ("287100", "Liabilities held for sale: reclassified from liabilities"),
        ("287500", "Trade payables of an operation"),
        ("427200", "Lease accruals"),
        ("291650", "Accrued sales-based rent"),
        ("316000", "Revaluation surplus (investment property)"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    for (no, name) in [
        ("474600", "Service costs to recharge"),
        ("474700", "Service costs borne by the owner"),
        ("491300", "Impairment of assets held for sale"),
        ("765000", "Interest on deposits received"),
        ("862500", "Operating lease income"),
        ("801650", "Sales-based rent"),
        ("801700", "Other property income"),
        ("802100", "Fair value gains and losses on investment property"),
        ("893500", "Gain or loss on disposal of property"),
    ] {
        c.accounts.insert(s(no), pl(name));
    }
    for p in ["C-2", "C-3"] {
        if let Some(x) = c.partners.get("C-1").cloned() {
            c.partners.insert(s(p), x);
        }
    }
    // Output tax on rent and service charges.
    c.tax.codes.insert(
        s("RS"),
        TaxCode {
            description: s("Output tax on rent"),
            kind: TaxKind::Output,
            country: None,
            supply: Supply::Taxable,
            components: vec![component()],
            tolerance_abs: None,
            tolerance_pct: None,
            deferred: false,
            gst: false,
            reverse_charge: false,
            lut_required: false,
            common_credit: false,
            valid_from: None,
            valid_to: None,
        },
    );
    c.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("275500"),
        credit_account: None,
        modifier: Some(s("OUT-RENT")),
    });
    // Lessor lease accounts.
    c.lease.accounts = [(LRole::Accrued, "427200"), (LRole::LeaseIncome, "862500"), (LRole::ExchangeDifference, "330600")]
        .into_iter()
        .map(|(r, a)| (r, s(a)))
        .collect();
    // Investment-property asset class: the building rules with its own accounts.
    let rules: Vec<AssetAccountRule> = c
        .assets
        .accounts
        .iter()
        .filter(|r| r.account_group == ax::BUILDINGS)
        .map(|r| AssetAccountRule {
            account_group: s("IPG"),
            account: match r.account.as_str() {
                "121200" => s("115000"),
                "122400" => s("115900"),
                a => s(a),
            },
            ..r.clone()
        })
        .collect();
    c.assets.accounts.extend(rules);
    c.assets.classes.insert(
        s("IP"),
        AssetClass {
            description: s("Investment property"),
            account_group: s("IPG"),
            kind: ClassKind::Normal,
            number_prefix: s("IP"),
            number_digits: 4,
            terms: [(s("01"), Terms { key: s("SL"), life_years: 30, ..Terms::default() }), (s("15"), Terms { key: s("IT15"), ..Terms::default() })]
                .into_iter()
                .collect(),
            locked: false,
        },
    );
    for (id, m) in [
        ("IP-1", building("IP", "Tower")),
        ("IP-2", building("IP", "Annex")),
        ("IP-3", building("IP", "Store")),
        ("B-1", building("BLD", "Office building")),
        ("B-2", building("BLD", "Annex, owner-occupied again")),
        ("B-3", building("BLD", "Warehouse")),
        ("B-4", building("BLD", "Car park, owner-occupied")),
        ("H-1", building("BLD", "Guest house")),
        ("H-2", building("BLD", "Training centre")),
    ] {
        c.assets.assets.insert(s(id), m);
    }
    let accounts: BTreeMap<PRole, String> = [
        (PRole::DepositReceived, "282000"),
        (PRole::DepositInterest, "765000"),
        (PRole::DeferredRent, "282100"),
        (PRole::Incentive, "141500"),
        (PRole::OtherIncome, "801700"),
        (PRole::ServiceAdvance, "283000"),
        (PRole::ServiceCost, "474600"),
        (PRole::OwnerServiceCost, "474700"),
        (PRole::InvestmentProperty, "116000"),
        (PRole::FairValueResult, "802100"),
        (PRole::RevaluationSurplus, "316000"),
        (PRole::DisposalResult, "893500"),
        (PRole::HeldForSale, "117000"),
        (PRole::HeldForSaleContra, "117100"),
        (PRole::HeldForSaleAllowance, "117200"),
        (PRole::HeldForSaleResult, "491300"),
        (PRole::LiabilitiesHeldForSale, "287200"),
        (PRole::LiabilitiesHeldForSaleContra, "287100"),
        (PRole::SalesRent, "801650"),
        (PRole::SalesRentAdvance, "283100"),
        (PRole::SalesRentAccrued, "291650"),
    ]
    .into_iter()
    .map(|(r, a)| (r, s(a)))
    .collect();
    let prop = |investment: bool, model: Model, asset: Option<&str>| Property { description: String::new(), investment, model, asset: asset.map(s) };
    let properties = [
        ("TOWER", prop(true, Model::Cost, Some("IP-1"))),
        ("ANNEX", prop(true, Model::Cost, Some("IP-2"))),
        ("STORE", prop(true, Model::Cost, Some("IP-3"))),
        ("PARK", prop(true, Model::FairValue, None)),
        ("PARK2", prop(true, Model::FairValue, None)),
        ("PARK3", prop(true, Model::FairValue, None)),
    ]
    .into_iter()
    .map(|(k, v)| (s(k), v))
    .collect();
    let unit = |area: &str| RentalUnit { property: s("TOWER"), description: String::new(), area: dec(area), measures: BTreeMap::new() };
    let units = [("T-101", unit("600")), ("T-102", unit("400")), ("T-103", unit("1000"))].into_iter().map(|(k, v)| (s(k), v)).collect();
    c.property = Some(PropertyConfig { accounts, properties, units, ..PropertyConfig::default() });
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

/// Post, apply and audit.
pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// A refusal: returns the rejection and checks that nothing changed.
pub fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

pub fn pr(r: PropertyRequest) -> Request {
    Request::Property(Box::new(r))
}

pub fn at(id: &str, date: Date) -> PropertyDate {
    PropertyDate { id: s(id), date }
}

/// Net document-currency amount per account of a document (debit positive).
pub fn net(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_default() += l.doc;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

/// Net company-currency amount per account of a document.
pub fn net_local(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_default() += l.local;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

/// Net group-currency amount per account of a document.
pub fn net_group(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_default() += l.group;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

pub fn want(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

/// Company-currency balance of an account over all documents.
pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.documents.values().flat_map(|d| d.lines.iter()).filter(|l| l.account == account).map(|l| l.local).sum()
}

/// A rental contract (lessor operating lease) of `months` months from 1 April 2026, rent per
/// month in advance, no escalation, no tax.
pub fn rent(id: &str, partner: &str, currency: &str, payment: &str, months: u32) -> LeaseContract {
    LeaseContract {
        id: s(id),
        role: LeaseRole::LessorOperating,
        partner: s(partner),
        partner_account: s("180300"),
        class: s("OFFICE"),
        currency: s(currency),
        start: APR1,
        months,
        payment: dec(payment),
        frequency_months: 1,
        in_arrears: false,
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        payments: vec![],
        rate: Decimal::ZERO,
        prepaid: Decimal::ZERO,
        direct_costs: Decimal::ZERO,
        incentives: Decimal::ZERO,
        restoration: Decimal::ZERO,
        offset_account: None,
        useful_life_months: None,
        exemption: None,
        asset_value: None,
        asset_carrying: None,
        security_deposit: None,
        head_lease: None,
        sale_leaseback: None,
        payment_tax: None,
    }
}

pub fn taxed() -> Option<PaymentTax> {
    Some(PaymentTax { tax_code: Some(s("RS")), withholding: false })
}

/// A letting of `unit` without deposit, incentive or service charges.
pub fn let_of(lease: LeaseContract, unit: &str) -> Letting {
    Letting { lease, unit: s(unit), deposit: None, incentive: None, service_charge: None, sales_rent: None }
}
