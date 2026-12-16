//! Dunning and interest posting (the payables and receivables spec WP9). Procedure P15: 15-day interval,
//! level 1 from 1 day, level 2 from 16, level 3 from 31 days in arrears (charge 500, interest).
//! Interest terms "18": 18 % a year, actual/actual, minimum 100, debit items only.

mod apar_common;

use apar_common::*;
use ledger_kernel::dunning::{
    self, BalanceInterestPosting, DunningKey, DunningLevel, DunningNotice, DunningProcedure, InterestPosting, InterestRule, PartnerDunning,
};
use ledger_kernel::interest::ReferenceDate;
use ledger_kernel::items::{ItemData, ItemExtra, ItemRequest};
use ledger_kernel::sample::dec;
use ledger_kernel::settle::{ChangeData, ClearingEx, ClearingExtra};
use ledger_kernel::*;

fn procedure() -> DunningProcedure {
    DunningProcedure {
        interval_days: 15,
        levels: vec![
            DunningLevel { days_in_arrears: 1, payment_deadline_days: 7, ..Default::default() },
            DunningLevel { days_in_arrears: 16, payment_deadline_days: 7, ..Default::default() },
            DunningLevel {
                days_in_arrears: 31,
                payment_deadline_days: 7,
                charge: dec("500"),
                interest: true,
                print_all_items: true,
                ..Default::default()
            },
        ],
        post_charges: true,
        charge_account: Some(s("822400")),
        doc_type: Some(s("MA")),
        ..Default::default()
    }
}

fn dunning_kernel(partners: &[&str]) -> Kernel {
    let mut k = kernel();
    k.config.apar.dunning_procedures.insert(s("P15"), procedure());
    for p in partners {
        k.config.apar.partner_controls.entry(s(p)).or_default().dunning = Some(PartnerDunning { procedure: s("P15"), ..Default::default() });
    }
    k.config.apar.dunning_block_reasons.insert(s("D"), s("Disputed"));
    k.config.apar.dunning_keys.insert(s("MAX1"), DunningKey { max_level: Some(1), separate: false });
    k.config.apar.dunning_keys.insert(s("SEP"), DunningKey { max_level: None, separate: true });
    k
}

fn notice(date: Date, partner: &str) -> Request {
    items(ItemRequest::Dunning(DunningNotice { date, partner: s(partner), area: None, separate: None }))
}

fn interest_rule(k: &mut Kernel) {
    k.config.apar.interest_rules.insert(
        s("18"),
        InterestRule {
            doc_type: s("IN"),
            income_account: s("820800"),
            expense_account: s("821600"),
            reference: ReferenceDate::NetDue,
            credit_early_payment: false,
        },
    );
}

/// APAR-164, 165, 166, 167, 078: invoice 1,18,000 due 1 June. 17 June (16 days): level 2, no
/// charge. 2 July (31 days): level 3 with charge 500 posted Dr C-4 / Cr dunning charges and
/// interest 1,803.95 shown. 10 July: nothing (interval). A disputed residual is never dunned.
#[test]
fn apar_164_dunning_levels_interval_charges() {
    let mut k = dunning_kernel(&["C-4"]);
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    let other = invoice(&mut k, d(2026, 5, 2), "C-4", "10000");
    let pay = ok(
        &mut k,
        &items(ItemRequest::ClearingEx(ClearingEx {
            clearing: clearing(d(2026, 6, 5), "INR", "180300", "C-4", vec![it(&other, 1)], Some(("111400", "8000")), ClearingMode::Full),
            extra: ClearingExtra { differences: vec![(s("QD"), dec("2000"))], ..Default::default() },
        })),
    );
    let disputed = it(&pay, 3);
    assert!(is_open(&k, &disputed));
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    assert_eq!(p.letters.len(), 1);
    let l = &p.letters[0];
    assert_eq!((l.partner.as_str(), l.level, l.charge, l.amount), ("C-4", 2, dec("0"), dec("118000")));
    assert_eq!(l.items.iter().map(|x| (x.item.clone(), x.days_in_arrears, x.level)).collect::<Vec<_>>(), vec![(it(&inv, 1), 16, 2)]);
    assert_eq!(l.payment_deadline, d(2026, 6, 24));
    let n1 = ok(&mut k, &notice(d(2026, 6, 17), "C-4"));
    assert!(n1.lines.is_empty());
    assert_eq!(k.state.apar.dunning.get(&it(&inv, 1)), Some(&(2, d(2026, 6, 17))));
    // Nothing new within the interval.
    assert!(dunning::proposal(&k.config, &k.state, d(2026, 6, 30), &[]).unwrap().letters.is_empty());
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    let l = &p.letters[0];
    assert_eq!((l.level, l.charge, l.interest), (3, dec("500"), dec("1803.95")));
    assert!(l.listed.is_empty() || !l.listed.contains(&disputed));
    let n2 = ok(&mut k, &notice(d(2026, 7, 2), "C-4"));
    assert_eq!(rows(&n2), vec![row("180300", Some("C-4"), "500"), row("822400", None, "-500")]);
    assert_eq!(k.state.apar.letters.get(&(s("C-4"), String::new())), Some(&(d(2026, 7, 2), 3)));
    assert!(dunning::proposal(&k.config, &k.state, d(2026, 7, 10), &[]).unwrap().letters.is_empty());
    assert_eq!(refused(&mut k, &notice(d(2026, 7, 10), "C-4")), Rejection::NothingToPost);
    // Level 3 is the last: after the interval, no change, no letter (unless always send).
    assert!(dunning::proposal(&k.config, &k.state, d(2026, 7, 20), &[]).unwrap().letters.is_empty());
    k.config.apar.dunning_procedures.get_mut("P15").unwrap().levels[2].always_send = true;
    assert_eq!(dunning::proposal(&k.config, &k.state, d(2026, 7, 20), &[]).unwrap().letters.len(), 1);
}

/// APAR-168, 169: an item blocked for dunning is left out; a dunning key caps the level at 1;
/// a "separate" key gets its own letter; items of another dunning area get their own letter;
/// a partner block stops all letters; items below a level's minimum amount are dunned one
/// level lower (issue 198).
#[test]
fn apar_168_blocks_keys_areas_and_minimum() {
    let mut k = dunning_kernel(&["C-4"]);
    let a = invoice(&mut k, d(2026, 5, 2), "C-4", "1000");
    let b = invoice(&mut k, d(2026, 5, 2), "C-4", "2000");
    let c = invoice(&mut k, d(2026, 5, 2), "C-4", "3000");
    let e = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 5, 2),
            "INR",
            vec![
                JournalLine { ext: Some(ItemExtra { dunning_area: Some(s("SPARES")), ..Default::default() }), ..jl("180300", Some("C-4"), "4000") },
                jl("860500", None, "-4000"),
            ],
        ),
    );
    let chg = |item: ItemRef, data: ItemData| items(ItemRequest::ChangeData(ChangeData { date: d(2026, 6, 1), item, data, user: s("AR") }));
    ok(&mut k, &chg(it(&a, 1), ItemData { dunning_block: Some(s("D")), ..Default::default() }));
    ok(&mut k, &chg(it(&b, 1), ItemData { dunning_key: Some(s("MAX1")), ..Default::default() }));
    ok(&mut k, &chg(it(&c, 1), ItemData { dunning_key: Some(s("SEP")), ..Default::default() }));
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    let summary: Vec<_> =
        p.letters.iter().map(|l| (l.area.clone(), l.separate.clone(), l.level, l.items.iter().map(|x| x.item.clone()).collect::<Vec<_>>())).collect();
    assert_eq!(
        summary,
        vec![(None, None, 1, vec![it(&b, 1)]), (None, Some(it(&c, 1)), 2, vec![it(&c, 1)]), (Some(s("SPARES")), None, 2, vec![it(&e, 1)]),]
    );
    ok(&mut k, &items(ItemRequest::Dunning(DunningNotice { date: d(2026, 6, 17), partner: s("C-4"), area: Some(s("SPARES")), separate: None })));
    assert_eq!(k.state.apar.letters.get(&(s("C-4"), s("SPARES"))), Some(&(d(2026, 6, 17), 2)));
    // Minimum amount at level 2: 5,000. The separate item (3,000) is below it and is dunned at
    // level 1 instead (level 1 has no minimum); the SPARES letter waits for its interval.
    k.config.apar.dunning_procedures.get_mut("P15").unwrap().levels[1].min_amount = dec("5000");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    let summary: Vec<_> = p.letters.iter().map(|l| (l.separate.clone(), l.level, l.amount)).collect();
    assert_eq!(summary, vec![(None, 1, dec("2000")), (Some(it(&c, 1)), 1, dec("3000"))]);
    k.config.apar.partner_controls.get_mut("C-4").unwrap().dunning.as_mut().unwrap().block = Some(s("D"));
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    assert!(p.letters.is_empty());
    assert_eq!(p.skipped, vec![(s("C-4"), "dunning block")]);
}

/// Issue 100: a letter of its own (separate dunning key) and the normal letter of the same
/// partner both go out on the same date, in either order: invoice A 1,000 and invoice B 3,000
/// (key SEP), both due 1 June, dunned on 17 June at level 2. Each keeps its own interval.
#[test]
fn issue_100_separate_and_normal_letters_on_the_same_date() {
    for separate_first in [true, false] {
        let mut k = dunning_kernel(&["C-4"]);
        let a = invoice(&mut k, d(2026, 5, 2), "C-4", "1000");
        let b = invoice(&mut k, d(2026, 5, 2), "C-4", "3000");
        ok(
            &mut k,
            &items(ItemRequest::ChangeData(ChangeData {
                date: d(2026, 6, 1),
                item: it(&b, 1),
                data: ItemData { dunning_key: Some(s("SEP")), ..Default::default() },
                user: s("AR"),
            })),
        );
        let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
        let summary: Vec<_> = p.letters.iter().map(|l| (l.separate.clone(), l.level, l.amount)).collect();
        assert_eq!(summary, vec![(None, 2, dec("1000")), (Some(it(&b, 1)), 2, dec("3000"))]);
        let sep = items(ItemRequest::Dunning(DunningNotice { date: d(2026, 6, 17), partner: s("C-4"), area: None, separate: Some(it(&b, 1)) }));
        let normal = notice(d(2026, 6, 17), "C-4");
        let order = if separate_first { [&sep, &normal] } else { [&normal, &sep] };
        for r in order {
            ok(&mut k, r);
        }
        assert_eq!(k.state.apar.dunning.get(&it(&a, 1)), Some(&(2, d(2026, 6, 17))));
        assert_eq!(k.state.apar.dunning.get(&it(&b, 1)), Some(&(2, d(2026, 6, 17))));
        assert_eq!(k.state.apar.letters.get(&(s("C-4"), String::new())), Some(&(d(2026, 6, 17), 2)));
        assert_eq!(k.state.apar.separate_letters.get(&it(&b, 1)), Some(&(d(2026, 6, 17), 2)));
        // Both wait for the interval.
        assert!(dunning::proposal(&k.config, &k.state, d(2026, 6, 30), &[]).unwrap().letters.is_empty());
    }
}

/// Issue 118: the linked vendor's open credit is taken into account once over the customer's
/// letters, normal letter first. C-3: invoice 1,18,000 and invoice 40,000 in area SPARES, both
/// due 1 June; V-3 credit 50,000: normal letter 1,18,000 - 50,000 = 68,000, SPARES 40,000
/// (total 1,08,000). With a V-3 credit of 1,30,000 the normal letter is covered (no letter)
/// and SPARES is dunned for 40,000 - 12,000 = 28,000.
#[test]
fn issue_118_netting_credit_used_once_over_dunning_areas() {
    for (credit, expected) in [
        ("50000", vec![(None, dec("68000"), dec("-50000")), (Some(s("SPARES")), dec("40000"), dec("0"))]),
        ("130000", vec![(Some(s("SPARES")), dec("28000"), dec("-12000"))]),
    ] {
        let mut k = dunning_kernel(&["C-3"]);
        invoice(&mut k, d(2026, 5, 2), "C-3", "118000");
        ok(
            &mut k,
            &jr(
                "SI",
                d(2026, 5, 2),
                "INR",
                vec![
                    JournalLine {
                        ext: Some(ItemExtra { dunning_area: Some(s("SPARES")), ..Default::default() }),
                        ..jl("180300", Some("C-3"), "40000")
                    },
                    jl("860500", None, "-40000"),
                ],
            ),
        );
        vendor_invoice(&mut k, d(2026, 6, 1), "V-3", credit);
        let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[s("C-3")]).unwrap();
        let got: Vec<_> = p.letters.iter().map(|l| (l.area.clone(), l.amount, l.netted)).collect();
        assert_eq!(got, expected, "credit {credit}");
    }
}

/// Issue 198: below a level's minimum amount the items are dunned one level lower. Level 2
/// minimum 5,000; invoice 3,000 due 1 June, run on 17 June (16 days, level 2): letter at
/// level 1 for 3,000, item recorded at level 1. With a level-1 minimum of 5,000 as well there
/// is no letter.
#[test]
fn issue_198_below_minimum_dunned_one_level_lower() {
    let mut k = dunning_kernel(&["C-4"]);
    k.config.apar.dunning_procedures.get_mut("P15").unwrap().levels[1].min_amount = dec("5000");
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "3000");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    let summary: Vec<_> =
        p.letters.iter().map(|l| (l.level, l.amount, l.items.iter().map(|x| (x.item.clone(), x.level)).collect::<Vec<_>>())).collect();
    assert_eq!(summary, vec![(1, dec("3000"), vec![(it(&inv, 1), 1)])]);
    k.config.apar.dunning_procedures.get_mut("P15").unwrap().levels[0].min_amount = dec("5000");
    assert!(dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap().letters.is_empty());
    k.config.apar.dunning_procedures.get_mut("P15").unwrap().levels[0].min_amount = dec("0");
    ok(&mut k, &notice(d(2026, 6, 17), "C-4"));
    assert_eq!(k.state.apar.dunning.get(&it(&inv, 1)), Some(&(1, d(2026, 6, 17))));
    assert_eq!(k.state.apar.letters.get(&(s("C-4"), String::new())), Some(&(d(2026, 6, 17), 1)));
}

/// APAR-170: an account with the lawyer gets notification letters only: levels stay, no
/// charges.
#[test]
fn apar_170_legal_dunning() {
    let mut k = dunning_kernel(&["C-4"]);
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    ok(&mut k, &notice(d(2026, 6, 17), "C-4"));
    k.config.apar.partner_controls.get_mut("C-4").unwrap().dunning.as_mut().unwrap().legal_since = Some(d(2026, 6, 20));
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    let l = &p.letters[0];
    assert_eq!((l.legal, l.level, l.charge), (true, 2, dec("0")));
    let n = ok(&mut k, &notice(d(2026, 7, 2), "C-4"));
    assert!(n.lines.is_empty());
    assert_eq!(k.state.apar.dunning.get(&it(&inv, 1)), Some(&(2, d(2026, 7, 2))));
}

/// APAR-171, APAR-062, APAR-059, APAR-155: a vendor with a debit balance is dunned; the linked
/// vendor's open credit 50,000 reduces what C-3 is dunned for (1,18,000 -> 68,000); branch
/// items are dunned to the head office; a payment on the bank clearing account tagged with the
/// customer stops its letter.
#[test]
fn apar_171_vendors_netting_head_office_and_pending_payments() {
    let mut k = dunning_kernel(&["V-1", "C-3", "H-1", "C-4"]);
    let deb = ok(&mut k, &jr("PI", d(2026, 5, 2), "INR", vec![jl("220900", Some("V-1"), "7000"), jl("600500", None, "-7000")]));
    invoice(&mut k, d(2026, 5, 2), "C-3", "118000");
    vendor_invoice(&mut k, d(2026, 6, 1), "V-3", "50000");
    let br = invoice(&mut k, d(2026, 5, 2), "B-1", "9000");
    invoice(&mut k, d(2026, 5, 2), "C-4", "5000");
    ok(&mut k, &jr("JE", d(2026, 6, 15), "INR", vec![jl("111400", None, "5000"), jl("123600", Some("C-4"), "-5000")]));
    let p = dunning::proposal(&k.config, &k.state, d(2026, 6, 17), &[]).unwrap();
    let by: std::collections::BTreeMap<_, _> = p.letters.iter().map(|l| (l.partner.clone(), l)).collect();
    assert_eq!(by["V-1"].items[0].item, it(&deb, 1));
    assert_eq!((by["C-3"].amount, by["C-3"].netted), (dec("68000"), dec("-50000")));
    assert_eq!(by["H-1"].items[0].item, it(&br, 1));
    assert!(!by.contains_key("C-4") && !by.contains_key("B-1"));
    assert_eq!(p.skipped, vec![(s("C-4"), "payment received, not yet cleared")]);
}

/// APAR-173, APAR-174: interest 1,18,000 x 18 % x 31 / 365 = 1,803.95 to 2 July, posted Dr
/// C-4 / Cr interest income referring to the invoice; the run to 31 July charges only 2-31
/// July: 1,18,000 x 18 % x 29 / 365 = 1,687.56. Reversing that posting lets it run again.
#[test]
fn apar_173_interest_posted_once_per_period() {
    let mut k = kernel();
    interest_rule(&mut k);
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    let ip = |date: Date| items(ItemRequest::Interest(InterestPosting { date, partner: s("C-4"), key_date: date }));
    let a = ok(&mut k, &ip(d(2026, 7, 2)));
    assert_eq!(rows(&a), vec![row("180300", Some("C-4"), "1803.95"), row("820800", None, "-1803.95")]);
    assert_eq!(a.lines[0].invoice_ref, Some(it(&inv, 1)));
    assert_eq!(k.state.apar.interest_to(&it(&inv, 1)), Some(d(2026, 7, 2)));
    let b = ok(&mut k, &ip(d(2026, 7, 31)));
    assert_eq!(rows(&b), vec![row("180300", Some("C-4"), "1687.56"), row("820800", None, "-1687.56")]);
    assert_eq!(refused(&mut k, &ip(d(2026, 7, 31))), Rejection::NothingToPost);
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 7, 31), document: b.number.clone(), reason: s("01") }));
    let c = ok(&mut k, &ip(d(2026, 7, 31)));
    assert_eq!(rows(&c), rows(&b));
    // The interest items themselves never earn interest.
    let plan = dunning::interest_plan(&k.config, &k.state, "C-4", d(2026, 8, 31)).unwrap();
    assert_eq!(plan.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), vec![it(&inv, 1)]);
}

/// APAR-174: an invoice due 1 June paid on 12 May earns credit interest for 20 days:
/// 1,18,000 x 18 % x 20 / 365 = 1,163.84, Cr C-4 / Dr interest expense.
#[test]
fn apar_174_credit_interest_for_early_payment() {
    let mut k = kernel();
    interest_rule(&mut k);
    k.config.apar.interest_rules.get_mut("18").unwrap().credit_early_payment = true;
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 5, 12), "INR", "180300", "C-4", vec![it(&inv, 1)], Some(("111400", "118000")), ClearingMode::Full)),
    );
    let a = ok(&mut k, &items(ItemRequest::Interest(InterestPosting { date: d(2026, 6, 30), partner: s("C-4"), key_date: d(2026, 6, 30) })));
    assert_eq!(rows(&a), vec![row("180300", Some("C-4"), "-1163.84"), row("821600", None, "1163.84")]);
}

/// APAR-175: interest from the posting date (2 May) instead of the net due date: to 1 June,
/// 1,18,000 x 18 % x 30 / 365 = 1,745.75.
#[test]
fn apar_175_reference_date_variants() {
    let mut k = kernel();
    interest_rule(&mut k);
    k.config.apar.interest_rules.get_mut("18").unwrap().reference = ReferenceDate::PostingDate;
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    let plan = dunning::interest_plan(&k.config, &k.state, "C-4", d(2026, 6, 1)).unwrap();
    assert_eq!(plan, vec![(it(&inv, 1), d(2026, 5, 2), d(2026, 6, 1), dec("1745.75"))]);
}

/// APAR-177: interest we owe a supplier paid 30 days late (due 1 June, paid 1 July):
/// 1,00,000 x 18 % x 30 / 365 = 1,479.45, Dr interest expense / Cr V-6.
#[test]
fn apar_177_vendor_interest_on_arrears() {
    let mut k = kernel();
    interest_rule(&mut k);
    k.config.partners.get_mut("V-6").unwrap().interest = Some(s("18"));
    let inv = vendor_invoice(&mut k, d(2026, 5, 2), "V-6", "100000");
    ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 7, 1), "INR", "220900", "V-6", vec![it(&inv, 1)], Some(("111400", "100000")), ClearingMode::Full)),
    );
    let a = ok(&mut k, &items(ItemRequest::Interest(InterestPosting { date: d(2026, 7, 31), partner: s("V-6"), key_date: d(2026, 7, 31) })));
    assert_eq!(rows(&a), vec![row("220900", Some("V-6"), "-1479.45"), row("821600", None, "1479.45")]);
}

/// APAR-176: balance interest on C-4's account for June: 1,00,000 from 1 June, 50,000 paid on
/// 16 June. Days 2-16 June at 1,00,000 (15 days) and 17-30 June at 50,000 (14 days), 12 %:
/// 493.1507 + 230.1370 = 723.29, Dr C-4 / Cr interest income.
#[test]
fn apar_176_balance_interest() {
    let mut k = kernel();
    invoice(&mut k, d(2026, 6, 1), "C-4", "100000");
    ok(&mut k, &Request::Clearing(clearing(d(2026, 6, 16), "INR", "180300", "C-4", vec![], Some(("111400", "50000")), ClearingMode::OnAccount)));
    let r = BalanceInterestPosting {
        date: d(2026, 6, 30),
        doc_type: s("IN"),
        account: s("180300"),
        partner: Some(s("C-4")),
        from: d(2026, 5, 31),
        to: d(2026, 6, 30),
        debit_rate: dec("12"),
        credit_rate: dec("6"),
        day_count: DayCount::ActualActual,
        income_account: s("820800"),
        expense_account: s("821600"),
        basis: dunning::InterestDateBasis::ValueDate,
    };
    let segs = dunning::balance_interest(&k.config, &k.state, &r).unwrap();
    assert_eq!(
        segs.iter().map(|x| (x.0, x.1, x.2)).collect::<Vec<_>>(),
        vec![(d(2026, 6, 1), d(2026, 6, 16), dec("100000")), (d(2026, 6, 16), d(2026, 6, 30), dec("50000"))]
    );
    let a = ok(&mut k, &items(ItemRequest::BalanceInterest(r)));
    assert_eq!(rows(&a), vec![row("180300", Some("C-4"), "723.29"), row("820800", None, "-723.29")]);
}

/// Issue #254 (APAR-166): a percentage charge replaces the fixed charge, and a level can ask
/// for a minimum percentage of the open items. Invoice 1,00,000 due 1 June (31 days late on
/// 2 July, level 3) and invoice 50,000 due 1 August (not due): open items 1,50,000.
#[test]
fn issue_254_percentage_charge_replaces_fixed_and_minimum_percentage() {
    let mut k = dunning_kernel(&["C-4"]);
    invoice(&mut k, d(2026, 5, 2), "C-4", "100000");
    invoice(&mut k, d(2026, 7, 2), "C-4", "50000");
    fn lv3(k: &mut Kernel) -> &mut DunningLevel {
        &mut k.config.apar.dunning_procedures.get_mut("P15").expect("P15").levels[2]
    }
    // Fixed 500 and 1 %: the charge is 1 % of the dunned 1,00,000 = 1,000 (not 1,500).
    lv3(&mut k).charge_pct = dec("1");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    assert_eq!((p.letters[0].level, p.letters[0].charge), (3, dec("1000")));
    // Without a percentage the fixed 500 stays.
    lv3(&mut k).charge_pct = dec("0");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    assert_eq!(p.letters[0].charge, dec("500"));
    // Minimum percentage: 1,00,000 is 66.67 % of 1,50,000. At 70 % level 3 is not reached and
    // the item drops to level 2 (no charge there), like the minimum amount; at 66 % level 3.
    lv3(&mut k).min_pct = dec("70");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    assert_eq!((p.letters[0].level, p.letters[0].charge), (2, dec("0")));
    lv3(&mut k).min_pct = dec("66");
    let p = dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap();
    assert_eq!((p.letters[0].level, p.letters[0].charge), (3, dec("500")));
    // A minimum percentage on level 1 too (70 %): no letter at all.
    lv3(&mut k).min_pct = dec("70");
    k.config.apar.dunning_procedures.get_mut("P15").expect("P15").levels.iter_mut().for_each(|l| l.min_pct = dec("70"));
    assert!(dunning::proposal(&k.config, &k.state, d(2026, 7, 2), &[]).unwrap().letters.is_empty());
}
