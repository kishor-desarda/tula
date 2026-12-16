//! The sample company's year (tests/company_year/generator.rs: a mid-size machinery manufacturer,
//! April 2026 to March 2027) run again through the India pack, with the business of every module
//! that the plain year does not use added month by month, and checked against an independent
//! recomputation.
//!
//! How it is checked:
//! * The generator runs the plain year twice: once as it is (`generator::run`, recomputed and
//!   compared in full by tests/company_year.rs) and once with the extra business of this file
//!   (`generator::run_with`), every request of the second year posted through the India pack's
//!   hook.
//! * Each extra request is recomputed here (`Modules`) from its business data alone: quantities,
//!   prices, rates, terms and the rounding rules of the business (2 decimals, half away from
//!   zero). No engine function and no engine output other than document numbers and the open
//!   items a document leaves (identities) are used. Every document is compared line by line per
//!   account with the recomputation as it is posted.
//! * At the year end every account of the trial balance of the second year must equal the plain
//!   year's plus the recomputed effect of the extra business; register balances (lease, accrual
//!   objects, treasury holdings) are compared with the recomputation too.
//!
//! Where a recomputation of its own would repeat a large calculation, the expected figures are
//! worked out by hand in the comments instead (as tests/e2e_company_year.rs does).

#[allow(dead_code)]
#[path = "../../../tests/company_year/generator.rs"]
mod generator;
#[path = "../../../tests/materials_common/mod.rs"]
mod materials_c;
#[path = "../../../tests/payroll_common/mod.rs"]
mod payroll_c;
#[path = "../../../tests/try_common/mod.rs"]
mod try_c;

use generator::{fd, last, Extra, Year};
use ledger_compliance_india::{code_names, configure, India, RateAccounts, ID, VERSION};
use ledger_kernel::accrual_objects::{self as ao, AccrualObject, AccrualObjects, AccrualVersion, Spread};
use ledger_kernel::commerce::{agency, freight, CommerceConfig, CommerceRequest};
use ledger_kernel::controlling;
use ledger_kernel::dispute;
use ledger_kernel::expenses as ex;
use ledger_kernel::items::ItemRequest;
use ledger_kernel::lease::{LeaseContract, LeaseDate, LeaseRequest, LeaseRole};
use ledger_kernel::locale::{Localization, PackStamp};
use ledger_kernel::logistics::{CostBasis, CostCondition, DeliveryCost, LogisticsRequest};
use ledger_kernel::maint as mt;
use ledger_kernel::materials_ext::actual::{ActualCosting, ActualRun, Level};
use ledger_kernel::materials_ext::lifo::{LifoPool, LifoRun, LifoSettings};
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::payroll::{CostShare, EmployeeResult, PayrollRequest, PayrollResult, WageAmount};
use ledger_kernel::pricing_bases::{Dimension, Grid, GridStep, MaterialMeasures};
use ledger_kernel::property as prp;
use ledger_kernel::purchasing::{
    Agreement, AgreementItem, AgreementKind, ConditionBasis, PriceCondition, PriceRecord, PricedOrder, PurchasingRequest, RebateAccrualMode,
    RebateArrangement, RebateBasis, RebateSettlement, Release, Scale,
};
use ledger_kernel::revenue as rv;
use ledger_kernel::tax::{AccountTax, LineTax, PartnerTax, Registration, TaxCategory};
use ledger_kernel::treasury::{fx, security, Kind, Product, Role, TreasuryRequest as T};
use ledger_kernel::*;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{BTreeMap, BTreeSet};

fn s(x: &str) -> String {
    x.to_string()
}

fn dec(x: &str) -> Decimal {
    generator::dec(x)
}

fn n(x: i64) -> Decimal {
    Decimal::from(x)
}

fn z() -> Decimal {
    Decimal::ZERO
}

/// The business rounding: 2 decimals, half away from zero.
fn r2(x: Decimal) -> Decimal {
    x.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Days from `a` to `b` (proleptic Gregorian calendar, own count).
fn days(a: Date, b: Date) -> i64 {
    fn serial(d: Date) -> i64 {
        let (y, m) = if d.m <= 2 { (i64::from(d.y) - 1, i64::from(d.m) + 9) } else { (i64::from(d.y), i64::from(d.m) - 3) };
        365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + i64::from(d.d)
    }
    serial(b) - serial(a)
}

/// Bank account of the extra business (the plain year's statements run on 111400).
const BANK: &str = "112800";

/// Net company-currency amount per account of a document, zeros dropped.
fn by_account(d: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &d.lines {
        *m.entry(l.account.clone()).or_default() += l.local;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

fn net(want: &[(&str, Decimal)]) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for (a, v) in want {
        *m.entry(s(a)).or_default() += *v;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

/// Open items a document leaves on an account for a partner.
fn items_of(d: &Document, account: &str, partner: &str) -> Vec<ItemRef> {
    d.lines
        .iter()
        .filter(|l| l.open_item && l.account == account && l.partner.as_deref() == Some(partner))
        .map(|l| ItemRef { document: d.number.clone(), line: l.no })
        .collect()
}

fn customer(name: &str) -> Partner {
    Partner {
        name: s(name),
        kind: AccountKind::Customer,
        account: Some(s("180300")),
        tolerance_group: None,
        payment_terms: None,
        bank_account: None,
        credit: None,
        interest: None,
    }
}

fn vendor(name: &str) -> Partner {
    Partner { kind: AccountKind::Vendor, account: Some(s("220900")), ..customer(name) }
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

fn jl(account: &str, partner: Option<&str>, amount: Decimal) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount, ..Default::default() }
}

// ---------------------------------------------------------------- the modules' business data

/// Warehouse lease (lessee): 36 months from 1 July 2026, 2,50,000 a month in advance, 5 % more
/// every 12 months, incremental borrowing rate 9 % a year (0.75 % a month).
const LEASE: &str = "WH-CHAKAN";
fn lease_payment(k: u32) -> Decimal {
    let mut p = dec("250000");
    for _ in 0..(k / 12) {
        p = r2(p * dec("1.05"));
    }
    p
}

/// Monthly payroll: (basic, income tax withheld) of employee one (staff, cost centre CC-PRESS)
/// and employee two (factory worker); social security 1.5 % of basic from each side; an
/// increment of 8 % for employee one from October.
fn payroll_month(m: usize) -> [(&'static str, Option<&'static str>, Decimal, Decimal); 2] {
    let e1 = if m < 6 { (dec("120000"), dec("15000")) } else { (dec("129600"), dec("16500")) };
    [("E-1", None, e1.0, e1.1), ("E-2", Some("WORKERS"), dec("45000"), dec("1500"))]
}

fn social(basic: Decimal) -> Decimal {
    r2(basic * dec("0.015"))
}

// ---------------------------------------------------------------- recomputation state

#[derive(Default)]
struct LeaseSh {
    /// Liability at commencement (rounded) and right-of-use asset.
    liability: Decimal,
    rou: Decimal,
    /// Unrounded liability after the payments so far, interest and depreciation so far.
    open: Decimal,
    cum_interest: Decimal,
    posted_interest: Decimal,
    posted_depreciation: Decimal,
    months: u32,
}

#[derive(Default)]
struct Modules {
    /// Recomputed effect of the extra business on every account (company currency).
    exp: BTreeMap<String, Decimal>,
    errs: Vec<String>,
    /// Modules whose requests were posted.
    used: BTreeSet<&'static str>,
    docs: usize,
    audits: usize,
    lease: LeaseSh,
    accrued_fee: Decimal,
    fee_total: Decimal,
    equity: (Decimal, Decimal),
    hedge_valuation: Option<Vec<(String, Decimal)>>,
    /// Recomputed stock per module material (plant P1): quantity and value.
    stock: BTreeMap<String, (Decimal, Decimal)>,
    /// Vendor items of the purchasing month, paid together after the rebate settlement.
    purchase_items: Vec<ItemRef>,
    lifo_reserve: Decimal,
    /// Rental income of the letting recognised so far.
    rent_income: Decimal,
    /// Trade fair order: open commitment, actual costs, settled so far, on cost centre CC-MKT.
    fair_commitment: Decimal,
    fair_actual: Decimal,
    fair_settled: Decimal,
    fair_cc: Decimal,
    /// Import item booked (company currency) and its latest month-end valuation.
    us_booked: Decimal,
    us_valuation: Option<Vec<(String, Decimal)>>,
    /// Requests refused as the business expects.
    refusals: usize,
    /// Contract with a right of return: carrying amount and consideration of the units kept,
    /// refund liability and return asset, the customer's open items.
    kr_carrying: Decimal,
    kr_consideration: Decimal,
    kr_position: (Decimal, Decimal),
    kr_items: Vec<ItemRef>,
}

impl Modules {
    /// Post one request through the year's hook; compare the document with the recomputation.
    fn post(&mut self, y: &mut Year, module: &'static str, label: &str, req: Request, want: &[(&str, Decimal)]) -> Option<Document> {
        match y.exec(&req) {
            Ok(d) => {
                self.docs += 1;
                self.used.insert(module);
                let (got, w) = (by_account(&d), net(want));
                if got != w {
                    self.errs.push(format!("{module}: {label} ({}): engine {got:?}, recomputed {w:?}", d.number));
                }
                for (a, v) in w {
                    *self.exp.entry(a).or_default() += v;
                }
                Some(d)
            }
            Err(e) => {
                self.errs.push(format!("{module}: {label}: refused {e:?}"));
                None
            }
        }
    }

    /// Effect of a document the plain generator posts for the extra business (the reversal of
    /// a key-date valuation on the 1st of the next month).
    fn reversed_by_generator(&mut self, lines: &[(String, Decimal)]) {
        for (a, v) in lines {
            *self.exp.entry(a.clone()).or_default() -= *v;
        }
    }

    /// Pay (vendor) or collect (customer) the open items of a partner through the bank, in full.
    #[allow(clippy::too_many_arguments)]
    fn settle(&mut self, y: &mut Year, module: &'static str, date: Date, account: &str, partner: &str, items: Vec<ItemRef>, amount: Decimal) {
        if items.is_empty() {
            self.errs.push(format!("{module}: nothing to settle for {partner} on {date}"));
            return;
        }
        let customer = account == "180300";
        let c = Clearing {
            date,
            doc_type: s("PY"),
            currency: s("INR"),
            account: s(account),
            partner: Some(s(partner)),
            items,
            bank: Some((s(BANK), amount)),
            mode: ClearingMode::Full,
            user_group: None,
            reason: None,
            text: String::new(),
            reference: None,
            assignment: None,
            discount_override: vec![],
            payment_run: false,
        };
        let sign = if customer { Decimal::ONE } else { -Decimal::ONE };
        self.post(y, module, &format!("settle {partner}"), Request::Clearing(c), &[(BANK, sign * amount), (account, -sign * amount)]);
    }

    fn audit(&mut self, y: &Year, m: usize) {
        self.audits += 1;
        if let Err(e) = check::audit(&y.k.config, &y.k.state) {
            self.errs.push(format!("audit after the extra business of month {m}: {e}"));
        }
    }

    fn stock_add(&mut self, mat: &str, q: Decimal, v: Decimal) {
        let e = self.stock.entry(s(mat)).or_default();
        e.0 += q;
        e.1 += v;
    }

    /// Moving-average value of `q` out of a module material's stock.
    fn stock_share(&self, mat: &str, q: Decimal) -> Decimal {
        let (hq, hv) = self.stock.get(mat).copied().unwrap_or_default();
        if q == hq {
            hv
        } else {
            r2(hv * q / hq)
        }
    }

    // ------------------------------------------------------------ purchasing and pricing bases

    /// November: steel castings M-910 bought from V-PU by price record (1,200 a piece, 1,150
    /// from 100 pieces; 3 % discount; packing 5 a piece) with freight by the carrier V-FR from
    /// a weight x distance scale (12.5 kg a piece; 1,000 kg and more over 300 km and more:
    /// 2.80 a kg) and 1.50 a km for 420 km; M-920 released from quantity contract K-910 (850
    /// less 2 %); vendor rebate RB-PU of 2 % (3 % on the whole volume from 2,50,000) accrued with
    /// each invoice and settled on 1 December, when the vendor's items are paid net.
    fn purchasing(&mut self, y: &mut Year, m: usize) {
        let module = "Purchasing (conditions, contracts, rebates)";
        let pricing = "Pricing bases (weight, distance, scales)";
        let pur = |r: PurchasingRequest| Request::Logistics(LogisticsRequest::Purchasing(Box::new(r)));
        if m != 7 {
            return;
        }
        // Order of 120 castings: scale price 1,150; discount 3 %; packing 5 a piece.
        let q1 = n(120);
        let gross = q1 * n(1150);
        let goods1 = gross + r2(gross * dec("-0.03")) + q1 * n(5);
        let weight = q1 * dec("12.5");
        let frt = r2(weight * dec("2.80"));
        let dst = r2(dec("420") * dec("1.50"));
        let mut line = materials_c::ol(10, "M-910", "120", "0");
        let cell = |w: &str, km: &str, rate: &str| GridStep { from: dec(w), from2: dec(km), rate: dec(rate) };
        line.conditions = vec![
            DeliveryCost {
                condition: s("FRT"),
                basis: CostBasis::GrossWeight,
                rate: dec("4.00"),
                vendor: Some(s("V-FR")),
                distance: Some(dec("420")),
                grid: Some(Grid {
                    first: Dimension::GrossWeight,
                    second: Dimension::Distance,
                    steps: vec![cell("0", "0", "4.00"), cell("0", "300", "3.50"), cell("1000", "0", "3.20"), cell("1000", "300", "2.80")],
                }),
                ..DeliveryCost::default()
            },
            DeliveryCost {
                condition: s("DST"),
                basis: CostBasis::Distance,
                rate: dec("1.50"),
                vendor: Some(s("V-FR")),
                distance: Some(dec("420")),
                ..DeliveryCost::default()
            },
        ];
        let o1 = materials_c::order("PO-M910", "V-PU", "INR", fd(7, 3), vec![line]);
        self.post(
            y,
            module,
            "priced order M-910",
            pur(PurchasingRequest::Order(Box::new(PricedOrder { order: o1, priced: vec![10], releases: vec![] }))),
            &[],
        );
        // Contract K-910 and its release order of 200.
        let k = Agreement {
            number: s("K-910"),
            kind: AgreementKind::QuantityContract,
            date: fd(7, 1),
            vendor: s("V-PU"),
            vendor_account: s("220900"),
            currency: s("INR"),
            valid_from: fd(7, 1),
            valid_to: last(11),
            target_value: None,
            terms: None,
            items: vec![AgreementItem {
                item: 10,
                material: s("M-920"),
                plant: None,
                quantity: n(500),
                price: n(850),
                conditions: vec![PriceCondition { kind: s("DISC"), basis: ConditionBasis::Percent, rate: n(-2), scales: vec![] }],
                delivery_costs: vec![],
                tax_code: None,
                schedule: vec![],
            }],
        };
        self.post(y, module, "contract K-910", pur(PurchasingRequest::Agreement(Box::new(k))), &[]);
        let q2 = n(200);
        let goods2 = q2 * n(850) + r2(q2 * n(850) * dec("-0.02"));
        let o2 = materials_c::order("PO-M920", "V-PU", "INR", fd(7, 4), vec![materials_c::ol(10, "M-920", "200", "0")]);
        let rel = vec![Release { item: 10, agreement: s("K-910"), agreement_item: 10 }];
        self.post(
            y,
            module,
            "release order M-920",
            pur(PurchasingRequest::Order(Box::new(PricedOrder { order: o2, priced: vec![], releases: rel }))),
            &[],
        );
        // Receipts: goods at the net price, freight and distance costs on the freight clearing.
        let g1 = Request::Logistics(LogisticsRequest::Receipt(Box::new(ledger_kernel::po_receipt::OrderReceipt {
            date: fd(7, 5),
            delivery_note: None,
            bill_of_lading: None,
            text: None,
            lines: vec![materials_c::rl("PO-M910", 10, "120")],
        })));
        self.used.insert(pricing);
        self.post(y, module, "receipt M-910", g1, &[("441400", goods1 + frt + dst), ("270200", -goods1), ("273200", -(frt + dst))]);
        self.stock_add("M-910", q1, goods1 + frt + dst);
        self.post(
            y,
            module,
            "receipt M-920",
            materials_c::gr(fd(7, 6), vec![materials_c::rl("PO-M920", 10, "200")]),
            &[("441400", goods2), ("270200", -goods2)],
        );
        self.stock_add("M-920", q2, goods2);
        // Invoices: each carries the rebate accrual of its volume at 2 %.
        let mut vendor_items = Vec::new();
        let mut accrued = z();
        for (po, q, goods) in [("PO-M910", "120", goods1), ("PO-M920", "200", goods2)] {
            let acc = r2(goods * dec("0.02"));
            accrued += acc;
            let i = materials_c::iv_req(materials_c::invoice(fd(7, 10), "V-PU", "INR", vec![materials_c::il(po, 10, q, &goods.to_string())]));
            if let Some(d) =
                self.post(y, module, &format!("invoice {po}"), i, &[("270200", goods), ("220900", -goods), ("274400", acc), ("560900", -acc)])
            {
                vendor_items.extend(items_of(&d, "220900", "V-PU"));
            }
        }
        // The carrier bills the freight as planned.
        let mut fl = materials_c::il("PO-M910", 10, "120", &frt.to_string());
        fl.condition = Some(s("FRT"));
        let mut dl = materials_c::il("PO-M910", 10, "120", &dst.to_string());
        dl.condition = Some(s("DST"));
        let fi = materials_c::iv_req(materials_c::invoice(fd(7, 12), "V-FR", "INR", vec![fl, dl]));
        if let Some(d) = self.post(y, pricing, "carrier invoice", fi, &[("273200", frt + dst), ("220900", -(frt + dst))]) {
            let items = items_of(&d, "220900", "V-FR");
            self.settle(y, pricing, fd(7, 30), "220900", "V-FR", items, frt + dst);
        }
        // Rebate settlement on 1 December: volume above 2,50,000 earns 3 % on all of it.
        let volume = goods1 + goods2;
        let rate = if volume >= n(250_000) { dec("0.03") } else { dec("0.02") };
        let rebate = r2(volume * rate);
        let st = pur(PurchasingRequest::RebateSettlement(RebateSettlement { arrangement: s("RB-PU"), date: fd(8, 1) }));
        if let Some(d) = self.post(y, module, "rebate settlement", st, &[("220900", rebate), ("274400", -accrued), ("560900", -(rebate - accrued))]) {
            vendor_items.extend(items_of(&d, "220900", "V-PU"));
        }
        self.purchase_items = vendor_items;
        let items = std::mem::take(&mut self.purchase_items);
        self.settle(y, module, fd(8, 1), "220900", "V-PU", items, volume - rebate);
    }

    // ------------------------------------------------------------ LIFO and actual costing

    /// LIFO pool of M-930 (plant P1) from 30 September: 100 pieces entered on 15 September at
    /// 500; 80 received on 5 November at 540; 50 issued on 10 December at the moving price. At
    /// 31 March the pool holds 30 more than its base: a layer at the period's receipt price.
    fn lifo(&mut self, y: &mut Year, m: usize) {
        let module = "LIFO valuation";
        let entry = |date: Date, q: i64, v: Decimal| {
            Request::GoodsMovement(GoodsMovement {
                movement_type: s("GR_INITIAL"),
                date,
                material: s("M-930"),
                plant: s("P1"),
                quantity: n(q),
                value: Some(v),
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            })
        };
        match m {
            5 => {
                self.post(y, module, "initial stock", entry(fd(5, 15), 100, n(50_000)), &[("441400", n(50_000)), ("199000", n(-50_000))]);
                self.stock_add("M-930", n(100), n(50_000));
            }
            7 => {
                self.post(y, module, "receipt", entry(fd(7, 5), 80, n(43_200)), &[("441400", n(43_200)), ("199000", n(-43_200))]);
                self.stock_add("M-930", n(80), n(43_200));
            }
            8 => {
                let v = self.stock_share("M-930", n(50));
                let gi = Request::GoodsIssue(GoodsIssue {
                    date: fd(8, 10),
                    material: s("M-930"),
                    plant: s("P1"),
                    quantity: n(50),
                    cost_center: s("CC-PRESS"),
                });
                self.post(y, module, "issue", gi, &[("510900", v), ("441400", -v)]);
                self.stock_add("M-930", n(-50), -v);
            }
            11 => {
                let (q, book) = self.stock.get("M-930").copied().unwrap_or_default();
                // Base layer 100 at 500; growth at the receipt price 43,200 / 80.
                let lifo = if q >= n(100) { n(50_000) + r2((q - n(100)) * n(43_200) / n(80)) } else { r2(q * n(500)) };
                let reserve = book - lifo;
                self.lifo_reserve = reserve;
                let req = Request::Materials(Box::new(MaterialsRequest::Lifo(LifoRun { date: last(11), pool: s("M930") })));
                self.post(y, module, "LIFO run", req, &[("519000", reserve), ("445600", -reserve)]);
            }
            _ => {}
        }
    }

    /// Actual costing of M-940 (standard 1,000, plant P1) for November: 100 received at 1,080
    /// (price difference 8,000), 60 issued; the period close spreads the 8,000 over the 100:
    /// 40 % to closing stock (3,200), 60 % to consumption (4,800).
    fn actual_costing(&mut self, y: &mut Year, m: usize) {
        let module = "Actual costing (period close)";
        if m != 7 {
            return;
        }
        let gr = Request::GoodsReceipt(GoodsReceipt {
            date: fd(7, 2),
            po: s("PO-AC-940"),
            material: s("M-940"),
            plant: s("P1"),
            quantity: n(100),
            unit_price: n(1080),
            currency: s("INR"),
        });
        self.post(y, module, "receipt at standard", gr, &[("441400", n(100_000)), ("270200", n(-108_000)), ("333300", n(8_000))]);
        self.stock_add("M-940", n(100), n(100_000));
        let inv = Request::VendorInvoice(VendorInvoice {
            date: fd(7, 3),
            po: s("PO-AC-940"),
            vendor_account: s("220900"),
            vendor: s("V-AC"),
            quantity: n(100),
            amount: n(108_000),
            gr_based: false,
            reference: Some(s("V-AC/940")),
            terms: None,
        });
        if let Some(d) = self.post(y, module, "invoice", inv, &[("270200", n(108_000)), ("220900", n(-108_000))]) {
            let items = items_of(&d, "220900", "V-AC");
            self.settle(y, module, fd(7, 3), "220900", "V-AC", items, n(108_000));
        }
        let gi =
            Request::GoodsIssue(GoodsIssue { date: fd(7, 9), material: s("M-940"), plant: s("P1"), quantity: n(60), cost_center: s("CC-PRESS") });
        self.post(y, module, "issue at standard", gi, &[("510900", n(60_000)), ("441400", n(-60_000))]);
        self.stock_add("M-940", n(-60), n(-60_000));
        let diff = n(8_000);
        let closing = r2(diff * n(40) / n(100));
        let req = Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date: last(7), level: Level::Single })));
        self.post(y, module, "period close November", req, &[("441400", closing), ("511800", diff - closing), ("335700", -diff)]);
        self.stock_add("M-940", z(), closing);
    }

    // ------------------------------------------------------------ India pack: GST sales

    /// A domestic sale with goods and services tax through the pack's codes (18 %): within the
    /// state 9 % central + 9 % state tax, to another state 18 % integrated tax. The customer
    /// pays on the 25th.
    fn gst_sales(&mut self, y: &mut Year, m: usize) {
        if m % 3 != 1 {
            return;
        }
        let [out_intra, out_inter, ..] = code_names("G18");
        let net_amount = n(400_000 + 50_000 * i64::try_from(m).unwrap_or(0));
        for (cust, code) in [("C-9", &out_intra), ("C-8", &out_inter)] {
            let tax = r2(net_amount * dec("0.18"));
            let half = r2(net_amount * dec("0.09"));
            let gross = net_amount + tax;
            let mut sale = jl("860500", None, -net_amount);
            sale.tax = Some(LineTax::code(code));
            let req = Request::Journal(journal("SI", fd(m, 10), "INR", "Spare parts", vec![jl("180300", Some(cust), gross), sale]));
            let want: Vec<(&str, Decimal)> = if *code == out_intra {
                vec![("180300", gross), ("860500", -net_amount), ("380900", -half), ("381800", -(tax - half))]
            } else {
                vec![("180300", gross), ("860500", -net_amount), ("382700", -tax)]
            };
            if let Some(d) = self.post(y, "India pack (GST codes, hook)", &format!("sale to {cust}"), req, &want) {
                let items = items_of(&d, "180300", cust);
                self.settle(y, "India pack (GST codes, hook)", fd(m, 25), "180300", cust, items, gross);
            }
        }
    }

    // ------------------------------------------------------------ lease (lessee)

    fn lease(&mut self, y: &mut Year, m: usize) {
        let r = dec("0.0075");
        if m == 3 {
            // Liability: present value of the 35 later payments at 0.75 % a month.
            let mut pv = z();
            let mut factor = Decimal::ONE;
            for k in 1..36 {
                factor *= Decimal::ONE + r;
                pv += lease_payment(k) / factor;
            }
            let liability = r2(pv);
            let first = lease_payment(0);
            self.lease = LeaseSh { liability, rou: liability + first, open: liability, ..LeaseSh::default() };
            let c = LeaseContract {
                id: s(LEASE),
                role: LeaseRole::Lessee,
                partner: s("V-LS"),
                partner_account: s("220900"),
                class: s("OFFICE"),
                currency: s("INR"),
                start: fd(3, 1),
                months: 36,
                payment: first,
                frequency_months: 1,
                in_arrears: false,
                escalation_pct: dec("5"),
                escalation_every_months: 12,
                payments: vec![],
                rate: dec("9"),
                prepaid: z(),
                direct_costs: z(),
                incentives: z(),
                restoration: z(),
                offset_account: None,
                useful_life_months: None,
                exemption: None,
                asset_value: None,
                asset_carrying: None,
                security_deposit: None,
                head_lease: None,
                sale_leaseback: None,
                payment_tax: None,
            };
            let want = [("146300", self.lease.rou), ("347000", -liability), ("220900", -first)];
            if let Some(d) = self.post(y, "Lease (lessee)", "commencement", Request::Lease(Box::new(LeaseRequest::Create(Box::new(c)))), &want) {
                let items = items_of(&d, "220900", "V-LS");
                self.settle(y, "Lease (lessee)", fd(3, 1), "220900", "V-LS", items, first);
            }
            return;
        }
        if m < 4 {
            return;
        }
        // Run to the 1st of the month (interest of the month before; depreciation by days over
        // the 1,096 days of the term), then the month's payment.
        let date = fd(m, 1);
        let k = u32::try_from(m - 3).unwrap_or(0);
        let interest = self.lease.open * r;
        self.lease.cum_interest += interest;
        self.lease.open += interest;
        let di = r2(self.lease.cum_interest) - self.lease.posted_interest;
        let total = days(fd(3, 1), Date::new(2029, 7, 1));
        let dep = r2(self.lease.rou * Decimal::from(days(fd(3, 1), date)) / Decimal::from(total));
        let dd = dep - self.lease.posted_depreciation;
        self.lease.posted_interest += di;
        self.lease.posted_depreciation += dd;
        let run = Request::Lease(Box::new(LeaseRequest::Run(LeaseDate { id: s(LEASE), date })));
        self.post(y, "Lease (lessee)", &format!("run to {date}"), run, &[("347000", -di), ("803800", di), ("641600", dd), ("147010", -dd)]);
        let p = lease_payment(k);
        self.lease.open -= p;
        self.lease.months = k;
        let pay = Request::Lease(Box::new(LeaseRequest::Pay(LeaseDate { id: s(LEASE), date })));
        if let Some(d) = self.post(y, "Lease (lessee)", &format!("payment {date}"), pay, &[("347000", p), ("220900", -p)]) {
            let items = items_of(&d, "220900", "V-LS");
            self.settle(y, "Lease (lessee)", date, "220900", "V-LS", items, p);
        }
    }

    // ------------------------------------------------------------ accrual object

    /// Statutory audit fee 3,60,000 for the year, accrued straight-line (30,000 a month); from
    /// 1 October the fee is 4,20,000: October catches up to 7/12 of it.
    fn accrual(&mut self, y: &mut Year, m: usize) {
        if m == 6 {
            if let Some(o) = y.k.config.accrual_objects.as_mut().and_then(|a| a.objects.get_mut("AUDIT-FEE")) {
                o.versions.push(AccrualVersion { from: fd(6, 1), total: dec("420000"), plan: Vec::new() });
            }
            self.fee_total = dec("420000");
        }
        if m == 0 {
            self.fee_total = dec("360000");
        }
        let target = r2(self.fee_total * Decimal::from(u32::try_from(m + 1).unwrap_or(0)) / n(12));
        let amount = target - self.accrued_fee;
        self.accrued_fee = target;
        match ao::run(&y.k.config, &y.k.state, "AUDIT-FEE", last(m)) {
            Ok(Some(req)) => {
                self.post(y, "Accrual objects", &format!("run {}", last(m)), req, &[("600500", amount), ("421200", -amount)]);
            }
            Ok(None) => self.errs.push(format!("accrual object: nothing to post on {}, recomputed {amount}", last(m))),
            Err(e) => self.errs.push(format!("accrual object run {}: {e:?}", last(m))),
        }
    }

    // ------------------------------------------------------------ payroll

    fn payroll(&mut self, y: &mut Year, m: usize) {
        let date = last(m);
        let mut employees = Vec::new();
        let (mut sal, mut wages, mut employer, mut tax, mut ss) = (z(), z(), z(), z(), z());
        let mut nets = Vec::new();
        for (e, group, basic, wht) in payroll_month(m) {
            let sse = social(basic);
            let net_pay = basic - wht - sse;
            let w = |t: &str, a: Decimal| WageAmount { wage_type: s(t), amount: a, cost: vec![], payee: None, item: None };
            employees.push(EmployeeResult {
                employee: s(e),
                partner: None,
                group: group.map(s),
                cost: vec![CostShare { cost_center: Some(s("CC-PRESS")), order: None, wbs: None, percent: n(100) }],
                wages: vec![w("BASIC", basic), w("TAX", wht), w("SSEE", sse), w("SSER", sse), w("NET", net_pay)],
            });
            if group.is_some() {
                wages += basic;
            } else {
                sal += basic;
            }
            employer += sse;
            tax += wht;
            ss += sse + sse;
            nets.push((e, net_pay));
        }
        let res = PayrollResult {
            run: format!("PY-{}", m + 1),
            period: format!("{}-{:02}", date.y, date.m),
            period_end: date,
            date,
            pay_date: date,
            currency: s("INR"),
            retro: false,
            employees,
            text: None,
        };
        let total_net: Decimal = nets.iter().map(|x| x.1).sum();
        let want = [("550700", sal), ("551400", wages), ("552100", employer), ("228100", -(tax + ss)), ("227200", -total_net)];
        let Some(d) =
            self.post(y, "Payroll", &format!("payroll {}", res.period), Request::Payroll(Box::new(PayrollRequest::Post(Box::new(res)))), &want)
        else {
            return;
        };
        for (e, amount) in nets {
            let items = items_of(&d, "227200", e);
            self.settle(y, "Payroll", date, "227200", e, items, amount);
        }
        for (p, amount) in [("AUTH-TAX", tax), ("FUND-SS", ss)] {
            let items = items_of(&d, "228100", p);
            self.settle(y, "Payroll", date, "228100", p, items, amount);
        }
    }

    // ------------------------------------------------------------ treasury

    /// Equity shares held at fair value through profit or loss: 500 shares bought on 1 June at
    /// 1,500 (costs 750 expensed), valued at 1,620 on 30 September and 1,580 on 31 December,
    /// dividend 20 a share on 15 October, all sold on 15 February at 1,640.
    fn securities(&mut self, y: &mut Year, m: usize) {
        let qty = n(500);
        let module = "Treasury: securities";
        let req = |x: T| Request::Treasury(Box::new(x));
        let value = |date: Date, price: Decimal| {
            req(T::SecurityValue(security::SecurityValue { id: s("EQ-1"), date, price: Some(price), allowance: None, stage: None, credit: None }))
        };
        match m {
            2 => {
                let b = security::SecurityBuy {
                    id: s("EQ-1"),
                    product: s("EQ-PL"),
                    currency: s("INR"),
                    class: security::SecurityClass::Equity,
                    measurement: security::Measurement::Fvtpl,
                    debt: None,
                    date: fd(2, 1),
                    quantity: qty,
                    price: n(1500),
                    accrued: None,
                    bank: s(BANK),
                    costs: n(750),
                };
                let cost = qty * n(1500);
                self.equity = (cost, z());
                self.post(y, module, "buy", req(T::SecurityBuy(b)), &[("136600", cost), ("621100", n(750)), (BANK, -(cost + n(750)))]);
            }
            5 | 8 => {
                let price = if m == 5 { n(1620) } else { n(1580) };
                let change = qty * price - (self.equity.0 + self.equity.1);
                self.equity.1 += change;
                let result = if change > z() { "332400" } else { "332700" };
                self.post(y, module, &format!("value at {price}"), value(last(m), price), &[("136610", change), (result, -change)]);
            }
            6 => {
                let d = security::SecurityDividend { id: s("EQ-1"), date: fd(6, 15), amount: qty * n(20), bank: s(BANK), withheld: z() };
                self.post(y, module, "dividend", req(T::SecurityDividend(d)), &[(BANK, qty * n(20)), ("914900", -(qty * n(20)))]);
            }
            10 => {
                let proceeds = qty * n(1640);
                let change = proceeds - (self.equity.0 + self.equity.1);
                let result = if change > z() { "332400" } else { "332700" };
                let x = security::SecuritySell {
                    id: s("EQ-1"),
                    date: fd(10, 15),
                    quantity: qty,
                    price: n(1640),
                    accrued: None,
                    bank: s(BANK),
                    charges: z(),
                };
                let want = [("136610", change - (self.equity.1 + change)), (result, -change), ("136600", -self.equity.0), (BANK, proceeds)];
                self.equity = (z(), z());
                self.post(y, module, "sell", req(T::SecuritySell(x)), &want);
            }
            _ => {}
        }
    }

    /// Cash-flow hedge of the forecast export sales of January: USD 1,00,000 sold forward on
    /// 15 October at 84.90 for 20 January. At 31 December the market forward rate is 85.25:
    /// the forward is worth (84.90 - 85.25) x 1,00,000 = -35,000; the hedged sales changed by
    /// 33,000, so 33,000 is effective (hedge reserve) and 2,000 is a loss; the valuation is
    /// reversed on 1 January (by the year's own run of due reversals). On 18 January the
    /// customer's USD 1,00,000 arrive on the foreign-currency account at the day's rate; the
    /// forward is delivered on 20 January at the spot rate of the day: (84.90 - spot) x
    /// 1,00,000 goes to the reserve and is reclassified to revenue on 31 January.
    fn hedge(&mut self, y: &mut Year, m: usize) {
        let module = "Treasury: hedges";
        let req = |x: T| Request::Treasury(Box::new(x));
        let contracted = dec("84.90");
        let usd = n(100_000);
        match m {
            6 => {
                let deal = fx::ForwardDeal {
                    id: s("H-JAN"),
                    product: s("FWD"),
                    kind: fx::DealKind::Forward,
                    side: fx::Side::Sell,
                    currency: s("USD"),
                    notional: usd,
                    rate: contracted,
                    deal_date: fd(6, 15),
                    maturity: fd(9, 20),
                    premium: z(),
                    bank: Some(s(BANK)),
                    partner: None,
                    hedge: Some(fx::Hedge {
                        category: fx::HedgeCategory::default(),
                        item: s("Export sales January"),
                        ratio_pct: Some(n(100)),
                        excluded: None,
                    }),
                };
                self.post(y, module, "forward sale designated", req(T::ForwardCreate(deal)), &[]);
            }
            8 => {
                let market = dec("85.25");
                let fair = (contracted - market) * usd;
                let hedged = n(33_000);
                let effective = hedged.min(-fair);
                let want = vec![(s("344200"), fair), (s("491800"), effective), (s("332100"), -fair - effective)];
                let v = fx::ForwardValue {
                    id: s("H-JAN"),
                    date: last(8),
                    market_rate: Some(market),
                    fair_value: None,
                    hedged_change: Some(hedged),
                    spot_rate: None,
                    excluded_value: None,
                };
                let w: Vec<(&str, Decimal)> = want.iter().map(|(a, v)| (a.as_str(), *v)).collect();
                if let Some(d) = self.post(y, module, "key-date valuation", req(T::ForwardValue(v)), &w) {
                    if d.reverse_on != Some(fd(9, 1)) {
                        self.errs.push(format!("{module}: valuation reverses on {:?}, expected 1 January", d.reverse_on));
                    }
                    self.hedge_valuation = Some(want);
                }
            }
            9 => {
                // The year's run of due reversals reversed the valuation on 1 January.
                if let Some(v) = self.hedge_valuation.take() {
                    self.reversed_by_generator(&v);
                }
                let rate = y.rates.local("USD", fd(9, 18));
                let local = r2(usd * rate);
                let mut j =
                    journal("SI", fd(9, 18), "USD", "Export proceeds received (cash sale)", vec![jl("117010", None, usd), jl("860500", None, -usd)]);
                j.reference = Some(s("EXP-JAN"));
                self.post(
                    y,
                    module,
                    "export proceeds on the foreign-currency account",
                    Request::Journal(j),
                    &[("117010", local), ("860500", -local)],
                );
                let spot = y.rates.local("USD", fd(9, 20));
                let realised = (contracted - spot) * usd;
                let st =
                    fx::ForwardSettle { id: s("H-JAN"), date: fd(9, 20), spot, amount: None, local_account: s(BANK), foreign_account: s("117010") };
                self.post(
                    y,
                    module,
                    "delivery",
                    req(T::ForwardSettle(st)),
                    &[("117010", -r2(usd * spot)), (BANK, r2(usd * contracted)), ("491800", -realised)],
                );
                let rc = fx::HedgeReclass { id: s("H-JAN"), date: last(9), amount: None, account: None };
                self.post(y, module, "reserve reclassified to revenue", req(T::HedgeReclass(rc)), &[("491800", realised), ("861010", -realised)]);
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- property, disputes, expenses, commerce

/// Yard unit Y-1 of the investment property YARD (cost model) let to C-7 for 12 months from
/// 1 July 2026 at 80,000 a month in advance, no tax; deposit 2,40,000 carried at its amount.
/// Income is straight-line over the 365 days to 1 July 2027: 9,60,000 x days / 365, rounded
/// cumulatively.
const LETTING: &str = "L-Y1";
fn rent_income_to(date: Date) -> Decimal {
    r2(n(960_000) * Decimal::from(days(fd(3, 1), date)) / Decimal::from(days(fd(3, 1), Date::new(2027, 7, 1))))
}

/// Per diem at home: a day of 8 hours or more 600 (500 tax free), a full day of 24 hours 1,200
/// (1,000 tax free); the part above the tax-free amount goes to the taxable allowances.
fn per_diem(hours: &[u32]) -> (Decimal, Decimal) {
    let (mut total, mut free) = (z(), z());
    for h in hours {
        if *h >= 24 {
            total += n(1200);
            free += n(1000);
        } else if *h >= 8 {
            total += n(600);
            free += n(500);
        }
    }
    (total, free)
}

impl Modules {
    fn property(&mut self, y: &mut Year, m: usize) {
        let module = "Property (letting, lessor)";
        if !(3..=11).contains(&m) {
            return;
        }
        let pr = |r: prp::PropertyRequest| Request::Property(Box::new(r));
        if m == 3 {
            let lease = LeaseContract {
                id: s(LETTING),
                role: LeaseRole::LessorOperating,
                partner: s("C-7"),
                partner_account: s("180300"),
                class: s("YARD"),
                currency: s("INR"),
                start: fd(3, 1),
                months: 12,
                payment: n(80_000),
                frequency_months: 1,
                in_arrears: false,
                escalation_pct: z(),
                escalation_every_months: 0,
                payments: vec![],
                rate: z(),
                prepaid: z(),
                direct_costs: z(),
                incentives: z(),
                restoration: z(),
                offset_account: None,
                useful_life_months: None,
                exemption: None,
                asset_value: None,
                asset_carrying: None,
                security_deposit: None,
                head_lease: None,
                sale_leaseback: None,
                payment_tax: None,
            };
            let l = prp::Letting {
                lease,
                unit: s("Y-1"),
                deposit: Some(prp::DepositReceived { amount: n(240_000), rate: None, refund: None }),
                incentive: None,
                service_charge: None,
                sales_rent: None,
            };
            if let Some(d) =
                self.post(y, module, "letting", pr(prp::PropertyRequest::Let(Box::new(l))), &[("180300", n(240_000)), ("282000", n(-240_000))])
            {
                let items = items_of(&d, "180300", "C-7");
                self.settle(y, module, fd(3, 5), "180300", "C-7", items, n(240_000));
            }
        }
        // The month's rent billed on the 1st with the income to that day.
        let date = fd(m, 1);
        let income = rent_income_to(date) - self.rent_income;
        self.rent_income += income;
        let rent = n(80_000);
        let want = [("180300", rent), ("427200", income - rent), ("862500", -income)];
        if let Some(d) =
            self.post(y, module, &format!("rent {date}"), pr(prp::PropertyRequest::Bill(prp::PropertyDate { id: s(LETTING), date })), &want)
        {
            let items = items_of(&d, "180300", "C-7");
            self.settle(y, module, fd(m, 5), "180300", "C-7", items, rent);
        }
        if m == 11 {
            let date = last(11);
            let income = rent_income_to(date) - self.rent_income;
            self.rent_income += income;
            let run = pr(prp::PropertyRequest::Run(prp::PropertyDate { id: s(LETTING), date }));
            self.post(y, module, "income to the year end", run, &[("427200", income), ("862500", -income)]);
        }
    }

    /// August: an invoice of 1,00,000 to C-6 for a machine overhaul; on 20 August the customer
    /// disputes 12,000 for quality (reason QL, written off to sales deductions 862000). The
    /// case is written off on 5 September: the invoice is cleared, 12,000 goes to 862000 and
    /// the undisputed 88,000 stays open as a new item, collected on 25 September.
    fn dispute(&mut self, y: &mut Year, m: usize) {
        let module = "Disputes (cases on customer items)";
        let dsp = |r: dispute::DisputeRequest| Request::Items(ItemRequest::Dispute(r));
        if m == 4 {
            let inv = Request::Journal(journal(
                "SI",
                fd(4, 10),
                "INR",
                "Overhaul",
                vec![jl("180300", Some("C-6"), n(100_000)), jl("860500", None, n(-100_000))],
            ));
            let Some(d) = self.post(y, module, "invoice", inv, &[("180300", n(100_000)), ("860500", n(-100_000))]) else { return };
            let item = items_of(&d, "180300", "C-6").into_iter().next();
            let Some(item) = item else { return };
            let open = dispute::OpenCase {
                case: s("DC-Y1"),
                date: fd(4, 20),
                items: vec![dispute::DisputedItem { item, amount: Some(n(12_000)) }],
                reason: s("QL"),
                user: s("CLERK"),
                text: String::new(),
            };
            self.post(y, module, "case opened", dsp(dispute::DisputeRequest::Open(open)), &[]);
        }
        if m == 5 {
            let how = dispute::Resolution::WriteOff { doc_type: s("PY"), amount: None };
            let w = dispute::ResolveCase { case: s("DC-Y1"), date: fd(5, 5), how, user: s("CLERK"), text: String::new() };
            if let Some(d) =
                self.post(y, module, "written off", dsp(dispute::DisputeRequest::Resolve(w)), &[("180300", n(-12_000)), ("862000", n(12_000))])
            {
                let rest: Vec<ItemRef> = d
                    .lines
                    .iter()
                    .filter(|l| l.account == "180300" && l.local > z() && l.open_item)
                    .map(|l| ItemRef { document: d.number.clone(), line: l.no })
                    .collect();
                self.settle(y, module, fd(5, 25), "180300", "C-6", rest, n(88_000));
            }
        }
    }

    /// Employee E-3 (service engineer) claims two trips: in June hotel 18,500, air fare 12,400
    /// and per diem for days of 24, 24 and 10 hours; in November hotel 7,800, local transport
    /// 1,650 and per diem for days of 24 and 12 hours. Paid on the 25th.
    fn expenses(&mut self, y: &mut Year, m: usize) {
        let module = "Employee expenses";
        let (date, receipts, hours): (Date, Vec<(&str, Decimal)>, Vec<u32>) = match m {
            2 => (fd(2, 12), vec![("HOTEL", n(18_500)), ("AIR", n(12_400))], vec![24, 24, 10]),
            7 => (fd(7, 14), vec![("HOTEL", n(7_800)), ("LOCAL", n(1_650))], vec![24, 12]),
            _ => return,
        };
        let receipt = |t: &str, a: Decimal| ex::Receipt {
            expense_type: s(t),
            date,
            amount: a,
            currency: None,
            rate: None,
            card: None,
            no_tax_invoice: false,
            assign: vec![],
            text: None,
        };
        let claim = ex::Claim {
            id: format!("TR-{m}"),
            employee: s("E-3"),
            date,
            currency: None,
            trip: None,
            receipts: receipts.iter().map(|(t, a)| receipt(t, *a)).collect(),
            allowances: vec![ex::AllowanceClaim {
                allowance: s("PD"),
                region: s("HOME"),
                date,
                days: hours.clone(),
                units: None,
                assign: vec![],
                provided: vec![],
            }],
            private_card: vec![],
            advance_settlement: ex::AdvanceSettlement::Full,
        };
        let (pd, free) = per_diem(&hours);
        let mut want: Vec<(&str, Decimal)> = receipts.iter().map(|(t, a)| (if *t == "HOTEL" { "474600" } else { "474650" }, *a)).collect();
        want.push(("474700", free));
        want.push(("474750", pd - free));
        let total: Decimal = receipts.iter().map(|x| x.1).sum::<Decimal>() + pd;
        want.push(("227200", -total));
        if let Some(d) = self.post(y, module, &format!("claim {date}"), Request::Expenses(Box::new(ex::ExpenseRequest::Claim(claim))), &want) {
            let items = items_of(&d, "227200", "E-3");
            self.settle(y, module, fd(m, 25), "227200", "E-3", items, total);
        }
    }

    /// January: outbound freight of two deliveries to customers (18,000 and 7,500) accrued by
    /// shipment and settled by self-billing to the carrier V-FR on the 28th, then paid.
    /// February: agency business for the principal V-AG: a supply of 6,00,000 to C-AG paid
    /// through the company with 4 % commission deducted (24,000), and a supply of 2,50,000
    /// paid direct with 2.5 % commission (6,250) billed by a remuneration list on the 27th;
    /// the customer pays and the principal gets the net 5,76,000 - 6,250 = 5,69,750.
    fn commerce(&mut self, y: &mut Year, m: usize) {
        let com = |r: CommerceRequest| Request::Commerce(Box::new(r));
        if m == 9 {
            let module = "Freight settlement (shipment costs)";
            let item = |r: &str, a: i64| freight::ShipmentItem {
                reference: s(r),
                amount: n(a),
                target: freight::FreightTarget::Account { account: None, cost_center: None, controlling: None },
            };
            let sh = freight::ShipmentCost {
                shipment: s("S-Y1"),
                doc_type: s("JE"),
                date: fd(9, 12),
                currency: s("INR"),
                carrier: s("V-FR"),
                direction: freight::Direction::Outbound,
                items: vec![item("DL-Y1", 18_000), item("DL-Y2", 7_500)],
            };
            self.post(y, module, "shipment accrued", com(CommerceRequest::Shipment(sh)), &[("888400", n(25_500)), ("272400", n(-25_500))]);
            let st = freight::CarrierSettlement {
                shipment: s("S-Y1"),
                doc_type: s("JE"),
                date: fd(9, 28),
                amount: None,
                items: vec![],
                vendor_account: None,
                reference: Some(s("SB-Y1")),
            };
            if let Some(d) =
                self.post(y, module, "self-billing", com(CommerceRequest::CarrierSettlement(st)), &[("272400", n(25_500)), ("220900", n(-25_500))])
            {
                let items = items_of(&d, "220900", "V-FR");
                self.settle(y, module, fd(9, 28), "220900", "V-FR", items, n(25_500));
            }
        }
        if m == 10 {
            let module = "Agency business";
            let ag = |id: &str, date: Date, mode: agency::AgencyMode, volume: i64, pct: &str, handling: agency::CommissionHandling| {
                com(CommerceRequest::AgencySettlement(agency::AgencySettlement {
                    settlement: s(id),
                    doc_type: s("JE"),
                    date,
                    currency: s("INR"),
                    supplier: s("V-AG"),
                    supplier_account: None,
                    customer: (mode == agency::AgencyMode::CentralPayment).then(|| s("C-AG")),
                    customer_account: None,
                    mode,
                    volume: n(volume),
                    commission_pct: dec(pct),
                    del_credere_pct: None,
                    handling,
                    reference: None,
                }))
            };
            let c1 = r2(n(600_000) * dec("0.04"));
            let a1 = self.post(
                y,
                module,
                "central payment",
                ag("AG-Y1", fd(10, 5), agency::AgencyMode::CentralPayment, 600_000, "4", agency::CommissionHandling::Deducted),
                &[("180300", n(600_000)), ("220900", c1 - n(600_000)), ("866000", -c1)],
            );
            let c2 = r2(n(250_000) * dec("0.025"));
            self.post(
                y,
                module,
                "commission only",
                ag("AG-Y2", fd(10, 12), agency::AgencyMode::CommissionOnly, 250_000, "2.5", agency::CommissionHandling::Listed),
                &[("186300", c2), ("866000", -c2)],
            );
            let list = agency::RemunerationList {
                list: s("RL-Y1"),
                doc_type: s("JE"),
                date: fd(10, 27),
                supplier: s("V-AG"),
                currency: s("INR"),
                through: fd(10, 27),
                supplier_account: None,
            };
            let rl = self.post(y, module, "remuneration list", com(CommerceRequest::RemunerationList(list)), &[("220900", c2), ("186300", -c2)]);
            if let (Some(a1), Some(rl)) = (a1, rl) {
                let cust = items_of(&a1, "180300", "C-AG");
                self.settle(y, module, fd(10, 27), "180300", "C-AG", cust, n(600_000));
                let mut sup = items_of(&a1, "220900", "V-AG");
                sup.extend(items_of(&rl, "220900", "V-AG"));
                self.settle(y, module, fd(10, 27), "220900", "V-AG", sup, n(600_000) - c1 - c2);
            }
        }
    }
}

// ---------------------------------------------------------------- controlling and hedged FX

/// Trade fair order IO-FAIR: annual budget 5,00,000 for 2026 with tolerance 90 % (warning) and
/// 110 % (error); preliminary rule 100 % to cost centre CC-MKT; periodic rules 70 % CC-MKT and
/// 30 % to deferred expenses 255700 (the share recharged to the distributor next year).
const FAIR: &str = "IO-FAIR";

/// Import of tooling from V-US: USD 50,000 on 10 November, of which USD 30,000 hedged at 84.00
/// (profit centre PC-IMPORT); valued by the month-end runs on the vendors-abroad account.
const US_TOTAL: i64 = 50_000;
const US_HEDGED: i64 = 30_000;

impl Modules {
    fn controlling(&mut self, y: &mut Year, m: usize) {
        let module = "Controlling (internal order, commitments, budget, settlement)";
        let fair = controlling::Obj::order(FAIR);
        let controlling_req = |r: controlling::ControllingRequest| Request::Controlling(r);
        let assigned = |item: u32, qty: &str, price: &str| ledger_kernel::logistics::OrderLine {
            material: None,
            account_assignment: Some(ledger_kernel::logistics::AccountAssignment {
                account: Some(s("476200")),
                cost_center: None,
                object: Some(s(FAIR)),
            }),
            ..materials_c::ol(item, "", qty, price)
        };
        let po = |no: &str, date: Date, lines| materials_c::po_req(materials_c::order(no, "V-EV", "INR", date, lines));
        match m {
            6 => {
                let rel = controlling_req(controlling::ControllingRequest::Status(controlling::StatusChange {
                    object: fair.clone(),
                    date: fd(6, 1),
                    action: controlling::StatusAction::Release,
                }));
                self.post(y, module, "release IO-FAIR", rel, &[]);
                // Order: stall 1 x 3,00,000 and hostesses 2 x 40,000: commitment 3,80,000.
                self.post(y, module, "order PO-FAIR", po("PO-FAIR", fd(6, 5), vec![assigned(10, "1", "300000"), assigned(20, "2", "40000")]), &[]);
                self.fair_commitment = n(380_000);
                // Travel to the site 60,000 paid from the bank: assigned 4,40,000 (88 %).
                let mut tr = jl("476200", None, n(60_000));
                tr.controlling = Some(controlling::ControllingAssign::order(FAIR));
                let j = Request::Journal(journal("JE", fd(6, 12), "INR", "Fair travel", vec![tr, jl(BANK, None, n(-60_000))]));
                self.post(y, module, "travel on IO-FAIR", j, &[("476200", n(60_000)), (BANK, n(-60_000))]);
                self.fair_actual += n(60_000);
                // A further order of 1,20,000 would assign 5,60,000 = 112 % of the budget: refused.
                let more = po("PO-FAIR2", fd(6, 20), vec![assigned(10, "1", "120000")]);
                let want = Rejection::Controlling(controlling::ControllingRejection::BudgetExceeded {
                    object: fair.clone(),
                    budget: n(500_000),
                    assigned: n(560_000),
                });
                self.refuse(y, module, "order above the budget", &more, want);
            }
            7 => {
                // Stall delivered and invoiced: actual 3,60,000, commitment 80,000.
                self.post(
                    y,
                    module,
                    "receipt stall",
                    materials_c::gr(fd(7, 5), vec![materials_c::rl("PO-FAIR", 10, "1")]),
                    &[("476200", n(300_000)), ("270200", n(-300_000))],
                );
                self.fair_actual += n(300_000);
                self.fair_commitment -= n(300_000);
                let i = materials_c::iv_req(materials_c::invoice(fd(7, 8), "V-EV", "INR", vec![materials_c::il("PO-FAIR", 10, "1", "300000")]));
                if let Some(d) = self.post(y, module, "invoice stall", i, &[("270200", n(300_000)), ("220900", n(-300_000))]) {
                    let items = items_of(&d, "220900", "V-EV");
                    self.settle(y, module, fd(7, 25), "220900", "V-EV", items, n(300_000));
                }
                // Preliminary settlement on 15 November: the 3,60,000 so far to CC-MKT (cost
                // accounting only: order and cost centre have no profit centre).
                let pre = controlling_req(controlling::ControllingRequest::Preliminary(controlling::Settle {
                    sender: fair.clone(),
                    date: fd(7, 15),
                    full: false,
                }));
                self.used.insert("Preliminary settlement");
                self.post(y, module, "preliminary settlement", pre, &[]);
                self.fair_cc = self.fair_actual;
                self.fair_settled = self.fair_actual;
            }
            8 => {
                self.post(
                    y,
                    module,
                    "receipt hostesses",
                    materials_c::gr(fd(8, 10), vec![materials_c::rl("PO-FAIR", 20, "2")]),
                    &[("476200", n(80_000)), ("270200", n(-80_000))],
                );
                self.fair_actual += n(80_000);
                self.fair_commitment -= n(80_000);
                let i = materials_c::iv_req(materials_c::invoice(fd(8, 12), "V-EV", "INR", vec![materials_c::il("PO-FAIR", 20, "2", "80000")]));
                if let Some(d) = self.post(y, module, "invoice hostesses", i, &[("270200", n(80_000)), ("220900", n(-80_000))]) {
                    let items = items_of(&d, "220900", "V-EV");
                    self.settle(y, module, fd(8, 26), "220900", "V-EV", items, n(80_000));
                }
                // Period-end settlement: the preliminary one is reversed, the whole 4,40,000
                // settled 70 % to CC-MKT (3,08,000) and 30 % to 255700 (1,32,000).
                let total = self.fair_actual;
                let to_gl = r2(total * dec("0.30"));
                let st = controlling_req(controlling::ControllingRequest::Settle(controlling::Settle {
                    sender: fair.clone(),
                    date: last(8),
                    full: false,
                }));
                self.post(y, module, "period-end settlement", st, &[("255700", to_gl), ("736600", -to_gl)]);
                self.fair_cc = total - to_gl;
                self.fair_settled = total;
            }
            _ => {}
        }
        if (6..=8).contains(&m) {
            let k = &y.k;
            let got = (
                ledger_kernel::controlling::order_commit::commitment_of(&k.config, &k.state, &fair, Some(2026), &BTreeSet::new()),
                k.state.controlling.balance(&fair, None).local,
                k.state.controlling.balance(&controlling::Obj::cc("CC-MKT"), None).local,
            );
            let want = (self.fair_commitment, self.fair_actual - self.fair_settled, self.fair_cc);
            if got != want {
                self.errs.push(format!("{module}: month {m}: (commitment, order, CC-MKT) engine {got:?}, recomputed {want:?}"));
            }
        }
    }

    fn hedged_import(&mut self, y: &mut Year, m: usize) {
        let module = "FX valuation by profit centre and hedged rate";
        let rates = generator::Rates::default();
        if m == 7 {
            let date = fd(7, 10);
            let local = r2(n(US_TOTAL) * rates.local("USD", date));
            let mut cost = jl("474800", None, n(US_TOTAL));
            cost.profit_center = Some(s("PC-IMPORT"));
            let mut vendor = jl("160600", Some("V-US"), n(-US_TOTAL));
            vendor.profit_center = Some(s("PC-IMPORT"));
            vendor.ext = Some(ledger_kernel::items::ItemExtra {
                hedged_rate: Some(ledger_kernel::fx_dims::HedgedRate { rate: dec("84.00"), amount: Some(n(US_HEDGED)) }),
                ..Default::default()
            });
            let j = Request::Journal(journal("JE", date, "USD", "Tooling import", vec![cost, vendor]));
            if self.post(y, module, "import invoice", j, &[("474800", local), ("160600", -local)]).is_some() {
                self.us_booked = -local;
            }
            return;
        }
        if !(8..=11).contains(&m) {
            return;
        }
        // The generator's month-end run values the item: the hedged part at 84.00, the rest at
        // the closing rate, against the amount booked; the previous month's valuation was
        // reversed on the 1st.
        if let Some(prev) = self.us_valuation.take() {
            self.reversed_by_generator(&prev);
        }
        let close = rates.local("USD", last(m));
        let value = -(n(US_HEDGED) * dec("84.00") + n(US_TOTAL - US_HEDGED) * close);
        let diff = r2(value) - self.us_booked;
        let lines = vec![(s("160690"), diff), (s(if diff > z() { "331500" } else { "331200" }), -diff)];
        let doc = y.k.state.documents.values().find(|d| d.date == last(m) && d.reverses.is_none() && d.lines.iter().any(|l| l.account == "160690"));
        match doc {
            Some(d) => {
                self.used.insert(module);
                let want: Vec<(&str, Decimal)> = lines.iter().map(|(a, v)| (a.as_str(), *v)).collect();
                if by_account(d) != net(&want) {
                    self.errs.push(format!(
                        "{module}: valuation {} ({}): engine {:?}, recomputed {:?}",
                        last(m),
                        d.number,
                        by_account(d),
                        net(&want)
                    ));
                }
                if d.lines.iter().any(|l| l.profit_center.as_deref() != Some("PC-IMPORT")) {
                    self.errs.push(format!("{module}: valuation {} not on the item's profit centre", d.number));
                }
            }
            None => self.errs.push(format!("{module}: no valuation of the import on {}", last(m))),
        }
        for (a, v) in &lines {
            *self.exp.entry(a.clone()).or_default() += *v;
        }
        self.us_valuation = Some(lines);
    }

    /// A request the business expects to be refused with `want`.
    fn refuse(&mut self, y: &mut Year, module: &'static str, label: &str, req: &Request, want: Rejection) {
        match y.exec(req) {
            Ok(d) => self.errs.push(format!("{module}: {label}: posted {} although it should be refused", d.number)),
            Err(e) if e == want => {
                self.used.insert(module);
                self.refusals += 1;
            }
            Err(e) => self.errs.push(format!("{module}: {label}: refused {e:?}, expected {want:?}")),
        }
    }
}

// ---------------------------------------------------------------- revenue contract with a right of return

/// Contract KR-Y1 with C-RT (December): 100 gearbox units at 1,250 (1,25,000), delivered from
/// stock on 5 December and billed the same day through the billing clearing account; the
/// customer may return them until 28 February. Estimates: 8 % back at 31 December (recovery
/// costs 500, loss in value 700), 6 % at 31 January (300 and 400) after 4 units came back on 12
/// January (refund 5,000 by credit memo); released at 31 March after the period.
const KR: &str = "KR-Y1";

impl Modules {
    fn revenue_returns(&mut self, y: &mut Year, m: usize) {
        let module = "Revenue contract with a right of return";
        let rv = |r: rv::RevenueRequest| Request::Revenue(Box::new(r));
        let price = n(1_250);
        let estimate = |date: Date, percent: i64, carrying: Decimal, recovery: i64, loss: i64| {
            rv(rv::RevenueRequest::Returns(rv::returns::ReturnEstimate {
                contract: s(KR),
                obligation: s("G"),
                date,
                percent: n(percent),
                carrying,
                recovery_cost: n(recovery),
                value_loss: n(loss),
            }))
        };
        let movement = |mt: &str, date: Date, q: i64, value: Option<Decimal>, cc: Option<&str>| {
            Request::GoodsMovement(GoodsMovement {
                movement_type: s(mt),
                date,
                material: s("M-920"),
                plant: s("P1"),
                quantity: n(q),
                value,
                cost_center: cc.map(s),
                account: None,
                to_plant: None,
                reason: None,
            })
        };
        match m {
            8 => {
                let ob = rv::Obligation {
                    id: s("G"),
                    description: s("100 gearbox units"),
                    ssp: n(125_000),
                    method: rv::Method::PointInTime { event: s("delivery") },
                    revenue_account: s("860500"),
                    items: vec![],
                    price: Some(n(125_000)),
                    expected_end: None,
                    agent: None,
                    cost_account: None,
                    returns: Some(rv::returns::ReturnRight { until: last(10), cost_account: s("510900") }),
                    repurchase: None,
                    breakage: None,
                };
                let c = rv::Contract {
                    id: s(KR),
                    customer: s("C-RT"),
                    date: fd(8, 1),
                    orders: vec![],
                    obligations: vec![ob],
                    price: None,
                    discount_to: vec![],
                    variable: vec![],
                    financing: None,
                    collectable: true,
                    currency: None,
                    origin: None,
                    fees: vec![],
                };
                self.post(y, module, "contract", rv(rv::RevenueRequest::Create(Box::new(c))), &[]);
                let cost = self.stock_share("M-920", n(100));
                self.post(
                    y,
                    module,
                    "delivery from stock",
                    movement("GI_CC", fd(8, 5), 100, None, Some("CC-ASSY")),
                    &[("510900", cost), ("441400", -cost)],
                );
                self.stock_add("M-920", n(-100), -cost);
                self.kr_carrying = cost;
                let gross = n(100) * price;
                let mut clr = jl("274800", None, -gross);
                clr.assignment = Some(s(KR));
                let inv = Request::Journal(journal("JE", fd(8, 5), "INR", "Gearboxes, contract KR-Y1", vec![jl("180300", Some("C-RT"), gross), clr]));
                if let Some(d) = self.post(y, module, "invoice", inv, &[("180300", gross), ("274800", -gross)]) {
                    self.kr_items = items_of(&d, "180300", "C-RT");
                }
                let f = rv::Fulfilment { contract: s(KR), obligation: s("G"), date: fd(8, 5), progress: rv::Progress::Event(s("delivery")) };
                self.post(y, module, "delivered", rv(rv::RevenueRequest::Fulfil(f)), &[]);
                let run = rv(rv::RevenueRequest::Run(rv::RevenueRun { date: last(8), contract: Some(s(KR)) }));
                self.post(y, module, "revenue run", run, &[("274800", gross), ("860500", -gross)]);
                self.kr_consideration = gross;
                // 8 % expected back.
                let liability = r2(gross * dec("0.08"));
                let asset = (r2(cost * dec("0.08")) - n(500) - n(700)).max(z());
                self.post(
                    y,
                    module,
                    "returns estimate 31 December",
                    estimate(last(8), 8, cost, 500, 700),
                    &[("860500", liability), ("275210", -liability), ("202000", asset), ("510900", -asset)],
                );
                self.kr_position = (liability, asset);
            }
            9 => {
                // Four units come back at their former carrying amount; the credit memo of 5,000
                // goes through the billing clearing account and is taken over against the refund
                // liability.
                let back = r2(self.kr_carrying * n(4) / n(100));
                self.post(
                    y,
                    module,
                    "goods back",
                    movement("GR_CUST_RETURN", fd(9, 12), 4, Some(back), None),
                    &[("441400", back), ("510900", -back)],
                );
                self.stock_add("M-920", n(4), back);
                let refund = n(4) * price;
                let mut clr = jl("274800", None, refund);
                clr.assignment = Some(s(KR));
                let cm = Request::Journal(journal(
                    "JE",
                    fd(9, 12),
                    "INR",
                    "Credit memo, 4 gearboxes returned",
                    vec![clr, jl("180300", Some("C-RT"), -refund)],
                ));
                if let Some(d) = self.post(y, module, "credit memo", cm, &[("274800", refund), ("180300", -refund)]) {
                    self.kr_items.extend(items_of(&d, "180300", "C-RT"));
                }
                let r = rv::returns::GoodsReturned {
                    contract: s(KR),
                    obligation: s("G"),
                    date: fd(9, 12),
                    refund,
                    refund_account: s("274800"),
                    carrying: back,
                };
                self.post(
                    y,
                    module,
                    "return settled",
                    rv(rv::RevenueRequest::Returned(r)),
                    &[("275210", refund), ("274800", -refund), ("510900", back), ("202000", -back)],
                );
                self.kr_position.0 -= refund;
                self.kr_position.1 -= back;
                self.kr_consideration -= refund;
                self.kr_carrying -= back;
                let items = std::mem::take(&mut self.kr_items);
                self.settle(y, module, fd(9, 20), "180300", "C-RT", items, self.kr_consideration);
                // 6 % of the 96 kept.
                let liability = r2(self.kr_consideration * dec("0.06"));
                let asset = (r2(self.kr_carrying * dec("0.06")) - n(300) - n(400)).max(z());
                let (dl, da) = (liability - self.kr_position.0, asset - self.kr_position.1);
                let carrying = self.kr_carrying;
                self.post(
                    y,
                    module,
                    "returns estimate 31 January",
                    estimate(last(9), 6, carrying, 300, 400),
                    &[("860500", dl), ("275210", -dl), ("202000", da), ("510900", -da)],
                );
                self.kr_position = (liability, asset);
            }
            11 => {
                // The return period is over: what is left is released.
                let (l, a) = self.kr_position;
                let carrying = self.kr_carrying;
                self.post(
                    y,
                    module,
                    "right of return expired",
                    estimate(last(11), 6, carrying, 0, 0),
                    &[("275210", l), ("860500", -l), ("510900", a), ("202000", -a)],
                );
                self.kr_position = (z(), z());
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- maintenance and project costing

impl Modules {
    /// December: breakdown of press 2 (equipment EQ-PRESS-2 at the press shop, cost centre
    /// CC-PRESS). Order MO-Y1: three steel castings M-910 issued from stock at the moving price,
    /// 14 fitter hours of CC-MAINT at 900 (12,600, cost accounting only), settled in full to
    /// the press shop on 31 December.
    fn maintenance(&mut self, y: &mut Year, m: usize) {
        if m != 8 {
            return;
        }
        let module = "Maintenance order";
        let mreq = |r: mt::MaintRequest| Request::Maint(Box::new(r));
        self.post(
            y,
            module,
            "install press 2",
            mreq(mt::MaintRequest::Install(mt::Install { equipment: s("EQ-PRESS-2"), location: s("PUNE-PRESS"), date: fd(8, 1) })),
            &[],
        );
        let o = mt::OrderCreate {
            order: s("MO-Y1"),
            order_type: s("BREAKDOWN"),
            activity: mt::Activity::Breakdown,
            object: Some(s("EQ-PRESS-2")),
            date: fd(8, 3),
            description: s("Press 2: cracked ram guide"),
            ..mt::OrderCreate::default()
        };
        self.post(y, module, "order", mreq(mt::MaintRequest::Order(Box::new(o))), &[]);
        let rel = Request::Controlling(controlling::ControllingRequest::Status(controlling::StatusChange {
            object: controlling::Obj::order("MO-Y1"),
            date: fd(8, 3),
            action: controlling::StatusAction::Release,
        }));
        self.post(y, module, "release", rel, &[]);
        let spares = self.stock_share("M-910", n(3));
        let iss = mt::ComponentMove { order: s("MO-Y1"), date: fd(8, 4), material: s("M-910"), plant: s("P1"), quantity: n(3), equipment: None };
        self.post(y, module, "spares issued", mreq(mt::MaintRequest::Issue(iss)), &[("401500", spares), ("441400", -spares)]);
        self.stock_add("M-910", n(-3), -spares);
        let labour = n(14) * n(900);
        let c = mt::Confirm {
            order: s("MO-Y1"),
            date: fd(8, 6),
            cost_center: s("CC-MAINT"),
            activity: s("FIT"),
            hours: n(14),
            final_confirmation: true,
            components: vec![],
        };
        self.post(y, module, "confirmation", mreq(mt::MaintRequest::Confirm(Box::new(c))), &[]);
        let st = mt::MaintSettle { order: s("MO-Y1"), date: last(8), full: true, derecognise: None };
        self.post(y, module, "settlement", mreq(mt::MaintRequest::Settle(st)), &[]);
        let st = &y.k.state.controlling;
        let got = (
            st.balance(&controlling::Obj::order("MO-Y1"), None).local,
            st.balance(&controlling::Obj::cc("CC-PRESS"), None).local,
            st.balance(&controlling::Obj::cc("CC-MAINT"), None).local,
        );
        let want = (z(), spares + labour, -labour);
        if got != want {
            self.errs.push(format!("{module}: (order, CC-PRESS, CC-MAINT) engine {got:?}, recomputed {want:?}"));
        }
    }

    /// January: winder upgrade UPG (own capital project), overall budget 4,00,000 with
    /// availability control from the first budget (error above 100 %). Costs 2,40,000 and
    /// 1,30,000 on UPG.1; a further 50,000 (4,20,000) is refused; the 3,70,000 are settled to
    /// capital work in progress on 31 January.
    fn project(&mut self, y: &mut Year, m: usize) {
        if m != 9 {
            return;
        }
        let module = "Project costing (budget, availability control, settlement)";
        let rel = Request::Controlling(controlling::ControllingRequest::Status(controlling::StatusChange {
            object: controlling::Obj::wbs("UPG"),
            date: fd(9, 4),
            action: controlling::StatusAction::Release,
        }));
        self.post(y, module, "release", rel, &[]);
        let b = ledger_kernel::projects::BudgetDoc {
            date: fd(9, 5),
            kind: ledger_kernel::projects::BudgetKind::Original,
            lines: vec![ledger_kernel::projects::BudgetLine { element: s("UPG"), year: None, amount: n(400_000) }],
            text: String::new(),
        };
        self.post(y, module, "budget", Request::Projects(ledger_kernel::projects::ProjectsRequest::Budget(b)), &[]);
        let cost = |date: Date, amount: i64| {
            let mut l = jl("476300", None, n(amount));
            l.controlling = Some(controlling::ControllingAssign::wbs("UPG.1"));
            Request::Journal(journal("JE", date, "INR", "Winder upgrade", vec![l, jl(BANK, None, n(-amount))]))
        };
        let mut actual = z();
        for (day, amount) in [(10, 240_000), (18, 130_000)] {
            if self.post(y, module, &format!("cost {day}"), cost(fd(9, day), amount), &[("476300", n(amount)), (BANK, n(-amount))]).is_some() {
                actual += n(amount);
            }
        }
        let want = Rejection::Projects(ledger_kernel::projects::ProjectsRejection::BudgetExceeded {
            element: s("UPG"),
            year: None,
            budget: n(400_000),
            assigned: actual + n(50_000),
        });
        self.refuse(y, module, "cost above the budget", &cost(fd(9, 22), 50_000), want);
        let st = Request::Controlling(controlling::ControllingRequest::Settle(controlling::Settle {
            sender: controlling::Obj::wbs("UPG.1"),
            date: last(9),
            full: false,
        }));
        self.post(y, module, "settlement to capital work in progress", st, &[("148400", actual), ("736600", -actual)]);
        let left = y.k.state.controlling.balance(&controlling::Obj::wbs("UPG.1"), None).local;
        if !left.is_zero() {
            self.errs.push(format!("{module}: UPG.1 keeps {left} after the settlement"));
        }
    }
}

impl Extra for Modules {
    fn configure(&mut self, c: &mut Config) {
        let add = |c: &mut Config, from: &Config| {
            for (no, a) in &from.accounts {
                c.accounts.entry(no.clone()).or_insert_with(|| a.clone());
            }
            for (id, p) in &from.partners {
                c.partners.entry(id.clone()).or_insert_with(|| p.clone());
            }
        };
        // Treasury products and lease accounts (the treasury test company's set-up).
        let t = try_c::cfg();
        add(c, &t);
        c.treasury = t.treasury.clone();
        c.lease = t.lease.clone();
        use Role::*;
        let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
        let pl = |name: &str| Account { pl_type: Some(s("X")), ..gl(name) };
        for (no, a) in [
            ("136600", gl("Investments in equity securities")),
            ("136610", gl("Equity investments: fair-value adjustment")),
            ("914900", pl("Dividend income")),
            ("421200", gl("Accrued expenses")),
            ("600500", pl("Audit fees")),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        c.treasury.products.insert(
            s("EQ-PL"),
            Product {
                kind: Kind::Security,
                accounts: [
                    (Principal, "136600"),
                    (Asset, "136610"),
                    (Dividend, "914900"),
                    (Gain, "332400"),
                    (Loss, "332700"),
                    (Charges, "621100"),
                    (Withholding, "165400"),
                ]
                .into_iter()
                .map(|(r, a)| (r, s(a)))
                .collect(),
            },
        );
        // Payroll (the payroll test company's wage types and payees).
        let h = payroll_c::cfg();
        add(c, &h);
        c.payroll = h.payroll.clone();
        // Accrual object: the statutory audit fee of the year.
        c.accrual_objects = Some(AccrualObjects {
            doc_type: s("JE"),
            objects: [(
                s("AUDIT-FEE"),
                AccrualObject {
                    description: s("Statutory audit fee 2026-27"),
                    currency: s("INR"),
                    start: fd(0, 1),
                    end: last(11),
                    spread: Spread::StraightLine,
                    versions: vec![AccrualVersion { from: fd(0, 1), total: dec("360000"), plan: Vec::new() }],
                    debit_account: s("600500"),
                    credit_account: s("421200"),
                    cost_center: None,
                },
            )]
            .into_iter()
            .collect(),
        });
        // Materials of the extra business (plant P1), purchasing conditions, freight, rebates,
        // LIFO and actual costing.
        let mat = |d: &str, pc: PriceControl, std: Option<Decimal>| Material {
            description: s(d),
            valuation_class: s("RAW"),
            price_control: pc,
            standard_price: std,
        };
        c.materials.insert(s("M-910"), mat("Steel casting (bought by price record)", PriceControl::Moving, None));
        c.materials.insert(s("M-920"), mat("Gearbox (quantity contract)", PriceControl::Moving, None));
        c.materials.insert(s("M-930"), mat("Felt roll (LIFO pool)", PriceControl::Moving, None));
        c.materials.insert(s("M-940"), mat("Bearing housing (standard price, actual costing)", PriceControl::Standard, Some(n(1000))));
        let auto = |name: &str, pl: bool| Account { pl_type: pl.then(|| s("X")), ..Account::new(name, AccountKind::Gl, true) };
        for (no, a) in [
            ("273200", auto("Freight clearing", false)),
            ("274400", auto("Vendor rebate accrual", false)),
            ("445600", Account::new("LIFO reserve", AccountKind::Gl, false)),
            ("335700", auto("Price differences settled by actual costing", true)),
            ("511800", auto("Revaluation of consumption (actual costing)", true)),
            ("519000", pl("LIFO reserve change")),
            ("560900", auto("Vendor rebate income", true)),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        for (id, name) in [("V-PU", "Bhosari Castings Pvt Ltd"), ("V-FR", "Western Roadways (carrier)"), ("V-AC", "Hosur Housings Ltd")] {
            c.partners.insert(s(id), vendor(name));
        }
        for k in ["FRT", "DST"] {
            c.logistics.conditions.insert(s(k), CostCondition { description: s(k), clearing_account: s("273200") });
        }
        c.logistics.measures.insert(
            s("M-910"),
            MaterialMeasures { gross_weight: Some(dec("12.5")), net_weight: Some(dec("11")), volume: None, per_shipping_unit: None },
        );
        c.inventory.purchasing.prices = vec![PriceRecord {
            vendor: s("V-PU"),
            material: s("M-910"),
            plant: None,
            currency: s("INR"),
            valid_from: fd(7, 1),
            valid_to: Some(last(11)),
            price: n(1200),
            scales: vec![Scale { from: n(100), rate: n(1150) }],
            conditions: vec![
                PriceCondition { kind: s("DISC"), basis: ConditionBasis::Percent, rate: n(-3), scales: vec![] },
                PriceCondition { kind: s("PACK"), basis: ConditionBasis::PerUnit, rate: n(5), scales: vec![] },
            ],
            delivery_costs: vec![],
        }];
        c.inventory.purchasing.rebates.insert(
            s("RB-PU"),
            RebateArrangement {
                vendor: s("V-PU"),
                vendor_account: s("220900"),
                currency: s("INR"),
                basis: RebateBasis::Percent,
                accrual: RebateAccrualMode::WithInvoice,
                material: None,
                valid_from: fd(7, 1),
                valid_to: last(7),
                scales: vec![Scale { from: z(), rate: n(2) }, Scale { from: n(250_000), rate: n(3) }],
                accrual_rate: None,
                accrual_account: s("274400"),
                income_account: s("560900"),
                tax_code: None,
            },
        );
        c.materials_options.lifo = Some(LifoSettings {
            pools: [(s("M930"), LifoPool { materials: vec![s("M-930")], plants: vec![s("P1")], start: last(5) })].into_iter().collect(),
            reserve_account: s("445600"),
            expense_account: s("519000"),
            per_period: false,
        });
        c.materials_options.actual_costing = Some(ActualCosting {
            plants: vec![s("P1")],
            materials: vec![s("M-940")],
            offset_account: s("335700"),
            consumption_account: s("511800"),
            ..ActualCosting::default()
        });
        // India pack: 18 % goods and services tax split by region, the company's registration
        // in Maharashtra (27) and two customers, one in the state and one in Karnataka (29).
        let accounts =
            RateAccounts { central: (s("380900"), s("232010")), state: (s("381800"), s("235000")), integrated: (s("382700"), s("235500")) };
        configure("G18", dec("18"), Date::new(2017, 7, 1), &accounts).apply(c);
        c.tax.country = s("IN");
        c.tax.registrations.insert(s("MH"), Registration { gstin: s("27AAACP1234A1Z5"), state: s("27"), isd: false });
        c.tax.default_business_place = Some(s("MH"));
        // Revenue takes output tax codes; a line without one stays untaxed (the plain year's
        // own sales post their tax by hand).
        c.tax.accounts.insert(s("860500"), AccountTax { category: TaxCategory::OutputOnly, code_optional: true });
        c.partners.insert(s("C-9"), customer("Satara Paper Mills"));
        c.partners.insert(s("C-8"), customer("Mysuru Board Ltd"));
        c.partners.insert(s("V-LS"), vendor("Chakan Logistics Parks (lessor)"));
        c.tax.partners.insert(s("C-9"), PartnerTax { gstin: Some(s("27AABCS1111C1Z1")), state: Some(s("27")), ..Default::default() });
        c.tax.partners.insert(s("C-8"), PartnerTax { gstin: Some(s("29AABCM2222C1Z2")), state: Some(s("29")), ..Default::default() });
        // Accounts of the property, dispute, expense and commerce business.
        for no in ["186300", "272400", "862000", "866000", "888400"] {
            if let Some(a) = ledger_kernel::sample::chart::account(no) {
                c.accounts.entry(s(no)).or_insert(a);
            }
        }
        for (no, a) in [
            ("282000", gl("Security deposits received")),
            ("474600", pl("Travel: hotels")),
            ("474650", pl("Travel: fares and local transport")),
            ("474700", pl("Travel: daily allowances (tax free)")),
            ("474750", pl("Travel: daily allowances (taxable)")),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        for (id, name) in [("C-6", "Kolhapur Sugar Works"), ("C-7", "Deccan Agro Traders (tenant)"), ("C-AG", "Aurangabad Textile Mills")] {
            c.partners.insert(s(id), customer(name));
        }
        c.partners.insert(s("V-AG"), vendor("Nashik Pumps Ltd (principal)"));
        c.partners.insert(s("E-3"), Partner { account: Some(s("227200")), ..vendor("Employee three (service engineer)") });
        // Real estate: yard YARD (investment property, cost model) with unit Y-1.
        let accounts: BTreeMap<prp::PRole, String> = [(prp::PRole::DepositReceived, "282000")].into_iter().map(|(r, a)| (r, s(a))).collect();
        c.property = Some(prp::PropertyConfig {
            accounts,
            properties: [(
                s("YARD"),
                prp::Property { description: s("Storage yard, Chakan"), investment: true, model: prp::Model::Cost, asset: None },
            )]
            .into_iter()
            .collect(),
            units: [(s("Y-1"), prp::RentalUnit { property: s("YARD"), description: s("Open yard 1"), area: n(2400), measures: BTreeMap::new() })]
                .into_iter()
                .collect(),
            ..prp::PropertyConfig::default()
        });
        // Dispute cases: reason QL written off to sales deductions; a case blocks dunning.
        c.difference_reasons.insert(s("QL"), DifferenceReason { text: s("Quality claim"), account: Some(s("862000")), disputed: false });
        c.apar.dunning_block_reasons.entry(s("D")).or_insert_with(|| s("Disputed"));
        c.apar.disputes = Some(dispute::DisputeSettings { dunning_block: Some(s("D")) });
        // Employee expenses: hotels, fares and a per diem at home.
        let et = |account: &str| ex::ExpenseType { account: s(account), tax_code: None, recoverable: false };
        let tier = |min_hours: u32, amount: i64, free: i64| ex::Tier { min_hours, amount: n(amount), tax_free: Some(n(free)), from_units: None };
        let mut x = ex::ExpenseConfig { doc_type: s("JE"), ..ex::ExpenseConfig::default() };
        x.employees.insert(s("E-3"), ex::Employee { cost_center: Some(s("CC-PRESS")) });
        x.expense_types.insert(s("HOTEL"), et("474600"));
        x.expense_types.insert(s("AIR"), et("474650"));
        x.expense_types.insert(s("LOCAL"), et("474650"));
        x.allowances.insert(
            s("PD"),
            ex::Allowance { account: s("474700"), excess_account: Some(s("474750")), per_unit: false, reductions: BTreeMap::new(), cumulate: false },
        );
        x.rates.push(ex::AllowanceRate {
            allowance: s("PD"),
            region: s("HOME"),
            valid_from: fd(0, 1),
            currency: s("INR"),
            tiers: vec![tier(8, 600, 500), tier(24, 1200, 1000)],
        });
        c.expenses = Some(Box::new(x));
        // Settlement documents: outbound freight and agency business.
        c.commerce = Some(Box::new(CommerceConfig {
            freight: Some(freight::FreightConfig {
                inbound_accrual: s("273200"),
                outbound_accrual: s("272400"),
                inbound_cost: None,
                outbound_cost: Some(s("888400")),
            }),
            agency: Some(agency::AgencyConfig { commission_income: s("866000"), del_credere_income: None, commission_receivable: s("186300") }),
            profit: None,
        }));
        // Controlling: cost types only for the accounts of the extra business, so the plain
        // year's postings stay outside cost accounting; the year's cost centres are known.
        for (no, a) in [
            ("476200", pl("Trade fairs and exhibitions")),
            ("255700", gl("Deferred expenses")),
            ("736600", pl("Settlement of orders")),
            ("993300", pl("Internal settlement (secondary)")),
            ("474800", pl("Imported tooling")),
            ("160690", gl("Payables abroad: valuation adjustment")),
            ("160600", Account::new("Vendors abroad (reconciliation)", AccountKind::Vendor, false)),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        c.series.entry(s("CO")).or_insert_with(|| Series::new("CO", 8, false, None));
        let mut cc = controlling::ControllingConfig { doc_type: s("CO"), ..controlling::ControllingConfig::default() };
        for (no, name, cat) in [
            ("476200", "Trade fairs", controlling::ElementCategory::Primary),
            ("736600", "Settlement of orders", controlling::ElementCategory::ExternalSettlement),
            ("993300", "Internal settlement", controlling::ElementCategory::InternalSettlement),
        ] {
            cc.cost_elements.insert(s(no), controlling::CostElement { name: s(name), category: cat });
        }
        for id in ["CC-ASSY", "CC-CHEN", "CC-FAB", "CC-PM", "CC-PRESS", "CC-QA", "CC-MKT"] {
            cc.cost_centers.insert(s(id), controlling::CostCenterLink { profit_center: None, segment: None, lock_secondary: false });
        }
        cc.budget_profiles.insert(
            s("B1"),
            controlling::BudgetProfile {
                tolerances: vec![
                    controlling::BudgetTolerance { percent: n(90), action: controlling::BudgetAction::Warning },
                    controlling::BudgetTolerance { percent: n(110), action: controlling::BudgetAction::Error },
                ],
                exempt: BTreeSet::new(),
                annual: true,
            },
        );
        cc.settlement_profiles.insert(
            s("SP"),
            controlling::SettlementProfile {
                internal_element: s("993300"),
                external_account: s("736600"),
                by_cost_element: false,
                area_exclusions: BTreeMap::new(),
            },
        );
        let rule = |receiver: controlling::Receiver, p: i64, kind: controlling::RuleKind| controlling::Distribution {
            receiver,
            share: controlling::SettleShare::Percent(n(p)),
            kind,
            from: None,
            to: None,
        };
        cc.orders.insert(
            s(FAIR),
            controlling::OrderMaster {
                description: s("Trade fair stall, paper technology show"),
                kind: controlling::OrderKind::Overhead,
                settlement_profile: Some(s("SP")),
                budget: controlling::Budget { annual: [(2026, n(500_000))].into_iter().collect(), overall: None, profile: Some(s("B1")) },
                settlement: vec![
                    rule(controlling::Receiver::CostCenter(s("CC-MKT")), 100, controlling::RuleKind::Preliminary),
                    rule(controlling::Receiver::CostCenter(s("CC-MKT")), 70, controlling::RuleKind::Periodic),
                    rule(controlling::Receiver::Account(s("255700")), 30, controlling::RuleKind::Periodic),
                ],
                ..controlling::OrderMaster::default()
            },
        );
        // Maintenance: fitter hours of CC-MAINT, spares consumed on their own account (movement
        // 261, consumption of maintenance spares 401500).
        for (no, a) in [
            ("401500", pl("Maintenance spares consumed")),
            ("476300", pl("Project costs (winder upgrade)")),
            ("148400", gl("Capital work in progress (projects)")),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        for (no, name, cat) in [
            ("401500", "Maintenance spares", controlling::ElementCategory::Primary),
            ("476300", "Project costs", controlling::ElementCategory::Primary),
            ("943000", "Labour", controlling::ElementCategory::ActivityAllocation),
        ] {
            cc.cost_elements.insert(s(no), controlling::CostElement { name: s(name), category: cat });
        }
        cc.cost_centers.insert(s("CC-MAINT"), controlling::CostCenterLink { profit_center: None, segment: None, lock_secondary: false });
        cc.activity_types.insert(s("FIT"), controlling::ActivityType { description: s("Fitter hour"), element: s("943000") });
        cc.activity_prices.push(controlling::ActivityPrice { cost_center: s("CC-MAINT"), activity: s("FIT"), fiscal_year: 2026, price: n(900) });
        c.movement_types.insert(
            s("GI_ORDER"),
            MovementType {
                description: s("Issue to a maintenance order"),
                kind: MovementKind::Issue,
                modifier: Some(s("VBM")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
        c.movement_types.insert(
            s("GR_ORDER"),
            MovementType {
                description: s("Return from a maintenance order"),
                kind: MovementKind::Receipt,
                modifier: Some(s("VBM")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
        c.account_determination.push(AccountRule {
            key: AutoKey::Offsetting,
            valuation_class: None,
            account: s("401500"),
            credit_account: None,
            modifier: Some(s("VBM")),
        });
        let mut mc = mt::MaintConfig {
            movements: Some(mt::MaintMovements { issue: s("GI_ORDER"), ret: s("GR_ORDER"), receipt: None }),
            ..mt::MaintConfig::default()
        };
        mc.order_types.insert(
            s("BREAKDOWN"),
            mt::OrderType {
                description: s("Breakdown maintenance"),
                kind: mt::MaintKind::Breakdown,
                settlement_profile: s("SP"),
                costing_sheet: None,
                budget_profile: None,
            },
        );
        mc.objects.insert(
            s("PUNE-PRESS"),
            mt::TechnicalObject {
                kind: mt::ObjectKind::Location,
                description: s("Press shop"),
                cost_center: Some(s("CC-PRESS")),
                plant: Some(s("P1")),
                ..mt::TechnicalObject::default()
            },
        );
        mc.objects.insert(
            s("EQ-PRESS-2"),
            mt::TechnicalObject {
                kind: mt::ObjectKind::Equipment,
                description: s("Hydraulic press 2"),
                plant: Some(s("P1")),
                ..mt::TechnicalObject::default()
            },
        );
        mc.categories.insert(s("401500"), mt::ValueCategory::Material);
        mc.categories.insert(s("943000"), mt::ValueCategory::Labour);
        c.maint = mc;
        // Project UPG (own capital project) with element UPG.1, settled to 148400.
        let wbs = |description: &str, parent: Option<&str>, settlement: Vec<controlling::Distribution>| controlling::WbsElement {
            description: s(description),
            parent: parent.map(s),
            account_assignment: true,
            billing: false,
            profit_center: None,
            budget: controlling::Budget::default(),
            settlement,
            settlement_profile: Some(s("SP")),
            costing_sheet: None,
            results_analysis: None,
        };
        cc.projects.insert(s("UPG"), wbs("Winder upgrade", None, vec![]));
        cc.projects.insert(
            s("UPG.1"),
            wbs("Drives and controls", Some("UPG"), vec![rule(controlling::Receiver::Account(s("148400")), 100, controlling::RuleKind::Periodic)]),
        );
        c.projects.projects.insert(
            s("UPG"),
            ledger_kernel::projects::Project {
                description: s("Winder upgrade"),
                availability: Some(s("AV-Y")),
                user_status_profile: None,
                teco_blocks_commitments: true,
                teco_refuses_orders: false,
                parent_first_release: true,
                settlement_rule_required: None,
                data: Default::default(),
            },
        );
        c.projects.availability.insert(
            s("AV-Y"),
            ledger_kernel::projects::AvailabilityProfile {
                tolerances: vec![ledger_kernel::projects::Tolerance {
                    group: ledger_kernel::projects::ToleranceGroup::All,
                    percent: n(100),
                    action: controlling::BudgetAction::Error,
                }],
                exempt: BTreeSet::new(),
                annual: false,
                against_release: false,
                activation: ledger_kernel::projects::Activation::FirstBudget,
            },
        );
        c.controlling = cc;
        c.partners.insert(s("V-EV"), vendor("Expo Stands India"));
        c.partners.insert(s("V-US"), Partner { account: Some(s("160600")), ..vendor("Tooling supplier, Ohio") });
        c.fx_accounts.push(FxAccountRule {
            account: s("160600"),
            currency: None,
            adjustment: Some(s("160690")),
            gain: s("331500"),
            loss: s("331200"),
        });
        // Revenue contracts: billing clearing (entered by the billing, here by journal), refund
        // liability and the right to recover returned goods; goods returned by a customer come
        // back into stock against consumption (movement 651).
        for (no, a) in [
            ("274800", gl("Billing clearing (revenue contracts)")),
            ("201200", Account::new("Contract assets", AccountKind::Gl, true)),
            ("843300", Account::new("Contract liabilities", AccountKind::Gl, true)),
            ("275210", Account::new("Refund liabilities (right of return)", AccountKind::Gl, true)),
            ("202000", Account::new("Right to recover returned goods", AccountKind::Gl, true)),
        ] {
            c.accounts.entry(s(no)).or_insert(a);
        }
        for (k, v) in [("RA", Series::new("RA", 8, false, None)), ("RC", Series::new("RC", 8, false, None))] {
            c.series.entry(s(k)).or_insert(v);
        }
        c.contracts = rv::ContractConfig {
            doc_type: s("RA"),
            record_doc_type: s("RC"),
            billing_clearing: s("274800"),
            contract_asset: s("201200"),
            contract_liability: s("843300"),
            refund_liability: Some(s("275210")),
            return_asset: Some(s("202000")),
            ..rv::ContractConfig::default()
        };
        c.movement_types.insert(
            s("GR_CUST_RETURN"),
            MovementType {
                description: s("Goods returned by a customer"),
                kind: MovementKind::Receipt,
                modifier: Some(s("CONS")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
        c.partners.insert(s("C-RT"), customer("Vidarbha Paper Board Ltd"));
    }

    fn hook(&self) -> Option<Box<dyn Localization>> {
        Some(Box::new(India))
    }

    fn month(&mut self, y: &mut Year, m: usize) {
        self.gst_sales(y, m);
        self.lease(y, m);
        self.accrual(y, m);
        self.payroll(y, m);
        self.securities(y, m);
        self.hedge(y, m);
        self.purchasing(y, m);
        self.lifo(y, m);
        self.actual_costing(y, m);
        self.property(y, m);
        self.dispute(y, m);
        self.expenses(y, m);
        self.commerce(y, m);
        self.controlling(y, m);
        self.hedged_import(y, m);
        self.revenue_returns(y, m);
        self.maintenance(y, m);
        self.project(y, m);
        self.audit(y, m);
    }
}

// ---------------------------------------------------------------- the two years

struct Both {
    plain: Year,
    year: Year,
    sh: Modules,
}

fn both() -> &'static Both {
    use std::sync::OnceLock;
    static B: OnceLock<Both> = OnceLock::new();
    B.get_or_init(|| {
        let plain = generator::run();
        let mut sh = Modules::default();
        let year = generator::run_with(&mut sh);
        Both { plain, year, sh }
    })
}

fn tb(y: &Year) -> BTreeMap<String, (Decimal, Decimal, Decimal)> {
    closing::trial_balance(&y.k.config, &y.k.state, 2026, last(11))
        .unwrap_or_else(|e| panic!("trial balance: {e:?}"))
        .into_iter()
        .map(|r| (r.account, (r.debit, r.credit, r.closing)))
        .collect()
}

#[test]
fn every_extra_request_posts_as_recomputed_and_the_audit_holds() {
    let b = both();
    assert!(
        b.plain.failures.is_empty() && b.year.failures.is_empty() && b.sh.errs.is_empty(),
        "plain year:\n{}\nthe year with the extra business:\n{}\nrecomputation:\n{}",
        b.plain.failures.join("\n"),
        b.year.failures.join("\n"),
        b.sh.errs.join("\n")
    );
    assert_eq!(b.year.refusals.len(), b.plain.refusals.len(), "the same deliberate refusals");
    assert_eq!(b.sh.refusals, 2, "the order above the trade fair budget and the cost above the project budget are refused");
    assert_eq!(b.sh.audits, 12);
    check::audit(&b.year.k.config, &b.year.k.state).unwrap_or_else(|e| panic!("{e}"));
    assert!(b.sh.errs.is_empty(), "{} differences:\n{}", b.sh.errs.len(), b.sh.errs.join("\n"));
}

/// Every account at 31 March 2027: the year with the extra business = the plain year (itself
/// recomputed in full by tests/company_year.rs) + the recomputed effect of the extra business.
#[test]
fn trial_balance_is_the_plain_year_plus_the_recomputed_extra_business() {
    let b = both();
    let (plain, year) = (tb(&b.plain), tb(&b.year));
    let accounts: BTreeSet<&String> = plain.keys().chain(year.keys()).chain(b.sh.exp.keys()).collect();
    let mut errs = Vec::new();
    for a in accounts {
        let p = plain.get(a).map_or(z(), |x| x.2);
        let g = year.get(a).map_or(z(), |x| x.2);
        let e = b.sh.exp.get(a).copied().unwrap_or_default();
        if g != p + e {
            errs.push(format!("account {a}: {g} with the extra business, {p} without, recomputed effect {e} (difference {})", g - p - e));
        }
    }
    let (d, c) = year.values().fold((z(), z()), |acc, x| (acc.0 + x.0, acc.1 + x.1));
    assert_eq!(d, c, "trial balance totals");
    assert!(errs.is_empty(), "{} differences:\n{}", errs.len(), errs.join("\n"));
}

/// Registers of the modules agree with the recomputation at the year end.
#[test]
fn module_registers_at_the_year_end() {
    let b = both();
    let (k, sh) = (&b.year.k, &b.sh);
    // Lease: liability = commencement value + interest - payments; the asset less depreciation.
    let paid: Decimal = (1..=sh.lease.months).map(lease_payment).sum();
    let liability = sh.lease.liability + sh.lease.posted_interest - paid;
    assert_eq!(-k.state.balance("347000").local, liability, "lease liability");
    assert_eq!(k.state.balance("146300").local, sh.lease.rou, "right-of-use asset");
    assert_eq!(-k.state.balance("147010").local, sh.lease.posted_depreciation, "right-of-use depreciation");
    // Accrual object: 4,20,000 accrued by 31 March.
    let reg = ao::register(&k.config, &k.state, last(11)).unwrap_or_else(|e| panic!("{e:?}"));
    let row = reg.iter().find(|r| r.id == "AUDIT-FEE").unwrap_or_else(|| panic!("no register row"));
    assert_eq!((row.total, row.accrued, row.remaining), (dec("420000"), dec("420000"), z()));
    // Treasury: the shares are sold, the hedge reserve is empty, the forward closed.
    assert!(k.state.treasury.get("EQ-1").ok().and_then(|x| x.closed).is_some(), "shares sold");
    assert!(k.state.treasury.get("H-JAN").ok().and_then(|x| x.closed).is_some(), "forward delivered");
    assert_eq!(k.state.balance("491800").local, z(), "hedge reserve");
    // Module materials in plant P1: quantity and value; the LIFO reserve.
    for (mat, (q, v)) in &sh.stock {
        let b = k.state.stock_of(mat, "P1");
        assert_eq!((b.quantity, b.local), (*q, *v), "stock of {mat}");
    }
    assert_eq!(-k.state.balance("445600").local, sh.lifo_reserve, "LIFO reserve");
    assert_eq!(k.state.balance("282000").local, n(-240_000), "tenant deposit held");
    for acc in ["273200", "274400", "270200", "272400", "186300"] {
        let plain = b.plain.k.state.balance(acc).local;
        assert_eq!(k.state.balance(acc).local, plain, "{acc}: the extra business leaves nothing open");
    }
    // Payroll: everything paid; nothing open for employees and payees.
    for p in ["E-1", "E-2", "E-3", "AUTH-TAX", "FUND-SS", "V-LS", "V-AG", "V-EV", "C-RT", "C-6", "C-7", "C-8", "C-9", "C-AG", "V-PU", "V-FR", "V-AC"]
    {
        let open: Vec<&ItemRef> = k
            .state
            .open
            .iter()
            .filter(|r| k.state.documents[&r.document].lines.iter().any(|l| l.no == r.line && l.partner.as_deref() == Some(p)))
            .collect();
        assert!(open.is_empty(), "{p} has open items {open:?}");
    }
}

/// Every document of the year went through the India pack's hook and carries its stamp.
#[test]
fn india_pack_stamps_every_document() {
    let b = both();
    let stamp = Some(PackStamp { id: s(ID), version: s(VERSION) });
    let unstamped: Vec<&String> = b.year.k.state.documents.iter().filter(|(_, d)| d.localization != stamp).map(|(n, _)| n).collect();
    assert!(unstamped.is_empty(), "{} documents without the pack's stamp: {:?}", unstamped.len(), unstamped.iter().take(10).collect::<Vec<_>>());
    assert!(b.plain.k.state.documents.values().all(|d| d.localization.is_none()), "the plain year has no pack");
}

/// Modules of the kernel and whether the year exercises them: before (tests/company_year.rs and
/// tests/e2e_company_year.rs) and now (this file).
#[test]
fn coverage_of_the_modules() {
    let b = both();
    println!("\n| Module | posted by this year | documents |");
    for m in &b.sh.used {
        println!("| {m} | yes | |");
    }
    println!("extra documents: {}, audits: {}", b.sh.docs, b.sh.audits);
    for want in [
        "India pack (GST codes, hook)",
        "Lease (lessee)",
        "Accrual objects",
        "Payroll",
        "Treasury: securities",
        "Treasury: hedges",
        "Purchasing (conditions, contracts, rebates)",
        "Pricing bases (weight, distance, scales)",
        "LIFO valuation",
        "Actual costing (period close)",
        "Property (letting, lessor)",
        "Disputes (cases on customer items)",
        "Employee expenses",
        "Freight settlement (shipment costs)",
        "Agency business",
        "Controlling (internal order, commitments, budget, settlement)",
        "Preliminary settlement",
        "FX valuation by profit centre and hedged rate",
        "Revenue contract with a right of return",
        "Maintenance order",
        "Project costing (budget, availability control, settlement)",
    ] {
        assert!(b.sh.used.contains(want), "{want} not exercised");
    }
}
