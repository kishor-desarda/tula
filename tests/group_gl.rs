//! Multi-company and inter-company: cross-company postings, trading partner, reversal and
//! change of linked documents, intercompany reconciliation (the general-ledger spec WP10), and
//! cross-company payments (the payables and receivables spec WP11).

mod group_common;

use group_common::*;
use ledger_kernel::gl::changes;
use ledger_kernel::gl::model::{ChangeField, FieldChange, FieldChanges, GlRequest};
use ledger_kernel::group::report::ReconStatus;
use ledger_kernel::group::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn charge(amount: &str) -> CrossCompany {
    CrossCompany {
        date: NOV10,
        currency: s("INR"),
        text: s("Shared services November"),
        reference: Some(s("SS-11")),
        doc_type: None,
        parts: vec![
            CompanyLines { company: s("PM01"), lines: vec![jl("976000", None, &format!("-{amount}"))] },
            CompanyLines { company: s("PM02"), lines: vec![jl("600500", None, amount)] },
        ],
    }
}

#[test]
fn gl_052_cross_company_posting_with_automatic_clearing_lines() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.cross_company(&charge("100000")));
    assert_eq!(docs.len(), 2);
    let (a, b) = (doc_of(&docs, "PM01", 0), doc_of(&docs, "PM02", 0));
    // PM01: Cr inter-company revenue, Dr due from PM02; PM02: Dr expense, Cr due to PM01.
    assert_eq!(lines(a), vec![row("976000", None, Some("PM02"), "-100000.00"), row("273000", None, Some("PM02"), "100000.00")]);
    assert_eq!(lines(b), vec![row("600500", None, Some("PM01"), "100000.00"), row("276010", None, Some("PM01"), "-100000.00")]);
    assert_eq!((a.company.as_str(), b.company.as_str()), ("PM01", "PM02"));
    // One transaction number links both; each document knows its part.
    let (la, lb) = (link(a), link(b));
    assert_eq!(la.transaction, "IC0000000001");
    assert_eq!(lb.transaction, la.transaction);
    assert_eq!((la.part, lb.part, la.parts), (1, 2, 2));
    assert_eq!(la.kind, GroupKind::CrossCompany);
    assert_eq!(la.companies, vec![s("PM01"), s("PM02")]);
    let t = g.transaction("IC0000000001").expect("transaction");
    assert_eq!(t.parts, vec![(s("PM01"), a.number.clone()), (s("PM02"), b.number.clone())]);
    assert!(a.verify() && b.verify());
    assert_eq!(bal(&g, "PM01", "273000"), dec("100000"));
    assert_eq!(bal(&g, "PM02", "276010"), dec("-100000"));
}

#[test]
fn gl_052_a_refused_part_or_missing_pair_posts_nothing() {
    let mut g = group();
    // A part that its company refuses (unknown account): no company posts anything.
    let mut bad = charge("100000");
    bad.parts[1].lines.push(jl("999999", None, "1"));
    bad.parts[0].lines.push(jl("976000", None, "-1"));
    let e = refused(&mut g, |g| g.cross_company(&bad));
    assert!(matches!(e, GroupRejection::Part { ref company, rejection: Rejection::UnknownAccount(_) } if company == "PM02"), "{e:?}");
    // Missing pair accounts are refused before anything is built.
    g.config.clearing.retain(|p| p.company != "PM02");
    let e = refused(&mut g, |g| g.cross_company(&charge("100000")));
    assert_eq!(e, GroupRejection::NoPairAccounts { company: s("PM02"), partner: s("PM01") });
    let e = refused(&mut g, |g| g.cross_company(&CrossCompany { parts: vec![charge("1").parts[0].clone()], ..charge("1") }));
    assert_eq!(e, GroupRejection::Invalid("a cross-company posting needs two companies"));
}

#[test]
fn assets_b51_cross_company_cost_allocation_keeps_cost_centres() {
    let mut g = group();
    let alloc = CrossCompany {
        parts: vec![
            CompanyLines { company: s("PM01"), lines: vec![JournalLine { cost_center: Some(s("CC-IT")), ..jl("600500", None, "-25000") }] },
            CompanyLines { company: s("PM02"), lines: vec![JournalLine { cost_center: Some(s("CC-PLANT")), ..jl("600500", None, "25000") }] },
        ],
        ..charge("0")
    };
    let docs = ok(&mut g, |g| g.cross_company(&alloc));
    let (a, b) = (doc_of(&docs, "PM01", 0), doc_of(&docs, "PM02", 0));
    assert_eq!(lines(a), vec![row("600500", None, Some("PM02"), "-25000.00"), row("273000", None, Some("PM02"), "25000.00")]);
    assert_eq!(lines(b), vec![row("600500", None, Some("PM01"), "25000.00"), row("276010", None, Some("PM01"), "-25000.00")]);
    assert_eq!(a.lines[0].cost_center.as_deref(), Some("CC-IT"));
    assert_eq!(b.lines[0].cost_center.as_deref(), Some("CC-PLANT"));
}

#[test]
fn gl_054_reversal_reverses_all_parts_and_refuses_one_part_alone() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.cross_company(&charge("100000")));
    let a = doc_of(&docs, "PM01", 0).clone();
    // Reversing PM01's part alone is refused by its own kernel.
    let alone = Request::Reversal(Reversal { date: NOV10, document: a.number.clone(), reason: s("01") });
    let e = refused(&mut g, |g| g.execute("PM01", &alone));
    assert_eq!(e, GroupRejection::Part { company: s("PM01"), rejection: Rejection::CrossCompanyPart(s("IC0000000001")) });
    // The group reverses both, latest first, as one reversal transaction.
    let rev = ok(&mut g, |g| g.reverse("IC0000000001", NOV10, "01"));
    assert_eq!(rev.len(), 2);
    assert_eq!(rev[0].0, "PM02");
    let (ra, rb) = (doc_of(&rev, "PM01", 0), doc_of(&rev, "PM02", 0));
    assert_eq!(ra.reverses.as_deref(), Some(a.number.as_str()));
    assert_eq!(lines(ra), vec![row("976000", None, Some("PM02"), "100000.00"), row("273000", None, Some("PM02"), "-100000.00")]);
    assert_eq!(lines(rb), vec![row("600500", None, Some("PM01"), "-100000.00"), row("276010", None, Some("PM01"), "100000.00")]);
    assert_eq!(link(ra).kind, GroupKind::Reversal);
    assert_eq!(link(ra).reverses.as_deref(), Some("IC0000000001"));
    assert_eq!(g.transaction("IC0000000001").and_then(|t| t.reversed_by.clone()), Some(link(ra).transaction.clone()));
    for (c, acc) in [("PM01", "273000"), ("PM02", "276010"), ("PM02", "600500")] {
        assert_eq!(bal(&g, c, acc), dec("0"));
    }
    let e = refused(&mut g, |g| g.reverse("IC0000000001", NOV10, "01"));
    assert_eq!(e, GroupRejection::AlreadyReversed(s("IC0000000002")));
    let e = refused(&mut g, |g| g.reverse("IC0000000002", NOV10, "01"));
    assert_eq!(e, GroupRejection::Invalid("only a posting transaction can be reversed"));
}

#[test]
fn gl_054_group_reversal_is_refused_whole_when_one_part_cannot_be_reversed() {
    let mut g = group();
    ok(&mut g, |g| g.cross_company(&charge("100000")));
    // PM02's reversal date is not allowed by reason 01 (same date only): nothing is reversed.
    let e = refused(&mut g, |g| g.reverse("IC0000000001", NOV20, "01"));
    assert!(matches!(e, GroupRejection::Part { rejection: Rejection::ReversalDateNotAllowed { .. }, .. }), "{e:?}");
    ok(&mut g, |g| g.reverse("IC0000000001", NOV20, "02"));
}

#[test]
fn gl_055_change_of_header_applies_to_all_linked_documents() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.cross_company(&charge("100000")));
    g.context.user = Some(s("CLERK1"));
    let ch = ok(&mut g, |g| g.change_fields("IC0000000001", NOV20, &[(ChangeField::Reference, Some(s("SS-11/REV")))]));
    assert_eq!(ch.len(), 2);
    assert_eq!(link(&ch[0].1).kind, GroupKind::Change);
    assert_eq!(link(&ch[0].1).refers.as_deref(), Some("IC0000000001"));
    for (c, d) in &docs {
        let st = &g.companies[c].state;
        assert_eq!(changes::current(st, d, None, &ChangeField::Reference), Some(s("SS-11/REV")), "{c}");
        assert!(d.verify(), "the posted document is unchanged");
    }
    // A change refused in one company (no rule for the header text there) changes nothing.
    if let Some(k) = g.companies.get_mut("PM02") {
        k.config.gl.change_rules.retain(|r| r.field != ChangeField::HeaderText);
    }
    let e = refused(&mut g, |g| g.change_fields("IC0000000001", NOV20, &[(ChangeField::HeaderText, Some(s("x")))]));
    assert!(matches!(e, GroupRejection::Part { ref company, .. } if company == "PM02"), "{e:?}");
    // Changes are records: the transaction is still reversed as a whole.
    ok(&mut g, |g| g.reverse("IC0000000001", NOV10, "01"));
}

#[test]
fn gl_056_trading_partner_from_the_partner_master_on_single_company_postings() {
    let mut g = group();
    // Invoice to PM02 as a customer in PM01's own books: the customer line and the revenue
    // carry PM02; an invoice to an outside customer carries none.
    let inv = ok(&mut g, |g| g.execute("PM01", &jr("JE", NOV10, vec![jl("180300", Some("C-PM02"), "50000"), jl("860500", None, "-50000")])));
    assert_eq!(lines(&inv), vec![row("180300", Some("C-PM02"), Some("PM02"), "50000.00"), row("860500", None, Some("PM02"), "-50000.00")]);
    let ext = ok(&mut g, |g| g.execute("PM01", &jr("JE", NOV10, vec![jl("180300", Some("C-1"), "50000"), jl("860500", None, "-50000")])));
    assert!(ext.lines.iter().all(|l| l.trading_partner.is_none()));
    // Typed on a G/L line it is kept; the reversal mirrors every trading partner.
    let typed = JournalLine { trading_partner: Some(s("PM02")), ..jl("600500", None, "700") };
    let m = ok(&mut g, |g| g.execute("PM01", &jr("JE", NOV10, vec![typed, jl("111400", None, "-700")])));
    assert_eq!(lines(&m), vec![row("600500", None, Some("PM02"), "700.00"), row("111400", None, None, "-700.00")]);
    let rev = ok(&mut g, |g| g.execute("PM01", &Request::Reversal(Reversal { date: NOV10, document: inv.number.clone(), reason: s("01") })));
    assert_eq!(lines(&rev), vec![row("180300", Some("C-PM02"), Some("PM02"), "-50000.00"), row("860500", None, Some("PM02"), "50000.00")]);
}

#[test]
fn gl_057_intercompany_reconciliation_matches_and_lists_differences() {
    let mut g = group();
    ok(&mut g, |g| g.cross_company(&charge("100000")));
    let r = g.reconcile(NOV20);
    assert_eq!(r.len(), 1);
    let p = &r[0];
    assert_eq!((p.company.as_str(), p.partner.as_str()), ("PM01", "PM02"));
    // 1,00,000 INR at 83 = 1,204.82 USD on both sides.
    assert_eq!((p.balance, p.partner_balance, p.difference), (dec("1204.82"), dec("-1204.82"), dec("0.00")));
    assert_eq!((p.pl, p.partner_pl, p.pl_difference), (dec("-1204.82"), dec("1204.82"), dec("0.00")));
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].status, ReconStatus::Matched);
    assert_eq!(p.items[0].key, "IC0000000001");
    assert!(p.differences().is_empty());
    assert_eq!(p.open_items.len(), 2, "both clearing lines are open items");

    // PM02 alone books 500 more on its payable to PM01 (trading partner typed): a difference
    // of 500 INR, posted by one company only.
    let extra = JournalLine { trading_partner: Some(s("PM01")), ..jl("276010", None, "-500") };
    ok(&mut g, |g| g.execute("PM02", &jr("JE", NOV20, vec![jl("600500", None, "500"), extra])));
    let r = g.reconcile(NOV20);
    let p = &r[0];
    assert_eq!(p.difference, dec("-6.02"));
    let diffs = p.differences();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].status, ReconStatus::OnlyInPartner);
    assert_eq!(diffs[0].partner_amount, dec("-500.00"));
    assert_eq!(diffs[0].reason, "posted by one company only");
    // At a key date before it the pair agrees.
    assert!(g.reconcile(NOV10)[0].differences().is_empty());
}

#[test]
fn gl_057_reconciliation_uses_current_header_reference() {
    let mut g = group();
    let tp = |acc: &str, amount: &str, partner: &str| JournalLine { trading_partner: Some(s(partner)), ..jl(acc, None, amount) };
    let post = |g: &mut Group, company: &str, reference: &str, lines| {
        let mut req = jr("JE", NOV10, lines);
        if let Request::Journal(j) = &mut req {
            j.reference = Some(s(reference));
        }
        ok(g, |g| g.execute(company, &req))
    };
    let a = post(&mut g, "PM01", "DN-7", vec![tp("273000", "3000", "PM02"), tp("976000", "-3000", "PM02")]);
    let b = post(&mut g, "PM02", "DN-8", vec![tp("600500", "2900", "PM01"), tp("276010", "-2900", "PM01")]);
    assert_eq!(lines(&a), vec![row("273000", None, Some("PM02"), "3000.00"), row("976000", None, Some("PM02"), "-3000.00")]);
    assert_eq!(lines(&b), vec![row("600500", None, Some("PM01"), "2900.00"), row("276010", None, Some("PM01"), "-2900.00")]);
    let before = g.reconcile(NOV20);
    assert_eq!(before[0].items.iter().map(|i| i.status).collect::<Vec<_>>(), [ReconStatus::OnlyInCompany, ReconStatus::OnlyInPartner]);

    g.context.user = Some(s("CLERK1"));
    let edit = |doc: &Document, value| {
        let change = FieldChange { document: doc.number.clone(), line: None, field: ChangeField::Reference, value };
        Request::Gl(GlRequest::ChangeFields(FieldChanges { date: NOV20, changes: vec![change] }))
    };
    ok(&mut g, |g| g.execute("PM02", &edit(&b, Some(s("DN-7")))));
    let after = g.reconcile(NOV20);
    assert_eq!(after[0].items.len(), 1);
    let item = &after[0].items[0];
    assert_eq!(item.status, ReconStatus::AmountDiffers);
    assert_eq!((item.amount, item.partner_amount), (dec("3000.00"), dec("-2900.00")));
    assert_eq!(g.companies["PM02"].state.documents[&b.number].reference.as_deref(), Some("DN-8"));

    // Clearing the original matching reference must not restore its posted value.
    ok(&mut g, |g| g.execute("PM01", &edit(&a, None)));
    assert_eq!(g.reconcile(NOV20), before);
}

#[test]
fn gl_057_reconciliation_by_reference_amount_and_exchange_rates() {
    // PM02 translates at 82 INR per USD, PM01 at 83.
    let mut g = group_with(Some("82"));
    ok(&mut g, |g| g.cross_company(&charge("100000")));
    // Two postings each company made on its own: same reference but different amounts, and
    // matching amounts without reference.
    let tp = |acc: &str, amount: &str, partner: &str| JournalLine { trading_partner: Some(s(partner)), ..jl(acc, None, amount) };
    let mut a = jr("JE", NOV20, vec![tp("273000", "3000", "PM02"), jl("976000", None, "-3000")]);
    let mut b = jr("JE", NOV20, vec![jl("600500", None, "2900"), tp("276010", "-2900", "PM01")]);
    for r in [&mut a, &mut b] {
        if let Request::Journal(j) = r {
            j.reference = Some(s("DN-7"));
        }
    }
    ok(&mut g, |g| g.execute("PM01", &a));
    ok(&mut g, |g| g.execute("PM02", &b));
    ok(&mut g, |g| g.execute("PM01", &jr("JE", NOV20, vec![tp("273000", "1200", "PM02"), jl("976000", None, "-1200")])));
    ok(&mut g, |g| g.execute("PM02", &jr("JE", NOV20, vec![jl("600500", None, "1200"), tp("276010", "-1200", "PM01")])));
    let r = g.reconcile(NOV20);
    let st: Vec<ReconStatus> = r[0].items.iter().map(|i| i.status).collect();
    assert_eq!(st, vec![ReconStatus::ExchangeDifference, ReconStatus::AmountDiffers, ReconStatus::ExchangeDifference]);
    let by_ref = &r[0].items[1];
    assert_eq!((by_ref.amount, by_ref.partner_amount), (dec("3000.00"), dec("-2900.00")));
    // 1,00,000 INR: 1,204.82 USD at 83, 1,219.51 USD at 82.
    assert_eq!((r[0].items[0].group, r[0].items[0].partner_group), (dec("1204.82"), dec("-1219.51")));
}

#[test]
fn gl_057_open_items_follow_the_reconciliation_key_date() {
    use ledger_kernel::group::report::OpenIcItem;

    let mut g = group();
    let inv = vendor_invoice(&mut g, "PM01", "V-PM02", "100000");
    assert_eq!(lines(&inv), vec![row("220900", Some("V-PM02"), Some("PM02"), "-100000.00"), row("600500", None, Some("PM02"), "100000.00")]);
    let item = ItemRef { document: inv.number, line: 1 };
    let payment = Request::Clearing(Clearing {
        date: NOV20,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("220900"),
        partner: Some(s("V-PM02")),
        items: vec![item.clone()],
        bank: Some((s("111400"), dec("100000"))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    });
    let paid = ok(&mut g, |g| g.execute("PM01", &payment));
    assert_eq!(lines(&paid), vec![row("111400", None, None, "-100000.00"), row("220900", Some("V-PM02"), Some("PM02"), "100000.00")]);
    assert!(paid.clears.contains(&item));

    assert!(g.reconcile(d(2026, 11, 9)).is_empty());
    assert!(g.reconcile(NOV20)[0].open_items.is_empty());
    assert_eq!(
        g.reconcile(NOV10)[0].open_items,
        vec![OpenIcItem { company: s("PM01"), item, account: s("220900"), currency: s("INR"), amount: dec("-100000.00"), group: dec("-1204.82") }]
    );
}

fn vendor_invoice(g: &mut Group, company: &str, vendor: &str, amount: &str) -> Document {
    let v = JournalLine { terms: Some(s("N30")), ..jl("220900", Some(vendor), &format!("-{amount}")) };
    ok(g, |g| g.execute(company, &jr("JE", NOV10, vec![v, jl("600500", None, amount)])))
}

fn pay_for(owner: &str, account: &str, partner: &str, items: Vec<ItemRef>, amount: &str) -> CrossPayment {
    CrossPayment {
        date: NOV20,
        currency: s("INR"),
        paying_company: s("PM01"),
        bank_account: s("111400"),
        doc_type: None,
        text: s("Central payment"),
        reference: None,
        owners: vec![OwnerItems {
            company: s(owner),
            account: s(account),
            partner: Some(s(partner)),
            items,
            amount: dec(amount),
            mode: ClearingMode::Full,
            doc_type: s("PY"),
            reason: None,
        }],
    }
}

#[test]
fn apar_098_one_company_pays_the_vendor_of_another() {
    let mut g = group();
    let inv = vendor_invoice(&mut g, "PM02", "V-1", "100000");
    let item = ItemRef { document: inv.number.clone(), line: 1 };
    let docs = ok(&mut g, |g| g.cross_payment(&pay_for("PM02", "220900", "V-1", vec![item.clone()], "100000")));
    let (owner, payer) = (doc_of(&docs, "PM02", 0), doc_of(&docs, "PM01", 0));
    // PM02 clears its vendor against the payable to PM01; PM01 pays from its bank and gets a
    // receivable from PM02.
    assert_eq!(lines(owner), vec![row("276010", None, Some("PM01"), "-100000.00"), row("220900", Some("V-1"), None, "100000.00")]);
    assert_eq!(lines(payer), vec![row("111400", None, None, "-100000.00"), row("273000", None, Some("PM02"), "100000.00")]);
    assert!(owner.clears.contains(&item));
    assert!(!g.companies["PM02"].state.open.contains(&item));
    assert_eq!(link(owner).kind, GroupKind::Payment);
    assert_eq!(link(owner).transaction, link(payer).transaction);
    assert!(g.reconcile(NOV20)[0].differences().is_empty());
}

#[test]
fn apar_098_one_company_receives_for_another_and_pays_for_two_items() {
    let mut g = group();
    let c1 = ok(&mut g, |g| {
        g.execute(
            "PM02",
            &jr("JE", NOV10, vec![JournalLine { terms: Some(s("N30")), ..jl("180300", Some("C-1"), "60000") }, jl("860500", None, "-60000")]),
        )
    });
    let c2 = ok(&mut g, |g| {
        g.execute(
            "PM02",
            &jr("JE", NOV10, vec![JournalLine { terms: Some(s("N30")), ..jl("180300", Some("C-1"), "40000") }, jl("860500", None, "-40000")]),
        )
    });
    let items = vec![ItemRef { document: c1.number.clone(), line: 1 }, ItemRef { document: c2.number.clone(), line: 1 }];
    let docs = ok(&mut g, |g| g.cross_payment(&pay_for("PM02", "180300", "C-1", items, "100000")));
    let (owner, payer) = (doc_of(&docs, "PM02", 0), doc_of(&docs, "PM01", 0));
    assert_eq!(lines(owner)[0], row("272800", None, Some("PM01"), "100000.00"));
    assert_eq!(lines(payer), vec![row("111400", None, None, "100000.00"), row("276210", None, Some("PM02"), "-100000.00")]);
    assert_eq!(bal(&g, "PM02", "180300"), dec("0"));
}

#[test]
fn apar_099_reversal_of_a_cross_company_payment_reopens_the_items() {
    let mut g = group();
    let inv = vendor_invoice(&mut g, "PM02", "V-1", "100000");
    let item = ItemRef { document: inv.number.clone(), line: 1 };
    let docs = ok(&mut g, |g| g.cross_payment(&pay_for("PM02", "220900", "V-1", vec![item.clone()], "100000")));
    let t = link(&docs[0].1).transaction.clone();
    // The paying company's payment cannot be reversed alone.
    let payer = doc_of(&docs, "PM01", 0).number.clone();
    let e = refused(&mut g, |g| g.execute("PM01", &Request::Reversal(Reversal { date: NOV20, document: payer, reason: s("01") })));
    assert_eq!(e, GroupRejection::Part { company: s("PM01"), rejection: Rejection::CrossCompanyPart(t.clone()) });
    let rev = ok(&mut g, |g| g.reverse(&t, NOV20, "01"));
    assert_eq!(rev.len(), 2);
    assert!(g.companies["PM02"].state.open.contains(&item), "the vendor item is open again");
    assert_eq!(bal(&g, "PM01", "111400"), dec("0"));
    assert_eq!(bal(&g, "PM01", "273000"), dec("0"));
    assert_eq!(bal(&g, "PM02", "276010"), dec("0"));
    // Unknown pair account kind: a customer account as clearing account is refused here.
    g.config.clearing.iter_mut().filter(|p| p.company == "PM02").for_each(|p| p.payable = s("220900"));
    let e = refused(&mut g, |g| g.cross_payment(&pay_for("PM02", "220900", "V-1", vec![item.clone()], "100000")));
    assert_eq!(e, GroupRejection::PairAccountNotGl(s("220900")));
}

#[test]
fn group_audit_finds_a_missing_part() {
    let mut g = group();
    let docs = ok(&mut g, |g| g.cross_company(&charge("100000")));
    let b = doc_of(&docs, "PM02", 0).number.clone();
    let mut broken = g.clone();
    if let Some(k) = broken.companies.get_mut("PM02") {
        k.state = State::default();
        for n in g.companies["PM02"].state.order.iter().filter(|n| **n != b) {
            k.state.apply_document(g.companies["PM02"].state.documents[n].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
        }
    }
    assert!(audit::audit(&broken).is_err());
    broken.index = GroupIndex::derive(&broken.companies);
    let e = audit::audit(&broken).expect_err("incomplete transaction");
    assert!(e.contains("IC0000000001"), "{e}");
}
