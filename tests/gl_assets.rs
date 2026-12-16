//! GL-006: fixed-asset lines inside a G/L document post the asset register and the ledger.
mod assets_support;

use ledger_kernel::gl::asset_entry::{AssetAssign, AssetEntry, AssetLineKind};
use ledger_kernel::gl::model::GlRequest;
use ledger_kernel::{Journal, JournalLine};
use assets_support::*;

fn jl(account: &str, amount: &str) -> JournalLine {
    JournalLine { account: s(account), amount: dec(amount), ..Default::default() }
}

fn journal(date: Date, currency: &str, lines: Vec<JournalLine>) -> Journal {
    Journal {
        doc_type: s("JE"),
        date,
        currency: s(currency),
        text: s("Machine bought and sold through the bank"),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }
}

fn assign(line: u32, asset: &str, kind: AssetLineKind) -> AssetAssign {
    AssetAssign { line, asset: s(asset), kind, ttype: None, share: None }
}

fn entry(journal: Journal, assets: Vec<AssetAssign>) -> Request {
    Request::Gl(GlRequest::AssetEntry(AssetEntry { journal, assets }))
}

fn reject(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before);
    e
}

/// Buy machine A1 for 1,00,000 from the bank in one journal, then sell it on 31 August for
/// 1,20,000 to the bank. The sale takes August's depreciation, 95,000 / 120 = 791.67, and
/// posts the gain 1,20,000 - (1,00,000 - 791.67) = 20,791.67. The same figures as the asset
/// sale against the retirement clearing account, with the bank in its place.
#[test]
fn gl_006_asset_acquisition_and_retirement_in_a_journal() {
    let mut k = kernel(&[("A1", ax::machine("Paper machine dryer"))]);
    let buy = entry(
        journal(d(2026, 8, 15), "INR", vec![jl("140710", "100000"), jl("111400", "-100000")]),
        vec![assign(1, "A1", AssetLineKind::Acquisition)],
    );
    let doc = ok_req(&mut k, buy);
    assert_eq!(doc.doc_type, "JE");
    assert_eq!(lines(&doc), want(&[("111400", "-100000"), ("140710", "100000")]));
    assert!(doc.lines.iter().any(|l| l.account == "140710" && l.asset.as_deref() == Some("A1")));
    assert_eq!(reg(&k, "A1", "01").cost, dec("100000"));

    let sell = entry(
        journal(d(2026, 8, 31), "INR", vec![jl("111400", "120000"), jl("140710", "-120000")]),
        vec![assign(2, "A1", AssetLineKind::Retirement)],
    );
    let doc = ok_req(&mut k, sell);
    assert_eq!(
        lines(&doc),
        want(&[
            ("111400", "120000"),
            ("641600", "791.67"),
            ("141400", "-791.67"),
            ("141400", "791.67"),
            ("140710", "-100000"),
            ("973600", "-20791.67"),
        ])
    );
    let t = reg(&k, "A1", "01");
    assert_eq!((t.cost, t.ordinary), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(k.state.balance("111400").local, dec("20000"));
}

/// A credit on an acquisition line is a credit memo: a rebate of 10,000 lowers the cost to
/// 90,000 and comes back to the bank.
#[test]
fn gl_006_credit_memo_line_and_refusals() {
    let mut k = kernel(&[("A1", ax::machine("Paper machine dryer"))]);
    let date = d(2026, 8, 15);
    let buy = journal(date, "INR", vec![jl("140710", "100000"), jl("111400", "-100000")]);
    ok_req(&mut k, entry(buy.clone(), vec![assign(1, "A1", AssetLineKind::Acquisition)]));
    let rebate = journal(d(2026, 8, 20), "INR", vec![jl("111400", "10000"), jl("140710", "-10000")]);
    let doc = ok_req(&mut k, entry(rebate.clone(), vec![assign(2, "A1", AssetLineKind::Acquisition)]));
    assert_eq!(lines(&doc), want(&[("111400", "10000"), ("140710", "-10000")]));
    assert_eq!(reg(&k, "A1", "01").cost, dec("90000"));

    // Without an asset assignment the asset account is automatic only, as before.
    assert_eq!(reject(&mut k, &entry(buy.clone(), vec![])), Rejection::GlInvalid(s("an asset entry needs at least one asset line")));
    assert_eq!(
        reject(&mut k, &entry(buy.clone(), vec![assign(3, "A1", AssetLineKind::Acquisition)])),
        Rejection::GlInvalid(s("asset line 3 is not a single line of the journal"))
    );
    // A retirement line must be a credit (the revenue).
    assert_eq!(
        reject(&mut k, &entry(buy.clone(), vec![assign(1, "A1", AssetLineKind::Retirement)])),
        Rejection::GlInvalid(s("retirement line 1 must be a credit (the revenue)"))
    );
    let mut usd = buy;
    usd.currency = s("USD");
    assert_eq!(
        reject(&mut k, &entry(usd, vec![assign(1, "A1", AssetLineKind::Acquisition)])),
        Rejection::GlInvalid(s("asset lines need a company-currency document"))
    );
}
