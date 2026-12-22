//! Randomized, seeded sequences over the general ledger with payables and receivables, material
//! valuation and costing. Each sequence draws requests from a small
//! deterministic generator (`ledger_kernel::sim::Rng`, a seed per run) on a company of the
//! area tests and posts them through `Harness` (tests/robust_common) with every check on:
//!
//! * determinism (the same request on the same state twice gives the same bytes), a refusal
//!   leaves the state untouched, every document balances in document, company and group
//!   currency, `check::audit` re-derives the state held;
//! * `deep_checks`: posting again on configuration, state and request read back from JSON gives
//!   the same answer; the quantity proofs (stock value = quantity x standard price, stock ledger
//!   per material and plant, GR/IR and work in process per object); a fully invoiced order line
//!   leaves nothing on GR/IR; a full settlement leaves nothing on the settled object;
//! * `restore_checks`: the reversal of every document, where allowed, mirrors it and gives back
//!   the state it was posted on;
//! * across runs: the same seed gives the same document hashes.
//!
//! Nothing may panic: requests the engine does not accept are counted as rejections. The pull
//! request run is a few short sequences; `*_nightly_only` runs many long ones and only when the
//! environment variable `TULA_NIGHTLY` is set (`TULA_NIGHTLY=1 cargo test`).

mod robust_common;

#[path = "apar_common/mod.rs"]
mod apar_common;
#[path = "controlling_common/mod.rs"]
mod controlling_common;
#[path = "materials_common/mod.rs"]
mod materials_common;

use ledger_kernel::sample::dec;
use ledger_kernel::sim::Rng;
use ledger_kernel::*;
use robust_common::{config_round_trip, s, Harness};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

// ---------------------------------------------------------------- generator

/// Day `day` of the fiscal year that starts on 1 April 2026.
fn date_of(day: u32) -> Date {
    let (mut y, mut m, mut d) = (2026, 4, day);
    loop {
        let n = Date::days_in_month(y, m);
        if d < n {
            return Date::new(y, m, d + 1);
        }
        d -= n;
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
}

/// Fiscal year and period of a date (April = period 1).
fn period_of(d: Date) -> (i32, u32) {
    let p = (d.m + 12 - 4) % 12 + 1;
    (if d.m >= 4 { d.y } else { d.y - 1 }, p)
}

fn dp(cur: &str) -> u32 {
    if cur == "JPY" {
        0
    } else {
        2
    }
}

/// Seeded random choices and a posting date that only moves forward.
struct Seq {
    rng: Rng,
    day: u32,
    last_day: u32,
}

impl Seq {
    fn new(seed: u64, last_day: u32) -> Self {
        Self { rng: Rng::new(seed), day: 0, last_day }
    }
    fn below(&mut self, n: u64) -> u64 {
        self.rng.below(n)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.rng.below(100) < pct
    }
    fn pick<T: Clone>(&mut self, xs: &[T]) -> T {
        let i = self.rng.below(xs.len() as u64) as usize;
        xs[i].clone()
    }
    /// Today's posting date: zero to two days after the last one.
    fn today(&mut self) -> Date {
        self.day = (self.day + self.rng.below(3) as u32).min(self.last_day);
        date_of(self.day)
    }
    fn month_end(&self) -> Date {
        let d = date_of(self.day);
        Date::new(d.y, d.m, Date::days_in_month(d.y, d.m))
    }
    /// A positive amount of one to `max_units` smallest units of the currency.
    fn amount(&mut self, cur: &str, max_units: u64) -> Decimal {
        Decimal::new((self.rng.below(max_units) + 1) as i64, dp(cur))
    }
    /// A quantity of 0.1 to `max_tenths` / 10.
    fn qty(&mut self, max_tenths: u64) -> Decimal {
        Decimal::new((self.rng.below(max_tenths) + 1) as i64, 1)
    }
    /// A whole quantity of 1 to `max`.
    fn whole(&mut self, max: u64) -> Decimal {
        Decimal::from(self.rng.below(max) + 1)
    }
    /// A date `min` to `min + span - 1` days before today (not before the first day).
    fn back(&mut self, min: u32, span: u64) -> Date {
        let n = min + self.rng.below(span) as u32;
        date_of(self.day.saturating_sub(n))
    }
    /// Reversal of one of the documents posted so far (sometimes of one that does not exist).
    fn reversal(&mut self, st: &State, date: Date) -> Request {
        let document = if st.order.is_empty() || self.chance(3) {
            s("NOPE")
        } else {
            let i = self.rng.below(st.order.len() as u64) as usize;
            st.order.get(i).cloned().unwrap_or_default()
        };
        Request::Reversal(Reversal { date, document, reason: s("02") })
    }
}

fn journal(doc_type: &str, date: Date, cur: &str, lines: Vec<(&str, Option<&str>, Decimal)>) -> Request {
    Request::Journal(Journal {
        doc_type: s(doc_type),
        date,
        currency: s(cur),
        text: String::new(),
        lines: lines.into_iter().map(|(a, p, x)| JournalLine { account: s(a), partner: p.map(s), amount: x, ..Default::default() }).collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Period close: posting periods of the fiscal year up to `period` are closed for every row
/// that still has them open.
fn close_through(cfg: &mut Config, fiscal_year: i32, period: u32) {
    for r in &mut cfg.periods {
        if r.fiscal_year == fiscal_year && r.from_period <= period && period < r.to_period {
            r.from_period = period + 1;
        }
    }
}

fn hashes(h: &Harness) -> Vec<(String, String)> {
    h.k.state.order.iter().filter_map(|n| h.k.state.documents.get(n)).map(|d| (d.number.clone(), d.hash.clone())).collect()
}

// ---------------------------------------------------------------- general ledger, payables, receivables

/// Payment of open items of one partner: full, partial (an open payment), residual (the rest
/// stays open) or a little off (within or beyond the tolerance).
fn payment(q: &mut Seq, st: &State, date: Date) -> Option<Request> {
    if st.open.is_empty() {
        return None;
    }
    let i = q.below(st.open.len() as u64) as usize;
    let first = st.open.iter().nth(i)?.clone();
    let doc = st.documents.get(&first.document)?;
    let line = doc.lines.iter().find(|l| l.no == first.line)?;
    if line.account != "180300" && line.account != "220900" {
        return None;
    }
    let (account, partner, cur) = (line.account.clone(), line.partner.clone(), doc.currency.clone());
    let mut items = Vec::new();
    let mut sum = Decimal::ZERO;
    for it in &st.open {
        let Some(d) = st.documents.get(&it.document) else { continue };
        let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
        if l.account == account && l.partner == partner && d.currency == cur {
            items.push(it.clone());
            sum += l.doc;
            if items.len() >= 3 {
                break;
            }
        }
    }
    let (mode, pct) = match q.below(10) {
        0..=4 => (ClearingMode::Full, 100),
        5 => (ClearingMode::Full, 99),
        6 | 7 => (ClearingMode::Partial, 20 + q.below(70)),
        _ => (ClearingMode::Residual, 30 + q.below(65)),
    };
    let pay = (sum.abs() * Decimal::from(pct) / Decimal::ONE_HUNDRED).round_dp(dp(&cur));
    let items = if mode == ClearingMode::Partial { vec![items.first()?.clone()] } else { items };
    Some(Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: cur,
        account,
        partner,
        items,
        bank: if pay.is_zero() { None } else { Some((s("111400"), pay)) },
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    }))
}

/// Customer and vendor invoices in four currencies, journals, payments (full, partial,
/// residual), foreign currency valuation at month end, reversals and period close.
fn ledger_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    let mut h = Harness::new("seq-ledger", apar_common::cfg());
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    let mut q = Seq::new(seed, 364);
    let curs = ["INR", "INR", "USD", "EUR", "JPY"];
    for _ in 0..steps {
        let date = q.today();
        let req = match q.below(100) {
            0..=19 => {
                let cur = q.pick(&curs);
                let a = q.amount(cur, 50_000_000);
                let c = q.pick(&["C-1", "C-4"]);
                journal("SI", date, cur, vec![("180300", Some(c), a), ("860500", None, -a)])
            }
            20..=37 => {
                let cur = q.pick(&curs);
                let a = q.amount(cur, 50_000_000);
                let v = q.pick(&["V-1", "V-3"]);
                journal("PI", date, cur, vec![("220900", Some(v), -a), ("600500", None, a)])
            }
            38..=45 => {
                let cur = q.pick(&curs);
                let (a, b) = (q.amount(cur, 1_000_000), q.amount(cur, 1_000_000));
                let off = if q.chance(5) { Decimal::new(1, dp(cur)) } else { Decimal::ZERO };
                journal("JE", date, cur, vec![("600500", None, a), ("860500", None, b), ("111400", None, -(a + b) + off)])
            }
            46..=69 => match payment(&mut q, &h.k.state, date) {
                Some(r) => r,
                None => continue,
            },
            70..=76 => Request::FxValuation(FxValuation {
                method: s("INDAS"),
                key_date: q.month_end(),
                posting_date: None,
                reversal_date: None,
                account: q.pick(&[s("180300"), s("220900"), s("111400")]),
                currency: q.pick(&[s("USD"), s("EUR"), s("JPY")]),
            }),
            77..=89 => q.reversal(&h.k.state, date),
            90..=92 => {
                // Period close: everything before this month is closed from now on.
                let (fy, p) = period_of(date);
                if p > 1 {
                    close_through(&mut h.k.config, fy, p - 1);
                    config_round_trip(&h.k.config);
                }
                continue;
            }
            93..=95 => {
                // A date in a closed (or open) earlier period.
                let back = date_of(q.below(u64::from(q.day) + 1) as u32);
                let a = q.amount("INR", 100_000);
                journal("JE", back, "INR", vec![("600500", None, a), ("111400", None, -a)])
            }
            _ => {
                // Refused: unknown partner, customer line without partner, zero amounts.
                let a = q.amount("INR", 100_000);
                match q.below(3) {
                    0 => journal("SI", date, "INR", vec![("180300", Some("NOPE"), a), ("860500", None, -a)]),
                    1 => journal("SI", date, "INR", vec![("180300", None, a), ("860500", None, -a)]),
                    _ => journal("JE", date, "INR", vec![("600500", None, Decimal::ZERO), ("111400", None, Decimal::ZERO)]),
                }
            }
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- material valuation

#[derive(Clone)]
struct PoLine {
    po: String,
    item: u32,
    cur: String,
    price: Decimal,
    qty: Decimal,
}

impl PoLine {
    fn key(&self) -> String {
        ledger_kernel::logistics::line_key(&self.po, self.item)
    }
}

fn movement(mt: &str, date: Date, material: &str, plant: &str, quantity: Decimal) -> GoodsMovement {
    GoodsMovement {
        movement_type: s(mt),
        date,
        material: s(material),
        plant: s(plant),
        quantity,
        value: None,
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }
}

/// Purchase orders (moving and standard price materials, in company and foreign currency,
/// receipt-based or not), receipts, returns, invoices with price differences, credit memos,
/// final invoices, issues, scrapping, initial entries, plant and storage-location transfers,
/// price changes, value changes, negative stock (plant P2), reversals, and the legacy
/// requests of the simulator.
fn materials_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    materials_seq_with(seed, steps, deep, false, false)
}

/// The same sequence with M-100 valued FIFO and M-200 LIFO by cost layers (`materials_ext::layers`;
/// M-400 stays at standard price). Negative stock in P2 is refused for the layered materials.
fn cost_flow_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    materials_seq_with(seed, steps, deep, true, false)
}

/// The same sequence with M-100 valued FIFO and M-200 at the periodic weighted average
/// (`materials_ext::wavg`), with period settlements (end of the month or of the month before) among the
/// steps: settled periods refuse movements and reversals dated in them.
fn periodic_average_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    materials_seq_with(seed, steps, deep, true, true)
}

fn materials_seq_with(seed: u64, steps: usize, deep: bool, layered: bool, average: bool) -> Harness {
    use ledger_kernel::materials_ext::layers::{CostFlow, CostFlowSettings};
    use ledger_kernel::materials_ext::wavg::AverageRun;
    use ledger_kernel::materials_ext::MaterialsRequest;
    use ledger_kernel::po_invoice::InvoiceKind;
    use ledger_kernel::po_receipt::ReceiptAction;
    use materials_common::{gr, il, il_with, invoice, iv_req, ol, order, po_req, rl, rl_with, sm_with, with_line};
    let mut cfg = materials_common::cfg();
    cfg.inventory.negative_stock.push(ledger_kernel::inventory_state::NegativeStock { plant: s("P2"), material: None });
    if layered {
        cfg.materials_options.cost_flow = Some(CostFlowSettings {
            materials: [(s("M-100"), CostFlow::Fifo), (s("M-200"), if average { CostFlow::PeriodicAverage } else { CostFlow::Lifo })]
                .into_iter()
                .collect(),
            ..CostFlowSettings::default()
        });
    }
    let name = match (layered, average) {
        (_, true) => "seq-periodic-average",
        (true, false) => "seq-cost-flow",
        _ => "seq-materials",
    };
    let mut h = Harness::new(name, cfg);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    // Standard-price stock valued movement by movement drifts from quantity x standard by
    // rounding; a reversal brings what stays back to quantity x standard (a cent to price
    // differences), by design.
    h.restore_rounding = true;
    // Stock movements are open up to December.
    let mut q = Seq::new(seed, 270);
    let materials = ["M-100", "M-200", "M-400"];
    let plants = ["P1", "P1", "P2"];
    let mut lines: Vec<PoLine> = Vec::new();
    let mut orders = 0;
    let mut next_settlement = end_of_month(date_of(0));
    for (m, qty, value) in [("M-100", "100", "100000"), ("M-200", "50", "25000"), ("M-400", "40", "400")] {
        let mut g = movement("GR_INITIAL", date_of(0), m, "P1", dec(qty));
        g.value = Some(dec(value));
        let _ = h.step(&Request::GoodsMovement(g));
    }
    for _ in 0..steps {
        let date = q.today();
        let req = match q.below(100) {
            0..=7 => {
                orders += 1;
                let po = format!("PR-{orders:03}");
                let cur = if q.chance(25) { "USD" } else { "INR" };
                let mut new = Vec::new();
                let mut ols = Vec::new();
                for i in 0..1 + q.below(2) as u32 {
                    let item = (i + 1) * 10;
                    let (mat, plant, qty, price, gr_based) = (q.pick(&materials), q.pick(&plants), q.whole(50), q.amount(cur, 200_000), q.chance(20));
                    ols.push(with_line(ol(item, mat, &qty.to_string(), &price.to_string()), |l| {
                        l.plant = s(plant);
                        l.gr_based = gr_based;
                    }));
                    new.push(PoLine { po: po.clone(), item, cur: s(cur), price, qty });
                }
                if h.step(&po_req(order(&po, "V-1", cur, date, ols))).is_ok() {
                    lines.extend(new);
                }
                continue;
            }
            8..=27 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let qty = if q.chance(10) { q.whole(l.qty.to_string().parse::<u64>().unwrap_or(1) * 2) } else { q.whole(25).min(l.qty) };
                gr(date, vec![rl(&l.po, l.item, &qty.to_string())])
            }
            28..=33 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let received = h.k.state.logistics.line(&l.key()).received;
                let qty = if received > Decimal::ZERO && q.chance(80) {
                    (received * Decimal::from(1 + q.below(10)) / Decimal::TEN).round_dp(0).max(Decimal::ONE)
                } else {
                    Decimal::ONE
                };
                gr(date, vec![rl_with(rl(&l.po, l.item, &qty.to_string()), |x| x.action = ReceiptAction::Return)])
            }
            34..=52 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let st = h.k.state.logistics.line(&l.key());
                let open = st.received - st.invoiced;
                let credit = q.chance(10) && st.invoiced > Decimal::ZERO;
                let qty = if credit {
                    st.invoiced.min(q.whole(10))
                } else if open > Decimal::ZERO && q.chance(85) {
                    if q.chance(60) {
                        open
                    } else {
                        (open / Decimal::TWO).round_dp(0).max(Decimal::ONE)
                    }
                } else {
                    q.whole(5)
                };
                // Mostly within a few percent of the order price, sometimes far off.
                let pct = if q.chance(15) { 50 + q.below(100) } else { 95 + q.below(11) };
                let amount = (qty * l.price * Decimal::from(pct) / Decimal::ONE_HUNDRED).round_dp(dp(&l.cur)).max(Decimal::new(1, dp(&l.cur)));
                let fin = q.chance(10);
                let mut inv =
                    invoice(date, "V-1", &l.cur, vec![il_with(il(&l.po, l.item, &qty.to_string(), &amount.to_string()), |x| x.final_invoice = fin)]);
                if credit {
                    inv.kind = InvoiceKind::CreditMemo;
                }
                iv_req(inv)
            }
            53..=62 => {
                let mt = q.pick(&["GI_CC", "GI_SCRAP", "GR_INITIAL", "TR_PLANT"]);
                let (mat, plant) = (q.pick(&materials), q.pick(&plants));
                let mut g = movement(mt, date, mat, plant, q.qty(200));
                match mt {
                    "GI_CC" | "GI_SCRAP" => {
                        g.cost_center = Some(s("CC-100"));
                        g.reason = Some(s("damaged"));
                    }
                    "GR_INITIAL" => g.value = if q.chance(70) { Some(q.amount("INR", 5_000_000)) } else { None },
                    _ => g.to_plant = Some(s(if plant == "P1" { "P2" } else { "P1" })),
                }
                Request::GoodsMovement(g)
            }
            63..=67 => Request::GoodsIssue(GoodsIssue {
                date,
                material: q.pick(&materials).to_string(),
                plant: q.pick(&plants).to_string(),
                quantity: q.qty(300),
                cost_center: s("CC-100"),
            }),
            68..=72 => Request::PriceChange(PriceChange {
                date,
                material: q.pick(&materials).to_string(),
                plant: q.pick(&plants).to_string(),
                price: q.amount("INR", 300_000),
            }),
            73..=75 => {
                let a = q.amount("INR", 2_000_000);
                Request::MaterialValue(MaterialValue {
                    date,
                    material: q.pick(&materials).to_string(),
                    plant: q.pick(&plants).to_string(),
                    quantity: q.qty(100),
                    amount: if q.chance(40) { -a } else { a },
                    offset_account: s("672400"),
                })
            }
            76..=79 => {
                let (mat, qty) = (q.pick(&materials), q.qty(50).to_string());
                if q.chance(50) {
                    sm_with("TR_LOCATION", date, mat, &qty, |m| m.to_storage_location = Some(s("0002")))
                } else {
                    sm_with("GI_SCRAP", date, mat, &qty, |m| m.cost_center = Some(s("CC-100")))
                }
            }
            80..=84 if average => {
                // Mostly the next period not settled yet (a first settlement needs the earlier
                // periods with issues settled, MAT-202), sometimes the end of this month or of
                // the month before (refused while an earlier period is open).
                let at = match q.below(5) {
                    0 => end_of_month(date),
                    1 => end_of_previous_month(date),
                    _ => next_settlement.min(end_of_month(date)),
                };
                let req = Request::Materials(Box::new(MaterialsRequest::PeriodicAverage(AverageRun { date: at, materials: vec![], plants: vec![] })));
                let done = matches!(h.step(&req), Ok(_) | Err(Rejection::NothingToChange));
                if done && at == next_settlement {
                    next_settlement = end_of_month(at.add_days(1));
                }
                continue;
            }
            80..=91 => q.reversal(&h.k.state, date),
            _ => ledger_kernel::sim::random_request(&mut q.rng, &h.k.state),
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- specific identification

/// Specific identification (`materials_ext::layers`, decision 67): M-200 by lot, M-100 by serial number,
/// both batch-valued (every lot or serial number a valuation record `<plant>#<name>`; M-400
/// stays at standard price). Purchase orders into lots and serial numbers, receipts, returns
/// to the vendor, invoices with differences and credit memos, initial entries, issues,
/// scrapping, transfers between lots and serial numbers, value changes, price changes and
/// movements without a lot (refused), a serial number above one unit (refused), reversals, and
/// the legacy requests of the simulator.
fn specific_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    use ledger_kernel::inventory_state::SplitValuation;
    use ledger_kernel::logistics::{LogisticsRequest, StockType};
    use ledger_kernel::materials_ext::layers::{CostFlow, CostFlowSettings};
    use ledger_kernel::po_invoice::InvoiceKind;
    use ledger_kernel::po_receipt::ReceiptAction;
    use ledger_kernel::stock_transfer::MaterialTransfer;
    use materials_common::{gr, il, invoice, iv_req, ol, order, po_req, rl, rl_with, with_line};
    let mut cfg = materials_common::cfg();
    cfg.materials_options.cost_flow = Some(CostFlowSettings {
        materials: [(s("M-100"), CostFlow::SpecificSerial), (s("M-200"), CostFlow::SpecificLot)].into_iter().collect(),
        ..CostFlowSettings::default()
    });
    for m in ["M-100", "M-200"] {
        cfg.inventory.split.insert(s(m), SplitValuation { types: Default::default(), batch: true });
    }
    let mut h = Harness::new("seq-specific", cfg);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    let mut q = Seq::new(seed, 270);
    let lots = ["P1#L1", "P1#L2", "P1#L3", "P2#L1", "P2#L4"];
    let serials = ["P1#S1", "P1#S2", "P1#S3", "P1#S4", "P1#S5", "P2#S6", "P2#S7", "P2#S8"];
    for (mat, key, qty, value) in [("M-200", "P1#L1", "20", "10000"), ("M-200", "P1#L2", "10", "7000"), ("M-100", "P1#S1", "1", "50000")] {
        let mut g = movement("GR_INITIAL", date_of(0), mat, key, dec(qty));
        g.value = Some(dec(value));
        let _ = h.step(&Request::GoodsMovement(g));
    }
    let mut lines: Vec<PoLine> = Vec::new();
    let mut orders = 0;
    for _ in 0..steps {
        let date = q.today();
        let serial = q.chance(40);
        let (mat, key) = if serial { ("M-100", q.pick(&serials)) } else { ("M-200", q.pick(&lots)) };
        // A serial number moves one unit (now and then two: refused); a lot any quantity.
        let qty = |q: &mut Seq, tenths: u64| {
            if serial {
                if q.chance(5) {
                    Decimal::TWO
                } else {
                    Decimal::ONE
                }
            } else {
                q.qty(tenths)
            }
        };
        let req = match q.below(100) {
            0..=9 => {
                orders += 1;
                let po = format!("PS-{orders:03}");
                let cur = if q.chance(25) { "USD" } else { "INR" };
                let n = if serial { Decimal::ONE } else { q.whole(40) };
                let price = q.amount(cur, 200_000);
                let line = with_line(ol(10, mat, &n.to_string(), &price.to_string()), |l| l.plant = s(key));
                if h.step(&po_req(order(&po, "V-1", cur, date, vec![line]))).is_ok() {
                    lines.push(PoLine { po, item: 10, cur: s(cur), price, qty: n });
                }
                continue;
            }
            10..=27 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let n = if l.qty == Decimal::ONE || q.chance(10) { l.qty } else { q.whole(25).min(l.qty) };
                gr(date, vec![rl(&l.po, l.item, &n.to_string())])
            }
            28..=32 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let received = h.k.state.logistics.line(&l.key()).received;
                let n = if received > Decimal::ONE && q.chance(60) { (received / Decimal::TWO).round_dp(0).max(Decimal::ONE) } else { Decimal::ONE };
                gr(date, vec![rl_with(rl(&l.po, l.item, &n.to_string()), |x| x.action = ReceiptAction::Return)])
            }
            33..=47 if !lines.is_empty() => {
                let l = q.pick(&lines);
                let st = h.k.state.logistics.line(&l.key());
                let credit = q.chance(10) && st.invoiced > Decimal::ZERO;
                let open = st.received - st.invoiced;
                let n = if credit {
                    st.invoiced.min(q.whole(5))
                } else if open > Decimal::ZERO && q.chance(85) {
                    open
                } else {
                    q.whole(3)
                };
                let pct = if q.chance(15) { 50 + q.below(100) } else { 95 + q.below(11) };
                let amount = (n * l.price * Decimal::from(pct) / Decimal::ONE_HUNDRED).round_dp(dp(&l.cur)).max(Decimal::new(1, dp(&l.cur)));
                let mut inv = invoice(date, "V-1", &l.cur, vec![il(&l.po, l.item, &n.to_string(), &amount.to_string())]);
                if credit {
                    inv.kind = InvoiceKind::CreditMemo;
                }
                iv_req(inv)
            }
            48..=59 => {
                let mut g = movement("GR_INITIAL", date, mat, key, qty(&mut q, 300));
                g.value = if q.chance(70) { Some(q.amount("INR", 5_000_000)) } else { None };
                Request::GoodsMovement(g)
            }
            60..=74 => {
                let mt = q.pick(&["GI_CC", "GI_SCRAP"]);
                let mut g = movement(mt, date, mat, key, qty(&mut q, 150));
                g.cost_center = Some(s("CC-100"));
                g.reason = Some(s("damaged"));
                Request::GoodsMovement(g)
            }
            75..=79 => {
                let plant = key.split('#').next().unwrap_or("P1");
                let others: Vec<&str> =
                    (if serial { &serials[..] } else { &lots[..] }).iter().copied().filter(|k| *k != key && k.starts_with(plant)).collect();
                let to = if others.is_empty() { key } else { q.pick(&others) };
                Request::Logistics(LogisticsRequest::MaterialTransfer(Box::new(MaterialTransfer {
                    date,
                    material: s(mat),
                    plant: s(key),
                    quantity: qty(&mut q, 100),
                    to_material: None,
                    to_plant: Some(s(to)),
                    storage_location: None,
                    stock_type: StockType::Unrestricted,
                })))
            }
            80..=81 => {
                let mut g = movement("GI_CC", date, mat, "P1", Decimal::ONE);
                g.cost_center = Some(s("CC-100"));
                Request::GoodsMovement(g)
            }
            82..=84 => {
                let a = q.amount("INR", 500_000);
                Request::MaterialValue(MaterialValue {
                    date,
                    material: s(mat),
                    plant: s(key),
                    quantity: qty(&mut q, 50),
                    amount: if q.chance(40) { -a } else { a },
                    offset_account: s("672400"),
                })
            }
            85 => Request::PriceChange(PriceChange { date, material: s(mat), plant: s(key), price: q.amount("INR", 300_000) }),
            86..=96 => q.reversal(&h.k.state, date),
            _ => ledger_kernel::sim::random_request(&mut q.rng, &h.k.state),
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- costing

#[derive(Clone, Copy)]
enum Target {
    Cc(&'static str),
    Order(&'static str),
    Wbs(&'static str),
}

/// Cost-centre postings, repostings, activity allocation, assessment, activity price
/// revaluation, internal orders and project elements with settlement, production orders (create,
/// release, issue, return, confirmation with scrap and backflush, overhead, work in process,
/// receipt, variance settlement, completion), project settlement and reversals.
fn costing_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    use controlling_common::{ctrl_req, journal as controlling_journal, l, settle, status, PLANT};
    use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
    use ledger_kernel::controlling::{
        alloc, AllocKind, AllocReceiver, Allocate, Backflush, Confirmation, ConfirmedActivity, ControllingRequest, CostEstimate, Cycle,
        EstimateAction, Obj, OrderReceipt, OverheadRun, Segment, StatusAction, Tracing, WipRun,
    };
    let mut c = controlling_common::cfg();
    c.controlling.cycles.insert(
        s("ASSESS"),
        Cycle {
            kind: AllocKind::Assessment,
            segments: vec![Segment {
                name: s("Overheads"),
                senders: vec![s("CC-OH")],
                elements: Default::default(),
                percent: dec("100"),
                assessment_element: Some(s("942000")),
                receivers: ["CC-100", "CC-300"].iter().map(|r| AllocReceiver { object: Obj::cc(r) }).collect(),
                tracing: Tracing::Portions(vec![dec("2"), dec("1")]),
            }],
        },
    );
    let mut h = Harness::new("seq-costing", c);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    let mut q = Seq::new(seed, 270);
    let start = date_of(0);
    for o in [Obj::order("IO-1"), Obj::order("IO-4"), Obj::order("IO-5"), Obj::wbs("P-1")] {
        let _ = h.step(&status(o, start, StatusAction::Release));
    }
    let mut opening = movement("GR_INITIAL", start, "M-100", PLANT, dec("100"));
    opening.value = Some(dec("240000"));
    let _ = h.step(&Request::GoodsMovement(opening));
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        let _ = h.step(&ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: start, action })));
    }
    let targets = [
        Target::Cc("CC-100"),
        Target::Cc("CC-200"),
        Target::Cc("CC-300"),
        Target::Cc("CC-OH"),
        Target::Cc("CC-PROD"),
        Target::Order("IO-1"),
        Target::Order("IO-4"),
        Target::Order("IO-5"),
        Target::Wbs("P-1.1"),
        Target::Wbs("P-1.2"),
    ];
    let ccs = ["CC-100", "CC-200", "CC-300", "CC-OH"];
    let mut prods: Vec<String> = Vec::new();
    for _ in 0..steps {
        let date = q.today();
        let prod = if prods.is_empty() { s("PRD-NONE") } else { q.pick(&prods) };
        let req = match q.below(100) {
            0..=17 => {
                let mut a = q.amount("INR", 5_000_000);
                if q.chance(5) {
                    a = -a;
                }
                let (x, n) = (a.to_string(), (-a).to_string());
                let line = match q.pick(&targets) {
                    Target::Cc(cc) => l("600500", &x).cc(cc),
                    Target::Order(o) => l("600500", &x).order(o),
                    Target::Wbs(w) => l("600500", &x).wbs(w),
                };
                controlling_journal(date, vec![line, l("111400", &n)])
            }
            18..=22 => ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
                date,
                from: Obj::cc(q.pick(&ccs)),
                to: Obj::cc(q.pick(&ccs)),
                element: s("600500"),
                amount: q.amount("INR", 500_000),
            })),
            23..=27 => {
                let receiver = match q.below(4) {
                    0 => Obj::cc(q.pick(&ccs)),
                    1 => Obj::order(q.pick(&["IO-1", "IO-4"])),
                    _ => Obj::order(&prod),
                };
                ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
                    date,
                    cost_center: s("CC-PROD"),
                    activity: s("LAB"),
                    receiver,
                    quantity: q.qty(80),
                }))
            }
            28..=30 => ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s("ASSESS"), date: q.month_end() })),
            31 | 32 => ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
                cost_center: s("CC-PROD"),
                activity: s("LAB"),
                date: q.month_end(),
            })),
            33..=38 => {
                let sender = match q.below(5) {
                    0 => Obj::order("IO-1"),
                    1 => Obj::order("IO-4"),
                    2 => Obj::order("IO-5"),
                    3 => Obj::wbs("P-1.1"),
                    _ => Obj::wbs("P-1.2"),
                };
                let full = q.chance(50);
                settle(sender, date, full)
            }
            39..=43 => {
                let order = format!("PRD-{:03}", prods.len() + 1);
                let create = ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
                    order: order.clone(),
                    material: s("FG-5"),
                    plant: s(PLANT),
                    quantity: q.whole(3),
                    date,
                    costing_sheet: Some(s("CS1")),
                    profit_center: None,
                    plan: vec![],
                    plan_overhead: Decimal::ZERO,
                })));
                if h.step(&create).is_ok() {
                    prods.push(order.clone());
                    if q.chance(90) {
                        let _ = h.step(&status(Obj::order(&order), date, StatusAction::Release));
                    }
                }
                continue;
            }
            44..=52 => ctrl_req(ControllingRequest::Issue(ComponentMovement {
                order: prod,
                date,
                material: s("M-100"),
                plant: s(PLANT),
                quantity: q.whole(6),
            })),
            53..=55 => ctrl_req(ControllingRequest::Return(ComponentMovement {
                order: prod,
                date,
                material: s("M-100"),
                plant: s(PLANT),
                quantity: Decimal::ONE,
            })),
            56..=63 => {
                let backflush = if q.chance(20) { vec![Backflush { material: s("M-100"), plant: s(PLANT), quantity: q.whole(4) }] } else { vec![] };
                ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
                    order: prod,
                    date,
                    activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: q.qty(60) }],
                    yield_quantity: Decimal::from(q.below(3)),
                    scrap: if q.chance(10) { Decimal::ONE } else { Decimal::ZERO },
                    final_confirmation: q.chance(10),
                    backflush,
                })))
            }
            64 | 65 => {
                let object = if q.chance(50) { Obj::order(&prod) } else { Obj::order("IO-4") };
                ctrl_req(ControllingRequest::Overhead(OverheadRun { object, date }))
            }
            66 | 67 => ctrl_req(ControllingRequest::Wip(WipRun { order: prod, date })),
            68..=74 => ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: prod, date, quantity: q.whole(2) })),
            75..=80 => settle(Obj::order(&prod), date, true),
            81..=83 => {
                let action = q.pick(&[StatusAction::TechnicallyComplete, StatusAction::Close, StatusAction::Lock, StatusAction::Unlock]);
                let object = if q.chance(70) { Obj::order(&prod) } else { Obj::order("IO-5") };
                status(object, date, action)
            }
            84..=93 => q.reversal(&h.k.state, date),
            94..=96 => {
                let mut g = movement("GR_INITIAL", date, "M-100", PLANT, q.whole(20));
                g.value = Some(q.amount("INR", 6_000_000));
                Request::GoodsMovement(g)
            }
            _ => Request::Projects(ledger_kernel::projects::ProjectsRequest::Settle(ledger_kernel::projects::ProjectSettlement {
                project: s("P-1"),
                date,
                full: q.chance(50),
            })),
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- LIFO and the previous material period

/// Last day of the month of `d`.
fn end_of_month(d: Date) -> Date {
    Date::new(d.y, d.m, Date::days_in_month(d.y, d.m))
}

/// Last day of the month before the month of `d`.
fn end_of_previous_month(d: Date) -> Date {
    Date::new(d.y, d.m, 1).add_days(-1)
}

/// Material period close: the material period moves on, one period at a time, to the period of
/// `date` (back-posting into the period before stays allowed).
fn open_material_period(cfg: &mut Config, date: Date) {
    let target = period_of(date);
    for _ in 0..24 {
        let Some(mp) = &cfg.material_period else { return };
        let current = (mp.fiscal_year, mp.period);
        if current >= target {
            return;
        }
        let next = if current.1 >= 12 { (current.0 + 1, 1) } else { (current.0, current.1 + 1) };
        if ledger_kernel::periods::advance_material_period(cfg, next).is_err() {
            return;
        }
    }
}

/// Moving-price (M-100, M-200) and standard-price (M-400) materials with the material period
/// moving on month by month and back-posting allowed: entries, issues and transfers dated today
/// or back in the previous period (valued at its price, MAT-106) or earlier (refused), price
/// changes dated today or in the previous period with their carry-forward (MAT-083), value
/// changes, LIFO valuation of a pool of M-100 and M-200 at month ends (MAT-094), reversals and
/// the legacy requests of the simulator.
fn materials_ext_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    use ledger_kernel::materials_ext::lifo::{LifoPool, LifoRun, LifoSettings};
    use ledger_kernel::materials_ext::prevper::CarryForward;
    use ledger_kernel::materials_ext::MaterialsRequest;
    let mut c = materials_common::cfg();
    c.accounts.insert(s("445600"), Account::new("LIFO reserve", AccountKind::Gl, false));
    let mut x = Account::new("LIFO reserve change", AccountKind::Gl, false);
    x.pl_type = Some(s("X"));
    c.accounts.insert(s("519000"), x);
    let pool = LifoPool { materials: vec![s("M-100"), s("M-200")], plants: vec![], start: Date::new(2026, 4, 30) };
    c.materials_options.lifo = Some(LifoSettings {
        pools: [(s("POOL"), pool)].into_iter().collect(),
        reserve_account: s("445600"),
        expense_account: s("519000"),
        per_period: true,
    });
    c.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 1, back_posting: true, back_posting_off_after_change: false });
    let mut h = Harness::new("seq-materials_ext", c);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    h.restore_rounding = true;
    let mut q = Seq::new(seed, 270);
    let materials = ["M-100", "M-200", "M-400"];
    let plants = ["P1", "P1", "P2"];
    for (m, qty, value) in [("M-100", "100", "100000"), ("M-200", "50", "25000"), ("M-400", "40", "400")] {
        let mut g = movement("GR_INITIAL", date_of(0), m, "P1", dec(qty));
        g.value = Some(dec(value));
        let _ = h.step(&Request::GoodsMovement(g));
    }
    // Price changes dated in the previous period whose carry-forward may be due.
    let mut pending: Vec<(String, String)> = Vec::new();
    let mat = |r: MaterialsRequest| Request::Materials(Box::new(r));
    for _ in 0..steps {
        let date = q.today();
        open_material_period(&mut h.k.config, date);
        // Today, mostly; sometimes up to about six weeks back (previous period or closed).
        let when = if q.chance(30) { q.back(1, 45) } else { date };
        let req = match q.below(100) {
            0..=13 => {
                let mut g = movement("GR_INITIAL", when, q.pick(&materials), q.pick(&plants), q.whole(40));
                g.value = if q.chance(70) { Some(q.amount("INR", 5_000_000)) } else { None };
                Request::GoodsMovement(g)
            }
            14..=31 => {
                let mut g = movement("GI_CC", when, q.pick(&materials), q.pick(&plants), q.qty(200));
                g.cost_center = Some(s("CC-100"));
                Request::GoodsMovement(g)
            }
            32..=36 => {
                let plant = q.pick(&plants);
                let mut g = movement("TR_PLANT", when, q.pick(&materials), plant, q.qty(100));
                g.to_plant = Some(s(if plant == "P1" { "P2" } else { "P1" }));
                Request::GoodsMovement(g)
            }
            37..=46 => Request::PriceChange(PriceChange {
                date: if q.chance(50) { q.back(1, 35) } else { date },
                material: q.pick(&materials).to_string(),
                plant: q.pick(&plants).to_string(),
                price: q.amount("INR", 300_000),
            }),
            47..=54 => {
                let (material, plant) = if !pending.is_empty() && q.chance(80) {
                    q.pick(&pending)
                } else {
                    (q.pick(&materials).to_string(), q.pick(&plants).to_string())
                };
                mat(MaterialsRequest::CarryForward(CarryForward { date: if q.chance(90) { date } else { when }, material, plant }))
            }
            55..=64 => {
                let at = match q.below(4) {
                    0 => end_of_month(date),
                    1 | 2 => end_of_previous_month(date),
                    _ => when,
                };
                mat(MaterialsRequest::Lifo(LifoRun { date: at, pool: s(if q.chance(95) { "POOL" } else { "NOPE" }) }))
            }
            65..=69 => {
                let a = q.amount("INR", 2_000_000);
                Request::MaterialValue(MaterialValue {
                    date: when,
                    material: q.pick(&materials).to_string(),
                    plant: q.pick(&plants).to_string(),
                    quantity: q.qty(100),
                    amount: if q.chance(40) { -a } else { a },
                    offset_account: s("672400"),
                })
            }
            70..=89 => q.reversal(&h.k.state, date),
            _ => ledger_kernel::sim::random_request(&mut q.rng, &h.k.state),
        };
        if let Ok(doc) = h.step(&req) {
            if let Some(p) = doc.materials.as_deref().and_then(|m| m.carry_forward.as_ref()) {
                pending.push((p.material.clone(), p.plant.clone()));
            }
        }
    }
    h
}

// ---------------------------------------------------------------- actual costing

/// Actual costing of the standard-price material M-400 in plants P1 and P2 (and of moving-price
/// M-100, which it leaves alone): receipts in company and foreign currency above and below
/// standard, issues, transfers both ways between the plants (cyclic structures), entries, value
/// and price changes, movements dated back into periods already settled, settlement of the
/// current or an earlier month single- and multi-level, reversals. The settings change with the
/// seed: closing stock revalued or kept at standard, differences not distributed carried or
/// sent to consumption, cycles iterated to the end or cut after two passes.
fn actual_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    use ledger_kernel::materials_ext::actual::{ActualCosting, ActualRun, CycleSettings, Level};
    use ledger_kernel::materials_ext::MaterialsRequest;
    let mut c = materials_common::cfg();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
    }
    let mut ac = ActualCosting { offset_account: s("335700"), consumption_account: s("511800"), ..ActualCosting::default() };
    match seed % 4 {
        1 => {
            ac.keep_closing_stock_at_standard = true;
            ac.not_distributed_to_consumption = true;
        }
        2 => ac.cycles = Some(CycleSettings { threshold: None, max_iterations: Some(2) }),
        3 => ac.not_distributed_to_consumption = true,
        _ => {}
    }
    c.materials_options.actual_costing = Some(ac);
    let mut h = Harness::new("seq-actual", c);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    h.restore_rounding = true;
    let mut q = Seq::new(seed, 270);
    let plants = ["P1", "P2"];
    for p in plants {
        let mut g = movement("GR_INITIAL", date_of(0), "M-400", p, dec("50"));
        g.value = Some(dec("600"));
        let _ = h.step(&Request::GoodsMovement(g));
    }
    let mut orders = 0;
    for _ in 0..steps {
        let date = q.today();
        let when = if q.chance(15) { q.back(0, 60) } else { date };
        let material = if q.chance(85) { "M-400" } else { "M-100" };
        let req = match q.below(100) {
            0..=17 => {
                orders += 1;
                let usd = q.chance(25);
                Request::GoodsReceipt(GoodsReceipt {
                    date: when,
                    po: format!("PO-AC{orders:03}"),
                    material: s(material),
                    plant: q.pick(&plants).to_string(),
                    quantity: q.whole(60),
                    // 8.00 to 13.99 INR, or 0.09 to 0.16 USD, against a standard of 10 INR.
                    unit_price: if usd { Decimal::new(9 + q.below(8) as i64, 2) } else { Decimal::new(800 + q.below(600) as i64, 2) },
                    currency: s(if usd { "USD" } else { "INR" }),
                })
            }
            18..=33 => {
                let mut g = movement("GI_CC", when, material, q.pick(&plants), q.whole(30));
                g.cost_center = Some(s("CC-200"));
                Request::GoodsMovement(g)
            }
            34..=45 => {
                let plant = q.pick(&plants);
                let mut g = movement("TR_PLANT", when, material, plant, q.whole(25));
                g.to_plant = Some(s(if plant == "P1" { "P2" } else { "P1" }));
                Request::GoodsMovement(g)
            }
            46..=50 => {
                let mut g = movement("GR_INITIAL", when, material, q.pick(&plants), q.whole(20));
                g.value = if q.chance(70) { Some(q.amount("INR", 30_000)) } else { None };
                Request::GoodsMovement(g)
            }
            51..=55 => {
                let a = q.amount("INR", 10_000);
                Request::MaterialValue(MaterialValue {
                    date: when,
                    material: s(material),
                    plant: q.pick(&plants).to_string(),
                    quantity: q.whole(10),
                    amount: if q.chance(40) { -a } else { a },
                    offset_account: s("600500"),
                })
            }
            56..=58 => Request::PriceChange(PriceChange {
                date,
                material: s("M-400"),
                plant: q.pick(&plants).to_string(),
                price: Decimal::new(800 + q.below(500) as i64, 2),
            }),
            59..=74 => {
                let at = match q.below(5) {
                    0..=2 => end_of_month(date),
                    3 => end_of_previous_month(date),
                    _ => when,
                };
                let level = if q.chance(50) { Level::Multi } else { Level::Single };
                Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date: at, level })))
            }
            _ => q.reversal(&h.k.state, date),
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- preliminary settlement

/// Preliminary settlement during the period (AST-B66): internal orders IO-P (profit centre
/// PC2: its preliminary settlement to CC-200 crosses to PC1 and reaches the ledger) and IO-R
/// (60 % to CC-100, 40 % to CC-300), production orders with preliminary rules to CC-100;
/// expenses, issues, confirmations, overhead, receipts, preliminary settlements, periodic and
/// full settlements that take the preliminary ones back, statuses and reversals.
fn prelim_seq(seed: u64, steps: usize, deep: bool) -> Harness {
    use controlling_common::{ctrl_req, journal as controlling_journal, l, order_master, pct, settle, status, PLANT};
    use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
    use ledger_kernel::controlling::{
        Confirmation, ConfirmedActivity, ControllingRequest, CostEstimate, Distribution, EstimateAction, Obj, OrderKind, OrderReceipt, OverheadRun,
        PreliminaryRule, Receiver, RuleKind, Settle, SettleShare, StatusAction,
    };
    let pre = |receiver: Receiver, p: &str| Distribution {
        receiver,
        share: SettleShare::Percent(dec(p)),
        kind: RuleKind::Preliminary,
        from: None,
        to: None,
    };
    let mut c = controlling_common::cfg();
    let mut io = order_master("Machine trials", OrderKind::Overhead);
    io.profit_center = Some(s("PC2"));
    io.settlement = vec![pre(Receiver::CostCenter(s("CC-200")), "100"), pct(Receiver::Account(s("255700")), "100")];
    c.controlling.orders.insert(s("IO-P"), io);
    let mut ir = order_master("Shared trials", OrderKind::Overhead);
    ir.settlement = vec![
        pre(Receiver::CostCenter(s("CC-100")), "60"),
        pre(Receiver::CostCenter(s("CC-300")), "40"),
        pct(Receiver::CostCenter(s("CC-100")), "100"),
    ];
    c.controlling.orders.insert(s("IO-R"), ir);
    for i in 1..=60 {
        c.controlling
            .preliminary_rules
            .insert(format!("PRD-{i:03}"), PreliminaryRule { profile: s("SP"), rules: vec![pct(Receiver::CostCenter(s("CC-100")), "100")] });
    }
    let mut h = Harness::new("seq-prelim", c);
    h.reversal_reason = s("02");
    h.restore_checks = true;
    h.deep_checks = deep;
    let mut q = Seq::new(seed, 270);
    let start = date_of(0);
    for o in ["IO-P", "IO-R"] {
        let _ = h.step(&status(Obj::order(o), start, StatusAction::Release));
    }
    let mut opening = movement("GR_INITIAL", start, "M-100", PLANT, dec("100"));
    opening.value = Some(dec("240000"));
    let _ = h.step(&Request::GoodsMovement(opening));
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        let _ = h.step(&ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: start, action })));
    }
    let mut prods: Vec<String> = Vec::new();
    for _ in 0..steps {
        let date = q.today();
        let prod = if prods.is_empty() { s("PRD-NONE") } else { q.pick(&prods) };
        let sender = match q.below(4) {
            0 => Obj::order("IO-P"),
            1 => Obj::order("IO-R"),
            _ => Obj::order(&prod),
        };
        let req = match q.below(100) {
            0..=21 => {
                let a = q.amount("INR", 5_000_000);
                let o = q.pick(&["IO-P", "IO-P", "IO-R", "IO-R", "CC"]);
                let (x, n) = (a.to_string(), (-a).to_string());
                let line = if o == "CC" { l("600500", &x).cc("CC-100") } else { l("600500", &x).order(o) };
                controlling_journal(date, vec![line, l("111400", &n)])
            }
            22..=38 => ctrl_req(ControllingRequest::Preliminary(Settle { sender, date, full: false })),
            39..=46 => {
                let at = if q.chance(60) { q.month_end() } else { date };
                settle(sender, at, q.chance(30))
            }
            47..=51 => {
                let order = format!("PRD-{:03}", prods.len() + 1);
                let create = ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
                    order: order.clone(),
                    material: s("FG-5"),
                    plant: s(PLANT),
                    quantity: q.whole(3),
                    date,
                    costing_sheet: Some(s("CS1")),
                    profit_center: None,
                    plan: vec![],
                    plan_overhead: Decimal::ZERO,
                })));
                if h.step(&create).is_ok() {
                    prods.push(order.clone());
                    let _ = h.step(&status(Obj::order(&order), date, StatusAction::Release));
                }
                continue;
            }
            52..=59 => ctrl_req(ControllingRequest::Issue(ComponentMovement {
                order: prod,
                date,
                material: s("M-100"),
                plant: s(PLANT),
                quantity: q.whole(6),
            })),
            60..=66 => ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
                order: prod,
                date,
                activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: q.qty(60) }],
                yield_quantity: Decimal::from(q.below(3)),
                scrap: Decimal::ZERO,
                final_confirmation: q.chance(10),
                backflush: vec![],
            }))),
            67..=69 => ctrl_req(ControllingRequest::Overhead(OverheadRun { object: Obj::order(&prod), date })),
            70..=74 => ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: prod, date, quantity: q.whole(2) })),
            75..=77 => {
                let action = q.pick(&[StatusAction::TechnicallyComplete, StatusAction::Close, StatusAction::Lock, StatusAction::Unlock]);
                status(sender, date, action)
            }
            _ => q.reversal(&h.k.state, date),
        };
        let _ = h.step(&req);
    }
    h
}

// ---------------------------------------------------------------- tests

fn merged(runs: &[Harness]) -> BTreeMap<String, usize> {
    let mut total: BTreeMap<String, usize> = BTreeMap::new();
    for h in runs {
        for (k, v) in &h.stats {
            *total.entry(k.clone()).or_default() += v;
        }
    }
    total
}

fn report(what: &str, total: &BTreeMap<String, usize>) {
    println!("{what}");
    for (k, v) in total {
        println!("  {k:<44} {v:>6}");
    }
}

fn covered(what: &str, total: &BTreeMap<String, usize>, kinds: &[&str]) {
    for k in kinds {
        let key = format!("posted {k}");
        assert!(total.get(&key).is_some_and(|n| *n > 0), "[{what}] no accepted {k}: {total:?}");
    }
    assert!(total.get("reversal restored").is_some_and(|n| *n > 0), "[{what}] no reversal restored the state: {total:?}");
}

fn runs(f: fn(u64, usize, bool) -> Harness, seeds: std::ops::RangeInclusive<u64>, steps: usize) -> Vec<Harness> {
    seeds.map(|seed| f(seed, steps, true)).collect()
}

#[test]
fn robust_seq_ledger_payables_receivables() {
    let all = runs(ledger_seq, 1..=3, 120);
    let total = merged(&all);
    report("ledger, payables and receivables", &total);
    covered("ledger", &total, &["Journal", "Clearing", "FxValuation", "Reversal"]);
}

#[test]
fn robust_seq_material_valuation() {
    let all = runs(materials_seq, 1..=3, 120);
    let total = merged(&all);
    report("material valuation", &total);
    covered(
        "materials",
        &total,
        &["Logistics/PurchaseOrder", "Logistics/Receipt", "Logistics/Invoice", "GoodsMovement", "GoodsIssue", "PriceChange", "Reversal"],
    );
}

#[test]
fn robust_seq_cost_layers() {
    let all = runs(cost_flow_seq, 1..=3, 120);
    let total = merged(&all);
    report("FIFO and LIFO cost layers", &total);
    covered("cost-flow", &total, &["Logistics/PurchaseOrder", "Logistics/Receipt", "Logistics/Invoice", "GoodsMovement", "GoodsIssue", "Reversal"]);
}

#[test]
fn robust_seq_specific_identification() {
    let all = runs(specific_seq, 1..=3, 120);
    let total = merged(&all);
    report("specific identification by lot and serial number", &total);
    covered(
        "specific",
        &total,
        &["Logistics/PurchaseOrder", "Logistics/Receipt", "Logistics/Invoice", "Logistics/MaterialTransfer", "GoodsMovement", "Reversal"],
    );
}

#[test]
fn robust_seq_periodic_average() {
    let all = runs(periodic_average_seq, 1..=3, 120);
    let total = merged(&all);
    report("periodic weighted average", &total);
    covered("periodic-average", &total, &["Logistics/Receipt", "Logistics/Invoice", "GoodsMovement", "Materials/PeriodicAverage", "Reversal"]);
}

#[test]
fn robust_seq_costing() {
    let all = runs(costing_seq, 1..=3, 120);
    let total = merged(&all);
    report("costing", &total);
    covered(
        "costing",
        &total,
        &[
            "Journal",
            "Controlling/Settle",
            "Controlling/ProductionOrder",
            "Controlling/Issue",
            "Controlling/Confirm",
            "Controlling/Receipt",
            "Controlling/ActivityAllocation",
        ],
    );
}

#[test]
fn robust_seq_preliminary_settlement() {
    let all = runs(prelim_seq, 1..=3, 120);
    let total = merged(&all);
    report("preliminary settlement", &total);
    covered("prelim", &total, &["Journal", "Controlling/Preliminary", "Controlling/Settle", "Controlling/Issue", "Controlling/Confirm", "Reversal"]);
}

#[test]
fn robust_seq_lifo_and_previous_period() {
    let all = runs(materials_ext_seq, 1..=3, 120);
    let total = merged(&all);
    report("LIFO and the previous material period", &total);
    covered("materials_ext", &total, &["GoodsMovement", "PriceChange", "Materials/Lifo", "Materials/CarryForward", "Reversal"]);
}

#[test]
fn robust_seq_actual_costing() {
    // Seeds 1 to 4: every variant of the settings.
    let all = runs(actual_seq, 1..=4, 120);
    let total = merged(&all);
    report("actual costing", &total);
    covered("actual", &total, &["GoodsReceipt", "GoodsMovement", "Materials/Actual", "Reversal"]);
}

/// Same seed, same documents with the same hashes; another seed, other documents.
#[test]
fn robust_seq_same_inputs_same_hashes() {
    for (name, f) in [
        ("ledger", ledger_seq as fn(u64, usize, bool) -> Harness),
        ("materials", materials_seq),
        ("cost-flow", cost_flow_seq),
        ("periodic-average", periodic_average_seq),
        ("specific", specific_seq),
        ("costing", costing_seq),
        ("materials_ext", materials_ext_seq),
        ("actual", actual_seq),
    ] {
        let a = hashes(&f(5, 60, false));
        let b = hashes(&f(5, 60, false));
        assert!(!a.is_empty(), "[{name}] nothing posted");
        assert_eq!(a, b, "[{name}] the same seed gave other documents");
        assert_ne!(a, hashes(&f(6, 60, false)), "[{name}] another seed gave the same documents");
    }
}

#[test]
fn robust_seq_ledger_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(ledger_seq, 100..=107, 500));
    report("ledger, payables and receivables (nightly)", &total);
}

#[test]
fn robust_seq_material_valuation_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(materials_seq, 100..=107, 500));
    report("material valuation (nightly)", &total);
}

#[test]
fn robust_seq_cost_layers_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(cost_flow_seq, 100..=107, 500));
    report("FIFO and LIFO cost layers (nightly)", &total);
}

#[test]
fn robust_seq_specific_identification_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(specific_seq, 100..=107, 500));
    report("specific identification (nightly)", &total);
}

#[test]
fn robust_seq_periodic_average_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(periodic_average_seq, 100..=107, 500));
    report("periodic weighted average (nightly)", &total);
}

#[test]
fn robust_seq_costing_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(costing_seq, 100..=107, 500));
    report("costing (nightly)", &total);
}

#[test]
fn robust_seq_lifo_and_previous_period_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(materials_ext_seq, 100..=107, 500));
    report("LIFO and the previous material period (nightly)", &total);
}

#[test]
fn robust_seq_preliminary_settlement_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(prelim_seq, 100..=107, 500));
    report("preliminary settlement (nightly)", &total);
}

#[test]
fn robust_seq_actual_costing_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let total = merged(&runs(actual_seq, 100..=107, 500));
    report("actual costing (nightly)", &total);
}

// ---------------------------------------------------------------- regressions found by the sequences

/// Found by `costing_seq` (seed 1): reversing the second of two final confirmations left the
/// production order not finally confirmed although the first one still stands.
/// Order PRD-1 for 2 x FG-5; final confirmations of 1 piece each; reversing the second leaves
/// 1 piece confirmed and the order finally confirmed; reversing the first too leaves nothing.
#[test]
fn robust_seq_regression_reversal_of_second_final_confirmation() {
    use controlling_common::{ctrl_req, ok, release, reverse, PLANT};
    use ledger_kernel::controlling::production::ProductionOrderCreate;
    use ledger_kernel::controlling::{Confirmation, ConfirmedActivity, ControllingRequest, CostEstimate, EstimateAction, Obj};
    let mut k = controlling_common::kernel();
    let day = Date::new(2026, 8, 1);
    controlling_common::stock_in(&mut k, "M-100", "10", "24000", day);
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        ok(&mut k, &ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: day, action })));
    }
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PRD-1"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("2"),
            date: day,
            costing_sheet: None,
            profit_center: None,
            plan: vec![],
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PRD-1"), day);
    let confirm = |hours: &str| {
        ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
            order: s("PRD-1"),
            date: day,
            activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec(hours) }],
            yield_quantity: Decimal::ONE,
            scrap: Decimal::ZERO,
            final_confirmation: true,
            backflush: vec![],
        })))
    };
    let first = ok(&mut k, &confirm("2"));
    let second = ok(&mut k, &confirm("1.5"));
    let p = |k: &Kernel| k.state.controlling.production.get("PRD-1").map(|p| (p.final_confirmed, p.yield_quantity)).unwrap_or_default();
    assert_eq!(p(&k), (true, dec("2")));
    ok(&mut k, &reverse(&second.number, day));
    assert_eq!(p(&k), (true, Decimal::ONE));
    ok(&mut k, &reverse(&first.number, day));
    assert_eq!(p(&k), (false, Decimal::ZERO));
}

/// Found by `materials_seq` (batch run): an order invoice with two lines on one material and
/// plant, reversed with no stock movement in between, did not give back the stock it took.
/// The re-split by coverage (MAT-137) saw the stock as the invoice left it, not as it found it.
///
/// Order PR-RX in USD (83 INR): lines 10 and 20, each 10 x M-200 at 10 USD. Received: 20 at
/// 8,300 INR (16,600 INR, 200.00 USD). Issued 15 at 830: 5 left, 4,150 INR, 50.00 USD. Value
/// change -3,950 INR (-47.59 USD): 200.00 INR, 2.41 USD. Invoice: each line 10 for 96 USD, a
/// difference of -4 USD (-332 INR, -4.00 USD); 5 of 10 covered, so half to stock:
/// line 10: -2 USD, -166 INR, -2.00 USD (stock 34.00 INR, 0.41 USD);
/// line 20: -2 USD, -166 INR capped at -34.00, -2.00 USD capped at -0.41 (stock 0 / 0).
/// The reversal mirrors both lines: +4 USD, +200.00 INR, +2.41 USD; stock back to 5, 200.00 INR,
/// 2.41 USD, with no correction lines.
#[test]
fn robust_seq_regression_two_line_invoice_reversed_without_movement() {
    use materials_common::{gr, il, invoice, iv_req, nov, ok, ol, order, po_req, reverse, rl, sm_with};
    let mut k = materials_common::kernel();
    ok(&mut k, &po_req(order("PR-RX", "V-1", "USD", nov(1), vec![ol(10, "M-200", "10", "10"), ol(20, "M-200", "10", "10")])));
    ok(&mut k, &gr(nov(2), vec![rl("PR-RX", 10, "10"), rl("PR-RX", 20, "10")]));
    ok(&mut k, &sm_with("GI_CC", nov(3), "M-200", "15", |m| m.cost_center = Some(s("CC-100"))));
    ok(
        &mut k,
        &Request::MaterialValue(MaterialValue {
            date: nov(3),
            material: s("M-200"),
            plant: s("P1"),
            quantity: dec("5"),
            amount: dec("-3950"),
            offset_account: s("672400"),
        }),
    );
    let stock = |k: &Kernel| {
        let b = k.state.stock_of("M-200", "P1");
        (b.quantity, b.local, b.group)
    };
    assert_eq!(stock(&k), (dec("5"), dec("200.00"), dec("2.41")));
    let inv = ok(&mut k, &iv_req(invoice(nov(4), "V-1", "USD", vec![il("PR-RX", 10, "10", "96"), il("PR-RX", 20, "10", "96")])));
    let stock_lines = |d: &Document| -> Vec<(Decimal, Decimal, Decimal)> {
        d.lines.iter().filter(|l| l.role == LineRole::Stock).map(|l| (l.doc, l.local, l.group)).collect()
    };
    assert_eq!(stock_lines(&inv), vec![(dec("-2"), dec("-166"), dec("-2")), (dec("-2"), dec("-34"), dec("-0.41"))]);
    assert_eq!(stock(&k), (dec("5"), dec("0"), dec("0")));
    let rev = ok(&mut k, &reverse(nov(4), &inv));
    assert_eq!(rev.lines.len(), inv.lines.len(), "no correction lines: {:?}", rev.lines);
    assert_eq!(stock_lines(&rev), vec![(dec("2"), dec("166"), dec("2")), (dec("2"), dec("34"), dec("0.41"))]);
    assert_eq!(stock(&k), (dec("5"), dec("200.00"), dec("2.41")));
}

fn sorted_rows(doc: &Document) -> Vec<materials_common::Row3> {
    let mut a: Vec<materials_common::Row3> = materials_common::rows3(doc).into_iter().filter(|r| !(r.3.is_zero() && r.4.is_zero())).collect();
    a.sort();
    a
}

fn sorted(mut e: Vec<materials_common::Row3>) -> Vec<materials_common::Row3> {
    e.sort();
    e
}

/// Found by `actual_seq` (seed 1): the audit's quantity proof took the closing stock revalued
/// by an actual-costing settlement (MAT-100) for an error, since the record is then worth more
/// than quantity x standard price by design. The proof now leaves such a record alone until its
/// next price change.
/// M-400 (standard 10): 100 received on 2 Nov at 11.50 (stock 1,000 / 12.05 USD, price
/// difference 150 / 1.81), 60 issued (600 / 7.23). Settlement of November: closing 40 takes
/// 60 / 0.72, consumption 90 / 1.09, offset -150 / -1.81; stock 40 at 460 / 5.54 (not 400).
/// A price change to 12 on 2 Dec values the 40 at 480 again: +20; the proof holds again, and
/// the settlement can no longer be reversed.
#[test]
fn robust_seq_regression_actual_costing_revalued_stock_passes_the_quantity_proof() {
    use ledger_kernel::materials_ext::actual::{ActualCosting, ActualRun, Level};
    use ledger_kernel::materials_ext::MaterialsRequest;
    use materials_common::{de, nov, ok, row3};
    use LineRole as L;
    let mut c = materials_common::cfg();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
    }
    c.materials_options.actual_costing =
        Some(ActualCosting { offset_account: s("335700"), consumption_account: s("511800"), ..ActualCosting::default() });
    let mut k = Kernel::new(c);
    let receipt = GoodsReceipt {
        date: nov(2),
        po: s("PO-AC"),
        material: s("M-400"),
        plant: s("P1"),
        quantity: dec("100"),
        unit_price: dec("11.50"),
        currency: s("INR"),
    };
    ok(&mut k, &Request::GoodsReceipt(receipt));
    let mut g = movement("GI_CC", nov(5), "M-400", "P1", dec("60"));
    g.cost_center = Some(s("CC-200"));
    ok(&mut k, &Request::GoodsMovement(g));
    let n = ok(&mut k, &Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date: nov(30), level: Level::Single }))));
    assert_eq!(
        sorted_rows(&n),
        sorted(vec![
            row3(L::Stock, "441400", "60", "60", "0.72"),
            row3(L::Offsetting, "511800", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
        ])
    );
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("40"), dec("460"), dec("5.54")));
    assert!(ledger_kernel::materials_ext::off_standard(&k.state).contains(&(s("M-400"), s("P1"))));
    check::audit_with(&k.config, &k.state, &robust_common::PROOFS).unwrap_or_else(|e| panic!("{e}"));
    ok(&mut k, &Request::PriceChange(PriceChange { date: de(2), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    assert_eq!(k.state.stock_of("M-400", "P1").local, dec("480"));
    assert!(ledger_kernel::materials_ext::off_standard(&k.state).is_empty());
    check::audit_with(&k.config, &k.state, &robust_common::PROOFS).unwrap_or_else(|e| panic!("{e}"));
    // Found by `actual_seq` (seed 5 or 6): reversing the settlement after its stock has moved or
    // been repriced would take the whole 60 out of what is left (here 480 - 60 = 420, below 40 x
    // 12): refused.
    let refused =
        Rejection::ReversalBlocked { document: n.number.clone(), reason: "the stock the settlement revalued has moved or been repriced since" };
    assert_eq!(materials_common::no(&mut k, &materials_common::reverse(de(2), &n)), refused);
}

/// Found by `materials_ext_seq` (seed 5): a standard-price record between a price change dated in the
/// previous period and its carry-forward (MAT-083) failed the quantity proof, though the two
/// documents are designed to be posted one after the other.
/// December is the current material period. M-400 (standard 10): 166 entered on 1 Nov at
/// 1,660 (20.00 USD); 83 issued on 3 Dec (830 / 10.00): 83 at 830 / 10.00 left. Price change
/// to 12 dated 25 Nov: November's closing 166 revalued, +332 / +4.00 (20.00 x 1,992 / 1,660 =
/// 24.00); the 83 left are at 1,162 / 14.00 (not 996). The carry-forward on 5 Dec brings them
/// to 83 x 12 = 996: -166, group 14.00 x 996 / 1,162 = 12.00, -2.00.
#[test]
fn robust_seq_regression_previous_period_price_change_before_its_carry_forward() {
    use ledger_kernel::materials_ext::prevper::CarryForward;
    use ledger_kernel::materials_ext::MaterialsRequest;
    use materials_common::{de, initial, nov, ok, row3};
    use LineRole as L;
    let mut c = materials_common::cfg();
    c.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 9, back_posting: true, back_posting_off_after_change: false });
    let mut k = Kernel::new(c);
    initial(&mut k, nov(1), "M-400", "166", "1660");
    let mut g = movement("GI_CC", de(3), "M-400", "P1", dec("83"));
    g.cost_center = Some(s("CC-100"));
    ok(&mut k, &Request::GoodsMovement(g));
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: nov(25), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    assert_eq!(sorted_rows(&pc), sorted(vec![row3(L::Stock, "441400", "332", "332", "4"), row3(L::Revaluation, "336300", "-332", "-332", "-4")]));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("83"), dec("1162"), dec("14")));
    assert!(ledger_kernel::materials_ext::off_standard(&k.state).contains(&(s("M-400"), s("P1"))));
    check::audit_with(&k.config, &k.state, &robust_common::PROOFS).unwrap_or_else(|e| panic!("{e}"));
    let cf = CarryForward { date: de(5), material: s("M-400"), plant: s("P1") };
    let c = ok(&mut k, &Request::Materials(Box::new(MaterialsRequest::CarryForward(cf))));
    assert_eq!(sorted_rows(&c), sorted(vec![row3(L::Stock, "441400", "-166", "-166", "-2"), row3(L::Revaluation, "336000", "166", "166", "2")]));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("83"), dec("996"), dec("12")));
    assert!(ledger_kernel::materials_ext::off_standard(&k.state).is_empty());
    check::audit_with(&k.config, &k.state, &robust_common::PROOFS).unwrap_or_else(|e| panic!("{e}"));
}

/// Found by `actual_seq` (seed 1): reversing an issue from closing stock revalued by an
/// actual-costing settlement (MAT-100) brought what stays back to quantity x standard price,
/// wiping the revaluation, so the reversal did not give back the state. The reversal now
/// mirrors the issue on such a record.
/// November as above: 40 left at 460 / 5.54 after the settlement. 20 issued on 3 Dec at
/// 460 x 20 / 40 = 230 (5.54 x 20 / 40 = 2.77): Dr 510900 230 / Cr stock 230. The reversal
/// credits 510900 and debits stock 230 / 2.77, with no price-difference lines: 40 at 460 /
/// 5.54 again (before, the 40 were brought to 400 with 60 to price differences).
#[test]
fn robust_seq_regression_reversal_on_revalued_closing_stock_mirrors_the_issue() {
    use ledger_kernel::materials_ext::actual::{ActualCosting, ActualRun, Level};
    use ledger_kernel::materials_ext::MaterialsRequest;
    use materials_common::{de, nov, ok, reverse, row3};
    use LineRole as L;
    let mut c = materials_common::cfg();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
    }
    c.materials_options.actual_costing =
        Some(ActualCosting { offset_account: s("335700"), consumption_account: s("511800"), ..ActualCosting::default() });
    let mut k = Kernel::new(c);
    let receipt = GoodsReceipt {
        date: nov(2),
        po: s("PO-AC"),
        material: s("M-400"),
        plant: s("P1"),
        quantity: dec("100"),
        unit_price: dec("11.50"),
        currency: s("INR"),
    };
    ok(&mut k, &Request::GoodsReceipt(receipt));
    let issue = |date: Date, q: &str| {
        let mut g = movement("GI_CC", date, "M-400", "P1", dec(q));
        g.cost_center = Some(s("CC-200"));
        Request::GoodsMovement(g)
    };
    ok(&mut k, &issue(nov(5), "60"));
    let n = ok(&mut k, &Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date: nov(30), level: Level::Single }))));
    let i = ok(&mut k, &issue(de(3), "20"));
    // The issue took 30 of the revaluation along: the settlement is no longer reversed.
    assert!(matches!(materials_common::no(&mut k, &reverse(de(3), &n)), Rejection::ReversalBlocked { .. }));
    assert_eq!(sorted_rows(&i), sorted(vec![row3(L::Stock, "441400", "-230", "-230", "-2.77"), row3(L::Offsetting, "510900", "230", "230", "2.77")]));
    let r = ok(&mut k, &reverse(de(3), &i));
    assert_eq!(sorted_rows(&r), sorted(vec![row3(L::Stock, "441400", "230", "230", "2.77"), row3(L::Offsetting, "510900", "-230", "-230", "-2.77")]));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("40"), dec("460"), dec("5.54")));
    check::audit_with(&k.config, &k.state, &robust_common::PROOFS).unwrap_or_else(|e| panic!("{e}"));
}

/// Seeds that once broke the books, kept as regular tests (each was a nightly failure):
/// material valuation 102 left a goods-receipt/invoice-receipt line at quantity 0 but -0.01 in
/// group currency (an invoice clearing the whole line took the receipts' shares instead of the
/// line's open value); cost layers 105 and periodic average 101 valued negative standard-price
/// stock at zero after an invoice difference.
#[test]
fn robust_seq_regression_seeds() {
    let _ = materials_seq(102, 500, true);
    let _ = cost_flow_seq(105, 500, true);
    let _ = periodic_average_seq(101, 500, true);
}
