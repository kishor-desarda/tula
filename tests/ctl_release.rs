//! Controls, package 2: release workflows - parked entries in several levels, parked
//! invoices, purchase orders with changeability, requisitions, payment proposals and invoice
//! payment release (the controls spec CTL-023..042).

mod ctl_common;
mod materials_common;
mod tax_common;

use ctl_common::*;
use ledger_kernel::controls::release::{self, proposal_payments};
use ledger_kernel::controls::reports;
use ledger_kernel::controls::*;
use ledger_kernel::gl::model::{Entry, GlRequest, Park, PostParked};
use ledger_kernel::logistics::LogisticsRequest;
use ledger_kernel::po_invoice::{self as pi, ParkInvoice};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common as matc;

const DEC10: Date = Date::new(2026, 12, 10);

fn lvl(from: &str, group: &str) -> ReleaseLevel {
    ReleaseLevel { from: dec(from), group: st(group) }
}

fn strategy(object: ObjectKind, levels: Vec<ReleaseLevel>) -> ReleaseStrategy {
    ReleaseStrategy { object, doc_types: vec![], plants: vec![], levels, changeability: Changeability::default(), value_tolerance_pct: None }
}

/// The sample company under the policy; the clerk has no document limit here.
fn kernel(strategies: Vec<ReleaseStrategy>) -> Kernel {
    let mut k = controlled(Kernel::new(base_config()), policy());
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].max_document = None;
    }
    pol(&mut k).strategies = strategies;
    k
}

fn entry(amount: &str) -> Entry {
    match vendor_invoice(amount) {
        Request::Journal(mut j) => {
            j.date = DEC10;
            Entry::new(j)
        }
        _ => unreachable!(),
    }
}

fn park(id: &str, amount: &str) -> Request {
    Request::Gl(GlRequest::Park(Park { date: DEC10, id: st(id), entry: entry(amount), complete: true }))
}

fn change(id: &str, amount: &str) -> Request {
    Request::Gl(GlRequest::ChangeParked(Park { date: DEC10, id: st(id), entry: entry(amount), complete: true }))
}

fn post_parked(id: &str) -> Request {
    Request::Gl(GlRequest::PostParked(PostParked { id: st(id), date: None }))
}

fn parked(id: &str) -> ObjectRef {
    obj(ObjectKind::ParkedDocument, id)
}

fn done(k: &Kernel, o: &ObjectRef) -> usize {
    release::status(&k.config, &k.state, o).map(|s| s.done.len()).unwrap_or(usize::MAX)
}

/// CTL-023..026: 30,00,000 needs MANAGER then CFO (bands from 10,00,000 and 25,00,000);
/// four eyes across levels; a change resets the chain; posting only when fully released.
#[test]
fn ctl_023_026_multi_level_release_of_parked_entries() {
    let mut k = kernel(vec![strategy(ObjectKind::ParkedDocument, vec![lvl("1000000", "MANAGER"), lvl("2500000", "CFO")])]);
    ok_by(&mut k, &park("P-1", "3000000"), "CLERK1");
    let s = release::status(&k.config, &k.state, &parked("P-1")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((s.required.clone(), s.value), (strs(&["MANAGER", "CFO"]), dec("3000000")));
    assert_eq!(no_by(&mut k, &post_parked("P-1"), "CLERK1"), Rejection::ReleaseRequired(st("P-1")));
    // Levels in order: the CFO cannot release level 1 (MANAGER).
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "CFO1"), Rejection::NotAuthorised(m) if m.contains("group MANAGER")));
    let a1 = ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "MGR1");
    assert!(a1.lines.is_empty() && a1.doc_type == DOC_CHANGE);
    assert_eq!(no_by(&mut k, &post_parked("P-1"), "CLERK1"), Rejection::ReleaseRequired(st("P-1")));
    // Four eyes across levels: MGR1 (now also CFO) released level 1; the clerk parked it.
    for u in ["MGR1", "CLERK1"] {
        if let Some(x) = pol(&mut k).users.get_mut(u) {
            x.roles.push(RoleAssignment::always("CFO"));
        }
    }
    assert!(
        matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "MGR1"), Rejection::NotAuthorised(m) if m.contains("already released"))
    );
    assert!(
        matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "CLERK1"), Rejection::NotAuthorised(m) if m.contains("created or changed"))
    );
    // A change by another clerk resets the chain.
    ok_by(&mut k, &change("P-1", "2900000"), "CLERK2");
    assert_eq!(done(&k, &parked("P-1")), 0);
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "MGR1");
    assert_eq!(done(&k, &parked("P-1")), 1);
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "CFO1");
    assert!(release::is_released(&k.config, &k.state, &parked("P-1")).unwrap_or(false));
    assert_eq!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-1"), "BOSS"), Rejection::NothingToChange);
    let d = ok_by(&mut k, &post_parked("P-1"), "CLERK1");
    assert_eq!(
        d.lines.iter().map(|l| (l.account.clone(), l.local)).collect::<Vec<_>>(),
        vec![(st("220900"), dec("-2900000")), (st("600500"), dec("2900000"))]
    );
    let rows: Vec<String> = reports::approvals(&k.state).into_iter().map(|r| format!("{} {}", r.user.unwrap_or_default(), r.action)).collect();
    assert_eq!(rows, strs(&["MGR1 released level 1 (MANAGER)", "MGR1 released level 1 (MANAGER)", "CFO1 released level 2 (CFO)"]));
    // Below the first band nothing is needed.
    ok_by(&mut k, &park("P-2", "900000"), "CLERK1");
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-2"), "MGR1"), Rejection::Controls(m) if m.contains("needs no release")));
    ok_by(&mut k, &post_parked("P-2"), "CLERK1");
}

/// CTL-028, CTL-029: rejection with a reason blocks until the entry changes; a release can be
/// revoked only by its approver.
#[test]
fn ctl_028_029_reject_and_revoke() {
    let mut k = kernel(vec![strategy(ObjectKind::ParkedDocument, vec![lvl("1000000", "MANAGER")])]);
    ok_by(&mut k, &park("P-3", "1200000"), "CLERK1");
    assert_eq!(no_by(&mut k, &reject(ObjectKind::ParkedDocument, "P-3", ""), "MGR1"), Rejection::HeaderFieldRequired { field: "reason" });
    ok_by(&mut k, &reject(ObjectKind::ParkedDocument, "P-3", "no contract on file"), "MGR1");
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-3"), "MGR2"), Rejection::Controls(m) if m.contains("rejected")));
    let pend = reports::pending(&k.config, &k.state).unwrap_or_default();
    assert_eq!(pend.iter().map(|p| (p.kind.clone(), p.id.clone(), p.rejected)).collect::<Vec<_>>(), vec![(st("ParkedDocument"), st("P-3"), true)]);
    ok_by(&mut k, &change("P-3", "1100000"), "CLERK1");
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-3"), "MGR2");
    assert!(matches!(no_by(&mut k, &revoke(ObjectKind::ParkedDocument, "P-3"), "MGR1"), Rejection::NotAuthorised(m) if m.contains("only MGR2")));
    ok_by(&mut k, &revoke(ObjectKind::ParkedDocument, "P-3"), "MGR2");
    assert_eq!(no_by(&mut k, &post_parked("P-3"), "CLERK1"), Rejection::ReleaseRequired(st("P-3")));
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-3"), "MGR2");
    ok_by(&mut k, &post_parked("P-3"), "CLERK1");
    assert!(reports::pending(&k.config, &k.state).unwrap_or_default().is_empty());
}

/// CTL-030: a substitute acts for the absent manager within the dates; four eyes apply to
/// the principal too.
#[test]
fn ctl_030_substitute_approver() {
    let mut k = kernel(vec![strategy(ObjectKind::ParkedDocument, vec![lvl("1000000", "MANAGER")])]);
    pol(&mut k).users.insert(st("DEP"), user(&[]));
    pol(&mut k).delegations.push(Delegation {
        from: st("MGR1"),
        to: st("DEP"),
        valid_from: Date::new(2026, 12, 1),
        valid_to: Date::new(2026, 12, 31),
    });
    ok_by(&mut k, &park("P-5", "1500000"), "CLERK1");
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-5"), "DEP");
    let a = &release::status(&k.config, &k.state, &parked("P-5")).unwrap_or_default().done[0];
    assert_eq!((a.user.as_str(), a.on_behalf.as_deref()), ("DEP", Some("MGR1")));
    // The principal parked P-6: his substitute cannot release it.
    if let Some(x) = pol(&mut k).users.get_mut("MGR1") {
        x.roles.push(RoleAssignment::always("CLERK"));
    }
    ok_by(&mut k, &park("P-6", "1500000"), "MGR1");
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-6"), "DEP"), Rejection::NotAuthorised(m) if m.contains("MGR1 created")));
    // After the delegation ends the substitute has no authority.
    let jan = Context { today: Some(Date::new(2027, 1, 5)), ..as_user("DEP") };
    assert!(not_authorised(&no_ctx(&mut k, &approve(ObjectKind::ParkedDocument, "P-6"), &jan)));
}

fn materials_kernel(strategies: Vec<ReleaseStrategy>) -> Kernel {
    let mut k = controlled(matc::kernel(), policy());
    pol(&mut k).strategies = strategies;
    k
}

const PO: &str = "4500000100";

/// 100 pieces at 2,000 = 2,00,000 INR.
fn order(qty: &str, price: &str) -> Request {
    matc::po(PO, matc::nov(1), vec![matc::ol(1, "M-100", qty, price)])
}

fn po_ref() -> ObjectRef {
    obj(ObjectKind::PurchaseOrder, PO)
}

#[test]
fn order_approval_uses_the_same_pricing_units_as_the_receipt() {
    let mut k = materials_kernel(vec![strategy(ObjectKind::PurchaseOrder, vec![lvl("8000", "BUYHEAD")])]);
    // 50 kg at 1,250 per 10 kg plus 8 pieces of 2.5 kg at 125 per kg = 6,250 + 2,500.
    let bulk = matc::with_line(matc::ol(10, "M-500", "50", "1250"), |l| {
        l.unit = Some(st("KG"));
        l.price_unit = Some(dec("10"));
    });
    let sheets = matc::with_line(matc::ol(20, "M-500", "8", "125"), |l| l.price_uom = Some(st("KG")));
    ok_by(&mut k, &matc::po(PO, matc::nov(1), vec![bulk, sheets]), "BUYER1");
    let status = release::status(&k.config, &k.state, &po_ref()).expect("order status");
    assert_eq!((status.value, status.required), (dec("8750"), strs(&["BUYHEAD"])));
    let receipt = matc::gr(matc::nov(5), vec![matc::rl(PO, 10, "50"), matc::rl(PO, 20, "8")]);
    assert_eq!(no_by(&mut k, &receipt, "BUYER1"), Rejection::ReleaseRequired(st(PO)));
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &receipt, "BUYER1");
    assert_eq!(k.state.stock_of("M-500", "P1").local, dec("8750"));
}

fn released(k: &Kernel, o: &ObjectRef) -> bool {
    release::is_released(&k.config, &k.state, o).unwrap_or_else(|e| panic!("{e:?}"))
}

/// CTL-027: a parked invoice against an order is posted only after its release.
#[test]
fn ctl_027_parked_invoice_release() {
    let mut k = materials_kernel(vec![strategy(ObjectKind::ParkedInvoice, vec![lvl("0", "BUYHEAD")])]);
    ok_by(&mut k, &order("10", "1000"), "BUYER1");
    ok_by(&mut k, &matc::gr(matc::nov(5), vec![matc::rl(PO, 1, "10")]), "BUYER1");
    let inv = matc::invoice(matc::de(1), "V-1", "INR", vec![matc::il(PO, 1, "10", "10000")]);
    let p =
        ok_by(&mut k, &Request::Logistics(LogisticsRequest::Park(Box::new(ParkInvoice { invoice: inv, held: false, prepayment: false }))), "BUYER1");
    let post = Request::Logistics(LogisticsRequest::PostParked(pi::PostParked { id: p.number.clone(), date: matc::de(1), invoice: None }));
    assert_eq!(no_by(&mut k, &post, "BUYER1"), Rejection::ReleaseRequired(p.number.clone()));
    ok_by(&mut k, &approve(ObjectKind::ParkedInvoice, &p.number), "HEAD1");
    let d = ok_by(&mut k, &post, "BUYER1");
    assert_eq!(matc::bal(&k, "270200"), rust_decimal::Decimal::ZERO, "receipt and invoice cleared GR/IR");
    assert!(d.lines.iter().any(|l| l.account == "220900" && l.local == dec("-10000")));
}

/// CTL-031, CTL-032, CTL-037, CTL-038: order release by value with a 10 % value tolerance;
/// receipts need the release; a value rise beyond the tolerance or into another band needs a
/// new release; a release used by a receipt cannot be revoked.
#[test]
fn ctl_031_032_037_038_order_release() {
    let s = ReleaseStrategy {
        changeability: Changeability::NewOnValue,
        value_tolerance_pct: Some(dec("10")),
        ..strategy(ObjectKind::PurchaseOrder, vec![lvl("111400", "BUYHEAD"), lvl("1000000", "CFO")])
    };
    let mut k = materials_kernel(vec![s]);
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    let st0 = release::status(&k.config, &k.state, &po_ref()).unwrap_or_default();
    assert_eq!((st0.value, st0.required.clone()), (dec("200000"), strs(&["BUYHEAD"])));
    let gr = matc::gr(matc::nov(5), vec![matc::rl(PO, 1, "10")]);
    assert_eq!(no_by(&mut k, &gr, "BUYER1"), Rejection::ReleaseRequired(st(PO)));
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &gr, "BUYER1");
    assert!(matches!(no_by(&mut k, &revoke(ObjectKind::PurchaseOrder, PO), "HEAD1"), Rejection::Controls(m) if m.contains("goods were received")));
    // +5 %: 2,10,000 stays released; +20 %: 2,40,000 needs a new release.
    ok_by(&mut k, &order("100", "2100"), "BUYER1");
    assert!(released(&k, &po_ref()));
    ok_by(&mut k, &order("100", "2400"), "BUYER1");
    assert!(!released(&k, &po_ref()));
    assert_eq!(no_by(&mut k, &gr, "BUYER1"), Rejection::ReleaseRequired(st(PO)));
    let inv = matc::iv(matc::de(1), vec![matc::il(PO, 1, "10", "24000")]);
    assert_eq!(no_by(&mut k, &inv, "BUYER1"), Rejection::ReleaseRequired(st(PO)));
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &inv, "BUYER1");
    // 600 pieces: 14,40,000 reaches the CFO band: both levels again.
    ok_by(&mut k, &order("600", "2400"), "BUYER1");
    assert_eq!(release::status(&k.config, &k.state, &po_ref()).map(|s| (s.required.len(), s.done.len())), Ok((2, 0)));
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "CFO1");
    ok_by(&mut k, &gr, "BUYER1");
}

/// CTL-033..036: changeability fixed / keep / new on strategy, and a strategy for one plant.
#[test]
fn ctl_033_036_changeability_and_plants() {
    let with = |c: Changeability| ReleaseStrategy {
        changeability: c,
        ..strategy(ObjectKind::PurchaseOrder, vec![lvl("111400", "BUYHEAD"), lvl("1000000", "CFO")])
    };
    // Fixed: no change once released.
    let mut k = materials_kernel(vec![with(Changeability::Fixed)]);
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    ok_by(&mut k, &order("100", "1900"), "BUYER1");
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    assert!(matches!(no_by(&mut k, &order("100", "1800"), "BUYER1"), Rejection::NotChangeable { .. }));
    // Keep: even 20,00,000 stays released.
    let mut k = materials_kernel(vec![with(Changeability::Keep)]);
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &order("1000", "2000"), "BUYER1");
    assert!(released(&k, &po_ref()));
    // New on strategy: 5,00,000 keeps one level, 12,00,000 needs two.
    let mut k = materials_kernel(vec![with(Changeability::NewOnStrategy)]);
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    ok_by(&mut k, &order("250", "2000"), "BUYER1");
    assert!(released(&k, &po_ref()));
    ok_by(&mut k, &order("600", "2000"), "BUYER1");
    assert!(!released(&k, &po_ref()));
    // A strategy for plant P2 does not touch orders of plant P1.
    let mut k = materials_kernel(vec![ReleaseStrategy { plants: strs(&["P2"]), ..with(Changeability::NewOnStrategy) }]);
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    ok_by(&mut k, &matc::gr(matc::nov(5), vec![matc::rl(PO, 1, "10")]), "BUYER1");
}

fn submit(kind: ObjectKind, id: &str, value: &str, payments: Vec<ProposalPayment>) -> Request {
    controls(ControlsRequest::Submit(Submit { date: DEC10, object: obj(kind, id), value: dec(value), payments, text: String::new() }))
}

/// CTL-039: a requisition is submitted and released by value; its creator cannot release
/// it; a new submission needs a new release.
#[test]
fn ctl_039_requisition_release() {
    let mut k = kernel(vec![strategy(ObjectKind::Requisition, vec![lvl("0", "BUYHEAD")])]);
    let r = obj(ObjectKind::Requisition, "REQ-1");
    assert!(matches!(no_by(&mut k, &submit(ObjectKind::ParkedDocument, "P-1", "1", vec![]), "BUYER1"), Rejection::Controls(_)));
    assert!(not_authorised(&no_by(&mut k, &submit(ObjectKind::Requisition, "REQ-1", "300000", vec![]), "CLERK1")));
    ok_by(&mut k, &submit(ObjectKind::Requisition, "REQ-1", "300000", vec![]), "BUYER1");
    assert!(!released(&k, &r));
    ok_by(&mut k, &approve(ObjectKind::Requisition, "REQ-1"), "HEAD1");
    assert!(released(&k, &r));
    ok_by(&mut k, &submit(ObjectKind::Requisition, "REQ-1", "350000", vec![]), "BUYER1");
    assert!(!released(&k, &r));
    // The head of purchasing raises one himself: someone else must release it.
    if let Some(x) = pol(&mut k).users.get_mut("HEAD1") {
        x.roles.push(RoleAssignment::always("BUYER"));
    }
    ok_by(&mut k, &submit(ObjectKind::Requisition, "REQ-2", "50000", vec![]), "HEAD1");
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::Requisition, "REQ-2"), "HEAD1"), Rejection::NotAuthorised(m) if m.contains("created")));
}

fn run() -> payments::PaymentRun {
    payments::PaymentRun {
        date: DEC10,
        next_date: Date::new(2026, 12, 20),
        methods: strs(&["NEFT"]),
        doc_type: st("PY"),
        accounts: vec![],
        user_group: None,
    }
}

#[test]
fn proposal_approval_translates_each_payment_at_submission() {
    let kind = ObjectKind::PaymentProposal;
    let mut k = kernel(vec![strategy(kind, vec![lvl("500000", "CFO")])]);
    let mut foreign = vendor_invoice("10000");
    if let Request::Journal(j) = &mut foreign {
        j.currency = st("USD");
    }
    let usd = ok_by(&mut k, &foreign, "POWER");
    let inr = ok_by(&mut k, &vendor_invoice("50000"), "POWER");
    let payment = |doc: &Document, amount: &str| ProposalPayment {
        account: st("220900"),
        partner: Some(st("V-1")),
        items: vec![item(doc, 1)],
        amount: dec(amount),
    };
    let mut mixed = payment(&usd, "10000");
    mixed.items.push(item(&inr, 1));
    let bad = submit(kind, "MIXED", "0", vec![mixed]);
    assert!(matches!(no_by(&mut k, &bad, "TREAS1"), Rejection::ItemMismatch { .. }));
    // At the 10 Dec rate of 85, USD 10,000 plus INR 50,000 needs the CFO's approval.
    let batch = submit(kind, "FX", "0", vec![payment(&usd, "10000"), payment(&inr, "50000")]);
    ok_by(&mut k, &batch, "TREAS1");
    let status = release::status(&k.config, &k.state, &obj(kind, "FX")).expect("proposal status");
    assert_eq!((status.value, status.required), (dec("900000"), strs(&["CFO"])));
    ok_by(&mut k, &approve(kind, "FX"), "CFO1");
    assert!(released(&k, &obj(kind, "FX")));
}

#[test]
fn approved_electronic_transfer_with_withholding_uses_the_gross_settlement() {
    use ledger_kernel::withholding::{WhtTime, WhtType};
    let kind = ObjectKind::PaymentProposal;
    let mut k = controlled(tax_common::kernel(), policy());
    pol(&mut k).strategies = vec![strategy(kind, vec![lvl("11000", "TREASURY")])];
    pol(&mut k).payment_run_doc_types = strs(&["PY"]);
    let withholding = WhtType { at: WhtTime::Payment, ..tax_common::wtype("194J", "10") };
    k.config.tax.withholding.types.insert(st("194J"), withholding);
    k.config.tax.partners.get_mut("V-1").expect("vendor").wht = vec![tax_common::pw("194J")];
    // 11,800 payable including tax, less 10% of the net fees of 10,000 = 10,800 to the bank.
    let lines = [("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", tax_common::code_of("P2"))];
    let bill = tax_common::jr("PI", Date::new(2026, 11, 10), "INR", &lines);
    ok_by(&mut k, &bill, "POWER");
    let prop = payments::proposal(&k.config, &k.state, &run()).expect("proposal");
    let requests = payments::payment_requests(&k.config, &run(), &prop);
    assert_eq!(requests.len(), 1);
    let transfer = &requests[0];
    assert!(matches!(transfer, Request::Tax(tax::TaxRequest::Payment(_))));
    ok_by(&mut k, &submit(kind, "WHT", "0", proposal_payments(&prop)), "TREAS1");
    assert!(matches!(no_by(&mut k, transfer, "POWER"), Rejection::Controls(_)));
    ok_by(&mut k, &approve(kind, "WHT"), "TREAS2");
    let posted = ok_by(&mut k, transfer, "POWER");
    assert_eq!(tax_common::on(&posted, "111400"), dec("-10800"));
    assert_eq!(tax_common::on(&posted, "387200"), dec("-1000"));
}

/// CTL-040, CTL-041: payment-run documents only from a released proposal; the submitter
/// cannot release it; another payment of the same items is refused.
#[test]
fn ctl_040_041_payment_proposal_release() {
    let mut k = kernel(vec![strategy(ObjectKind::PaymentProposal, vec![lvl("0", "TREASURY")])]);
    pol(&mut k).payment_run_doc_types = strs(&["PY"]);
    let a = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let b = ok_by(&mut k, &vendor_invoice("50000"), "POWER");
    let prop = payments::proposal(&k.config, &k.state, &run()).unwrap_or_else(|e| panic!("{e:?}"));
    let pays = proposal_payments(&prop);
    assert_eq!(pays.len(), 1);
    assert_eq!((pays[0].amount, pays[0].items.len()), (dec("168000"), 2));
    // Without a released proposal no payment-run document posts.
    let direct = pay(vec![item(&a, 1), item(&b, 1)], "168000");
    assert!(matches!(no_by(&mut k, &direct, "TREAS1"), Rejection::Controls(m) if m.contains("not in a released payment proposal")));
    ok_by(&mut k, &submit(ObjectKind::PaymentProposal, "RUN-1210", "0", pays.clone()), "TREAS1");
    assert!(not_authorised(&no_by(&mut k, &approve(ObjectKind::PaymentProposal, "RUN-1210"), "TREAS1")));
    // TREAS2 submits his own: he cannot release it.
    ok_by(&mut k, &submit(ObjectKind::PaymentProposal, "RUN-X", "0", pays.clone()), "TREAS2");
    assert!(matches!(no_by(&mut k, &approve(ObjectKind::PaymentProposal, "RUN-X"), "TREAS2"), Rejection::NotAuthorised(m) if m.contains("created")));
    ok_by(&mut k, &approve(ObjectKind::PaymentProposal, "RUN-1210"), "TREAS2");
    // Only the released content: one invoice alone is not a payment of the proposal.
    assert!(matches!(no_by(&mut k, &pay(vec![item(&a, 1)], "118000"), "TREAS1"), Rejection::Controls(_)));
    for r in payments::payment_requests(&k.config, &run(), &prop) {
        let d = ok_by(&mut k, &r, "TREAS1");
        assert!(d.lines.iter().any(|l| l.account == "111400" && l.local == dec("-168000")));
    }
    assert!(k.state.cleared.contains_key(&item(&a, 1)) && k.state.cleared.contains_key(&item(&b, 1)));
    assert!(matches!(no_by(&mut k, &revoke(ObjectKind::PaymentProposal, "RUN-1210"), "TREAS2"), Rejection::Controls(m) if m.contains("was paid")));
}

/// CTL-042: invoices from 1,00,000 need payment release by a manager; smaller ones are paid
/// without it.
#[test]
fn ctl_042_invoice_payment_release() {
    let mut k = kernel(vec![strategy(ObjectKind::InvoicePayment, vec![lvl("111400", "MANAGER")])]);
    let big = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let small = ok_by(&mut k, &vendor_invoice("50000"), "POWER");
    ok_by(&mut k, &pay(vec![item(&small, 1)], "50000"), "TREAS1");
    let id = format!("{}/1", big.number);
    assert_eq!(no_by(&mut k, &pay(vec![item(&big, 1)], "118000"), "TREAS1"), Rejection::ReleaseRequired(id.clone()));
    let pend = reports::pending(&k.config, &k.state).unwrap_or_default();
    assert_eq!(
        pend.iter().map(|p| (p.kind.clone(), p.id.clone(), p.value, p.required.clone())).collect::<Vec<_>>(),
        vec![(st("InvoicePayment"), id.clone(), dec("118000"), strs(&["MANAGER"]))]
    );
    ok_by(&mut k, &approve(ObjectKind::InvoicePayment, &id), "MGR1");
    ok_by(&mut k, &pay(vec![item(&big, 1)], "118000"), "TREAS1");
    assert!(reports::pending(&k.config, &k.state).unwrap_or_default().is_empty());
}

/// A payment-run document is reversed without a payment proposal: the reversal pays nothing.
#[test]
fn reversal_of_payment_run_document_is_not_a_payment() {
    let mut k = kernel(vec![strategy(ObjectKind::PaymentProposal, vec![lvl("0", "TREASURY")])]);
    pol(&mut k).payment_run_doc_types = strs(&["PY"]);
    let a = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let prop = payments::proposal(&k.config, &k.state, &run()).unwrap_or_else(|e| panic!("{e:?}"));
    ok_by(&mut k, &submit(ObjectKind::PaymentProposal, "RUN-1211", "0", proposal_payments(&prop)), "TREAS1");
    ok_by(&mut k, &approve(ObjectKind::PaymentProposal, "RUN-1211"), "TREAS2");
    let mut paid = Vec::new();
    for r in payments::payment_requests(&k.config, &run(), &prop) {
        paid.push(ok_by(&mut k, &r, "TREAS1"));
    }
    let p = paid.first().unwrap_or_else(|| panic!("no payment"));
    ok_by(&mut k, &sample::reverse(TODAY, &p.number), "POWER");
    assert!(!k.state.cleared.contains_key(&item(&a, 1)));
}

fn with_mode(r: Request, mode: ClearingMode, items: Vec<ItemRef>) -> Request {
    match r {
        Request::Clearing(c) => Request::Clearing(Clearing { mode, items, ..c }),
        other => other,
    }
}

/// Issue 153: the invoice of 1,18,000 awaits payment release; a partial payment of 50,000
/// naming it, and a payment on account of 50,000 to the vendor, are refused like its full
/// payment. After the release the partial payment posts: bank 50,000 out, vendor debit 50,000.
#[test]
fn issue_153_partial_payment_of_unreleased_invoice() {
    let mut k = kernel(vec![strategy(ObjectKind::InvoicePayment, vec![lvl("111400", "MANAGER")])]);
    let big = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let id = format!("{}/1", big.number);
    let partial = with_mode(pay(vec![], "50000"), ClearingMode::Partial, vec![item(&big, 1)]);
    let on_account = with_mode(pay(vec![], "50000"), ClearingMode::OnAccount, vec![]);
    let full_amount = with_mode(pay(vec![], "118000"), ClearingMode::Partial, vec![item(&big, 1)]);
    assert_eq!(no_by(&mut k, &partial, "TREAS1"), Rejection::ReleaseRequired(id.clone()));
    assert_eq!(no_by(&mut k, &full_amount, "TREAS1"), Rejection::ReleaseRequired(id.clone()));
    assert_eq!(no_by(&mut k, &on_account, "TREAS1"), Rejection::ReleaseRequired(id.clone()));
    ok_by(&mut k, &approve(ObjectKind::InvoicePayment, &id), "MGR1");
    let d = ok_by(&mut k, &partial, "TREAS1");
    assert_eq!(
        d.lines.iter().map(|l| (l.account.clone(), l.local)).collect::<Vec<_>>(),
        vec![(st("111400"), dec("-50000")), (st("220900"), dec("50000"))]
    );
    ok_by(&mut k, &on_account, "TREAS1");
}

/// Issue 154: the released proposal pays 1,68,000 for two invoices; a payment of 10,00,000
/// with the residual left on the vendor, or a residual clearing of the released amount, is
/// not the released payment. The released payment of 1,68,000 posts.
#[test]
fn issue_154_payment_amount_against_released_proposal() {
    let mut k = kernel(vec![strategy(ObjectKind::PaymentProposal, vec![lvl("0", "TREASURY")])]);
    pol(&mut k).payment_run_doc_types = strs(&["PY"]);
    let a = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let b = ok_by(&mut k, &vendor_invoice("50000"), "POWER");
    let prop = payments::proposal(&k.config, &k.state, &run()).unwrap_or_else(|e| panic!("{e:?}"));
    ok_by(&mut k, &submit(ObjectKind::PaymentProposal, "RUN-1210", "0", proposal_payments(&prop)), "TREAS1");
    ok_by(&mut k, &approve(ObjectKind::PaymentProposal, "RUN-1210"), "TREAS2");
    let items = vec![item(&a, 1), item(&b, 1)];
    for r in [
        with_mode(pay(items.clone(), "1000000"), ClearingMode::Residual, items.clone()),
        with_mode(pay(items.clone(), "168000"), ClearingMode::Residual, items.clone()),
    ] {
        assert!(matches!(no_by(&mut k, &r, "TREAS1"), Rejection::Controls(m) if m.contains("not in a released payment proposal")));
    }
    let d = ok_by(&mut k, &pay(items, "168000"), "TREAS1");
    assert!(d.lines.iter().any(|l| l.account == "111400" && l.local == dec("-168000")));
}

/// Issue 155: the substitute who released P-5 (15,00,000) for the absent manager revokes his
/// release while the delegation runs; the principal cannot, nor the substitute after it ends.
#[test]
fn issue_155_substitute_revokes_own_release() {
    let mut k = kernel(vec![strategy(ObjectKind::ParkedDocument, vec![lvl("1000000", "MANAGER")])]);
    pol(&mut k).users.insert(st("DEP"), user(&[]));
    pol(&mut k).delegations.push(Delegation {
        from: st("MGR1"),
        to: st("DEP"),
        valid_from: Date::new(2026, 12, 1),
        valid_to: Date::new(2026, 12, 31),
    });
    ok_by(&mut k, &park("P-5", "1500000"), "CLERK1");
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-5"), "DEP");
    assert!(matches!(no_by(&mut k, &revoke(ObjectKind::ParkedDocument, "P-5"), "MGR1"), Rejection::NotAuthorised(m) if m.contains("only DEP")));
    ok_by(&mut k, &revoke(ObjectKind::ParkedDocument, "P-5"), "DEP");
    assert_eq!(done(&k, &parked("P-5")), 0);
    ok_by(&mut k, &approve(ObjectKind::ParkedDocument, "P-5"), "DEP");
    let jan = Context { today: Some(Date::new(2027, 1, 5)), ..as_user("DEP") };
    assert!(not_authorised(&no_ctx(&mut k, &revoke(ObjectKind::ParkedDocument, "P-5"), &jan)));
    assert_eq!(done(&k, &parked("P-5")), 1);
}

/// Issue 156: a service order line (no goods receipt) of 100 x 2,000 = 2,00,000 is released
/// and invoiced before any receipt; the release can no longer be revoked.
#[test]
fn issue_156_order_release_final_after_invoice() {
    let mut k = materials_kernel(vec![strategy(ObjectKind::PurchaseOrder, vec![lvl("111400", "BUYHEAD")])]);
    let line = matc::with_line(matc::ol_cc(1, "100", "2000"), |l| l.goods_receipt = false);
    ok_by(&mut k, &matc::po(PO, matc::nov(1), vec![line]), "BUYER1");
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    // Not used yet: the release can be withdrawn and given again.
    ok_by(&mut k, &revoke(ObjectKind::PurchaseOrder, PO), "HEAD1");
    assert!(!released(&k, &po_ref()));
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1");
    let inv = ok_by(&mut k, &matc::iv(matc::de(1), vec![matc::il(PO, 1, "100", "200000")]), "BUYER1");
    assert!(inv.lines.iter().any(|l| l.account == "220900" && l.local == dec("-200000")));
    assert!(matches!(no_by(&mut k, &revoke(ObjectKind::PurchaseOrder, PO), "HEAD1"), Rejection::Controls(m) if m.contains("invoiced")));
    assert!(released(&k, &po_ref()));
}

/// Issue 157: the head of purchasing who raised the price of an order from 2,00,000 to
/// 4,00,000 cannot release it; nor can the creator of an order entered before the policy.
#[test]
fn issue_157_order_changer_cannot_release() {
    let mut k = materials_kernel(vec![strategy(ObjectKind::PurchaseOrder, vec![lvl("111400", "BUYHEAD")])]);
    pol(&mut k).users.insert(st("HEAD2"), user(&["BUYHEAD"]));
    // Order 4500000101 entered by BUYER1 while no policy was in force.
    let saved = k.config.controls.take();
    k.execute_with(&matc::po("4500000101", matc::nov(1), vec![matc::ol(1, "M-100", "100", "2000")]), &as_user("BUYER1"))
        .unwrap_or_else(|e| panic!("{e:?}"));
    k.config.controls = saved;
    ok_by(&mut k, &order("100", "2000"), "BUYER1");
    if let Some(x) = pol(&mut k).users.get_mut("HEAD1") {
        x.roles.push(RoleAssignment::always("BUYER"));
    }
    ok_by(&mut k, &order("100", "4000"), "HEAD1");
    assert_eq!(release::status(&k.config, &k.state, &po_ref()).map(|s| s.value), Ok(dec("400000")));
    assert!(
        matches!(no_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD1"), Rejection::NotAuthorised(m) if m.contains("HEAD1 created or changed"))
    );
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, PO), "HEAD2");
    assert!(released(&k, &po_ref()));
    if let Some(x) = pol(&mut k).users.get_mut("BUYER1") {
        x.roles.push(RoleAssignment::always("BUYHEAD"));
    }
    assert!(
        matches!(no_by(&mut k, &approve(ObjectKind::PurchaseOrder, "4500000101"), "BUYER1"), Rejection::NotAuthorised(m) if m.contains("BUYER1 created or changed"))
    );
    ok_by(&mut k, &approve(ObjectKind::PurchaseOrder, "4500000101"), "HEAD2");
}
