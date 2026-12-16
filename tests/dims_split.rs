//! Ledger dimensions, package 2: online balance splitting, zero-balancing, reports per
//! profit centre and segment, allocations and adjustments (GL-123 to GL-131, GL-160,
//! GL-166 to GL-168, AST-B49, AST-B50, SAL-005).

mod dims_common;
mod sales_common;

use dims_common::*;
use ledger_kernel::dims::alloc::*;
use ledger_kernel::dims::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn split_kernel() -> Kernel {
    let mut c = split_cfg();
    if let Some(sp) = c.dims.splitting.as_mut() {
        sp.account_categories.insert(s("231520"), SplitCategory::Tax);
    }
    Kernel::new(c)
}

/// The worked example of the build plan: expense 60,000 (CC-100, PC-A) + 40,000 (CC-200,
/// PC-B) + GST 18,000 = vendor 1,18,000.
fn vendor_invoice(k: &mut Kernel) -> Document {
    ok(
        k,
        &j(
            "JE",
            d(2026, 6, 1),
            vec![jcc("600500", "CC-100", "60000"), jcc("603000", "CC-200", "40000"), jl("231520", "18000"), jp("220900", "V-1", "-118000")],
        ),
    )
}

#[test]
fn gl_123_vendor_and_tax_lines_split_by_the_expense_lines() {
    let mut k = split_kernel();
    let inv = vendor_invoice(&mut k);
    assert_eq!(inv.lines.len(), 4, "each profit centre balances: no zero-balance lines");
    assert_eq!(parts(&inv.lines[2]), vec![p("PC-A", "10800"), p("PC-B", "7200")]);
    assert_eq!(parts(&inv.lines[3]), vec![p("PC-A", "-70800"), p("PC-B", "-47200")]);
    // The entry view keeps one vendor open item.
    assert!(inv.lines[3].open_item && inv.lines[3].profit_center.is_none());
    assert_eq!(inv.lines[3].split.iter().map(|x| x.segment.clone()).collect::<Vec<_>>(), vec![Some(s("SEG-1")), Some(s("SEG-2"))]);
    assert_eq!(pc_total(&k, Some("PC-A")), Decimal::ZERO);
    assert_eq!(pc_total(&k, Some("PC-B")), Decimal::ZERO);
    // The reversal mirrors the parts.
    let r = ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 1), document: inv.number.clone(), reason: s("01") }));
    assert_eq!(parts(&r.lines[3]), vec![p("PC-A", "70800"), p("PC-B", "47200")]);
    assert!(k.state.dims.balances.values().all(|b| b.local.is_zero()));
}

#[test]
fn gl_126_payment_inherits_the_split_of_the_invoice() {
    let mut k = split_kernel();
    let inv = vendor_invoice(&mut k);
    let pay = ok(&mut k, &pay(d(2026, 7, 20), vec![item(&inv, 4)], "118000"));
    let clearing = pay.lines.iter().find(|l| l.role == LineRole::Clearing).map(parts);
    assert_eq!(clearing, Some(vec![p("PC-A", "70800"), p("PC-B", "47200")]));
    let bank = pay.lines.iter().find(|l| l.role == LineRole::Payment).map(parts);
    assert_eq!(bank, Some(vec![p("PC-A", "-70800"), p("PC-B", "-47200")]));
    assert!(pay.lines.iter().all(|l| l.role != LineRole::ZeroBalance));
    // Balance sheet per profit centre: vendor settled, bank paid per profit centre.
    assert_eq!(pc_bal(&k, "220900", Some("PC-A")), Decimal::ZERO);
    assert_eq!(pc_bal(&k, "111400", Some("PC-A")), dec("-70800"));
    assert_eq!(pc_bal(&k, "111400", Some("PC-B")), dec("-47200"));
    assert_eq!(pc_total(&k, Some("PC-A")), Decimal::ZERO);
}

#[test]
fn gl_126_cash_discount_follows_the_cleared_item() {
    let mut k = split_kernel();
    let inv = vendor_invoice(&mut k);
    // Paid within 10 days: 2 % cash discount; bank and discount follow the invoice's split.
    let pay = ok(&mut k, &pay(d(2026, 6, 5), vec![item(&inv, 4)], "115640"));
    let disc = pay.lines.iter().find(|l| l.role == LineRole::Discount).expect("discount line");
    let total = disc.local;
    let pa = parts(disc);
    assert_eq!(pa.len(), 2);
    assert_eq!(pa[0].1 + pa[1].1, total);
    assert!((pa[0].1 - total * dec("0.6")).abs() <= dec("0.01"), "{pa:?}");
    for pc in ["PC-A", "PC-B"] {
        assert_eq!(pc_total(&k, Some(pc)), Decimal::ZERO, "{pc} balances");
    }
}

#[test]
fn gl_124_zero_balancing_per_profit_centre() {
    let mut k = split_kernel();
    // A transfer between profit centres: each profit centre balances through 271600.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "PC-A", "100"), jpc("600500", "PC-B", "-100")]));
    let zb: Vec<_> =
        doc.lines.iter().filter(|l| l.role == LineRole::ZeroBalance).map(|l| (l.account.clone(), l.profit_center.clone(), l.local)).collect();
    assert_eq!(zb, vec![(s("271600"), Some(s("PC-A")), dec("-100")), (s("271600"), Some(s("PC-B")), dec("100"))]);
    assert_eq!(k.state.balance("271600").local, Decimal::ZERO);
    let r = ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 1), document: doc.number.clone(), reason: s("01") }));
    assert_eq!(r.lines.len(), 4);
    // Without a zero-balance account the document is refused.
    if let Some(sp) = k.config.dims.splitting.as_mut() {
        sp.zero_balance_account = None;
    }
    let e = refuse(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("600500", "PC-A", "100"), jpc("600500", "PC-B", "-100")]));
    assert!(e.contains("no zero-balance account"), "{e}");
}

#[test]
fn gl_127_inheritance_and_constant() {
    let mut k = split_kernel();
    // One value in the document: the bank line inherits it.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "100"), jl("111400", "-100")]));
    assert_eq!(dims_of(&doc), vec![row("600500", Some("PC-A"), Some("SEG-1"), "100"), row("111400", Some("PC-A"), Some("SEG-1"), "-100")]);
    // Two values and a balance-sheet line that is not split: the constant applies, the
    // profit centres balance through zero-balance lines.
    if let Some(sp) = k.config.dims.splitting.as_mut() {
        sp.constant = Some((Some(s("PC-C")), Some(s("SEG-1"))));
    }
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jcc("600500", "CC-100", "100"), jcc("603000", "CC-200", "50"), jl("112800", "-150")]));
    assert_eq!(doc.lines[2].profit_center.as_deref(), Some("PC-C"));
    let zb: Vec<_> = doc.lines.iter().filter(|l| l.role == LineRole::ZeroBalance).map(|l| (l.profit_center.clone(), l.local)).collect();
    assert_eq!(zb, vec![p("PC-A", "-100"), p("PC-B", "-50"), p("PC-C", "150")]);
}

#[test]
fn gl_128_split_by_the_bank_balance_and_gl_129_allowed_categories() {
    let mut k = split_kernel();
    if let Some(sp) = k.config.dims.splitting.as_mut() {
        sp.doc_types.insert(s("AJ"), s("TRANSFER"));
        sp.transactions.insert(
            s("TRANSFER"),
            SplitTransaction {
                split: vec![],
                base: vec![],
                allowed: vec![SplitCategory::BalanceSheet],
                balance_base: [(SplitCategory::BalanceSheet, s("111400"))].into_iter().collect(),
            },
        );
    }
    ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("111400", "PC-A", "7000"), jpc("860500", "PC-A", "-7000")]));
    ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("111400", "PC-B", "3000"), jpc("860500", "PC-B", "-3000")]));
    // Cash moved to another bank: both lines split 70:30 by the bank's balance.
    let t = ok(&mut k, &j("AJ", d(2026, 6, 2), vec![jl("112800", "1000"), jl("111400", "-1000")]));
    assert_eq!(parts(&t.lines[0]), vec![p("PC-A", "700"), p("PC-B", "300")]);
    assert_eq!(parts(&t.lines[1]), vec![p("PC-A", "-700"), p("PC-B", "-300")]);
    assert_eq!(pc_bal(&k, "111400", Some("PC-A")), dec("6300"));
    // The transfer type allows balance-sheet lines only.
    let e = refuse(&mut k, &j("AJ", d(2026, 6, 2), vec![jl("621100", "10"), jl("111400", "-10")]));
    assert!(e.contains("category Expense is not allowed in document type AJ"), "{e}");
}

#[test]
fn gl_131_gl_160_segment_balance_sheet_and_carry_forward() {
    let mut k = split_kernel();
    let inv = vendor_invoice(&mut k);
    ok(&mut k, &pay(d(2026, 7, 20), vec![item(&inv, 4)], "118000"));
    let rows = ledger_kernel::dims::reports::balances(&k.config, &k.state, Characteristic::Segment, 2026, d(2027, 3, 31)).unwrap_or_default();
    let t = ledger_kernel::dims::reports::totals(&rows);
    assert_eq!(t.get(&Some(s("SEG-1"))).copied(), Some(Decimal::ZERO));
    assert_eq!(t.get(&Some(s("SEG-2"))).copied(), Some(Decimal::ZERO));
    let get = |seg: &str, a: &str| rows.iter().find(|r| r.value.as_deref() == Some(seg) && r.account == a).map(|r| r.closing);
    assert_eq!(get("SEG-1", "111400"), Some(dec("-70800")));
    assert_eq!(get("SEG-2", "231520"), Some(dec("7200")));
    // Opening of 2027: P&L to retained earnings, each with its profit centre and segment.
    let open = ledger_kernel::dims::reports::opening(&k.config, &k.state, 2027).unwrap_or_default();
    let a = (s("PC-A"), s("SEG-1"));
    assert_eq!(open.get(&(s("473310"), (Some(a.0.clone()), Some(a.1.clone())))).copied(), Some(dec("60000")));
    assert_eq!(open.get(&(s("111400"), (Some(a.0.clone()), Some(a.1.clone())))).copied(), Some(dec("-70800")));
    let sum_a: Decimal = open.iter().filter(|((_, k), _)| k.0.as_deref() == Some("PC-A")).map(|(_, v)| *v).sum();
    assert_eq!(sum_a, Decimal::ZERO);
}

#[test]
fn sales_005_customer_invoice_split_by_revenue() {
    use sales_common as salesc;
    let mut k = salesc::kernel();
    let c = split_cfg();
    k.config.accounts.insert(s("271600"), Account::new("Zero-balance clearing (profit centre / segment)", AccountKind::Gl, false));
    k.config.dims = c.dims.clone();
    k.config.dims.material_profit_centers.insert(s("SV-1/P1"), s("PC-B"));
    let o = salesc::order(&mut k, salesc::so(d(2026, 6, 1), "C-1", vec![salesc::taxed(salesc::item(10, "SV-1", "1", "SRV"), "G18")]));
    let inv = salesc::bill(&mut k, "INV", d(2026, 6, 1), vec![salesc::of_order(&o)]);
    assert!(inv.lines.iter().all(|l| l.profit_center.as_deref() == Some("PC-B") && l.segment.as_deref() == Some("SEG-2")), "{:?}", dims_of(&inv));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

fn plan_ok(k: &Kernel, cycle: &str) -> Request {
    plan(&k.config, &k.state, cycle, 2026, 3, d(2026, 6, 30)).unwrap_or_else(|e| panic!("{e:?}"))
}

fn cycles(k: &mut Kernel) {
    let a = &mut k.config.dims.allocation;
    a.cycles.insert(
        s("ASSESS"),
        AllocationCycle {
            doc_type: s("JE"),
            iterative: false,
            segments: vec![AllocSegment {
                name: s("IT"),
                sender_accounts: vec![s("603000")],
                sender_profit_center: s("PC-C"),
                receivers: vec![s("PC-A"), s("PC-B")],
                rule: AllocRule::Percent(vec![dec("60"), dec("40")]),
                method: AllocMethod::Assessment { account: s("733300") },
            }],
        },
    );
    a.cycles.insert(
        s("DIST"),
        AllocationCycle {
            doc_type: s("JE"),
            iterative: false,
            segments: vec![AllocSegment {
                name: s("RENT"),
                sender_accounts: vec![s("603000")],
                sender_profit_center: s("PC-C"),
                receivers: vec![s("PC-A"), s("PC-B")],
                rule: AllocRule::KeyFigure(s("HEADCOUNT")),
                method: AllocMethod::Distribution,
            }],
        },
    );
    for (pc, v) in [("PC-A", "30"), ("PC-B", "10")] {
        a.key_figures.push(KeyFigure { key: s("HEADCOUNT"), profit_center: s(pc), year: 2026, period: 3, value: dec(v) });
    }
}

#[test]
fn gl_166_assessment_cycle_reverse_and_rerun() {
    let mut k = split_kernel();
    cycles(&mut k);
    ok(&mut k, &j("JE", d(2026, 6, 10), vec![jpc("603000", "PC-C", "10000"), jl("111400", "-10000")]));
    let r = plan(&k.config, &k.state, "ASSESS", 2026, 3, d(2026, 6, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    let doc = ok(&mut k, &r);
    let on =
        |pc: &str| doc.lines.iter().filter(|l| l.account == "733300" && l.profit_center.as_deref() == Some(pc)).map(|l| l.local).sum::<Decimal>();
    assert_eq!((on("PC-C"), on("PC-A"), on("PC-B")), (dec("-10000"), dec("6000"), dec("4000")));
    assert!(doc.lines.iter().any(|l| l.role == LineRole::ZeroBalance));
    // PC-C's P&L is cleared; the company's P&L is unchanged.
    assert_eq!(pc_bal(&k, "603000", Some("PC-C")) + pc_bal(&k, "733300", Some("PC-C")), Decimal::ZERO);
    assert_eq!(k.state.balance("733300").local, Decimal::ZERO);
    // A second run for the period is refused; reverse and run again.
    let e = plan(&k.config, &k.state, "ASSESS", 2026, 3, d(2026, 6, 30)).expect_err("already posted");
    assert!(format!("{e:?}").contains("already posted"));
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 30), document: doc.number.clone(), reason: s("01") }));
    let again = plan(&k.config, &k.state, "ASSESS", 2026, 3, d(2026, 6, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    ok(&mut k, &again);
}

#[test]
fn gl_167_gl_168_distribution_by_statistical_key_figure() {
    let mut k = split_kernel();
    cycles(&mut k);
    ok(&mut k, &j("JE", d(2026, 6, 10), vec![jpc("603000", "PC-C", "10000"), jl("111400", "-10000")]));
    let r = plan_ok(&k, "DIST");
    let doc = ok(&mut k, &r);
    let on =
        |pc: &str| doc.lines.iter().filter(|l| l.account == "603000" && l.profit_center.as_deref() == Some(pc)).map(|l| l.local).sum::<Decimal>();
    assert_eq!((on("PC-C"), on("PC-A"), on("PC-B")), (dec("-10000"), dec("7500"), dec("2500")));
    assert_eq!(pc_bal(&k, "603000", Some("PC-A")), dec("7500"));
    // Tracing factor: receivers' posted revenue in the period.
    k.config.dims.allocation.cycles.insert(
        s("TRACE"),
        AllocationCycle {
            doc_type: s("JE"),
            iterative: false,
            segments: vec![AllocSegment {
                name: s("ADS"),
                sender_accounts: vec![s("621100")],
                sender_profit_center: s("PC-C"),
                receivers: vec![s("PC-A"), s("PC-B")],
                rule: AllocRule::Posted(vec![s("860500")]),
                method: AllocMethod::Distribution,
            }],
        },
    );
    ok(&mut k, &j("JE", d(2026, 6, 11), vec![jl("111400", "1000"), jpc("860500", "PC-A", "-900"), jpc("860500", "PC-B", "-100")]));
    ok(&mut k, &j("JE", d(2026, 6, 11), vec![jpc("621100", "PC-C", "500"), jl("111400", "-500")]));
    let r = plan_ok(&k, "TRACE");
    let t = ok(&mut k, &r);
    let on = |pc: &str| t.lines.iter().filter(|l| l.account == "621100" && l.profit_center.as_deref() == Some(pc)).map(|l| l.local).sum::<Decimal>();
    assert_eq!((on("PC-A"), on("PC-B")), (dec("450"), dec("50")));
}

#[test]
fn gl_166_iterative_cycle_solves_reciprocal_senders() {
    let mut k = split_kernel();
    let seg = |name: &str, from: &str, to: [&str; 2]| AllocSegment {
        name: s(name),
        sender_accounts: vec![s("603000"), s("733300")],
        sender_profit_center: s(from),
        receivers: vec![s(to[0]), s(to[1])],
        rule: AllocRule::Percent(vec![dec("50"), dec("50")]),
        method: AllocMethod::Assessment { account: s("733300") },
    };
    k.config.dims.allocation.cycles.insert(
        s("RECIP"),
        AllocationCycle {
            doc_type: s("JE"),
            iterative: true,
            segments: vec![seg("S1", "PC-C", ["PC-A", "PC-B"]), seg("S2", "PC-B", ["PC-A", "PC-C"])],
        },
    );
    ok(&mut k, &j("JE", d(2026, 6, 10), vec![jpc("603000", "PC-C", "10000"), jl("111400", "-10000")]));
    let r = plan_ok(&k, "RECIP");
    ok(&mut k, &r);
    // Everything ends with PC-A: 10,000 (within a rounding unit); the senders are empty.
    let pl = |pc: &str| pc_bal(&k, "603000", Some(pc)) + pc_bal(&k, "733300", Some(pc));
    assert!((pl("PC-A") - dec("10000")).abs() <= dec("0.01"), "{}", pl("PC-A"));
    assert!(pl("PC-B").abs() <= dec("0.01") && pl("PC-C").abs() <= dec("0.01"), "{} {}", pl("PC-B"), pl("PC-C"));
}

#[test]
fn gl_130_balance_sheet_adjustment_at_period_end() {
    let mut k = kernel();
    k.config.dims.allocation.bs_adjustment.insert(s("180300"), s("181200"));
    ok(
        &mut k,
        &j(
            "JE",
            d(2026, 6, 1),
            vec![jp("180300", "C-1", "1180"), jpc("860500", "PC-A", "-600"), jpc("860500", "PC-B", "-400"), jl("231520", "-180")],
        ),
    );
    let r = bs_adjustment(&k.config, &k.state, d(2026, 6, 30), "JE").unwrap_or_else(|e| panic!("{e:?}")).expect("adjustment");
    let doc = ok(&mut k, &r);
    let mut got: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.local)).collect();
    got.sort();
    assert_eq!(got, vec![(s("181200"), None, dec("-1180")), (s("181200"), Some(s("PC-A")), dec("708")), (s("181200"), Some(s("PC-B")), dec("472"))]);
    assert_eq!(doc.reverse_on, Some(d(2026, 7, 1)));
}

#[test]
fn assets_b50_cost_flows_across_profit_centres_adjust_the_ledger() {
    let mut k = kernel();
    k.config.dims.cost_centers.insert(s("CC-110"), CostCenter::new(FROM, TO, Some("PC-A")));
    let flows = vec![
        CostFlow { account: s("603000"), sender: s("CC-100"), receiver: s("CC-200"), amount: dec("500") },
        CostFlow { account: s("603000"), sender: s("CC-100"), receiver: s("CC-110"), amount: dec("300") },
    ];
    let r = reconcile(&k.config, d(2026, 6, 30), "JE", &flows).unwrap_or_else(|e| panic!("{e:?}")).expect("one flow crosses");
    let doc = ok(&mut k, &r);
    assert_eq!(dims_of(&doc), vec![row("603000", Some("PC-A"), Some("SEG-1"), "-500"), row("603000", Some("PC-B"), Some("SEG-2"), "500")]);
    let same = reconcile(&k.config, d(2026, 6, 30), "JE", &flows[1..]).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(same.is_none(), "flows within one profit centre do not touch the ledger");
}

/// (account, profit centre, document, company and group currency) of every G/L-view part.
fn view3(doc: &Document) -> Vec<(String, Option<String>, Decimal, Decimal, Decimal)> {
    doc.lines.iter().flat_map(|l| gl_view(l).into_iter().map(move |p| (l.account.clone(), p.profit_center, p.doc, p.local, p.group))).collect()
}

fn v3(account: &str, pc: &str, doc: &str, local: &str, group: &str) -> (String, Option<String>, Decimal, Decimal, Decimal) {
    (s(account), Some(s(pc)), dec(doc), dec(local), dec(group))
}

#[test]
fn gl_124_zero_balancing_in_all_three_currencies() {
    let mut k = split_kernel();
    // USD 100 moved from PC-A to PC-B at 83.00 (group currency USD): the zero-balance lines
    // carry the document, company and group amounts exactly.
    let mut r = journal("JE", d(2026, 6, 1), vec![jpc("600500", "PC-B", "100"), jpc("600500", "PC-A", "-100")]);
    r.currency = s("USD");
    let doc = ok(&mut k, &Request::Journal(r));
    assert_eq!(
        view3(&doc),
        vec![
            v3("600500", "PC-B", "100", "8300", "100"),
            v3("600500", "PC-A", "-100", "-8300", "-100"),
            v3("271600", "PC-A", "100", "8300", "100"),
            v3("271600", "PC-B", "-100", "-8300", "-100"),
        ]
    );
    // USD vendor invoice 1,000 = 333.33 (PC-A) + 666.67 (PC-B): the vendor line splits in the
    // same proportion in every currency, the largest part takes the rounding, every profit
    // centre balances in every currency, no zero-balance line is needed.
    let mut r =
        journal("JE", d(2026, 6, 2), vec![jcc("600500", "CC-100", "333.33"), jcc("603000", "CC-200", "666.67"), jp("220900", "V-1", "-1000")]);
    r.currency = s("USD");
    let inv = ok(&mut k, &Request::Journal(r));
    assert_eq!(inv.lines.len(), 3);
    assert_eq!(view3(&inv)[2..], [v3("220900", "PC-A", "-333.33", "-27666.39", "-333.33"), v3("220900", "PC-B", "-666.67", "-55333.61", "-666.67")]);
    for pc in ["PC-A", "PC-B"] {
        let (mut dc, mut lc, mut gc) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for (_, p, x, y, z) in view3(&inv) {
            if p.as_deref() == Some(pc) {
                (dc, lc, gc) = (dc + x, lc + y, gc + z);
            }
        }
        assert_eq!((dc, lc, gc), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), "{pc}");
    }
    // Zero-balance account balances to zero in the company and in each profit centre after
    // the reversal of the transfer.
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 1), document: doc.number.clone(), reason: s("01") }));
    assert_eq!(pc_bal(&k, "271600", Some("PC-A")), Decimal::ZERO);
    assert_eq!(pc_bal(&k, "271600", Some("PC-B")), Decimal::ZERO);
}

#[test]
fn gl_124_zero_balancing_per_segment_and_profit_centre() {
    let mut k = split_kernel();
    // PC-A and PC-C are both in SEG-1: the segment balances, each profit centre does not, so
    // two zero-balance lines in SEG-1; the segment's G/L view nets to zero.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("603000", "PC-C", "250"), jpc("603000", "PC-A", "-250")]));
    let zb: Vec<_> =
        doc.lines.iter().filter(|l| l.role == LineRole::ZeroBalance).map(|l| (l.profit_center.clone(), l.segment.clone(), l.local)).collect();
    assert_eq!(zb, vec![(Some(s("PC-A")), Some(s("SEG-1")), dec("250")), (Some(s("PC-C")), Some(s("SEG-1")), dec("-250"))]);
    // Across segments: SEG-1 and SEG-2 each balance through their own zero-balance line.
    let doc = ok(&mut k, &j("JE", d(2026, 6, 1), vec![jpc("603000", "PC-B", "75"), jpc("603000", "PC-C", "-75")]));
    let zb: Vec<_> =
        doc.lines.iter().filter(|l| l.role == LineRole::ZeroBalance).map(|l| (l.profit_center.clone(), l.segment.clone(), l.local)).collect();
    assert_eq!(zb, vec![(Some(s("PC-B")), Some(s("SEG-2")), dec("-75")), (Some(s("PC-C")), Some(s("SEG-1")), dec("75"))]);
    let seg = ledger_kernel::dims::reports::balances(&k.config, &k.state, Characteristic::Segment, 2026, d(2027, 3, 31)).unwrap_or_default();
    let t = ledger_kernel::dims::reports::totals(&seg);
    assert_eq!((t.get(&Some(s("SEG-1"))).copied(), t.get(&Some(s("SEG-2"))).copied()), (Some(Decimal::ZERO), Some(Decimal::ZERO)));
}

/// Cycle with two senders on 600500 (distribution) that send 99 % of their amount to each
/// other and 1 % to PC-C.
fn reciprocal(k: &mut Kernel, name: &str, a_to: Vec<&str>, b_to: Vec<&str>, shares: Vec<&str>) {
    let seg = |n: &str, from: &str, to: &[&str]| AllocSegment {
        name: s(n),
        sender_accounts: vec![s("600500")],
        sender_profit_center: s(from),
        receivers: to.iter().map(|r| s(r)).collect(),
        rule: AllocRule::Percent(shares.iter().map(|x| dec(x)).collect()),
        method: AllocMethod::Distribution,
    };
    let segments = vec![seg("S1", "PC-A", &a_to), seg("S2", "PC-B", &b_to)];
    k.config.dims.allocation.cycles.insert(s(name), AllocationCycle { doc_type: s("JE"), iterative: true, segments });
}

#[test]
fn issue_98_iterative_cycle_with_high_mutual_shares_is_solved_exactly() {
    let mut k = split_kernel();
    reciprocal(&mut k, "HIGH", vec!["PC-B", "PC-C"], vec!["PC-A", "PC-C"], vec!["99", "1"]);
    ok(&mut k, &j("JE", d(2026, 6, 10), vec![jpc("600500", "PC-A", "1000"), jl("111400", "-1000")]));
    // sent(A) = 1,000 + 0.99 sent(B), sent(B) = 0.99 sent(A): A receives back all but the
    // 1,000.00 it holds, B passes on all it receives; PC-C ends with the whole 1,000.00.
    let r = plan_ok(&k, "HIGH");
    let Request::Journal(jr) = &r else { panic!("journal expected") };
    let got: Vec<_> = jr.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.amount)).collect();
    assert_eq!(got, vec![(s("600500"), Some(s("PC-A")), dec("-1000.00")), (s("600500"), Some(s("PC-C")), dec("1000.00"))]);
    ok(&mut k, &r);
    assert_eq!(pc_bal(&k, "600500", Some("PC-A")), dec("0"));
    assert_eq!(pc_bal(&k, "600500", Some("PC-B")), dec("0"));
    assert_eq!(pc_bal(&k, "600500", Some("PC-C")), dec("1000"));
}

#[test]
fn issue_98_iterative_cycle_without_outside_receiver_is_refused() {
    // A sends everything to B and B everything back to A: nothing ever leaves the cycle.
    let mut k = split_kernel();
    reciprocal(&mut k, "LOOP", vec!["PC-B"], vec!["PC-A"], vec!["100"]);
    ok(&mut k, &j("JE", d(2026, 6, 10), vec![jpc("600500", "PC-A", "1000"), jl("111400", "-1000")]));
    let e = plan(&k.config, &k.state, "LOOP", 2026, 3, d(2026, 6, 30)).expect_err("singular cycle");
    assert!(format!("{e:?}").contains("has no solution"), "{e:?}");
}

#[test]
fn issue_99_balance_sheet_adjustment_takes_items_open_at_the_key_date() {
    let mut k = kernel();
    k.config.accounts.insert(s("160099"), Account::new("Payables: profit-centre adjustment", AccountKind::Gl, false));
    k.config.dims.allocation.bs_adjustment.insert(s("220900"), s("160099"));
    // Invoice of 10 June (PC-A) paid on 2 July: open on 30 June.
    let inv = ok(&mut k, &j("JE", d(2026, 6, 10), vec![jcc("600500", "CC-100", "1000"), jp("220900", "V-1", "-1000")]));
    // Invoice of 12 June (PC-B) paid on 25 June: cleared by 30 June.
    let paid = ok(&mut k, &j("JE", d(2026, 6, 12), vec![jcc("600500", "CC-200", "400"), jp("220900", "V-1", "-400")]));
    ok(&mut k, &pay(d(2026, 6, 25), vec![item(&paid, 2)], "400"));
    ok(&mut k, &pay(d(2026, 7, 2), vec![item(&inv, 2)], "1000"));
    // Run on 5 July for 30 June: the first invoice is included, the second is not.
    let r = bs_adjustment(&k.config, &k.state, d(2026, 6, 30), "JE").unwrap_or_else(|e| panic!("{e:?}")).expect("adjustment");
    let doc = ok(&mut k, &r);
    let mut got: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.local)).collect();
    got.sort();
    assert_eq!(got, vec![(s("160099"), None, dec("1000")), (s("160099"), Some(s("PC-A")), dec("-1000"))]);
    assert_eq!(doc.date, d(2026, 6, 30));
    assert_eq!(doc.reverse_on, Some(d(2026, 7, 1)));
}
