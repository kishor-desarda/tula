//! Localization hook (stage 1): the neutral hook changes nothing, a pack
//! can refuse a posting and add attributes that are stored, read back and audited, and
//! documents stored before the hook existed still verify.

use ledger_kernel::locale::{self, Derivation, Localization, Neutral, Proposal};
use ledger_kernel::sample::{self, dec, journal};
use ledger_kernel::*;

const JUN1: Date = Date::new(2026, 6, 1);

fn s(x: &str) -> String {
    x.to_string()
}

/// Expense 100 against bank, in June 2026 (fiscal year 2026, period 3).
fn expense() -> Request {
    journal("JE", JUN1, "INR", &[("600500", None, "100"), ("111400", None, "-100")])
}

/// A test pack that refuses every journal.
struct Refuser;

impl Localization for Refuser {
    fn id(&self) -> &str {
        "zz"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn check(&self, _cfg: &Config, _st: &State, req: &Request) -> Result<(), Rejection> {
        match req {
            Request::Journal(_) => Err(locale::refuse(self.id(), "journals need a registration")),
            _ => Ok(()),
        }
    }
}

/// A test pack that derives a header reference and a class for the first line.
struct Deriver;

impl Localization for Deriver {
    fn id(&self) -> &str {
        "zz"
    }
    fn version(&self) -> &str {
        "2026.1"
    }
    fn derive(&self, _cfg: &Config, _st: &State, _req: &Request, draft: &Proposal<'_>) -> Result<Vec<Derivation>, Rejection> {
        assert_eq!(draft.lines.len(), 2);
        Ok(vec![Derivation::header("zz.reference", "R-1"), Derivation::line(0, "zz.class", "A")])
    }
}

/// A test pack that derives for a line the draft does not have.
struct OutOfRange;

impl Localization for OutOfRange {
    fn id(&self) -> &str {
        "zz"
    }
    fn derive(&self, _cfg: &Config, _st: &State, _req: &Request, _draft: &Proposal<'_>) -> Result<Vec<Derivation>, Rejection> {
        Ok(vec![Derivation::line(9, "zz.class", "A")])
    }
}

#[test]
fn neutral_hook_gives_byte_identical_documents() {
    let cfg = sample::config();
    let st = State::default();
    let a = post(&cfg, &st, &expense()).unwrap_or_else(|e| panic!("{e:?}"));
    let b = post_localized(&cfg, &st, &expense(), &Neutral).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(a, b);
    let ja = serde_json::to_vec(&a.document).unwrap_or_else(|e| panic!("{e}"));
    let jb = serde_json::to_vec(&b.document).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ja, jb);
    // Nothing of the hook is stored for the neutral implementation.
    let text = String::from_utf8(ja).unwrap_or_else(|e| panic!("{e}"));
    assert!(!text.contains("attrs") && !text.contains("localization"), "{text}");
    assert_eq!(a.document.localization, None);
}

#[test]
fn refusing_pack_blocks_posting() {
    let cfg = sample::config();
    let st = State::default();
    let e = post_localized(&cfg, &st, &expense(), &Refuser).expect_err("refused");
    assert_eq!(e, Rejection::Localization { pack: s("zz"), reason: s("journals need a registration") });
    // The same request posts without the pack.
    assert!(post(&cfg, &st, &expense()).is_ok());
}

#[test]
fn derived_attributes_are_stored_read_back_and_audited() {
    let mut k = Kernel::new(sample::config());
    let p = post_localized(&k.config, &k.state, &expense(), &Deriver).unwrap_or_else(|e| panic!("{e:?}"));
    let doc = p.document.clone();
    assert_eq!(doc.attrs.get("zz.reference").map(String::as_str), Some("R-1"));
    assert_eq!(doc.lines[0].attrs.get("zz.class").map(String::as_str), Some("A"));
    assert!(doc.lines[1].attrs.is_empty());
    assert_eq!(doc.localization, Some(locale::PackStamp { id: s("zz"), version: s("2026.1") }));
    // Amounts are untouched: Dr 600500 100, Cr 111400 100.
    assert_eq!((doc.lines[0].local, doc.lines[1].local), (dec("100.00"), dec("-100.00")));
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // Read back from storage: the same document, and its hash still holds.
    let text = serde_json::to_string(&doc).unwrap_or_else(|e| panic!("{e}"));
    let back: Document = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back, doc);
    assert!(back.verify());
    // The read API sees it in its period.
    let docs: Vec<&Document> = read::documents(&k.state, 2026, 3).collect();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].attrs.get("zz.reference").map(String::as_str), Some("R-1"));
    assert_eq!(read::documents(&k.state, 2026, 4).count(), 0);
    // A reversal mirrors the lines with their attributes.
    let r = k.execute(&Request::Reversal(Reversal { date: JUN1, document: doc.number.clone(), reason: s("01") })).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(r.lines[0].attrs.get("zz.class").map(String::as_str), Some("A"));
    assert_eq!(r.lines[0].local, dec("-100.00"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn derivation_for_a_missing_line_is_refused() {
    let cfg = sample::config();
    let e = post_localized(&cfg, &State::default(), &expense(), &OutOfRange).expect_err("refused");
    assert!(matches!(e, Rejection::Localization { ref pack, .. } if pack == "zz"), "{e:?}");
}

#[test]
fn request_line_attributes_are_copied_to_the_posted_line() {
    let mut req = expense();
    if let Request::Journal(j) = &mut req {
        j.lines[0].attrs.insert(s("zz.class"), s("B"));
    }
    let mut k = Kernel::new(sample::config());
    let doc = k.execute(&req).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(doc.lines[0].attrs.get("zz.class").map(String::as_str), Some("B"));
    // A neutral posting is not stamped, even with attributes.
    assert_eq!(doc.localization, None);
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // A pack may not change a value the request supplied.
    let e = post_localized(&k.config, &k.state, &req, &Deriver).expect_err("conflict");
    assert!(matches!(e, Rejection::Localization { .. }), "{e:?}");
}

#[test]
fn partner_master_data_with_attributes() {
    let mut cfg = sample::config();
    cfg.localization.partners.entry(s("C-1")).or_default().insert(s("zz.registration"), s("REG-1"));
    cfg.localization.company.insert(s("zz.feature"), s("on"));
    let p = read::partner(&cfg, "C-1").unwrap_or_else(|| panic!("partner"));
    assert_eq!(p.attr("zz.registration"), Some("REG-1"));
    assert_eq!(read::partner(&cfg, "V-1").and_then(|p| p.attr("zz.registration")), None);
    assert!(read::partner(&cfg, "X-9").is_none());
    assert_eq!(read::partners(&cfg).count(), cfg.partners.len());
    assert_eq!(read::company_attr(&cfg, "zz.feature"), Some("on"));
    // Localization data round-trips with the configuration; an empty one is not written.
    let text = serde_json::to_string(&cfg).unwrap_or_else(|e| panic!("{e}"));
    let back: Config = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(back, cfg);
    let plain = serde_json::to_string(&sample::config()).unwrap_or_else(|e| panic!("{e}"));
    assert!(!plain.contains("\"localization\""));
}

/// A journal document stored before the hook existed (frozen JSON with the hash it was stored
/// with): it reads, re-serialises unchanged and verifies.
const STORED: &str = r#"{"number":"1026000007","doc_type":"JE","legal_numbering":false,"company":"PM01","fiscal_year":2026,"period":3,"date":{"y":2026,"m":6,"d":1},"currency":"INR","text":"Stored before the localization hook","reverses":null,"lines":[{"no":1,"role":"Entered","account":"600500","partner":null,"material":null,"plant":null,"quantity":null,"po":null,"cost_center":null,"payment_block":[],"doc":"100.00","local":"100.00","group":"1.20"},{"no":2,"role":"Entered","account":"111400","partner":null,"material":null,"plant":null,"quantity":null,"po":null,"cost_center":null,"payment_block":[],"doc":"-100.00","local":"-100.00","group":"-1.20"}],"stock":[],"grir":[],"hash":"5c2887c840f2f9ce7df1015c975d1792b754cda396eabaf95652002c173da450"}"#;

#[test]
fn documents_stored_before_the_hook_still_verify() {
    let doc: Document = serde_json::from_str(STORED).unwrap_or_else(|e| panic!("{e}"));
    let again = serde_json::to_string(&doc).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again, STORED);
    assert!(doc.verify());
    assert!(doc.attrs.is_empty() && doc.localization.is_none() && doc.lines.iter().all(|l| l.attrs.is_empty()));
}
