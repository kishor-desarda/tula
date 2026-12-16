//! The payment run and the cheque register after the merge (the payables and receivables spec APAR-050,
//! APAR-126 to APAR-128): alternative payee and head office in the run, one payment per
//! one-time document, special-ledger items through the run's own requests, and the cheque
//! that is also a bill of exchange. Every expected number is worked out in the comment above
//! it.
mod apar_common;
use apar_common::*;
use ledger_kernel::bills::BillReceived;
use ledger_kernel::cheques::ChequeRequest;
use ledger_kernel::items::{ItemExtra, ItemRequest, OneTime, PartnerControl};
use ledger_kernel::payments::{self, PaymentRun, RunOptions};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::special::NotedItem;
use ledger_kernel::*;

const NOV10: Date = Date::new(2026, 11, 10);
const DEC10: Date = Date::new(2026, 12, 10);
const DEC20: Date = Date::new(2026, 12, 20);

/// Account and group-currency amount of a line without company-currency amount.
type GroupOnly = (String, rust_decimal::Decimal);
type LocalRow = (String, Option<String>, rust_decimal::Decimal);

/// Lines in company currency. A line with no company-currency amount is the realised exchange
/// difference in group currency only (the USD rate moved between invoice and payment: 83 in
/// November, 85 from 10 December); it is returned apart, as (account, group amount).
fn local_rows(doc: &Document) -> (Vec<LocalRow>, Vec<GroupOnly>) {
    let (local, group): (Vec<&Line>, Vec<&Line>) = doc.lines.iter().partition(|l| !l.local.is_zero());
    assert!(group.iter().all(|l| l.role == LineRole::ExchangeRealised));
    let mut r: Vec<_> = local.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect();
    r.sort();
    (r, group.iter().map(|l| (l.account.clone(), l.group)).collect())
}

fn run() -> PaymentRun {
    PaymentRun { date: DEC10, next_date: DEC20, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None }
}

fn post_all(k: &mut Kernel, reqs: &[Request]) -> Vec<Document> {
    reqs.iter().map(|r| ok(k, r)).collect()
}

/// APAR-127: V-4's money goes to its alternative payee V-5 (master data): the proposal pays
/// V-4's bill of 5,000 to V-5 and the payment medium carries V-5's name and bank. V-7 is a
/// branch of head office V-8: its bill of 3,000 and V-8's own 2,000 are paid together to V-8
/// (5,000: Dr V-7 3,000, Dr V-8 2,000 / Cr bank 5,000), clearing both.
#[test]
fn apar_127_alternative_payee_and_head_office_in_the_run() {
    let mut k = kernel();
    k.config.partners.insert(s("V-7"), partner("Fabricator (Pune branch)", AccountKind::Vendor, "N30"));
    k.config
        .partners
        .insert(s("V-8"), Partner { bank_account: Some(s("888/SBIN0000008")), ..partner("Fabricator (head office)", AccountKind::Vendor, "N30") });
    k.config.apar.partner_controls.insert(s("V-7"), PartnerControl { head_office: Some(s("V-8")), ..Default::default() });
    let b4 = vendor_invoice(&mut k, NOV10, "V-4", "5000");
    let b7 = vendor_invoice(&mut k, NOV10, "V-7", "3000");
    let b8 = vendor_invoice(&mut k, NOV10, "V-8", "2000");
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run(), &RunOptions::default()).expect("run");
    let mut summary: Vec<_> = p.payments.iter().map(|x| (x.partner.clone(), x.payee.clone(), x.amount, x.items.len())).collect();
    summary.sort();
    assert_eq!(summary, vec![(Some(s("V-4")), Some(s("V-5")), dec("5000"), 1), (Some(s("V-8")), None, dec("5000"), 2)]);
    let posted = post_all(&mut k, &reqs);
    let medium = payments::payment_medium(&k.config, &k.state, &run(), &p, &posted).expect("medium");
    let to_v5 = medium.iter().find(|m| m.partner.as_deref() == Some("V-4")).expect("V-4 payment");
    assert_eq!(
        (to_v5.payee.as_deref(), to_v5.name.as_deref(), to_v5.partner_bank.as_deref(), to_v5.amount),
        (Some("V-5"), Some("Factoring company"), Some("222/ICIC0000001"), dec("5000"))
    );
    let ho = posted.iter().find(|d| d.lines.iter().any(|l| l.partner.as_deref() == Some("V-8"))).expect("head-office payment");
    assert_eq!(on_partner(ho, "V-7") + on_partner(ho, "V-8"), dec("5000"));
    assert_eq!(on_partner(ho, "V-7"), dec("3000"));
    for x in [it(&b4, 1), it(&b7, 1), it(&b8, 1)] {
        assert!(!is_open(&k, &x), "{x:?} still open");
    }
    assert_eq!(bal(&k, "220900"), dec("0"));
}

fn on_partner(d: &Document, partner: &str) -> rust_decimal::Decimal {
    d.lines.iter().filter(|l| l.account == "220900" && l.partner.as_deref() == Some(partner)).map(|l| l.local).sum()
}

/// APAR-128: one-time vendor V-9: two bills of 1,000 and 2,500 for two different payees, each
/// with its own name, address and bank on the document (the master has no bank). The run
/// makes one payment per document, each paid to that document's bank.
#[test]
fn apar_128_one_time_account_one_payment_per_document() {
    let mut k = kernel();
    let one = |name: &str, bank: &str, amount: &str| {
        let mut v = jl("220900", Some("V-9"), &format!("-{amount}"));
        v.ext = Some(ItemExtra {
            one_time: Some(OneTime { name: s(name), address: s("Pune"), bank_account: Some(s(bank)), tax_id: None }),
            ..Default::default()
        });
        jr("PI", NOV10, "INR", vec![v, jl("600500", None, amount)])
    };
    let a = ok(&mut k, &one("Ravi Transport", "0001/HDFC0000001", "1000"));
    let b = ok(&mut k, &one("Shiv Movers", "0002/ICIC0000002", "2500"));
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run(), &RunOptions::default()).expect("run");
    let mut summary: Vec<_> = p.payments.iter().map(|x| (x.items[0].0.clone(), x.amount, x.one_time.as_ref().map(|o| o.name.clone()))).collect();
    summary.sort();
    let mut want = vec![(it(&a, 1), dec("1000"), Some(s("Ravi Transport"))), (it(&b, 1), dec("2500"), Some(s("Shiv Movers")))];
    want.sort();
    assert_eq!(summary, want);
    let posted = post_all(&mut k, &reqs);
    let medium = payments::payment_medium(&k.config, &k.state, &run(), &p, &posted).expect("medium");
    let mut m: Vec<_> = medium.iter().map(|m| (m.name.clone(), m.partner_bank.clone(), m.address.clone(), m.amount)).collect();
    m.sort();
    assert_eq!(
        m,
        vec![
            (Some(s("Ravi Transport")), Some(s("0001/HDFC0000001")), Some(s("Pune")), dec("1000")),
            (Some(s("Shiv Movers")), Some(s("0002/ICIC0000002")), Some(s("Pune")), dec("2500"))
        ]
    );
    assert!(!is_open(&k, &it(&a, 1)) && !is_open(&k, &it(&b, 1)));
}

/// APAR-126 from the run itself: with `RunOptions.special` the run's requests also pay V-1's
/// down-payment request F of 50,000 (turned into a down payment A: Dr advances to vendors
/// 223600 50,000 / Cr bank 50,000) next to V-1's bill of 4,000 (Dr V-1 4,000 / Cr bank 4,000).
/// Without the option only the bill is paid.
#[test]
fn apar_126_special_items_in_the_run_requests() {
    let mut k = kernel();
    k.config.apar.run_special = vec![s("F")];
    let b = vendor_invoice(&mut k, NOV10, "V-1", "4000");
    let rq = ok(
        &mut k,
        &items(ItemRequest::NotedItem(NotedItem {
            date: NOV10,
            doc_type: s("CD"),
            currency: s("INR"),
            account: s("220900"),
            partner: s("V-1"),
            indicator: s("F"),
            amount: dec("50000"),
            due_date: Some(NOV10),
            payment_method: None,
            text: String::new(),
            reference: None,
            tax: vec![],
        })),
    );
    let plain = payments::run_requests(&k.config, &k.state, &run(), &RunOptions::default()).expect("run").1;
    assert_eq!(plain.len(), 1);
    let (_, reqs) = payments::run_requests(&k.config, &k.state, &run(), &RunOptions { special: true, ..Default::default() }).expect("run");
    assert_eq!(reqs.len(), 2);
    let posted = post_all(&mut k, &reqs);
    let (first, fx) = local_rows(&posted[0]);
    assert_eq!(first, vec![row("111400", None, "-4000"), row("220900", Some("V-1"), "4000")]);
    // 4,000 at 83 = 48.19 USD on the invoice, at 85 = 47.06 USD on the payment.
    assert_eq!(fx, vec![(s("330900"), dec("-1.13"))]);
    assert_eq!(local_rows(&posted[1]).0, vec![row("111400", None, "-50000"), row("223600", Some("V-1"), "50000")]);
    assert!(!is_open(&k, &it(&b, 1)) && !is_open(&k, &it(&rq, 1)));
    assert_eq!(bal(&k, "223600"), dec("50000"));
}

/// APAR-050: C-1 hands over cheque 445566 for its invoice of 10,000, to be treated as a bill
/// of exchange: Dr bills receivable 182400 (W) 10,000 / Cr C-1 10,000 (the invoice is
/// cleared), the cheque number as the bill's assignment, the cheque in the register. The same
/// cheque is not taken twice. The cheque bounces: the cheque/bill document is reversed, the
/// invoice is open again and the register forgets the cheque.
#[test]
fn apar_050_cheque_that_is_also_a_bill() {
    let mut k = kernel();
    let inv = invoice(&mut k, NOV10, "C-1", "10000");
    let cb = |cheque: &str| {
        Request::Cheque(ChequeRequest::ChequeBill {
            bill: BillReceived {
                date: DEC10,
                doc_type: s("CR"),
                account: s("180300"),
                partner: s("C-1"),
                indicator: s("W"),
                items: vec![it(&inv, 1)],
                request: None,
                currency: s("INR"),
                amount: dec("10000"),
                due_date: DEC20,
                bill_number: None,
                text: String::new(),
            },
            cheque: s(cheque),
        })
    };
    let d = ok(&mut k, &cb("445566"));
    let (r, fx) = local_rows(&d);
    assert_eq!(r, vec![row("180300", Some("C-1"), "-10000"), row("182400", Some("C-1"), "10000")]);
    // 10,000 at 83 = 120.48 USD on the invoice, at 85 = 117.65 USD on the bill: the group
    // difference is realised (a loss), as in clearing.
    assert_eq!(fx.iter().map(|x| x.1).sum::<rust_decimal::Decimal>(), dec("2.83"));
    let bl = d.lines.iter().find(|l| l.account == "182400").expect("bill line");
    assert_eq!((bl.special.as_deref(), bl.assignment.as_deref()), (Some("W"), Some("445566")));
    assert_eq!(k.state.register.received.get("445566"), Some(&vec![d.number.clone()]));
    assert!(!is_open(&k, &it(&inv, 1)));
    assert_eq!(refused(&mut k, &cb("445566")), Rejection::Cheque { number: s("445566"), reason: "cheque already received" });
    ok(&mut k, &sample::reverse(DEC20, &d.number));
    assert!(is_open(&k, &it(&inv, 1)));
    assert!(!k.state.register.received.contains_key("445566"));
    assert_eq!(bal(&k, "182400"), dec("0"));
}

/// APAR-061: netting in the payment run. V-3 and C-3 are netting partners (Kraft Mills).
/// V-3's bill 50,000 and C-3's invoice 18,000 (both 10 Nov, net 30: due 10 Dec) are due in
/// the 10 Dec run: one payment to V-3 of 50,000 - 18,000 = 32,000 carries both items; the
/// posted payment clears both (Dr V-3 50,000 / Cr C-3 18,000 / Cr bank 32,000).
#[test]
fn apar_061_netting_in_the_payment_run() {
    let mut k = kernel();
    if let Some(p) = k.config.partners.get_mut("V-3") {
        p.bank_account = Some(s("333/HDFC0000003"));
    }
    let v = vendor_invoice(&mut k, NOV10, "V-3", "50000");
    let c = invoice(&mut k, NOV10, "C-3", "18000");
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run(), &RunOptions::default()).expect("run");
    let to_v3: Vec<_> = p.payments.iter().filter(|x| x.partner.as_deref() == Some("V-3")).collect();
    assert_eq!(to_v3.len(), 1);
    assert_eq!(to_v3[0].amount, dec("32000"));
    let mut items: Vec<ItemRef> = to_v3[0].items.iter().map(|x| x.0.clone()).collect();
    items.sort();
    let mut want = vec![it(&v, 1), it(&c, 1)];
    want.sort();
    assert_eq!(items, want);
    let posted = post_all(&mut k, &reqs);
    let pay = posted.iter().find(|d| d.lines.iter().any(|l| l.partner.as_deref() == Some("C-3"))).expect("netting payment");
    let (r, fx) = local_rows(pay);
    assert_eq!(r, vec![row("111400", None, "-32000"), row("180300", Some("C-3"), "-18000"), row("220900", Some("V-3"), "50000")]);
    // Both items were entered at 83 and are cleared at 85: the group-currency difference is
    // realised on the exchange account only (nothing in rupees).
    assert!(!fx.is_empty() && fx.iter().all(|x| x.0 == "330900"));
    assert!(!is_open(&k, &it(&v, 1)) && !is_open(&k, &it(&c, 1)));
}
