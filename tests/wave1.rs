//! Wave 1: posting core, period control, numbering, account derivation, currencies,
//! reversal. Every expected number below was worked out by hand (see comments).

use ledger_kernel::sample::{self, dec, invoice, issue, journal, receipt, reverse};
use ledger_kernel::*;
use std::collections::BTreeMap;

const NOV5: Date = Date::new(2026, 11, 5);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);

fn s(x: &str) -> String {
    x.to_string()
}

fn cfg() -> Config {
    sample::config()
}

fn try_post(cfg: &Config, r: &Request) -> Result<Posting, Rejection> {
    post(cfg, &State::default(), r)
}

fn jr(doc_type: &str, date: Date, cur: &str, lines: &[(&str, Option<&str>, &str)], f: impl FnOnce(&mut Journal)) -> Request {
    let mut r = journal(doc_type, date, cur, lines);
    if let Request::Journal(j) = &mut r {
        f(j);
    }
    r
}

fn simple(doc_type: &str, date: Date) -> Request {
    journal(doc_type, date, "INR", &[("600500", None, "100"), ("111400", None, "-100")])
}

fn series<'a>(c: &'a mut Config, t: &str) -> &'a mut Series {
    c.series.get_mut(t).expect("series")
}

fn acc<'a>(c: &'a mut Config, a: &str) -> &'a mut Account {
    c.accounts.get_mut(a).expect("account")
}

// ---------------------------------------------------------------- posting core

#[test]
fn blocked_account_is_refused_and_deletion_flag_warns() {
    let mut c = cfg();
    acc(&mut c, "600500").blocked = true;
    assert_eq!(try_post(&c, &simple("JE", DEC5)).err(), Some(Rejection::AccountBlocked(s("600500"))));
    let mut c = cfg();
    acc(&mut c, "600500").marked_for_deletion = true;
    let p = try_post(&c, &simple("JE", DEC5)).expect("posts");
    assert_eq!(p.messages.first().map(|m| m.rule.as_str()), Some("P6"));
}

/// P7 (corrected by issue 123): an account kept in a foreign currency takes only documents in
/// that currency, not company-currency documents; an account kept in company currency takes
/// any document currency.
#[test]
fn account_currency_accepts_own_currency_only() {
    let mut c = cfg();
    acc(&mut c, "111400").currency = Some(s("USD"));
    assert!(matches!(try_post(&c, &simple("JE", DEC5)), Err(Rejection::AccountCurrency { .. })), "INR on a USD account");
    let usd = journal("JE", DEC5, "USD", &[("600500", None, "10"), ("111400", None, "-10")]);
    assert!(try_post(&c, &usd).is_ok());
    let eur = journal("JE", DEC5, "EUR", &[("600500", None, "10"), ("111400", None, "-10")]);
    assert!(matches!(try_post(&c, &eur), Err(Rejection::AccountCurrency { .. })));
}

#[test]
fn issue_123_account_in_company_currency_takes_any_document_currency() {
    let mut c = cfg();
    acc(&mut c, "600500").currency = Some(s("INR"));
    let usd = journal("JE", DEC5, "USD", &[("600500", None, "10"), ("111400", None, "-10")]);
    assert!(try_post(&c, &usd).is_ok());
}

#[test]
fn document_type_controls() {
    // Allowed account kinds.
    let mut c = cfg();
    series(&mut c, "JE").allowed_kinds = vec![AccountKind::Gl];
    let r = journal("JE", DEC5, "INR", &[("600500", None, "100"), ("220900", Some("V-1"), "-100")]);
    assert!(matches!(try_post(&c, &r), Err(Rejection::KindNotAllowed { .. })));

    // Reference required.
    let mut c = cfg();
    series(&mut c, "JE").require_reference = true;
    assert_eq!(try_post(&c, &simple("JE", DEC5)).err(), Some(Rejection::HeaderFieldRequired { field: "reference" }));
    let r = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.reference = Some(s("BILL-77")));
    assert_eq!(try_post(&c, &r).expect("posts").document.reference.as_deref(), Some("BILL-77"));

    // One partner per document (zero-value lines would not count).
    let mut c = cfg();
    series(&mut c, "JE").single_partner = true;
    let two = journal("JE", DEC5, "INR", &[("600500", None, "200"), ("220900", Some("V-1"), "-100"), ("220900", Some("V-2"), "-100")]);
    assert_eq!(try_post(&c, &two).err(), Some(Rejection::MultiplePartners));
    let one = journal("JE", DEC5, "INR", &[("600500", None, "200"), ("220900", Some("V-1"), "-100"), ("220900", Some("V-1"), "-100")]);
    assert!(try_post(&c, &one).is_ok());

    // Interface-only types accept imports only.
    let mut c = cfg();
    series(&mut c, "JE").interface_only = true;
    assert_eq!(try_post(&c, &simple("JE", DEC5)).err(), Some(Rejection::InterfaceOnly(s("JE"))));
    let imported = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.import = true);
    assert!(try_post(&c, &imported).is_ok());
    let ctx = Context { import: true, ..Context::default() };
    assert!(post_with(&c, &State::default(), &simple("JE", DEC5), &ctx).is_ok());

    // Line limit.
    let mut c = cfg();
    c.max_lines = Some(2);
    let three = journal("JE", DEC5, "INR", &[("600500", None, "60"), ("600500", None, "40"), ("111400", None, "-100")]);
    assert_eq!(try_post(&c, &three).err(), Some(Rejection::TooManyLines { max: 2 }));
}

#[test]
fn posting_into_an_earlier_fiscal_year_warns() {
    let ctx = Context { today: Some(Date::new(2027, 5, 1)), ..Context::default() };
    let p = post_with(&cfg(), &State::default(), &simple("JE", DEC5), &ctx).expect("posts");
    assert!(p.messages.iter().any(|m| m.rule == "B5"));
}

// ---------------------------------------------------------------- field status

#[test]
fn field_status_required_hidden_and_conflict() {
    let mut c = cfg();
    c.field_status_groups
        .insert(s("EXP"), [(LineField::CostCenter, FieldStatus::Required), (LineField::Assignment, FieldStatus::Hidden)].into_iter().collect());
    acc(&mut c, "600500").field_status_group = Some(s("EXP"));
    assert_eq!(try_post(&c, &simple("JE", DEC5)).err(), Some(Rejection::FieldRequired { line: 1, field: LineField::CostCenter }));
    let mut r = simple("JE", DEC5);
    if let Request::Journal(j) = &mut r {
        if let Some(l) = j.lines.first_mut() {
            l.cost_center = Some(s("CC1"));
            l.assignment = Some(s("A1"));
        }
    }
    let d = try_post(&c, &r).expect("posts").document;
    let l = d.lines.first().expect("line");
    assert_eq!((l.cost_center.as_deref(), l.assignment.as_deref()), (Some("CC1"), None), "hidden field cleared");

    // Transaction side says hidden, account says required: configuration conflict.
    c.role_field_status.insert(LineRole::Entered, [(LineField::CostCenter, FieldStatus::Hidden)].into_iter().collect());
    assert_eq!(try_post(&c, &r).err(), Some(Rejection::FieldStatusConflict { line: 1, field: LineField::CostCenter }));
}

// ---------------------------------------------------------------- periods

#[test]
fn account_range_rows_decide_for_their_accounts() {
    let mut c = cfg();
    // 510900-664883 open only up to period 8 (November); other G/L accounts up to 16.
    let mut r = PeriodRule::new(Some(PeriodKind::Gl), 2026, 1, 8);
    r.from_account = Some(s("510900"));
    r.to_account = Some(s("664883"));
    c.periods.push(r);
    assert!(matches!(try_post(&c, &simple("JE", DEC5)), Err(Rejection::PeriodClosed { kind: PeriodKind::Gl, period: 9, .. })));
    let revenue = journal("JE", DEC5, "INR", &[("111400", None, "100"), ("860500", None, "-100")]);
    assert!(try_post(&c, &revenue).is_ok());
    assert!(try_post(&c, &simple("JE", NOV5)).is_ok());
}

#[test]
fn closing_team_interval_and_missing_rows() {
    let mut c = cfg();
    // Header row: November only for the closing team, December onwards for everyone.
    let mut h = PeriodRule::new(None, 2026, 8, 8);
    h.group = Some(s("CLOSE"));
    h.second = Some(PeriodInterval { from_year: 2026, from_period: 9, to_year: 2026, to_period: 16 });
    c.periods.retain(|r| r.kind.is_some());
    c.periods.push(h);
    assert!(matches!(try_post(&c, &simple("JE", NOV5)), Err(Rejection::PeriodClosed { period: 8, .. })));
    let team = Context { groups: [s("CLOSE")].into_iter().collect(), ..Context::default() };
    assert!(post_with(&c, &State::default(), &simple("JE", NOV5), &team).is_ok());
    assert!(try_post(&c, &simple("JE", DEC5)).is_ok());

    // A kind with no row is closed.
    let mut c = cfg();
    c.periods.retain(|r| r.kind != Some(PeriodKind::Customer));
    let r = journal("JE", DEC5, "INR", &[("180300", Some("C-1"), "100"), ("860500", None, "-100")]);
    assert!(matches!(try_post(&c, &r), Err(Rejection::PeriodClosed { kind: PeriodKind::Customer, .. })));
}

#[test]
fn special_periods_only_from_the_last_period() {
    // Fiscal year April-March: 31 March 2027 is period 12 of 2026.
    let mar31 = Date::new(2027, 3, 31);
    let r = jr("JE", mar31, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.special_period = Some(13));
    let d = try_post(&cfg(), &r).expect("posts").document;
    assert_eq!((d.fiscal_year, d.period), (2026, 13));
    let r = jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.special_period = Some(13));
    assert_eq!(try_post(&cfg(), &r).err(), Some(Rejection::SpecialPeriodNotAllowed { period: 13 }));
    let r = jr("JE", mar31, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.special_period = Some(17));
    assert_eq!(try_post(&cfg(), &r).err(), Some(Rejection::SpecialPeriodNotAllowed { period: 17 }));
}

#[test]
fn material_period_current_previous_and_one_step() {
    let mut c = cfg();
    c.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 9, back_posting: false, back_posting_off_after_change: true });
    // December (9) is current: fine. November (8) is previous: only with back-posting.
    assert!(try_post(&c, &receipt(DEC5, "PO1", "M-100", "P1", "1", "5", "USD")).is_ok());
    let nov = receipt(NOV5, "PO1", "M-100", "P1", "1", "5", "USD");
    assert!(matches!(try_post(&c, &nov), Err(Rejection::MaterialPeriodClosed { period: 8, .. })));
    if let Some(mp) = c.material_period.as_mut() {
        mp.back_posting = true;
    }
    assert!(try_post(&c, &nov).is_ok());
    // Moving on: one step only; back-posting switches off by itself.
    assert!(matches!(periods::advance_material_period(&mut c, (2026, 11)), Err(Rejection::MaterialPeriodStep { .. })));
    periods::advance_material_period(&mut c, (2026, 10)).expect("next period");
    assert_eq!(c.material_period.as_ref().map(|m| (m.period, m.back_posting)), Some((10, false)));
}

// ---------------------------------------------------------------- numbering

#[test]
fn shared_continuous_exhausted_and_warning() {
    let mut c = cfg();
    c.series.insert(s("SB"), {
        let mut x = Series::new("XX", 8, false, None);
        x.number_range = Some(s("JE"));
        x
    });
    let mut k = Kernel::new(c);
    assert_eq!(k.execute(&simple("JE", DEC5)).expect("1").number, "102600000001");
    let d = k.execute(&simple("SB", DEC5)).expect("2");
    assert_eq!((d.number.as_str(), d.doc_type.as_str()), ("102600000002", "SB"));
    check::audit(&k.config, &k.state).expect("audit with shared range");

    let mut c = cfg();
    series(&mut c, "JE").continuous = true;
    assert_eq!(try_post(&c, &simple("JE", DEC5)).expect("posts").document.number, "1000000001");

    let mut c = cfg();
    series(&mut c, "JE").last_number = Some(2);
    series(&mut c, "JE").warn_percent = Some(50);
    let mut k = Kernel::new(c);
    // 1 of 2 used = 50% left: warn.
    let p = post(&k.config, &k.state, &simple("JE", DEC5)).expect("1");
    assert!(p.messages.iter().any(|m| m.rule == "N6"));
    k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    k.execute(&simple("JE", DEC5)).expect("2");
    assert_eq!(k.execute(&simple("JE", DEC5)).err(), Some(Rejection::RangeExhausted { doc_type: s("JE") }));
}

/// Issue 203: the fill warning percentage is the share of the range still left. Range 1..20
/// with 10: numbers 1 to 17 do not warn (17 x 100 < 20 x 90), 18 to 20 do (2 numbers = 10 %
/// left). Under the old reading (10 % used) number 2 would already warn.
#[test]
fn issue_203_fill_warning_percentage_is_share_remaining() {
    let mut c = cfg();
    series(&mut c, "JE").last_number = Some(20);
    series(&mut c, "JE").warn_percent = Some(10);
    let mut k = Kernel::new(c);
    for n in 1..=20u32 {
        let p = post(&k.config, &k.state, &simple("JE", DEC5)).unwrap_or_else(|e| panic!("{n}: {e:?}"));
        let n6 = p.messages.iter().find(|m| m.rule == "N6").map(|m| m.text.clone());
        let want = (n >= 18).then(|| s("only 10% of number range JE left"));
        assert_eq!(n6, want, "number {n}");
        k.state.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
}

#[test]
fn external_numbers() {
    let mut c = cfg();
    let mut ex = Series::new("", 0, false, None);
    ex.external = true;
    c.series.insert(s("EX"), ex);
    let mut k = Kernel::new(c);
    assert_eq!(k.execute(&simple("EX", DEC5)).err(), Some(Rejection::NumberRequired));
    let with = |n: &str| jr("EX", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.number = Some(s(n)));
    let d = k.execute(&with("OLD-0042")).expect("posts");
    assert_eq!(d.number, "OLD-0042");
    assert_eq!(k.execute(&with("OLD-0042")).err(), Some(Rejection::NumberTaken(s("OLD-0042"))));
    assert_eq!(
        k.execute(&jr("JE", DEC5, "INR", &[("600500", None, "100"), ("111400", None, "-100")], |j| j.number = Some(s("X")))).err(),
        Some(Rejection::NumberNotAllowed)
    );
    // Its reversal would need a typed number: refused.
    assert_eq!(k.execute(&reverse(DEC5, "OLD-0042")).err(), Some(Rejection::ExternalReversalType(s("EX"))));
    check::audit(&k.config, &k.state).expect("external numbers are outside every sequence");
}

// ---------------------------------------------------------------- account derivation

#[test]
fn exact_match_and_credit_account() {
    // A valuation category with no stock entry is refused (no silent fallback).
    let mut c = cfg();
    c.materials.insert(
        s("M-900"),
        Material { description: s("Test"), valuation_class: s("9999"), price_control: PriceControl::Moving, standard_price: None },
    );
    let r = receipt(DEC5, "PO9", "M-900", "P1", "1", "5", "USD");
    assert_eq!(try_post(&c, &r).err(), Some(Rejection::NoAccountDetermination { key: AutoKey::Stock, valuation_class: Some(s("9999")) }));

    // Price differences: gains to their own account.
    let mut c = cfg();
    c.accounts.insert(s("231100"), Account::new("Price differences (gain)", AccountKind::Gl, true));
    for r in &mut c.account_determination {
        if r.key == AutoKey::PriceDifference {
            r.credit_account = Some(s("231100"));
        }
    }
    let mut k = Kernel::new(c);
    // 10 @ 5 USD received at 84 = 4200 INR; all issued; invoice 40 USD (rate 84) = 3360.
    // Difference -10 USD / -840 INR, no stock left -> price difference, credit -> 231100.
    k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).expect("receipt");
    k.execute(&issue(DEC5, "M-100", "P1", "10")).expect("issue");
    let d = k.execute(&invoice(DEC5, "PO1", "10", "40")).expect("invoice");
    let prd = d.lines.iter().find(|l| l.role == LineRole::PriceDifference).expect("prd line");
    assert_eq!((prd.account.as_str(), prd.doc, prd.local), ("231100", dec("-10"), dec("-840")));
    check::audit(&k.config, &k.state).expect("audit");
}

// ---------------------------------------------------------------- currencies

fn first_local(r: &Request, c: &Config) -> (Decimal, Decimal) {
    let d = try_post(c, r).expect("posts").document;
    let l = d.lines.first().expect("line");
    (l.local, l.group)
}

use rust_decimal::Decimal;

#[test]
fn ratios_indirect_quotes_and_local_source() {
    // 100 JPY = 55.55 INR: 1000 JPY = 555.50 INR; group 1000 x 0.0066 = 6.60 USD.
    let mut c = cfg();
    c.rates.retain(|r| !(r.from == "JPY" && r.to == "INR"));
    c.rates.push(Rate {
        rate_type: s("M"),
        from: s("JPY"),
        to: s("INR"),
        valid_from: Date::new(2026, 4, 1),
        rate: dec("55.55"),
        from_units: dec("100"),
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
    let r = journal("JE", DEC5, "JPY", &[("600500", None, "1000"), ("111400", None, "-1000")]);
    assert_eq!(first_local(&r, &c), (dec("555.50"), dec("6.60")));

    // GBP quoted indirectly: 1 INR = 0.0095 GBP, so 100 GBP = 100 / 0.0095 = 10526.315.. = 10526.32.
    // Group from local: 10526.32 / 84 (USD->INR on 5 Dec, inverted) = 125.3133 = 125.31.
    let mut c = cfg();
    c.currency_decimals.insert(s("GBP"), 2);
    c.rates.push(Rate {
        rate_type: s("M"),
        from: s("GBP"),
        to: s("INR"),
        valid_from: Date::new(2026, 4, 1),
        rate: dec("0.0095"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Indirect,
    });
    c.group_translation.source = GroupSource::Local;
    let r = journal("JE", DEC5, "GBP", &[("600500", None, "100"), ("111400", None, "-100")]);
    assert_eq!(first_local(&r, &c), (dec("10526.32"), dec("125.31")));
}

#[test]
fn inverse_switch_and_base_currency() {
    // Without inversion, INR -> USD (only USD -> INR is kept) has no rate.
    let mut c = cfg();
    c.rate_types.insert(s("M"), RateType { allow_inverse: false, base_currency: None });
    assert!(matches!(try_post(&c, &simple("JE", DEC5)), Err(Rejection::NoRate { .. })));

    // CHF has only CHF -> USD 1.10; through base USD: CHF -> INR = 1.10 x 84 = 92.40.
    // 10 CHF = 924.00 INR; group directly 11.00 USD.
    let mut c = cfg();
    c.currency_decimals.insert(s("CHF"), 2);
    c.rates.push(Rate {
        rate_type: s("M"),
        from: s("CHF"),
        to: s("USD"),
        valid_from: Date::new(2026, 4, 1),
        rate: dec("1.10"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
    c.rate_types.insert(s("M"), RateType { allow_inverse: true, base_currency: Some(s("USD")) });
    let r = journal("JE", DEC5, "CHF", &[("600500", None, "10"), ("111400", None, "-10")]);
    assert_eq!(first_local(&r, &c), (dec("924.00"), dec("11.00")));
}

#[test]
fn typed_rate_and_translation_date() {
    // Table EUR -> INR 90.1234; typed 100 deviates 10.96% (> 10%): warning; 10 EUR = 1000.00 INR.
    // Group from document currency: 10 x 1.0850 = 10.85 USD.
    let r = jr("JE", DEC5, "EUR", &[("600500", None, "10"), ("111400", None, "-10")], |j| j.rate = Some(dec("100")));
    let p = try_post(&cfg(), &r).expect("warning only");
    assert!(p.messages.iter().any(|m| m.rule == "B4"));
    let l = p.document.lines.first().expect("line");
    assert_eq!((l.local, l.group), (dec("1000.00"), dec("10.85")));
    let mut c = cfg();
    c.rate_deviation_is_error = true;
    assert!(matches!(try_post(&c, &r), Err(Rejection::RateDeviation { .. })));

    // Posted 12 Dec (rate 85) but translated at 5 Dec (rate 84): 10 USD = 840.00 INR.
    let r = jr("JE", DEC12, "USD", &[("600500", None, "10"), ("111400", None, "-10")], |j| j.translation_date = Some(DEC5));
    assert_eq!(first_local(&r, &cfg()).0, dec("840.00"));
}

// ---------------------------------------------------------------- reversal

#[test]
fn reversal_reason_and_dates() {
    let mut k = Kernel::new(cfg());
    let d = k.execute(&simple("JE", DEC5)).expect("posts");
    let rev = |date: Date, reason: &str| Request::Reversal(Reversal { date, document: d.number.clone(), reason: s(reason) });
    assert_eq!(k.execute(&rev(DEC5, "ZZ")).err(), Some(Rejection::ReversalReasonUnknown(s("ZZ"))));
    assert_eq!(k.execute(&rev(NOV5, "02")).err(), Some(Rejection::ReversalBeforeOriginal { original: DEC5 }));
    assert_eq!(k.execute(&rev(DEC12, "01")).err(), Some(Rejection::ReversalDateNotAllowed { original: DEC5 }));
    let r = k.execute(&rev(DEC5, "01")).expect("same date allowed");
    assert_eq!(r.reversal_reason.as_deref(), Some("01"));
}

#[test]
fn negative_posting_keeps_turnover_clean() {
    let run = |reason: &str, allowed: bool| -> BTreeMap<String, Turnover> {
        let mut c = cfg();
        c.negative_postings_allowed = allowed;
        series(&mut c, "JE").negative_postings = true;
        let mut k = Kernel::new(c);
        let d = k.execute(&simple("JE", DEC5)).expect("posts");
        k.execute(&Request::Reversal(Reversal { date: DEC5, document: d.number, reason: s(reason) })).expect("reverses");
        check::audit(&k.config, &k.state).expect("audit");
        k.state.turnover.clone()
    };
    let t = |m: &BTreeMap<String, Turnover>, a: &str| m.get(a).map(|x| (x.debit, x.credit));
    // Normal reversal: 600500 debit 100 (original) and credit 100 (reversal).
    let normal = run("02", true);
    assert_eq!(t(&normal, "600500"), Some((dec("100"), dec("100"))));
    // Negative posting: as if neither document existed.
    let negative = run("03", true);
    assert_eq!(t(&negative, "600500"), Some((dec("0"), dec("0"))));
    assert_eq!(t(&negative, "111400"), Some((dec("0"), dec("0"))));
    // The company has not allowed negative postings: normal reversal.
    let off = run("03", false);
    assert_eq!(t(&off, "600500"), Some((dec("100"), dec("100"))));
}

/// A line beyond the amount limit (10^18 in any currency) is refused: before the limit, a
/// company-currency journal of 79,228,162,514,264,337,593,543,950,335 (the decimal maximum)
/// posted, and the next posting on the same account overflowed the account balance.
#[test]
fn amount_beyond_the_limit_is_refused() {
    assert_eq!(engine::MAX_AMOUNT, dec("1000000000000000000"));
    let mut k = Kernel::new(cfg());
    let line = |account: &str, amount: rust_decimal::Decimal| JournalLine { account: s(account), amount, ..Default::default() };
    let jr = |a: rust_decimal::Decimal| {
        Request::Journal(Journal {
            doc_type: s("JE"),
            date: DEC5,
            currency: s("INR"),
            text: String::new(),
            lines: vec![line("600500", a), line("111400", -a)],
            import: false,
            reference: None,
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        })
    };
    let max = rust_decimal::Decimal::MAX;
    assert_eq!(k.execute(&jr(max)).err(), Some(Rejection::Overflow));
    assert_eq!(k.execute(&jr(engine::MAX_AMOUNT + dec("0.01"))).err(), Some(Rejection::Overflow));
    // At the limit: posts (group currency 10^18 / 83 is below it).
    k.execute(&jr(engine::MAX_AMOUNT)).expect("posts at the limit");
    k.execute(&jr(dec("1"))).expect("the account balance still adds up");
    check::audit(&k.config, &k.state).expect("audit");
}
