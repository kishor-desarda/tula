//! Shared helpers of the asset tests (the assets and controlling spec part A).
#![allow(dead_code, unused_imports)]

pub use ledger_kernel::assets::sample as ax;
pub use ledger_kernel::assets::*;
pub use ledger_kernel::sample::dec;
pub use ledger_kernel::{check, Config, Date, Document, ItemRef, Kernel, LineRole, Rejection, Request};
pub use rust_decimal::Decimal;

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

/// Kernel of the sample company with asset accounting and the given masters.
pub fn kernel(masters: &[(&str, AssetMaster)]) -> Kernel {
    let mut c = ax::config();
    for (id, m) in masters {
        c.assets.assets.insert(s(id), m.clone());
    }
    Kernel::new(c)
}

pub fn audit(k: &Kernel) {
    if let Err(e) = check::audit(&k.config, &k.state) {
        panic!("audit failed: {e}");
    }
}

/// Post an asset request; it must succeed and the audit must pass afterwards.
pub fn ok(k: &mut Kernel, r: AssetRequest) -> Document {
    let doc = match k.execute(&Request::Asset(r)) {
        Ok(d) => d,
        Err(e) => panic!("refused: {e:?}"),
    };
    audit(k);
    doc
}

pub fn ok_req(k: &mut Kernel, r: Request) -> Document {
    let doc = match k.execute(&r) {
        Ok(d) => d,
        Err(e) => panic!("refused: {e:?}"),
    };
    audit(k);
    doc
}

/// Post an asset request that must be refused; returns the asset error.
pub fn refuse(k: &mut Kernel, r: AssetRequest) -> Rejection {
    let before = k.state.clone();
    match k.execute(&Request::Asset(r)) {
        Ok(d) => panic!("posted {} but should be refused", d.number),
        Err(e) => {
            assert_eq!(k.state, before);
            e
        }
    }
}

/// Lines of a document as (account, company-currency amount), sorted; group-currency-only
/// rounding lines (no company-currency amount) are left out.
pub fn lines(doc: &Document) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = doc.lines.iter().filter(|l| !l.local.is_zero()).map(|l| (l.account.clone(), l.local)).collect();
    v.sort();
    v
}

/// Expected lines from (account, amount) pairs, sorted.
pub fn want(x: &[(&str, &str)]) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = x.iter().map(|(a, m)| (s(a), dec(m))).collect();
    v.sort();
    v
}

/// Cost centre of the line on an account (first one).
pub fn cc_of(doc: &Document, account: &str) -> Option<String> {
    doc.lines.iter().find(|l| l.account == account).and_then(|l| l.cost_center.clone())
}

pub fn values(doc: &Document) -> Vec<AssetValue> {
    doc.assets.as_ref().map(|a| a.values.clone()).unwrap_or_default()
}

/// Run every regular period from (fy, p) to (to_fy, to_p) inclusive.
pub fn runs_until(k: &mut Kernel, from: (i32, u32), to: (i32, u32)) -> Vec<Document> {
    let mut out = Vec::new();
    let (mut fy, mut p) = from;
    while (fy, p) <= to {
        out.push(ok(k, AssetRequest::Run(ax::run(fy, p))));
        if p == 12 {
            fy += 1;
            p = 1;
        } else {
            p += 1;
        }
    }
    out
}

pub fn reg(k: &Kernel, asset: &str, area: &str) -> post::Tot {
    report::register(&k.config, &k.state, asset, area).unwrap()
}

pub fn acq(asset: &str, date: Date, amount: &str) -> AssetRequest {
    AssetRequest::Acquisition(ax::acquisition(asset, date, amount))
}

pub fn reverse(k: &mut Kernel, doc: &str, date: Date) -> Result<Document, Rejection> {
    let r = k.execute(&ledger_kernel::sample::reverse(date, doc));
    if r.is_ok() {
        audit(k);
    }
    r
}

pub fn asset_err(e: Rejection) -> AssetError {
    match e {
        Rejection::Asset(a) => a,
        other => panic!("not an asset rejection: {other:?}"),
    }
}
