//! Shared group for the consolidation tests (the consolidation spec).
//!
//! Companies built from the sample company: parent GP01 (INR), GS01 (USD subsidiary), GS02
//! (INR subsidiary, 80 %), GS03 (INR, 75 % held by GS02), GA01 (INR associate, 30 %), GJ01
//! (INR joint operation, 50 %). Acquisitions on 31 March 2026, the fiscal year runs April to
//! March, the key date is 31 March 2027. Presentation currency INR; USD closing 84, average 82.
#![allow(dead_code)]

use ledger_kernel::consol::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub const ACQ: Date = Date::new(2026, 3, 31);
pub const NOV: Date = Date::new(2026, 11, 10);
pub const KEY: Date = Date::new(2027, 3, 31);

pub fn n(x: &str) -> Decimal {
    dec(x)
}

/// A company of the group in `currency`.
pub fn company(code: &str, currency: &str) -> Config {
    use AccountKind::*;
    let mut c = sample::config();
    c.company = s(code);
    c.local_currency = s(currency);
    if currency == "USD" {
        c.group_currency = s("INR");
    }
    c.rates.push(Rate {
        rate_type: s("M"),
        from: s("USD"),
        to: s("INR"),
        valid_from: Date::new(2026, 1, 1),
        rate: n("80"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
    for y in [2025, 2027] {
        c.periods.push(PeriodRule::new(None, y, 1, 16));
        c.periods.push(PeriodRule::new(Some(PeriodKind::Gl), y, 1, 16));
    }
    for (no, name) in [
        ("442800", "Stock"),
        ("202800", "Investment in subsidiaries"),
        ("203200", "Investment in associates"),
        ("187500", "Receivable from group companies"),
        ("275800", "Payable to group companies"),
        ("293300", "Plant and machinery"),
        ("340700", "Loans payable"),
        ("342100", "Loans receivable"),
        ("452400", "Share capital"),
        ("476600", "Dividends distributed"),
        ("821600", "Interest expense"),
        ("641600", "Depreciation"),
        ("894900", "Gain on sale of assets"),
        ("914900", "Dividend income"),
        ("934900", "Interest income"),
    ] {
        c.accounts.insert(s(no), Account::new(name, Gl, false));
    }
    c
}

/// Post a journal: (account, amount, trading partner).
pub fn post(k: &mut Kernel, date: Date, currency: &str, rate: Option<&str>, lines: &[(&str, &str, Option<&str>)]) -> Document {
    post_ref(k, date, currency, rate, None, lines)
}

pub fn post_ref(
    k: &mut Kernel,
    date: Date,
    currency: &str,
    rate: Option<&str>,
    reference: Option<&str>,
    lines: &[(&str, &str, Option<&str>)],
) -> Document {
    let req = Request::Journal(Journal {
        doc_type: s("JE"),
        date,
        currency: s(currency),
        text: String::new(),
        lines: lines.iter().map(|(a, x, tp)| JournalLine { account: s(a), amount: n(x), trading_partner: tp.map(s), ..Default::default() }).collect(),
        import: false,
        reference: reference.map(s),
        special_period: None,
        translation_date: None,
        rate: rate.map(n),
        number: None,
    });
    k.execute(&req).unwrap_or_else(|e| panic!("{e:?}"))
}

pub struct World {
    pub kernels: BTreeMap<String, Kernel>,
}

impl World {
    pub fn new() -> Self {
        let mut w = Self { kernels: BTreeMap::new() };
        let mut p = Kernel::new(company("GP01", "INR"));
        post(&mut p, ACQ, "INR", None, &[("111400", "1000000", None), ("452400", "-1000000", None)]);
        w.kernels.insert(s("GP01"), p);
        w
    }

    pub fn k(&mut self, c: &str) -> &mut Kernel {
        self.kernels.get_mut(c).unwrap_or_else(|| panic!("no company {c}"))
    }

    /// GS01 (USD): capital 500 at acquisition; in the year loan 400, revenue 300, expense 200.
    pub fn gs01(&mut self, consideration: &str) {
        let mut k = Kernel::new(company("GS01", "USD"));
        post(&mut k, ACQ, "USD", None, &[("111400", "500", None), ("452400", "-500", None)]);
        post(&mut k, NOV, "USD", None, &[("111400", "400", None), ("340700", "-400", None)]);
        post(&mut k, NOV, "USD", None, &[("111400", "300", None), ("860500", "-300", None)]);
        post(&mut k, NOV, "USD", None, &[("600500", "200", None), ("111400", "-200", None)]);
        self.kernels.insert(s("GS01"), k);
        post(self.k("GP01"), ACQ, "INR", None, &[("202800", consideration, None), ("111400", &format!("-{consideration}"), None)]);
    }

    /// GS02 (INR): capital 5,00,000 and earlier profit 2,00,000 at acquisition; profit 1,00,000.
    pub fn gs02(&mut self, consideration: &str) {
        let mut k = Kernel::new(company("GS02", "INR"));
        post(&mut k, ACQ, "INR", None, &[("111400", "500000", None), ("452400", "-500000", None)]);
        post(&mut k, ACQ, "INR", None, &[("111400", "200000", None), ("860500", "-200000", None)]);
        post(&mut k, NOV, "INR", None, &[("111400", "300000", None), ("860500", "-300000", None)]);
        post(&mut k, NOV, "INR", None, &[("600500", "200000", None), ("111400", "-200000", None)]);
        self.kernels.insert(s("GS02"), k);
        post(self.k("GP01"), ACQ, "INR", None, &[("202800", consideration, None), ("111400", &format!("-{consideration}"), None)]);
    }

    /// GS03 (INR), 75 % bought by GS02 for 1,50,000: capital 2,00,000; profit 40,000.
    pub fn gs03(&mut self) {
        let mut k = Kernel::new(company("GS03", "INR"));
        post(&mut k, ACQ, "INR", None, &[("111400", "200000", None), ("452400", "-200000", None)]);
        post(&mut k, NOV, "INR", None, &[("111400", "40000", None), ("860500", "-40000", None)]);
        self.kernels.insert(s("GS03"), k);
        post(self.k("GS02"), ACQ, "INR", None, &[("202800", "150000", None), ("111400", "-150000", None)]);
    }

    /// GA01 (INR associate), 30 % bought for 1,00,000: capital 3,00,000; profit 50,000.
    pub fn ga01(&mut self) {
        let mut k = Kernel::new(company("GA01", "INR"));
        post(&mut k, ACQ, "INR", None, &[("111400", "300000", None), ("452400", "-300000", None)]);
        post(&mut k, NOV, "INR", None, &[("111400", "80000", None), ("860500", "-80000", None)]);
        post(&mut k, NOV, "INR", None, &[("600500", "30000", None), ("111400", "-30000", None)]);
        self.kernels.insert(s("GA01"), k);
        post(self.k("GP01"), ACQ, "INR", None, &[("203200", "100000", None), ("111400", "-100000", None)]);
    }

    /// GJ01 (INR joint operation), 50 % for 1,00,000: capital 2,00,000; revenue 60,000, cost 20,000.
    pub fn gj01(&mut self) {
        let mut k = Kernel::new(company("GJ01", "INR"));
        post(&mut k, ACQ, "INR", None, &[("111400", "200000", None), ("452400", "-200000", None)]);
        post(&mut k, NOV, "INR", None, &[("111400", "60000", None), ("860500", "-60000", None)]);
        post(&mut k, NOV, "INR", None, &[("600500", "20000", None), ("111400", "-20000", None)]);
        self.kernels.insert(s("GJ01"), k);
        post(self.k("GP01"), ACQ, "INR", None, &[("202800", "100000", None), ("111400", "-100000", None)]);
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

fn item(name: &str, kind: ItemKind) -> Item {
    Item { name: s(name), kind, partner_required: false, oci: false, not_reclassified: false, cash_flow: None }
}

pub fn items() -> BTreeMap<String, Item> {
    use ItemKind::*;
    let mut m: BTreeMap<String, Item> = [
        ("BS-CASH", "Cash and bank", Asset),
        ("BS-STOCK", "Inventories", Asset),
        ("BS-INV", "Investment in subsidiaries", Asset),
        ("BS-INVA", "Investment in associates", Asset),
        ("BS-PPE", "Property, plant and equipment", Asset),
        ("BS-LOANREC", "Loans to group companies", Asset),
        ("BS-GW", "Goodwill", Asset),
        ("BS-DTA", "Deferred tax asset", Asset),
        ("BS-IMB", "Consolidation imbalance", Asset),
        ("BS-LOAN", "Borrowings", Liability),
        ("EQ-CAP", "Share capital", Equity),
        ("EQ-RE", "Retained earnings", Equity),
        ("EQ-DIV", "Dividends distributed", Equity),
        ("EQ-NCI", "Non-controlling interest", Equity),
        ("EQ-NCIP", "Profit attributable to NCI", Equity),
        ("EQ-CAPRES", "Capital reserve", Equity),
        ("EQ-REVAL", "Fair-value reserve at acquisition", Equity),
        ("PL-REV", "Revenue", Income),
        ("PL-GAIN", "Gain on sale of assets", Income),
        ("PL-DIVINC", "Dividend income", Income),
        ("PL-INTINC", "Interest income", Income),
        ("PL-ASSOC", "Share of profit of associates", Income),
        ("PL-COGS", "Cost of sales", Expense),
        ("PL-OPEX", "Other expenses", Expense),
        ("PL-INTEXP", "Finance costs", Expense),
        ("PL-DEP", "Depreciation", Expense),
        ("PL-TAX", "Tax expense", Expense),
        ("PL-IMP", "Impairment of goodwill", Expense),
        ("PL-ELIM", "Elimination differences", Expense),
        ("PL-MONET", "Gain or loss on the net monetary position", Expense),
    ]
    .into_iter()
    .map(|(k, name, kind)| (s(k), item(name, kind)))
    .collect();
    m.insert(s("EQ-FCTR"), Item { oci: true, ..item("Foreign currency translation reserve", Equity) });
    m.insert(s("BS-ICREC"), Item { partner_required: true, ..item("Receivables from group companies", Asset) });
    m.insert(s("BS-ICPAY"), Item { partner_required: true, ..item("Payables to group companies", Liability) });
    m
}

pub fn mapping() -> Vec<MapRule> {
    [
        ("111400", "BS-CASH"),
        ("442800", "BS-STOCK"),
        ("202800", "BS-INV"),
        ("203200", "BS-INVA"),
        ("187500", "BS-ICREC"),
        ("275800", "BS-ICPAY"),
        ("293300", "BS-PPE"),
        ("340700", "BS-LOAN"),
        ("342100", "BS-LOANREC"),
        ("452400", "EQ-CAP"),
        ("473310", "EQ-RE"),
        ("476600", "EQ-DIV"),
        ("510900", "PL-COGS"),
        ("600500", "PL-OPEX"),
        ("821600", "PL-INTEXP"),
        ("641600", "PL-DEP"),
        ("860500", "PL-REV"),
        ("894900", "PL-GAIN"),
        ("914900", "PL-DIVINC"),
        ("934900", "PL-INTINC"),
    ]
    .into_iter()
    .map(|(a, i)| MapRule { company: None, from: s(a), to: s(a), item: s(i) })
    .collect()
}

pub fn special() -> SpecialItems {
    SpecialItems {
        retained_earnings: s("EQ-RE"),
        translation_reserve: s("EQ-FCTR"),
        nci: s("EQ-NCI"),
        nci_profit: s("EQ-NCIP"),
        goodwill: s("BS-GW"),
        capital_reserve: s("EQ-CAPRES"),
        revaluation_reserve: s("EQ-REVAL"),
        elimination_difference: s("PL-ELIM"),
        inventory: s("BS-STOCK"),
        cost_of_sales: s("PL-COGS"),
        deferred_tax: Some(s("BS-DTA")),
        tax_expense: Some(s("PL-TAX")),
        impairment: Some(s("PL-IMP")),
        associates_profit: Some(s("PL-ASSOC")),
        dividend_income: vec![s("PL-DIVINC")],
        imbalance: Some(s("BS-IMB")),
        disposal_result: None,
        reclassification: None,
        remeasurement: None,
    }
}

pub fn unit(company: &str, method: Method, share: &str) -> Unit {
    Unit {
        company: s(company),
        method,
        share: n(share),
        held_by: None,
        trading_partner: None,
        translation: Translation::Rates,
        key_date: None,
        historical: BTreeMap::new(),
        opening: BTreeMap::new(),
        tax_rate: None,
        acquisition: None,
        disposal: None,
        hyperinflation: None,
    }
}

pub fn acquisition(consideration: &str, item: &str, rate: &str, equity: &[(&str, &str)]) -> Acquisition {
    Acquisition {
        date: ACQ,
        consideration: n(consideration),
        investment_item: s(item),
        rate: n(rate),
        equity: equity.iter().map(|(i, x)| (s(i), n(x))).collect(),
        fair_value: Vec::new(),
        nci: NciMeasure::Proportionate,
        changes: Vec::new(),
        previous: None,
        capital: Vec::new(),
        transfer: None,
        common_control: None,
    }
}

pub fn parent() -> Unit {
    unit("GP01", Method::Parent, "100")
}

/// GS01 at `share` %, bought for `consideration` at rate 80.
pub fn u_gs01(share: &str, consideration: &str) -> Unit {
    Unit { acquisition: Some(acquisition(consideration, "BS-INV", "80", &[("EQ-CAP", "-500")])), ..unit("GS01", Method::Full, share) }
}

/// GS02 at 80 %, bought for `consideration`.
pub fn u_gs02(consideration: &str) -> Unit {
    Unit {
        acquisition: Some(acquisition(consideration, "BS-INV", "1", &[("EQ-CAP", "-500000"), ("EQ-RE", "-200000")])),
        ..unit("GS02", Method::Full, "80")
    }
}

pub fn u_gs03() -> Unit {
    Unit {
        held_by: Some(s("GS02")),
        acquisition: Some(acquisition("150000", "BS-INV", "1", &[("EQ-CAP", "-200000")])),
        ..unit("GS03", Method::Full, "75")
    }
}

pub fn u_ga01() -> Unit {
    Unit { acquisition: Some(acquisition("100000", "BS-INVA", "1", &[("EQ-CAP", "-300000")])), ..unit("GA01", Method::Equity, "30") }
}

pub fn u_gj01(share: &str) -> Unit {
    Unit { acquisition: Some(acquisition("100000", "BS-INV", "1", &[("EQ-CAP", "-200000")])), ..unit("GJ01", Method::Proportional, share) }
}

pub fn config(units: Vec<Unit>) -> ConsConfig {
    ConsConfig {
        currency: s("INR"),
        decimals: 2,
        items: items(),
        mapping: mapping(),
        special: special(),
        units,
        rates: [(s("USD"), CurrencyRates { closing: n("84"), average: n("82") })].into_iter().collect(),
        period_rates: Vec::new(),
        eliminations: Vec::new(),
        inventory: Vec::new(),
        assets: Vec::new(),
        impairments: Vec::new(),
        net_investment_hedges: Vec::new(),
        entries: Vec::new(),
        tolerance: Decimal::ZERO,
        opening: None,
        opening_rates: BTreeMap::new(),
        treasury: Vec::new(),
        segments: BTreeMap::new(),
        investment_impairments: Vec::new(),
        deferred_tax: None,
    }
}

pub fn set(id: &str, left: &[&str], right: &[&str]) -> EliminationSet {
    EliminationSet {
        id: s(id),
        left: left.iter().map(|x| s(x)).collect(),
        right: right.iter().map(|x| s(x)).collect(),
        difference: None,
        currency_difference: None,
        side: DifferenceSide::Left,
    }
}

pub fn run(cfg: &ConsConfig, w: &World) -> ConsResult {
    run_at(cfg, w, KEY)
}

pub fn run_at(cfg: &ConsConfig, w: &World, key: Date) -> ConsResult {
    let r = consolidate(cfg, &w.kernels, key).unwrap_or_else(|e| panic!("{e}"));
    let total: Decimal = r.statement.iter().map(|x| x.total).sum();
    assert_eq!(total, Decimal::ZERO, "consolidated statements do not balance");
    r
}

pub fn refused(cfg: &ConsConfig, w: &World) -> Vec<String> {
    match consolidate(cfg, &w.kernels, KEY) {
        Err(ConsError::Problems(p)) => p,
        Ok(_) => panic!("expected the consolidation to be refused"),
    }
}

/// Lines of an entry as (unit, item, amount).
pub fn lines(e: &ConsEntry) -> Vec<(String, String, Decimal)> {
    e.lines.iter().map(|l| (l.unit.clone(), l.item.clone(), l.amount)).collect()
}

pub fn l(unit: &str, item: &str, x: &str) -> (String, String, Decimal) {
    (s(unit), s(item), n(x))
}
