//! Dispute write-off with tax correction (the payables and receivables spec APAR-184): the reason of the case
//! carries a tax code, so the written-off gross amount is split into the net loss and the
//! output tax recovered, as for a payment difference with a tax code (TAX-076).

mod tax_common;

use ledger_kernel::dispute::{DisputeRequest, DisputeSettings, DisputedItem, OpenCase, Resolution, ResolveCase};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::PartnerTax;
use ledger_kernel::*;
use tax_common::*;

/// Invoice 1,00,000 + 18 % output tax (S2) = 1,18,000; 11,800 of it disputed (quality) and
/// written off: loss 10,000 (11,800 / 1.18) to 406400 and output tax 1,800 recovered; the rest
/// 1,06,200 stays open.
#[test]
fn apar_184_write_off_with_tax_correction() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    k.config.tax.reason_codes.insert(s("SD"), s("S2"));
    k.config
        .difference_reasons
        .insert(s("SD"), DifferenceReason { text: s("Quality claim written off"), account: Some(s("406400")), disputed: false });
    k.config.apar.disputes = Some(DisputeSettings::default());
    let inv = ok(&mut k, &jr("SI", d(2026, 11, 15), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S2"))]));
    let item = partner_item(&inv, "180300");
    let open = OpenCase {
        case: s("T-1"),
        date: d(2026, 11, 20),
        items: vec![DisputedItem { item, amount: Some(dec("11800")) }],
        reason: s("SD"),
        user: s("CLERK"),
        text: String::new(),
    };
    ok(&mut k, &Request::Items(ItemRequest::Dispute(DisputeRequest::Open(open))));
    let how = Resolution::WriteOff { doc_type: s("PY"), amount: None };
    let resolve = ResolveCase { case: s("T-1"), date: d(2026, 11, 25), how, user: s("CLERK"), text: String::new() };
    let w = ok(&mut k, &Request::Items(ItemRequest::Dispute(DisputeRequest::Resolve(resolve))));
    assert_eq!(on(&w, "406400"), dec("10000"));
    assert_eq!(on(&w, "382700"), dec("1800"));
    assert_eq!(on(&w, "180300"), dec("-11800"));
    assert_eq!(w.tax_items.iter().map(|t| (t.base_local, t.tax_local)).collect::<Vec<_>>(), vec![(dec("10000"), dec("1800"))]);
}
