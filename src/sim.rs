//! Deterministic random request generator for invariant tests and benchmarks.
//! It deliberately mixes in bad requests (unbalanced, closed periods, too much stock, ...).

use crate::engine::round_to;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        let i = self.below(items.len() as u64) as usize;
        items.get(i).copied().unwrap_or_default()
    }
}

/// (purchase order, currency, material, plant)
const ORDERS: [(&str, &str, &str, &str); 8] = [
    ("PO1", "USD", "M-100", "P1"),
    ("PO2", "EUR", "M-200", "P1"),
    ("PO3", "INR", "M-300", "P2"),
    ("PO4", "JPY", "M-100", "P2"),
    ("PO5", "USD", "M-200", "P2"),
    ("PO6", "INR", "M-100", "P1"),
    ("PO7", "EUR", "M-300", "P1"),
    ("PO8", "JPY", "M-200", "P1"),
];
const DEFAULT_ORDER: (&str, &str, &str, &str) = ("PO1", "USD", "M-100", "P1");

fn dp(cur: &str) -> u32 {
    if cur == "JPY" {
        0
    } else {
        2
    }
}

fn i64_of(x: u64) -> i64 {
    i64::try_from(x).unwrap_or(i64::MAX)
}

/// Any day April 2026 - March 2027 (stock periods close after December).
fn random_date(rng: &mut Rng) -> Date {
    let k = rng.below(12) as u32;
    let m = (k + 3) % 12 + 1;
    let y = if m >= 4 { 2026 } else { 2027 };
    Date::new(y, m, rng.below(28) as u32 + 1)
}

fn partner_for(account: &str) -> Option<String> {
    match account {
        "180300" => Some("C-1".to_string()),
        "220900" => Some("V-1".to_string()),
        _ => None,
    }
}

fn pick_open(rng: &mut Rng, st: &State) -> Option<ItemRef> {
    if st.open.is_empty() {
        return None;
    }
    let i = rng.below(st.open.len() as u64) as usize;
    st.open.iter().nth(i).cloned()
}

/// Payment or offset of a partner's open items, with modes and amounts that are sometimes
/// exact, sometimes a little off (tolerance, discount absorption) and sometimes far off.
fn clearing_request(rng: &mut Rng, st: &State, date: Date) -> Request {
    let found = pick_open(rng, st).and_then(|it| {
        let d = st.documents.get(&it.document)?;
        let l = d.lines.iter().find(|l| l.no == it.line)?;
        Some((l.account.clone(), l.partner.clone(), d.currency.clone()))
    });
    let (account, partner, currency) = match found {
        Some(f) if f.0 == "180300" || f.0 == "220900" => f,
        _ => ("180300".to_string(), Some("C-1".to_string()), "INR".to_string()),
    };
    let mut items = Vec::new();
    let mut sum = Decimal::ZERO;
    for it in &st.open {
        let Some(d) = st.documents.get(&it.document) else { continue };
        let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
        if l.account == account && l.partner == partner && d.currency == currency && (st.blocks_of(it).is_empty() || rng.below(10) == 0) {
            items.push(it.clone());
            sum += l.doc;
            if items.len() >= 5 {
                break;
            }
        }
    }
    let d = dp(&currency);
    let pct = match rng.below(10) {
        0..=4 => 100,
        5..=7 => 98,
        8 => 99,
        _ => 90,
    };
    let pay = round_to(sum.abs() * Decimal::new(pct, 2), d);
    let mode = match rng.below(20) {
        0..=11 => ClearingMode::Full,
        12..=14 => ClearingMode::Residual,
        15..=17 => ClearingMode::Partial,
        _ => ClearingMode::OnAccount,
    };
    let (items, bank) = match mode {
        ClearingMode::OnAccount => (vec![], Some(("111400".to_string(), Decimal::new(i64_of(rng.below(100_000) + 100), d)))),
        _ if pay.is_zero() || rng.below(8) == 0 => (items, None),
        _ => (items, Some(("111400".to_string(), pay))),
    };
    Request::Clearing(Clearing {
        date,
        doc_type: "PY".to_string(),
        currency,
        account,
        partner,
        items,
        bank,
        mode,
        user_group: None,
        reason: if rng.below(10) == 0 { Some("BC".to_string()) } else { None },
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

/// Wave 3 movements: movement types, returns, credit memos, subsequent debits, price
/// changes, value changes, GR/IR maintenance.
fn material_request(rng: &mut Rng, st: &State, date: Date) -> Request {
    let material = rng.pick(&["M-100", "M-200", "M-300", "M-400"]).to_string();
    let plant = rng.pick(&["P1", "P2"]).to_string();
    let (po, cur, _, _) = ORDERS.get(rng.below(8) as usize).copied().unwrap_or(DEFAULT_ORDER);
    let open = st.open_receipts.get(po);
    let some_qty = |rng: &mut Rng| Decimal::new(i64_of(rng.below(80) + 1), 1);
    match rng.below(10) {
        0..=3 => {
            let mt = rng.pick(&["GI_CC", "GI_SCRAP", "GR_INITIAL", "GR_NO_PO", "TR_PLANT", "999"]);
            Request::GoodsMovement(GoodsMovement {
                movement_type: mt.to_string(),
                date,
                material,
                plant: plant.clone(),
                quantity: some_qty(rng),
                value: if rng.below(3) == 0 { None } else { Some(Decimal::new(i64_of(rng.below(500_000) + 1), 2)) },
                cost_center: if rng.below(8) == 0 { None } else { Some("CC-100".to_string()) },
                account: None,
                to_plant: Some(if plant == "P1" { "P2" } else { "P1" }.to_string()),
                reason: if rng.below(4) == 0 { None } else { Some("damaged".to_string()) },
            })
        }
        4 => Request::ReturnToVendor(ReturnToVendor {
            date,
            po: po.to_string(),
            quantity: open
                .map_or(Decimal::ONE, |o| round_to(o.received_quantity * Decimal::new(i64_of(rng.below(60) + 1), 2), 1).max(Decimal::new(1, 1))),
        }),
        5 | 6 => {
            let kind = match rng.below(3) {
                0 => CreditKind::CreditMemo,
                1 => CreditKind::SubsequentDebit,
                _ => CreditKind::SubsequentCredit,
            };
            let invoiced = open.map_or(Decimal::ONE, |o| (o.received_quantity - o.quantity).max(Decimal::new(1, 1)));
            let q = round_to(invoiced * Decimal::new(i64_of(rng.below(100) + 1), 2), 1).max(Decimal::new(1, 1));
            Request::VendorCredit(VendorCredit {
                date,
                po: po.to_string(),
                vendor_account: "220900".to_string(),
                vendor: "V-1".to_string(),
                kind,
                quantity: q,
                amount: Decimal::new(i64_of(rng.below(50_000) + 1), dp(cur)),
                reference: None,
            })
        }
        7 => Request::PriceChange(PriceChange { date, material, plant, price: Decimal::new(i64_of(rng.below(5_000) + 1), 2) }),
        8 => Request::MaterialValue(MaterialValue {
            date,
            material,
            plant,
            quantity: some_qty(rng),
            amount: Decimal::new(i64_of(rng.below(20_000)) - 5_000, 2),
            offset_account: "672400".to_string(),
        }),
        _ => Request::GrirMaintenance(GrirMaintenance { date, po: po.to_string() }),
    }
}

pub fn random_request(rng: &mut Rng, st: &State) -> Request {
    let date = random_date(rng);
    let plants = ["P1", "P2"];
    match rng.below(100) {
        0..=29 => {
            let cur = rng.pick(&["INR", "USD", "EUR", "JPY"]);
            let d = dp(cur);
            let accounts = ["111400", "600500", "860500", "180300", "220900"];
            let n = 2 + rng.below(4);
            let mut lines = Vec::new();
            let mut sum = Decimal::ZERO;
            for _ in 0..n - 1 {
                let account = rng.pick(&accounts);
                let mut amount = Decimal::new(i64_of(rng.below(500_000) + 1), d);
                if rng.below(2) == 0 {
                    amount = -amount;
                }
                sum += amount;
                lines.push(JournalLine { account: account.to_string(), partner: partner_for(account), amount, ..Default::default() });
            }
            let account = rng.pick(&accounts);
            let mut last = -sum;
            match rng.below(100) {
                0..=3 => last += Decimal::new(1, d), // unbalanced
                4..=5 => {
                    if let Some(first) = lines.first_mut() {
                        first.account = "441400".to_string(); // manual post to stock account
                    }
                }
                6..=7 => {
                    if let Some(first) = lines.first_mut() {
                        first.account = "180300".to_string(); // customer without partner
                        first.partner = None;
                    }
                }
                _ => {}
            }
            lines.push(JournalLine { account: account.to_string(), partner: partner_for(account), amount: last, ..Default::default() });
            let doc_type = if rng.below(10) == 0 { "SI" } else { "JE" };
            Request::Journal(Journal {
                doc_type: doc_type.to_string(),
                date,
                currency: cur.to_string(),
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
        48 | 49 => {
            // Month-end foreign currency valuation of a partner or bank account.
            let key_date = Date::new(date.y, date.m, Date::days_in_month(date.y, date.m));
            Request::FxValuation(FxValuation {
                method: "INDAS".to_string(),
                key_date,
                posting_date: None,
                reversal_date: None,
                account: rng.pick(&["180300", "220900", "111400"]).to_string(),
                currency: rng.pick(&["INR", "USD", "EUR", "JPY"]).to_string(),
            })
        }
        30..=47 => {
            let (po, cur, material, plant) = ORDERS.get(rng.below(8) as usize).copied().unwrap_or(DEFAULT_ORDER);
            Request::GoodsReceipt(GoodsReceipt {
                date,
                po: po.to_string(),
                material: material.to_string(),
                plant: plant.to_string(),
                quantity: Decimal::new(i64_of(rng.below(200) + 1), 1),
                unit_price: Decimal::new(i64_of(rng.below(100_000) + 1), 2),
                currency: cur.to_string(),
            })
        }
        50..=64 => Request::GoodsIssue(GoodsIssue {
            date,
            material: rng.pick(&["M-100", "M-200", "M-300"]).to_string(),
            plant: rng.pick(&plants).to_string(),
            quantity: Decimal::new(i64_of(rng.below(250) + 1), 1),
            cost_center: "CC-100".to_string(),
        }),
        75..=79 => material_request(rng, st, date),
        65..=74 => {
            let (po, cur, _, _) = ORDERS.get(rng.below(8) as usize).copied().unwrap_or(DEFAULT_ORDER);
            let d = dp(cur);
            let (quantity, amount) = match st.open_receipts.get(po) {
                Some(o) if o.quantity > Decimal::ZERO => {
                    let mut q = match rng.below(10) {
                        0..=4 => o.quantity,
                        5..=7 => round_to(o.quantity / Decimal::TWO, 1),
                        _ => o.quantity + Decimal::new(i64_of(rng.below(30) + 1), 1), // more than received
                    };
                    if q.is_zero() {
                        q = o.quantity;
                    }
                    let estimate = o.doc * q / o.quantity;
                    // mostly within 5%, sometimes far off (price block)
                    let pct = if rng.below(5) == 0 { 50 + rng.below(101) } else { 95 + rng.below(11) };
                    let mut a = round_to(estimate * Decimal::new(i64_of(pct), 2), d);
                    if a <= Decimal::ZERO {
                        a = Decimal::new(1, d);
                    }
                    (q, a)
                }
                // nothing received (yet): invoice in advance of the goods
                Some(_) => (Decimal::new(i64_of(rng.below(50) + 1), 1), Decimal::new(i64_of(rng.below(100_000) + 100), d)),
                None => (Decimal::ONE, Decimal::TEN),
            };
            Request::VendorInvoice(VendorInvoice {
                date,
                po: po.to_string(),
                vendor_account: "220900".to_string(),
                vendor: "V-1".to_string(),
                quantity,
                amount,
                gr_based: rng.below(5) == 0,
                reference: None,
                terms: None,
            })
        }
        90..=96 => clearing_request(rng, st, date),
        97..=99 => {
            let Some(item) = pick_open(rng, st) else { return clearing_request(rng, st, date) };
            let blocks = st.blocks_of(&item).to_vec();
            let (release, block) = if blocks.is_empty() { (vec![], vec![BlockReason::Manual]) } else { (blocks, vec![]) };
            let baseline = if rng.below(3) == 0 { Some(date) } else { None };
            Request::ChangeItem(ChangeItem { date, item, release, block, baseline, user: "sim".to_string() })
        }
        _ => {
            let document = if st.order.is_empty() || rng.below(20) == 0 {
                "NOPE".to_string()
            } else {
                let i = rng.below(st.order.len() as u64) as usize;
                st.order.get(i).cloned().unwrap_or_default()
            };
            // Mostly a reason that allows a later date; sometimes same-date only, negative or unknown.
            let reason = match rng.below(10) {
                0 => "01",
                1 => "03",
                2 => "XX",
                _ => "02",
            };
            Request::Reversal(Reversal { date, document, reason: reason.to_string() })
        }
    }
}
