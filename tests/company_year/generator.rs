//! The sample company (a mid-size machinery manufacturer): one fiscal year, April 2026 to March
//! 2027, built month by month as requests to the kernel. Deterministic: no randomness, no clock.
//!
//! The generator executes each request as it goes (later requests need the numbers of earlier
//! documents), checks that it was accepted or refused as intended, runs the audit after every
//! month, and records every accepted request as an event. The events hold the business data
//! (quantities, prices, amounts, dates); the rates are in `Rates`. The test recomputes the year
//! from them with its own arithmetic.

use ledger_kernel::bank::{self, Match, Statement, StatementLine};
use ledger_kernel::closing::{self, FxRun};
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion, ExceptionReason, PaymentRun};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn dec(s: &str) -> Decimal {
    s.parse().unwrap_or_else(|e| panic!("bad decimal {s}: {e}"))
}

fn s(x: &str) -> String {
    x.to_string()
}

/// Day `d` of fiscal month `m` (0 = April 2026, 11 = March 2027, 12 = April 2027).
pub fn fd(m: usize, d: u32) -> Date {
    let cal = u32::try_from((m + 3) % 12 + 1).unwrap();
    let y = if m < 9 { 2026 } else { 2027 };
    Date::new(y, cal, d)
}

pub fn last(m: usize) -> Date {
    let x = fd(m, 1);
    Date::new(x.y, x.m, Date::days_in_month(x.y, x.m))
}

/// Fiscal month index of a date (0 = April).
pub fn fmonth(date: Date) -> usize {
    usize::try_from((date.m + 8) % 12).unwrap()
}

// ---------------------------------------------------------------- rates (business data)

/// Exchange rates of the year: a new rate on the 1st and on the 16th of every month.
pub struct Rates {
    pub usd: Vec<Decimal>,
    pub eur: Vec<Decimal>,
    pub jpy: Vec<Decimal>,
    pub eur_usd: Vec<Decimal>,
    pub jpy_usd: Vec<Decimal>,
}

const USD: [&str; 24] = [
    "83.00", "83.12", "83.20", "83.31", "83.45", "83.38", "83.60", "83.72", "83.75", "83.96", "84.10", "84.22", "84.40", "84.31", "84.25", "84.55",
    "84.80", "84.92", "85.10", "85.04", "85.35", "85.47", "85.60", "85.52",
];
const EUR: [&str; 24] = [
    "90.1234", "90.2810", "90.5000", "90.7425", "91.2000", "91.0550", "90.8000", "91.1275", "91.5500", "91.8040", "92.1000", "91.9330", "91.7500",
    "92.0615", "92.4000", "92.7780", "93.0500", "92.8260", "92.6000", "92.9935", "93.3000", "93.6120", "93.8500", "93.7045",
];
const JPY: [&str; 24] = [
    "0.5555", "0.5541", "0.5520", "0.5507", "0.5490", "0.5503", "0.5510", "0.5496", "0.5480", "0.5472", "0.5460", "0.5478", "0.5500", "0.5515",
    "0.5530", "0.5512", "0.5470", "0.5461", "0.5450", "0.5437", "0.5420", "0.5409", "0.5400", "0.5413",
];

impl Default for Rates {
    /// Three rates a month: the 1st, the 16th and the month-end closing rate (half-way to the
    /// next month's first rate; March: 16th rate + 0.2%).
    fn default() -> Self {
        let three = |a: &[&str; 24]| {
            let v: Vec<Decimal> = a.iter().copied().map(dec).collect();
            let mut out = Vec::with_capacity(36);
            for m in 0..12 {
                let (first, mid) = (v[2 * m], v[2 * m + 1]);
                let close = match v.get(2 * m + 2) {
                    Some(next) => ((mid + next) / Decimal::TWO).round_dp(4),
                    None => (mid * dec("1.002")).round_dp(4),
                };
                out.extend([first, mid, close]);
            }
            out
        };
        let (usd, eur, jpy) = (three(&USD), three(&EUR), three(&JPY));
        let eur_usd = eur.iter().zip(&usd).map(|(e, u)| (e / u).round_dp(4)).collect();
        let jpy_usd = jpy.iter().zip(&usd).map(|(j, u)| (j / u).round_dp(6)).collect();
        Self { usd, eur, jpy, eur_usd, jpy_usd }
    }
}

impl Rates {
    pub fn index(date: Date) -> usize {
        let close = date.d == Date::days_in_month(date.y, date.m);
        fmonth(date) * 3 + if close { 2 } else { usize::from(date.d >= 16) }
    }

    pub fn valid_from(i: usize) -> Date {
        match i % 3 {
            0 => fd(i / 3, 1),
            1 => fd(i / 3, 16),
            _ => last(i / 3),
        }
    }

    /// Company currency (INR) per unit of `cur`.
    pub fn local(&self, cur: &str, date: Date) -> Decimal {
        let i = Self::index(date);
        match cur {
            "INR" => Decimal::ONE,
            "USD" => self.usd[i],
            "EUR" => self.eur[i],
            "JPY" => self.jpy[i],
            _ => panic!("currency {cur}"),
        }
    }

    /// Group currency (USD) per unit of `cur`.
    pub fn group(&self, cur: &str, date: Date) -> Decimal {
        let i = Self::index(date);
        match cur {
            "USD" => Decimal::ONE,
            "INR" => Decimal::ONE / self.usd[i],
            "EUR" => self.eur_usd[i],
            "JPY" => self.jpy_usd[i],
            _ => panic!("currency {cur}"),
        }
    }
}

// ---------------------------------------------------------------- configuration

fn partner(name: &str, kind: AccountKind, terms: &str, bank: &str) -> Partner {
    Partner {
        name: s(name),
        kind,
        account: Some(s(if kind == AccountKind::Customer { "180300" } else { "220900" })),
        tolerance_group: None,
        payment_terms: Some(s(terms)),
        bank_account: Some(s(bank)),
        credit: None,
        interest: None,
    }
}

pub const C2_BANK: &str = "50100098765432/ICIC0000123";

/// The sample company, extended: more accounts, materials, customers, vendors; rates for the
/// whole year; stock periods open to March; initial stock entries against an opening balance
/// clearing account that a person may also post to.
pub fn config() -> Config {
    let mut c = sample::config();
    let r = Rates::default();
    let rate = |from: &str, to: &str, valid_from: Date, rate: Decimal| Rate {
        rate_type: s("M"),
        from: s(from),
        to: s(to),
        valid_from,
        rate,
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    };
    c.rates.clear();
    let rows = r.usd.iter().zip(&r.eur).zip(&r.jpy).zip(&r.eur_usd).zip(&r.jpy_usd).enumerate();
    for (i, ((((u, e), j), eu), ju)) in rows {
        let v = Rates::valid_from(i);
        c.rates.push(rate("USD", "INR", v, *u));
        c.rates.push(rate("EUR", "INR", v, *e));
        c.rates.push(rate("JPY", "INR", v, *j));
        c.rates.push(rate("EUR", "USD", v, *eu));
        c.rates.push(rate("JPY", "USD", v, *ju));
    }
    use AccountKind::*;
    for (no, name, pl) in [
        ("121200", "Plant and machinery", false),
        ("231520", "Output GST payable", false),
        ("199000", "Opening balance clearing", false),
        ("209000", "Accrued expenses", false),
        ("452400", "Share capital", false),
        ("440100", "Customer claims settled", true),
        ("606010", "Salaries and wages", true),
    ] {
        let mut a = Account::new(name, Gl, false);
        if pl {
            a.pl_type = Some(s("X"));
        }
        c.accounts.insert(s(no), a);
    }
    let mat = |description: &str, class: &str| Material {
        description: s(description),
        valuation_class: s(class),
        price_control: PriceControl::Moving,
        standard_price: None,
    };
    c.materials.insert(s("M-500"), mat("Stainless steel sheet SS316", "RAW"));
    c.materials.insert(s("M-600"), mat("Headbox hydraulic valve (import EUR)", "RAW"));
    c.materials.insert(s("M-700"), mat("Servo drive (import JPY)", "RAW"));
    c.materials.insert(s("M-800"), mat("Doctor blade (import USD)", "RAW"));
    for (id, p) in [
        ("C-2", partner("Krishna Tissue Ltd", Customer, "N30", C2_BANK)),
        ("C-3", partner("Andes Papel SA", Customer, "N30", "PE-0011-2233")),
        ("C-4", partner("Nordic Board AB", Customer, "N30", "SE45-5000-0000")),
        ("C-5", partner("Mekong Pulp JSC", Customer, "N30", "VN-0099-1234")),
        ("V-2", partner("Pune Bearings Pvt Ltd", Vendor, "N30", "00098765432/SBIN0000456")),
        ("V-3", partner("Kasturi Forge", Vendor, "N30", "00055544433/HDFC0000789")),
        ("V-4", partner("Rheinland Hydraulik GmbH", Vendor, "N30", "DE89-3704-0044")),
        ("V-5", partner("Osaka Servo KK", Vendor, "N30", "JP-0005-7788")),
        ("V-6", partner("Great Lakes Blades Inc", Vendor, "N30", "US-0210-0009")),
        ("V-7", partner("Deccan Freight Carriers", Vendor, "N30", "00077766655/UTIB0000321")),
    ] {
        c.partners.insert(s(id), p);
    }
    c.series.insert(s("OB"), Series::new("OB", 8, false, None));
    c.series.insert(s("VI"), Series::new("19", 8, false, None));
    for p in &mut c.periods {
        if p.kind == Some(PeriodKind::Material) {
            p.to_period = 12;
        }
    }
    for rule in &mut c.account_determination {
        if rule.modifier.as_deref() == Some("INIT") {
            rule.account = s("199000");
        }
    }
    c
}

// ---------------------------------------------------------------- events

#[derive(Clone, Debug)]
pub struct RunPayment {
    pub partner: Option<String>,
    pub items: Vec<(ItemRef, Decimal)>,
    pub amount: Decimal,
}

#[derive(Clone, Debug)]
pub enum Ev {
    /// An accepted request; `created` are the open items it left open (identity only),
    /// `disc` the cash discount percent per cleared item the business expects.
    Posted { req: Request, doc: String, created: Vec<ItemRef>, disc: Vec<Decimal> },
    /// A valuation request of the month-end plan that found nothing to value.
    NothingToValue { req: Request },
    /// A payment run proposal (the payments follow as `Posted` clearings).
    Run { run: PaymentRun, payments: Vec<RunPayment> },
}

struct Order {
    mat: String,
    plant: String,
    cur: String,
    vendor: String,
}

#[derive(Default)]
struct Pending {
    accrual: Option<String>,
    salary_dup: Option<String>,
    c3: Option<(ItemRef, Decimal)>,
    c3_opening: Option<ItemRef>,
    c1_opening: Option<ItemRef>,
    c3_residual: Option<ItemRef>,
    c4: Option<(ItemRef, Option<ItemRef>)>,
    c5_adv: Option<ItemRef>,
    c2_due: Vec<(String, Decimal)>,
    c2_sep_b: Option<(ItemRef, Decimal)>,
    c2_partial: Option<ItemRef>,
    c2_advance: Option<ItemRef>,
    c1_dec: Option<ItemRef>,
    v6_po: Option<String>,
    v6_inv: Option<(ItemRef, Decimal)>,
    v4_inv: Option<(ItemRef, Decimal)>,
    v5_inv: Option<(ItemRef, Decimal)>,
    blocked: Vec<ItemRef>,
    jul_gr: Option<String>,
}

pub struct Year {
    pub k: Kernel,
    pub rates: Rates,
    pub events: Vec<Ev>,
    /// Requests accepted that should have been refused, refused that should have been
    /// accepted, refused for the wrong reason, failed audits, unexpected matches.
    pub failures: Vec<String>,
    /// Deliberate refusals: what was tried, and the rejection.
    pub refusals: Vec<(String, String)>,
    pub audits: usize,
    orders: BTreeMap<String, Order>,
    gst: [Decimal; 12],
    stmt_balance: Decimal,
    p: Pending,
    /// Posting hook of a compliance pack; none: plain `Kernel::execute`.
    pub hook: Option<Box<dyn ledger_kernel::locale::Localization>>,
}

fn jl(account: &str, partner: Option<&str>, amount: Decimal) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount, ..Default::default() }
}

fn journal(doc_type: &str, date: Date, cur: &str, text: &str, lines: Vec<JournalLine>) -> Journal {
    Journal {
        doc_type: s(doc_type),
        date,
        currency: s(cur),
        text: s(text),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }
}

fn clearing(date: Date, account: &str, partner: &str, cur: &str, items: Vec<ItemRef>, bank: Option<Decimal>, mode: ClearingMode) -> Clearing {
    Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s(account),
        partner: Some(s(partner)),
        items,
        bank: bank.map(|a| (s("111400"), a)),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    }
}

fn movement(mt: &str, date: Date, mat: &str, plant: &str, qty: Decimal) -> GoodsMovement {
    GoodsMovement {
        movement_type: s(mt),
        date,
        material: s(mat),
        plant: s(plant),
        quantity: qty,
        value: None,
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }
}

fn reverse(date: Date, doc: &str, reason: &str) -> Request {
    Request::Reversal(Reversal { date, document: s(doc), reason: s(reason) })
}

fn issue(date: Date, mat: &str, plant: &str, qty: Decimal, cc: &str) -> Request {
    Request::GoodsIssue(GoodsIssue { date, material: s(mat), plant: s(plant), quantity: qty, cost_center: s(cc) })
}

/// Open items a document leaves open (in line order).
fn created(d: &Document) -> Vec<ItemRef> {
    d.lines.iter().filter(|l| l.open_item).map(|l| ItemRef { document: d.number.clone(), line: l.no }).filter(|r| !d.clears.contains(r)).collect()
}

fn missing() -> ItemRef {
    ItemRef { document: s("?"), line: 0 }
}

/// First open item of a document on an account.
fn item_of(d: &Option<Document>, account: &str) -> ItemRef {
    d.as_ref()
        .and_then(|d| {
            d.lines
                .iter()
                .map(|l| (l, ItemRef { document: d.number.clone(), line: l.no }))
                .find(|(l, r)| l.open_item && l.account == account && !d.clears.contains(r))
                .map(|(_, r)| r)
        })
        .unwrap_or_else(missing)
}

fn n(x: i64) -> Decimal {
    Decimal::from(x)
}

impl Year {
    fn new(config: Config) -> Self {
        Self {
            k: Kernel::new(config),
            rates: Rates::default(),
            events: Vec::new(),
            failures: Vec::new(),
            refusals: Vec::new(),
            audits: 0,
            orders: BTreeMap::new(),
            gst: [Decimal::ZERO; 12],
            stmt_balance: dec("12500000"),
            p: Pending::default(),
            hook: None,
        }
    }

    /// Execute a request: through the compliance pack's posting hook when the year has one.
    pub fn exec(&mut self, req: &Request) -> Result<Document, Rejection> {
        match &self.hook {
            Some(h) => {
                let p = engine::post_localized(&self.k.config, &self.k.state, req, h.as_ref())?;
                let d = p.document.clone();
                self.k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
                Ok(d)
            }
            None => self.k.execute(req),
        }
    }

    fn post(&mut self, label: &str, req: Request, disc: Vec<Decimal>) -> Option<Document> {
        match self.exec(&req) {
            Ok(d) => {
                self.events.push(Ev::Posted { req, doc: d.number.clone(), created: created(&d), disc });
                Some(d)
            }
            Err(e) => {
                self.failures.push(format!("{label}: refused with {e:?}"));
                None
            }
        }
    }

    fn ok(&mut self, label: &str, req: Request) -> Option<Document> {
        self.post(label, req, vec![])
    }

    fn refuse(&mut self, label: &str, req: Request, expected: &str) {
        match self.exec(&req) {
            Ok(d) => self.failures.push(format!("{label}: posted as {} but should be refused with {expected}", d.number)),
            Err(e) => {
                let got = format!("{e:?}");
                if !got.starts_with(expected) {
                    self.failures.push(format!("{label}: refused with {got}, expected {expected}"));
                }
                self.refusals.push((s(label), got));
            }
        }
    }

    fn audit(&mut self, label: &str) {
        self.audits += 1;
        if let Err(e) = check::audit(&self.k.config, &self.k.state) {
            self.failures.push(format!("audit after {label}: {e}"));
        }
    }

    // ------------------------------------------------------------ business helpers

    fn sale(&mut self, date: Date, cust: &str, cur: &str, net: Decimal) -> (ItemRef, Decimal) {
        let domestic = cur == "INR";
        let gst = if domestic { (net * dec("0.18")).round_dp(2) } else { Decimal::ZERO };
        let mut lines = vec![jl("180300", Some(cust), net + gst), jl("860500", None, -net)];
        if domestic {
            lines.push(jl("231520", None, -gst));
        }
        let text = format!("Sales invoice {cust}");
        let d = self.ok(&format!("{date} sale {cust} {cur} {net}"), Request::Journal(journal("SI", date, cur, &text, lines)));
        if d.is_some() {
            self.gst[fmonth(date)] += gst;
        }
        (item_of(&d, "180300"), net + gst)
    }

    fn order(&mut self, po: &str, mat: &str, plant: &str, cur: &str, vendor: &str) {
        self.orders.insert(s(po), Order { mat: s(mat), plant: s(plant), cur: s(cur), vendor: s(vendor) });
    }

    fn gr_req(&self, date: Date, po: &str, qty: Decimal, price: Decimal) -> Request {
        let o = &self.orders[po];
        Request::GoodsReceipt(GoodsReceipt {
            date,
            po: s(po),
            material: o.mat.clone(),
            plant: o.plant.clone(),
            quantity: qty,
            unit_price: price,
            currency: o.cur.clone(),
        })
    }

    fn gr(&mut self, date: Date, po: &str, qty: Decimal, price: Decimal) -> Option<Document> {
        let r = self.gr_req(date, po, qty, price);
        self.ok(&format!("{date} goods receipt {po} {qty} x {price}"), r)
    }

    fn inv_req(&self, date: Date, po: &str, qty: Decimal, amount: Decimal) -> Request {
        let vendor = self.orders.get(po).map_or_else(|| s("V-2"), |o| o.vendor.clone());
        Request::VendorInvoice(VendorInvoice {
            date,
            po: s(po),
            vendor_account: s("220900"),
            vendor: vendor.clone(),
            quantity: qty,
            amount,
            gr_based: false,
            reference: Some(format!("{vendor}/{po}")),
            terms: None,
        })
    }

    fn invoice(&mut self, date: Date, po: &str, qty: Decimal, amount: Decimal) -> ItemRef {
        let r = self.inv_req(date, po, qty, amount);
        let d = self.ok(&format!("{date} vendor invoice {po} {qty} for {amount}"), r);
        item_of(&d, "220900")
    }

    fn pay(&mut self, label: &str, c: Clearing, disc: Vec<Decimal>) -> Option<Document> {
        self.post(&format!("{} {label}", c.date), Request::Clearing(c), disc)
    }

    // ------------------------------------------------------------ opening balances

    fn opening(&mut self) {
        let d0 = fd(0, 1);
        // Initial stock entries may not be offset by hand against the automatic account.
        self.refuse(
            "opening journal against the automatic stock-entry account 278010",
            Request::Journal(journal("OB", d0, "INR", "Opening", vec![jl("278010", None, dec("100")), jl("452400", None, dec("-100"))])),
            "AutomaticOnly(\"278010\")",
        );
        self.ok(
            "opening standard price M-400",
            Request::PriceChange(PriceChange { date: d0, material: s("M-400"), plant: s("PUNE"), price: dec("1200") }),
        );
        for (mat, plant, qty, value) in [
            ("M-100", "PUNE", 40, 720_000),
            ("M-100", "CHEN", 10, 180_000),
            ("M-200", "PUNE", 200, 480_000),
            ("M-300", "PUNE", 10, 450_000),
            ("M-400", "PUNE", 100, 120_000),
            ("M-500", "PUNE", 50, 350_000),
            ("M-600", "PUNE", 4, 1_200_000),
            ("M-700", "PUNE", 8, 1_680_000),
            ("M-800", "PUNE", 300, 1_050_000),
        ] {
            let mut g = movement("GR_INITIAL", d0, mat, plant, n(qty));
            g.value = Some(n(value));
            self.ok(&format!("initial stock {mat} {plant}"), Request::GoodsMovement(g));
        }
        let d = self.ok(
            "opening balances INR",
            Request::Journal(journal(
                "OB",
                d0,
                "INR",
                "Opening balances 1 April 2026",
                vec![
                    jl("121200", None, dec("45000000")),
                    jl("111400", None, dec("12500000")),
                    jl("180300", Some("C-1"), dec("1180000")),
                    jl("220900", Some("V-1"), dec("-640000")),
                    jl("220900", Some("V-2"), dec("-385000")),
                    jl("199000", None, dec("9200000")),
                    jl("452400", None, dec("-30000000")),
                    jl("473310", None, dec("-36855000")),
                ],
            )),
        );
        self.p.c1_opening = Some(item_of(&d, "180300"));
        let mut j = journal(
            "OB",
            d0,
            "USD",
            "Opening receivable Andes Papel (booked at 82.50)",
            vec![jl("180300", Some("C-3"), dec("36000")), jl("199000", None, dec("-36000"))],
        );
        j.rate = Some(dec("82.50"));
        let d = self.ok("opening balances USD", Request::Journal(j));
        self.p.c3_opening = Some(item_of(&d, "180300"));
        self.audit("opening");
    }

    // ------------------------------------------------------------ one month

    fn month(&mut self, m: usize) {
        let d = |day: u32| fd(m, day);
        let quarter_in = [1, 4, 7, 10].contains(&m);
        let quarter_out = [2, 5, 8, 11].contains(&m);

        // 1st: reversals of last month's valuation and accrual; price changes in October.
        if m > 0 {
            let reqs = closing::due_reversals(&self.k.state, d(1), "02");
            for r in reqs {
                self.ok(&format!("{} reverse valuation", d(1)), r);
            }
            if let Some(a) = self.p.accrual.take() {
                self.ok(&format!("{} reverse accrual", d(1)), reverse(d(1), &a, "02"));
            }
        }
        if m == 6 {
            for (mat, price) in [("M-100", "19000"), ("M-400", "1250")] {
                self.ok(
                    &format!("{} price change {mat}", d(1)),
                    Request::PriceChange(PriceChange { date: d(1), material: s(mat), plant: s("PUNE"), price: dec(price) }),
                );
            }
        }
        if m == 5 {
            if let Some(x) = self.p.salary_dup.take() {
                self.ok(&format!("{} reverse duplicate salary posting", d(2)), reverse(d(2), &x, "02"));
            }
        }

        // 3rd: a sales invoice to the wrong customer, reversed and re-issued (June).
        if m == 2 {
            let (wrong, gross) = self.sale(d(3), "C-2", "INR", dec("300000"));
            let rev = self.ok(&format!("{} reverse wrong sales invoice", d(3)), reverse(d(3), &wrong.document, "01"));
            if rev.is_some() {
                self.gst[2] -= gross - dec("300000");
            }
            if let Some(cn) = rev {
                self.refuse("reverse the credit note itself", reverse(d(3), &cn.number, "01"), "CannotReverseReversal");
            }
            let (right, gross) = self.sale(d(3), "C-1", "INR", dec("300000"));
            let bank = gross - (gross * dec("0.02")).round_dp(2);
            self.pay(
                "C-1 pays corrected invoice within discount days",
                clearing(d(12), "180300", "C-1", "INR", vec![right], Some(bank), ClearingMode::Full),
                vec![n(2)],
            );
        }
        if !m.is_multiple_of(2) {
            if let Some(po) = self.p.v6_po.take() {
                let it = self.invoice(d(3), &po, n(200), dec("8500"));
                self.p.v6_inv = Some((it, dec("8500")));
            }
        }

        // 4th / 5th: steel plates and bearings received.
        let q1 = n(20 + 5 * i64::try_from(m % 3).unwrap());
        let steel = if m < 6 { dec("18500") } else { dec("18900") };
        let po_stl = format!("PO-{m}-STL");
        self.order(&po_stl, "M-100", "PUNE", "INR", "V-1");
        self.gr(d(4), &po_stl, q1, steel);
        if m == 1 {
            if let Some(it) = self.p.c3_opening.take() {
                self.pay(
                    "C-3 pays opening receivable",
                    clearing(d(5), "180300", "C-3", "USD", vec![it], Some(dec("36000")), ClearingMode::Full),
                    vec![n(0)],
                );
            }
        }
        if m >= 2 && m.is_multiple_of(2) {
            if let Some((it, amt)) = self.p.v6_inv.take() {
                self.pay("pay Great Lakes Blades (USD)", clearing(d(5), "220900", "V-6", "USD", vec![it], Some(amt), ClearingMode::Full), vec![n(0)]);
            }
        }
        let po_brg = format!("PO-{m}-BRG");
        self.order(&po_brg, "M-200", "PUNE", "INR", "V-2");
        let brg_price = dec("2450");
        let jul_gr = match m {
            6 => self.gr(d(5), &po_brg, n(50), brg_price),
            7 => {
                // Typing error: 600 instead of 60, reversed on the same day.
                let wrong = self.gr(d(5), &po_brg, n(600), brg_price);
                if let Some(w) = wrong {
                    self.ok(&format!("{} reverse wrong goods receipt", d(5)), reverse(d(5), &w.number, "01"));
                }
                self.gr(d(5), &po_brg, n(60), brg_price)
            }
            _ => self.gr(d(5), &po_brg, n(60), brg_price),
        };
        if m == 3 {
            self.p.jul_gr = jul_gr.map(|x| x.number);
        }

        // 6th / 7th: domestic sale A, GST of last month, shafts received.
        if m == 9 {
            let (inv, _) = self.sale(d(6), "C-2", "INR", dec("250000"));
            if let Some(adv) = self.p.c2_advance.take() {
                self.pay(
                    "C-2 invoice against its December advance",
                    clearing(d(7), "180300", "C-2", "INR", vec![inv, adv], None, ClearingMode::Full),
                    vec![n(0), n(0)],
                );
            }
        } else {
            let (inv, gross) = self.sale(d(6), "C-2", "INR", n(600_000 + 5_000 * i64::try_from(m).unwrap()));
            self.p.c2_due.push((inv.document, gross));
        }
        if m >= 1 && !self.gst[m - 1].is_zero() {
            let g = self.gst[m - 1];
            self.ok(
                &format!("{} GST payment", d(7)),
                Request::Journal(journal("JE", d(7), "INR", "GST payment", vec![jl("231520", None, g), jl("111400", None, -g)])),
            );
        }
        let po_sft = format!("PO-{m}-SFT");
        self.order(&po_sft, "M-400", "PUNE", "INR", "V-3");
        self.gr(d(7), &po_sft, n(40), dec("1180"));

        // 8th / 9th: invoices for bearings and shafts.
        match m {
            3 => {
                let it = self.invoice(d(8), &po_brg, n(60), dec("150000"));
                self.p.blocked.push(it);
            }
            6 => {
                let it = self.invoice(d(8), &po_brg, n(60), dec("147000"));
                self.p.blocked.push(it);
            }
            9 => {
                self.invoice(d(8), &po_brg, n(58), dec("142100"));
            }
            _ => {
                self.invoice(d(8), &po_brg, n(60), dec("147000"));
            }
        }
        if m == 10 {
            self.refuse(
                "scrapping without a reason",
                Request::GoodsMovement(GoodsMovement { cost_center: Some(s("CC-QA")), ..movement("GI_SCRAP", d(8), "M-200", "PUNE", n(3)) }),
                "HeaderFieldRequired { field: \"reason\" }",
            );
            self.ok(
                "scrap corroded bearings",
                Request::GoodsMovement(GoodsMovement {
                    cost_center: Some(s("CC-QA")),
                    reason: Some(s("Corrosion in storage")),
                    ..movement("GI_SCRAP", d(8), "M-200", "PUNE", n(3))
                }),
            );
        }
        if m == 5 {
            let mut r = self.inv_req(d(9), &po_sft, n(45), dec("53325"));
            if let Request::VendorInvoice(v) = &mut r {
                v.gr_based = true;
            }
            self.refuse("GR-based invoice for more than received", r, "GrBasedQuantityExceeded");
        }
        self.invoice(d(9), &po_sft, n(40), dec("47400"));
        let po_ss = format!("PO-{m}-SS");
        if !m.is_multiple_of(2) {
            self.order(&po_ss, "M-500", "PUNE", "INR", "V-1");
            self.gr(d(9), &po_ss, n(30), dec("7250"));
        }

        // 10th: domestic sale to Shree Paper Mills; claim settlement; partial payment end.
        let (c1_inv, c1_gross) = self.sale(d(10), "C-1", "INR", n(1_500_000 + 10_000 * i64::try_from(m).unwrap()));
        if m == 8 {
            self.p.c1_dec = Some(c1_inv.clone());
        }
        if m == 4 {
            let blocked = self.p.blocked.first().cloned().unwrap_or_else(missing);
            self.ok(
                "release price block of the July bearings invoice",
                Request::ChangeItem(ChangeItem {
                    date: d(10),
                    item: blocked.clone(),
                    release: vec![BlockReason::Price],
                    block: vec![],
                    baseline: None,
                    user: s("ap.clerk"),
                }),
            );
            self.p.blocked.retain(|x| *x != blocked);
            if let Some(res) = self.p.c3_residual.take() {
                let mut l = jl("180300", Some("C-3"), dec("-30"));
                l.invoice_ref = Some(res.clone());
                let d2 = self.ok(
                    "settle Andes Papel quality claim",
                    Request::Journal(journal("JE", d(10), "USD", "Quality claim settled", vec![jl("440100", None, dec("30")), l])),
                );
                let credit = item_of(&d2, "180300");
                self.pay(
                    "clear claim against short payment",
                    clearing(d(10), "180300", "C-3", "USD", vec![res, credit], None, ClearingMode::Full),
                    vec![n(0), n(0)],
                );
            }
        }
        if m == 7 {
            if let (Some((b, gross)), Some(part)) = (self.p.c2_sep_b.take(), self.p.c2_partial.take()) {
                let rest = gross - (gross / n(2)).round_dp(2);
                self.pay(
                    "C-2 pays the rest of the September invoice",
                    clearing(d(10), "180300", "C-2", "INR", vec![b, part], Some(rest), ClearingMode::Full),
                    vec![n(0), n(0)],
                );
            }
            self.ok(
                "late freight on doctor blades added to stock",
                Request::MaterialValue(MaterialValue {
                    date: d(10),
                    material: s("M-800"),
                    plant: s("PUNE"),
                    quantity: n(100),
                    amount: dec("12000"),
                    offset_account: s("672400"),
                }),
            );
        }
        if m == 9 {
            let it = self.p.c1_dec.clone().unwrap_or_else(missing);
            self.refuse(
                "pay the December invoice a second time",
                Request::Clearing(clearing(d(10), "180300", "C-1", "INR", vec![it], Some(dec("100")), ClearingMode::Full)),
                "ItemCleared",
            );
        }

        // 11th / 12th: gearbox housings; steel invoices; exports to Europe; servo drives.
        let po_gbx = format!("PO-{m}-GBX");
        if m.is_multiple_of(2) {
            self.order(&po_gbx, "M-300", "PUNE", "INR", "V-2");
            self.gr(d(11), &po_gbx, n(8), dec("46000"));
        }
        self.invoice(d(12), &po_stl, q1, q1 * steel);
        if !m.is_multiple_of(2) {
            self.invoice(d(12), &po_ss, n(30), dec("217750"));
        }
        if quarter_in {
            let (it, _) = self.sale(d(12), "C-4", "EUR", dec("85000"));
            self.p.c4 = Some((it, None));
        }
        if quarter_out {
            if let Some((inv, Some(part))) = self.p.c4.take() {
                self.pay(
                    "Nordic Board pays the rest",
                    clearing(d(12), "180300", "C-4", "EUR", vec![inv, part], Some(dec("51000")), ClearingMode::Full),
                    vec![n(0), n(0)],
                );
            }
        }
        let po_srv = format!("PO-{m}-SRV");
        if quarter_out {
            self.order(&po_srv, "M-700", "PUNE", "JPY", "V-5");
            self.gr(d(12), &po_srv, n(10), dec("385000"));
        }

        // 14th: gearbox invoice; steel surcharge (subsequent debit) in December.
        if m.is_multiple_of(2) {
            self.invoice(d(14), &po_gbx, n(8), dec("368000"));
        }
        if m == 8 {
            self.ok(
                "steel surcharge (subsequent debit)",
                Request::VendorCredit(VendorCredit {
                    date: d(14),
                    po: po_stl.clone(),
                    vendor_account: s("220900"),
                    vendor: s("V-1"),
                    kind: CreditKind::SubsequentDebit,
                    quantity: q1,
                    amount: dec("4000"),
                    reference: Some(s("SURCH-12")),
                }),
            );
        }

        // 15th: issues to production; blades received; Mekong invoice and offset.
        let mut press = movement("GI_CC", d(15), "M-100", "PUNE", q1 - n(5));
        press.cost_center = Some(s("CC-PRESS"));
        self.ok("issue steel plates to press shop", Request::GoodsMovement(press));
        self.ok("issue bearings", issue(d(15), "M-200", "PUNE", n(50), "CC-ASSY"));
        self.ok("issue shafts", issue(d(15), "M-400", "PUNE", n(35), "CC-ASSY"));
        if m.is_multiple_of(2) && m <= 10 {
            let po = format!("PO-{m}-BLD");
            self.order(&po, "M-800", "PUNE", "USD", "V-6");
            self.gr(d(15), &po, n(200), dec("42.50"));
            self.p.v6_po = Some(po);
        }
        if m.is_multiple_of(2) {
            if let Some(adv) = self.p.c5_adv.take() {
                let (inv, _) = self.sale(d(15), "C-5", "USD", dec("20000"));
                self.pay(
                    "Mekong invoice against its advance",
                    clearing(d(16), "180300", "C-5", "USD", vec![inv, adv], None, ClearingMode::Full),
                    vec![n(0), n(0)],
                );
            }
        }
        if m == 6 {
            if let Some((b, gross)) = self.p.c2_sep_b.clone() {
                let d2 = self.pay(
                    "C-2 pays half of the September invoice",
                    clearing(d(15), "180300", "C-2", "INR", vec![b], Some((gross / n(2)).round_dp(2)), ClearingMode::Partial),
                    vec![],
                );
                self.p.c2_partial = Some(item_of(&d2, "180300"));
            }
        }

        // 16th / 17th: September: defective sheets returned, credit memo.
        if m == 5 {
            self.ok("return defective sheets", Request::ReturnToVendor(ReturnToVendor { date: d(16), po: po_ss.clone(), quantity: n(3) }));
            let cm = |q: i64, amt: &str| {
                Request::VendorCredit(VendorCredit {
                    date: d(17),
                    po: po_ss.clone(),
                    vendor_account: s("220900"),
                    vendor: s("V-1"),
                    kind: CreditKind::CreditMemo,
                    quantity: n(q),
                    amount: dec(amt),
                    reference: Some(s("CM-0917")),
                })
            };
            self.refuse("credit memo for more than invoiced", cm(50, "362500"), "CreditExceedsInvoiced");
            self.ok("credit memo for returned sheets", cm(3, "21750"));
        }

        // 18th: Shree Paper Mills pays with 2% discount; valves received.
        let bank = c1_gross - (c1_gross * dec("0.02")).round_dp(2);
        self.pay("C-1 pays within discount days", clearing(d(18), "180300", "C-1", "INR", vec![c1_inv], Some(bank), ClearingMode::Full), vec![n(2)]);
        let po_vlv = format!("PO-{m}-VLV");
        if quarter_in {
            self.order(&po_vlv, "M-600", "PUNE", "EUR", "V-4");
            self.gr(d(18), &po_vlv, n(6), dec("3450"));
        }

        // 19th: servo invoice; pay last quarter's servo invoice.
        if quarter_out {
            let it = self.invoice(d(19), &po_srv, n(10), dec("3850000"));
            self.p.v5_inv = Some((it, dec("3850000")));
        } else if [3, 6, 9].contains(&m) {
            if let Some((it, amt)) = self.p.v5_inv.take() {
                self.pay("pay Osaka Servo (JPY)", clearing(d(19), "220900", "V-5", "JPY", vec![it], Some(amt), ClearingMode::Full), vec![n(0)]);
            }
        }

        // 20th: plant transfer, export sale, payment run.
        if quarter_out {
            let mut t = movement("TR_PLANT", d(20), "M-100", "PUNE", n(8));
            t.to_plant = Some(s("CHEN"));
            self.ok("transfer plates to Chennai", Request::GoodsMovement(t));
        }
        if m == 7 {
            let mut t = movement("TR_PLANT", d(20), "M-100", "PUNE", n(8));
            t.to_plant = Some(s("PUNE"));
            self.refuse("transfer to the same plant", Request::GoodsMovement(t), "SamePlant");
        }
        let c3_amt = n(45_000 + 1_500 * i64::try_from(m % 4).unwrap());
        let (c3_inv, _) = self.sale(d(20), "C-3", "USD", c3_amt);
        let po_gbx2 = s("PO-11-GBX");
        if m == 11 {
            self.order(&po_gbx2, "M-300", "PUNE", "INR", "V-2");
            self.gr(d(20), &po_gbx2, n(4), dec("46000"));
        }
        self.payment_run(m);

        // 21st / 22nd: refusals around the blocked invoice; domestic sale B.
        if m == 3 {
            let it = self.p.blocked.first().cloned().unwrap_or_else(missing);
            self.refuse(
                "pay the blocked invoice by hand",
                Request::Clearing(clearing(d(21), "220900", "V-2", "INR", vec![it], Some(dec("150000")), ClearingMode::Full)),
                "PaymentBlocked",
            );
            let gr = self.p.jul_gr.clone().unwrap_or_default();
            self.refuse("reverse an invoiced goods receipt", reverse(d(22), &gr, "02"), "ReversalBlocked");
        }
        let (b, gross) = self.sale(d(22), "C-2", "INR", dec("420000"));
        if m == 5 {
            self.p.c2_sep_b = Some((b, gross));
        } else {
            self.p.c2_due.push((b.document, gross));
        }

        // 24th: valve invoice; pay last quarter's valve invoice.
        if quarter_in {
            let it = self.invoice(d(24), &po_vlv, n(6), dec("20700"));
            self.p.v4_inv = Some((it, dec("20700")));
        }
        if quarter_out {
            if let Some((it, amt)) = self.p.v4_inv.take() {
                self.pay(
                    "pay Rheinland Hydraulik (EUR)",
                    clearing(d(24), "220900", "V-4", "EUR", vec![it], Some(amt), ClearingMode::Full),
                    vec![n(0)],
                );
            }
        }

        // 25th: issues; export receipts; late goods; refusals.
        self.ok("issue doctor blades", issue(d(25), "M-800", "PUNE", n(90), "CC-PM"));
        self.ok("issue valves", issue(d(25), "M-600", "PUNE", n(2), "CC-ASSY"));
        self.ok("issue servo drives", issue(d(25), "M-700", "PUNE", n(3), "CC-ASSY"));
        if !m.is_multiple_of(2) {
            self.ok("issue sheets", issue(d(25), "M-500", "PUNE", n(25), "CC-FAB"));
        } else {
            self.ok("issue gearbox housings", issue(d(25), "M-300", "PUNE", n(7), "CC-ASSY"));
        }
        if m == 4 {
            self.refuse("issue more servo drives than in stock", issue(d(25), "M-700", "PUNE", n(999), "CC-ASSY"), "InsufficientStock");
        }
        if m == 0 {
            if let Some(it) = self.p.c1_opening.take() {
                self.pay(
                    "C-1 pays opening receivable",
                    clearing(d(25), "180300", "C-1", "INR", vec![it], Some(dec("1180000")), ClearingMode::Full),
                    vec![n(0)],
                );
            }
        }
        if let Some((it, amt)) = self.p.c3.take() {
            if m == 3 {
                let c = clearing(d(25), "180300", "C-3", "USD", vec![it.clone()], Some(amt - n(30)), ClearingMode::Full);
                self.refuse("short payment of USD 30 without reason", Request::Clearing(c.clone()), "OutsideTolerance");
                let res = Clearing { mode: ClearingMode::Residual, reason: Some(s("QD")), ..c };
                let d2 = self.pay("Andes Papel short-pays (quality deduction, disputed)", res, vec![n(0)]);
                self.p.c3_residual = Some(item_of(&d2, "180300"));
            } else {
                let c =
                    Clearing { reason: Some(s("BC")), ..clearing(d(25), "180300", "C-3", "USD", vec![it], Some(amt - n(10)), ClearingMode::Full) };
                self.pay("Andes Papel pays less USD 10 bank charges", c, vec![n(0)]);
            }
        }
        self.p.c3 = Some((c3_inv, c3_amt));
        if m == 6 {
            self.gr(d(25), &po_brg, n(10), brg_price);
        }
        if m == 11 {
            let it = self.invoice(d(25), &po_gbx2, n(8), dec("368000"));
            self.p.blocked.push(it);
        }
        if m == 1 {
            self.refuse(
                "unbalanced journal",
                Request::Journal(journal("JE", d(25), "INR", "Typo", vec![jl("600500", None, dec("1000")), jl("111400", None, dec("-999"))])),
                "Unbalanced",
            );
        }
        if m == 6 {
            let r = self.inv_req(d(25), "PO-UNKNOWN", n(1), dec("1000"));
            self.refuse("invoice for an unknown order", r, "NoOpenGoodsReceipt");
        }

        // 26th: freight invoice; automatic release; advance from Mekong.
        let freight = n(36_000 + 500 * i64::try_from(m).unwrap());
        let mut fj = journal("VI", d(26), "INR", "Freight", vec![jl("672400", None, freight), jl("220900", Some("V-7"), -freight)]);
        fj.reference = Some(format!("DFC/{m}"));
        self.ok("freight invoice", Request::Journal(fj));
        if m == 6 {
            match payments::auto_release(&self.k.state, d(26), false) {
                Ok(reqs) => {
                    if reqs.len() != 1 {
                        self.failures.push(format!("auto release: expected 1 release, got {}", reqs.len()));
                    }
                    for r in reqs {
                        if let Request::ChangeItem(c) = &r {
                            let it = c.item.clone();
                            self.p.blocked.retain(|x| *x != it);
                        }
                        self.ok("automatic release of quantity block", r);
                    }
                }
                Err(e) => self.failures.push(format!("auto release: {e:?}")),
            }
        }
        if !m.is_multiple_of(2) {
            let d2 = self.pay(
                "Mekong Pulp pays an advance (on account)",
                clearing(d(26), "180300", "C-5", "USD", vec![], Some(dec("20000")), ClearingMode::OnAccount),
                vec![],
            );
            self.p.c5_adv = Some(item_of(&d2, "180300"));
        }

        // 27th / 28th: Chennai issue; Nordic Board part payment; bank statement.
        if quarter_out {
            self.ok("issue plates in Chennai", issue(d(27), "M-100", "CHEN", n(6), "CC-CHEN"));
        }
        if quarter_in {
            if let Some((inv, _)) = self.p.c4.clone() {
                let d2 = self.pay(
                    "Nordic Board pays 40%",
                    clearing(d(28), "180300", "C-4", "EUR", vec![inv.clone()], Some(dec("34000")), ClearingMode::Partial),
                    vec![],
                );
                self.p.c4 = Some((inv, Some(item_of(&d2, "180300"))));
            }
        }
        if m >= 1 {
            self.statement(m);
        }
        if m == 11 {
            self.order("PO-11-STL2", "M-100", "PUNE", "INR", "V-1");
            self.gr(d(28), "PO-11-STL2", n(15), dec("18900"));
        }

        // Month end: salaries, accrual, year end, valuation.
        let e = last(m);
        let salary = n(1_850_000 + 20_000 * i64::try_from(m).unwrap());
        let sal = Request::Journal(journal("JE", e, "INR", "Salaries", vec![jl("606010", None, salary), jl("111400", None, -salary)]));
        self.ok("salaries", sal.clone());
        if m == 4 {
            let dup = self.ok("salaries posted twice by mistake", sal);
            self.p.salary_dup = dup.map(|x| x.number);
        }
        let acc = self.ok(
            "power accrual",
            Request::Journal(journal("JE", e, "INR", "Power accrual", vec![jl("600500", None, dec("85000")), jl("209000", None, dec("-85000"))])),
        );
        self.p.accrual = acc.map(|x| x.number);
        if m == 11 {
            let mut j = journal(
                "JE",
                e,
                "INR",
                "Audit fee provision (year-end adjustment)",
                vec![jl("600500", None, dec("150000")), jl("209000", None, dec("-150000"))],
            );
            j.special_period = Some(13);
            self.ok("year-end adjustment in special period 13", Request::Journal(j));
            self.ok("GR/IR maintenance: bearings never invoiced", Request::GrirMaintenance(GrirMaintenance { date: e, po: s("PO-9-BRG") }));
            self.ok("GR/IR regrouping at year end", Request::GrirRegroup(KeyDate { date: e }));
        }
        self.valuation(m);
        self.audit(&format!("month {}", e));
    }

    fn payment_run(&mut self, m: usize) {
        let run = PaymentRun {
            date: fd(m, 20),
            next_date: fd(m + 1, 20),
            methods: vec![s("NEFT")],
            doc_type: s("PY"),
            accounts: vec![s("220900")],
            user_group: None,
        };
        let p = match payments::proposal(&self.k.config, &self.k.state, &run) {
            Ok(p) => p,
            Err(e) => {
                self.failures.push(format!("payment run {}: {e:?}", run.date));
                return;
            }
        };
        for b in &self.p.blocked {
            let shown = p.exceptions.iter().any(|x| matches!(x.reason, ExceptionReason::Blocked { .. }) && x.items.contains(b));
            if !shown {
                self.failures.push(format!("payment run {}: blocked item {b:?} not reported", run.date));
            }
        }
        self.events.push(Ev::Run {
            run: run.clone(),
            payments: p.payments.iter().map(|x| RunPayment { partner: x.partner.clone(), items: x.items.clone(), amount: x.amount }).collect(),
        });
        let reqs = payments::payment_requests(&self.k.config, &run, &p);
        for (x, r) in p.payments.iter().zip(reqs) {
            let disc = x.items.iter().map(|i| i.1).collect();
            self.post(&format!("{} payment run {:?}", run.date, x.partner), r, disc);
        }
    }

    fn statement(&mut self, m: usize) {
        let date = fd(m, 28);
        let mut lines = Vec::new();
        let mut expect = Vec::new();
        for (doc, gross) in std::mem::take(&mut self.p.c2_due) {
            lines.push(StatementLine {
                code: s("NEFT"),
                amount: gross,
                note: format!("NEFT KRISHNA TISSUE {doc}"),
                partner_bank: Some(s(C2_BANK)),
                ..Default::default()
            });
            expect.push(Match::Document);
        }
        if m == 8 {
            lines.push(StatementLine {
                code: s("NEFT"),
                amount: dec("295000"),
                note: s("ADVANCE ORDER PM 778"),
                partner_bank: Some(s(C2_BANK)),
                ..Default::default()
            });
            expect.push(Match::OnAccount);
        }
        lines.push(StatementLine {
            code: s("CHG"),
            amount: dec("-590"),
            note: s("ACCOUNT MAINTENANCE CHARGES"),
            partner_bank: None,
            ..Default::default()
        });
        expect.push(Match::None);
        let charge_line = lines.len();
        let opening = self.stmt_balance;
        let closing = opening + lines.iter().map(|l| l.amount).sum::<Decimal>();
        let st = Statement {
            id: format!("HDFC-{:02}", m + 1),
            bank_account: s("111400"),
            currency: s("INR"),
            date,
            opening,
            closing,
            lines,
            user_group: None,
        };
        if m == 11 {
            match bank::interpret(&self.k.config, &self.k.state, &st, Some(opening + n(1))) {
                Ok(_) => self.failures.push(s("statement with a gap to the previous one was accepted")),
                Err(e) => {
                    let got = format!("{e:?}");
                    if !got.starts_with("StatementMismatch") {
                        self.failures.push(format!("statement gap: {got}"));
                    }
                    self.refusals.push((s("bank statement that does not follow the previous one"), got));
                }
            }
        }
        let interpreted = match bank::interpret(&self.k.config, &self.k.state, &st, Some(opening)) {
            Ok(x) => x,
            Err(e) => {
                self.failures.push(format!("statement {}: {e:?}", st.id));
                return;
            }
        };
        self.stmt_balance = closing;
        for (i, x) in interpreted.into_iter().enumerate() {
            if Some(&x.matched) != expect.get(i) {
                self.failures.push(format!("statement {} line {}: matched {:?}, expected {:?}", st.id, i + 1, x.matched, expect.get(i)));
            }
            self.ok(&format!("{date} statement {} line {} bank", st.id, i + 1), x.bank_posting);
            if let Some(c) = x.clearing {
                let d2 = self.ok(&format!("{date} statement {} line {} clearing", st.id, i + 1), c);
                if x.matched == Match::OnAccount {
                    self.p.c2_advance = Some(item_of(&d2, "180300"));
                }
            }
        }
        let mut chg = jl("124800", None, dec("-590"));
        chg.assignment = Some(format!("{}/{charge_line}", st.id));
        self.ok("bank charges to expense", Request::Journal(journal("JE", date, "INR", "Bank charges", vec![jl("621100", None, dec("590")), chg])));
        let ac = AutoClear {
            doc_type: s("AJ"),
            date: None,
            with_tolerance: false,
            rules: vec![AutoClearRule { from_account: s("123600"), to_account: s("124800"), criteria: vec![Criterion::Assignment] }],
        };
        match payments::auto_clear(&self.k.state, &ac) {
            Ok((reqs, _)) => {
                if reqs.len() != charge_line {
                    self.failures.push(format!("statement {}: {} automatic clearings, expected {charge_line}", st.id, reqs.len()));
                }
                for r in reqs {
                    self.ok("automatic clearing of bank clearing accounts", r);
                }
            }
            Err(e) => self.failures.push(format!("auto clear: {e:?}")),
        }
    }

    fn valuation(&mut self, m: usize) {
        let run = FxRun {
            method: s("INDAS"),
            key_date: last(m),
            posting_date: None,
            reversal_date: None,
            customers: true,
            vendors: true,
            gl_items: false,
            balances: false,
        };
        let mut first_ok = None;
        for r in closing::fx_plan(&self.k.config, &self.k.state, &run) {
            match self.exec(&r) {
                Ok(d) => {
                    if first_ok.is_none() {
                        first_ok = Some(r.clone());
                    }
                    self.events.push(Ev::Posted { req: r, doc: d.number, created: vec![], disc: vec![] });
                }
                Err(Rejection::NothingToValue) => self.events.push(Ev::NothingToValue { req: r }),
                Err(e) => self.failures.push(format!("valuation {}: {e:?}", last(m))),
            }
        }
        if m == 8 {
            match first_ok {
                Some(r) => self.refuse("value the same key date twice", r, "AlreadyValued"),
                None => self.failures.push(s("December valuation posted nothing")),
            }
        }
    }
}

/// More business on top of the year (tests/company_year_modules in the India pack): extra
/// configuration, a posting hook, and the extra events of each month, posted after the month's
/// own business and its audit.
pub trait Extra {
    fn configure(&mut self, _c: &mut Config) {}
    fn hook(&self) -> Option<Box<dyn ledger_kernel::locale::Localization>> {
        None
    }
    fn month(&mut self, _y: &mut Year, _m: usize) {}
}

impl Extra for () {}

/// The whole year.
pub fn run() -> Year {
    run_with(&mut ())
}

/// The whole year with more business (`Extra`).
pub fn run_with(x: &mut dyn Extra) -> Year {
    let mut c = config();
    x.configure(&mut c);
    let mut y = Year::new(c);
    y.hook = x.hook();
    y.opening();
    for m in 0..12 {
        y.month(m);
        x.month(&mut y, m);
    }
    y.refuse(
        "goods issue on 2 April 2027 (new year not open)",
        issue(fd(12, 2), "M-100", "PUNE", n(1), "CC-PRESS"),
        "PeriodClosed { fiscal_year: 2027, period: 1",
    );
    y
}
