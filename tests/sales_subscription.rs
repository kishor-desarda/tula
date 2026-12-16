//! Subscription billing (the sales spec SAL-070a to SAL-070h): subscriptions with a plan and a
//! price per period, billed monthly / quarterly in advance or in arrears, prorated by days at the
//! start (billing anchor), on upgrades, downgrades, suspensions and cancellations (credit of the
//! unused part); renewals with a price uplift through the renewal run; usage charges rated by
//! graduated and volume tiers on top of the fixed fee; revenue over the service period through
//! the revenue contract module (one time-based obligation per term, prospective modifications,
//! termination); tax through the sales tax path (interim table and tax module). Amounts in INR;
//! interim tax code G18 = 18 % on 233500; revenue 865000; customer C-1 on 180300; revenue
//! contracts on billing clearing 274800, contract asset 201200, contract liability 843300.
//! Every amount is worked out in the comment above it.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::subscription::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::{AccountTax, Calc as TaxCalc, ItemKind, Supply, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRounding};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn scfg() -> Config {
    let mut c = rcfg();
    c.sales.subscriptions = Some(SubscriptionConfig { doc_type: s("SI"), credit_doc_type: None, record_doc_type: None });
    c
}

fn skernel() -> Kernel {
    Kernel::new(scfg())
}

fn sub(id: &str, start: Date, cycle: Cycle, timing: Timing, term: u32, price: &str) -> Subscription {
    Subscription {
        id: s(id),
        customer: s("C-1"),
        currency: s("INR"),
        date: start,
        start,
        cycle,
        timing,
        term_months: term,
        auto_renew: true,
        renewal: RenewalPrice::Same,
        plan: s("BASIC"),
        price: dec(price),
        quantity: Decimal::ONE,
        anchor: None,
        components: vec![],
        revenue_account: s("865000"),
        tax_code: Some(s("G18")),
        terms: None,
        contract: None,
    }
}

fn sreq(r: SubscriptionRequest) -> Request {
    sales(SalesRequest::Subscription(Box::new(r)))
}

fn create_sub(k: &mut Kernel, x: Subscription) -> Document {
    ok(k, &sreq(SubscriptionRequest::Create(Box::new(x))))
}

fn bill(id: &str, date: Date) -> Request {
    sreq(SubscriptionRequest::Bill(SubscriptionBilling { subscription: s(id), date }))
}

fn step(id: &str, date: Date, effective: Option<Date>) -> SubscriptionStep {
    SubscriptionStep { subscription: s(id), date, effective }
}

fn price_change(id: &str, date: Date, price: &str) -> Request {
    sreq(SubscriptionRequest::Change(Box::new(SubscriptionChange {
        subscription: s(id),
        date,
        price: Some(dec(price)),
        ..SubscriptionChange::default()
    })))
}

fn used(id: &str, on: Date, component: &str, q: &str) -> Request {
    sreq(SubscriptionRequest::Usage(UsageReading { subscription: s(id), date: on, used_on: on, component: s(component), quantity: dec(q) }))
}

fn sub_refusal(e: Rejection) -> SubscriptionRejection {
    match e {
        Rejection::Sales(SalesRejection::Subscription(x)) => x,
        other => panic!("not a subscription rejection: {other:?}"),
    }
}

fn state(k: &Kernel, id: &str) -> SubState {
    k.state.sales.subscriptions.get(id).cloned().unwrap_or_else(|| panic!("no subscription {id}"))
}

/// SAL-070a, SAL-070b, SAL-070h: monthly in advance with a billing anchor on the 1st. Start 16 Apr:
/// the first period 16-30 Apr is short, prorated by days of the full period 1-30 Apr:
/// 30,000 x 15 / 30 = 15,000; tax 18 % = 2,700; customer 17,700. From 1 May full periods of
/// 30,000 (tax 5,400, customer 35,400). Nothing is due before the start or twice. Monthly
/// recurring revenue on 1 May: 30,000.
#[test]
fn sales_070a_070b_monthly_in_advance_with_short_first_period() {
    let mut k = skernel();
    let mut x = sub("S-1", d(2026, 4, 16), Cycle::Monthly, Timing::Advance, 12, "30000");
    x.anchor = Some(d(2026, 5, 1));
    let c = create_sub(&mut k, x);
    assert!(c.lines.is_empty());
    assert_eq!(sub_refusal(refused(&mut k, &bill("S-1", d(2026, 4, 15)))), SubscriptionRejection::NothingDue);
    let first = ok(&mut k, &bill("S-1", d(2026, 4, 16)));
    assert_eq!(by_account(&first), amounts(&[("180300", "17700"), ("865000", "-15000"), ("233500", "-2700")]));
    assert_eq!(sub_refusal(refused(&mut k, &bill("S-1", d(2026, 4, 30)))), SubscriptionRejection::NothingDue);
    let may = ok(&mut k, &bill("S-1", d(2026, 5, 1)));
    assert_eq!(by_account(&may), amounts(&[("180300", "35400"), ("865000", "-30000"), ("233500", "-5400")]));
    assert_eq!(state(&k, "S-1").fee_billed.into_iter().collect::<Vec<_>>(), vec![(0, dec("15000")), (1, dec("30000"))]);
    assert_eq!(monthly_recurring(&k.state, d(2026, 5, 1)), vec![(s("S-1"), dec("30000"))]);
    // Billed late (1 Jul): June and July are both due and billed on one invoice, 60,000 + 10,800.
    let late = ok(&mut k, &bill("S-1", d(2026, 7, 1)));
    assert_eq!(by_account(&late), amounts(&[("180300", "70800"), ("865000", "-60000"), ("233500", "-10800")]));
}

/// SAL-070c, SAL-070d: upgrade, downgrade and cancellation inside a period billed in advance.
/// Monthly 31,000 from 1 Jul (July billed 31,000 + 5,580 = 36,580).
/// - Upgrade to 62,000 from 16 Jul: July = 15 days x 31,000/31 + 16 days x 62,000/31 =
///   15,000 + 32,000 = 47,000; debit true-up 16,000 + tax 2,880 = 18,880.
/// - August billed at 62,000 + 11,160 = 73,160 (reversed once and billed again).
/// - Downgrade to 31,000 from 11 Aug: August = 10 x 2,000 + 21 x 1,000 = 41,000; credit
///   21,000 + tax 3,780 = 24,780.
/// - Cancellation from 21 Aug: August = 10 x 2,000 + 10 x 1,000 = 30,000; credit of the unused
///   part 11,000 + tax 1,980 = 12,980.
///
/// Total billed 31,000 + 16,000 + 62,000 - 21,000 - 11,000 = 77,000 = July 47,000 + August 30,000.
#[test]
fn sales_070c_070d_upgrade_downgrade_and_cancellation_prorated() {
    let mut k = skernel();
    create_sub(&mut k, sub("S-3", d(2026, 7, 1), Cycle::Monthly, Timing::Advance, 12, "31000"));
    let jul = ok(&mut k, &bill("S-3", d(2026, 7, 1)));
    assert_eq!(by_account(&jul), amounts(&[("180300", "36580"), ("865000", "-31000"), ("233500", "-5580")]));
    let up = ok(
        &mut k,
        &sreq(SubscriptionRequest::Change(Box::new(SubscriptionChange {
            subscription: s("S-3"),
            date: d(2026, 7, 16),
            plan: Some(s("PRO")),
            price: Some(dec("62000")),
            ..SubscriptionChange::default()
        }))),
    );
    assert_eq!(by_account(&up), amounts(&[("180300", "18880"), ("865000", "-16000"), ("233500", "-2880")]));
    let before = state(&k, "S-3");
    let receivable = bal(&k, "180300");
    let aug = ok(&mut k, &bill("S-3", d(2026, 8, 1)));
    assert_eq!(by_account(&aug), amounts(&[("180300", "73160"), ("865000", "-62000"), ("233500", "-11160")]));
    // The latest billing is reversed exactly: the period is open for billing again.
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 8, 2), document: aug.number.clone(), reason: s("02") }));
    assert_eq!(state(&k, "S-3"), before);
    assert_eq!(bal(&k, "180300"), receivable);
    let aug = ok(&mut k, &bill("S-3", d(2026, 8, 2)));
    assert_eq!(by_account(&aug), amounts(&[("180300", "73160"), ("865000", "-62000"), ("233500", "-11160")]));
    let down = ok(&mut k, &price_change("S-3", d(2026, 8, 11), "31000"));
    assert_eq!(by_account(&down), amounts(&[("180300", "-24780"), ("865000", "21000"), ("233500", "3780")]));
    // An earlier bill and an event are not reversed; a change before the last one is refused.
    assert!(matches!(
        refused(&mut k, &Request::Reversal(Reversal { date: d(2026, 8, 12), document: aug.number.clone(), reason: s("02") })),
        Rejection::ReversalBlocked { .. }
    ));
    assert!(matches!(
        refused(&mut k, &Request::Reversal(Reversal { date: d(2026, 8, 12), document: down.number.clone(), reason: s("02") })),
        Rejection::ReversalBlocked { .. }
    ));
    let early = sreq(SubscriptionRequest::Change(Box::new(SubscriptionChange {
        subscription: s("S-3"),
        date: d(2026, 8, 12),
        effective: Some(d(2026, 8, 10)),
        price: Some(dec("40000")),
        ..SubscriptionChange::default()
    })));
    assert_eq!(sub_refusal(refused(&mut k, &early)), SubscriptionRejection::BadDate(d(2026, 8, 10)));
    let end = ok(&mut k, &sreq(SubscriptionRequest::Cancel(step("S-3", d(2026, 8, 20), Some(d(2026, 8, 21))))));
    assert_eq!(by_account(&end), amounts(&[("180300", "-12980"), ("865000", "11000"), ("233500", "1980")]));
    assert_eq!(state(&k, "S-3").fee_billed.into_iter().collect::<Vec<_>>(), vec![(0, dec("47000")), (1, dec("30000"))]);
    assert_eq!(sub_refusal(refused(&mut k, &bill("S-3", d(2026, 9, 1)))), SubscriptionRejection::NothingDue);
    assert_eq!(sub_refusal(refused(&mut k, &price_change("S-3", d(2026, 9, 1), "1"))), SubscriptionRejection::Cancelled(s("S-3")));
}

fn tier(up_to: Option<&str>, price: &str) -> Tier {
    Tier { up_to: up_to.map(dec), price: dec(price), flat: Decimal::ZERO }
}

/// SAL-070e, SAL-070f, SAL-070g: quarterly in arrears, 92,000 per quarter, with usage.
/// - API calls, graduated, 100 included, 2.00 up to 1,000, 1.50 up to 5,000, then 1.00: used
///   3,000 + 500 = 3,500 in the first quarter; charged 3,400 = 1,000 x 2 + 2,400 x 1.5 = 5,600.
/// - Storage, volume, 10 up to 100, 8 up to 1,000, then 5: 250 used, all at 8 = 2,000.
/// - Billed on the quarter's last day 30 Jun: 92,000 + 5,600 + 2,000 = 99,600; tax 17,928;
///   customer 1,17,528.
/// - Suspended 11 to 20 Jul (resumed 21 Jul): the second quarter (92 days) is charged for
///   82 days: 10 x 1,000 + 72 x 1,000 = 82,000; tax 14,760; customer 96,760; no usage.
#[test]
fn sales_070e_070f_070g_arrears_with_tiered_usage_and_suspension() {
    let mut k = skernel();
    let mut x = sub("S-4", d(2026, 4, 1), Cycle::Quarterly, Timing::Arrears, 12, "92000");
    x.auto_renew = false;
    x.components = vec![
        UsageComponent {
            id: s("API"),
            description: s("API calls"),
            rating: Rating::Graduated,
            tiers: vec![tier(Some("1000"), "2"), tier(Some("5000"), "1.5"), tier(None, "1")],
            included: dec("100"),
            account: None,
            tax_code: None,
        },
        UsageComponent {
            id: s("STORE"),
            description: s("Storage GB"),
            rating: Rating::Volume,
            tiers: vec![tier(Some("100"), "10"), tier(Some("1000"), "8"), tier(None, "5")],
            included: Decimal::ZERO,
            account: None,
            tax_code: None,
        },
    ];
    create_sub(&mut k, x);
    ok(&mut k, &used("S-4", d(2026, 5, 10), "API", "3000"));
    ok(&mut k, &used("S-4", d(2026, 6, 20), "API", "600"));
    // A negative reading corrects the period's usage: 3,600 - 100 = 3,500.
    ok(&mut k, &used("S-4", d(2026, 6, 21), "API", "-100"));
    ok(&mut k, &used("S-4", d(2026, 6, 30), "STORE", "250"));
    assert_eq!(sub_refusal(refused(&mut k, &used("S-4", d(2026, 6, 30), "CPU", "1"))), SubscriptionRejection::UnknownComponent(s("CPU")));
    assert_eq!(sub_refusal(refused(&mut k, &bill("S-4", d(2026, 6, 29)))), SubscriptionRejection::NothingDue);
    let q1 = ok(&mut k, &bill("S-4", d(2026, 6, 30)));
    assert_eq!(by_account(&q1), amounts(&[("180300", "117528"), ("865000", "-99600"), ("233500", "-17928")]));
    let charges = match q1.sales.as_deref() {
        Some(SalesRecord::Subscription(r)) => match &**r {
            SubRecord::Billed(b) => b.charges.iter().map(|c| (c.component.clone(), c.amount)).collect::<Vec<_>>(),
            _ => vec![],
        },
        _ => vec![],
    };
    assert_eq!(charges, vec![(None, dec("92000")), (Some(s("API")), dec("5600")), (Some(s("STORE")), dec("2000"))]);
    assert_eq!(
        sub_refusal(refused(&mut k, &used("S-4", d(2026, 6, 15), "API", "10"))),
        SubscriptionRejection::UsageBilled { component: s("API"), period: 0 }
    );
    let susp = ok(&mut k, &sreq(SubscriptionRequest::Suspend(step("S-4", d(2026, 7, 11), None))));
    assert!(susp.lines.is_empty());
    assert_eq!(
        sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Suspend(step("S-4", d(2026, 7, 12), None))))),
        SubscriptionRejection::AlreadySuspended
    );
    assert_eq!(sub_refusal(refused(&mut k, &used("S-4", d(2026, 7, 15), "API", "10"))), SubscriptionRejection::BadDate(d(2026, 7, 15)));
    ok(&mut k, &sreq(SubscriptionRequest::Resume(step("S-4", d(2026, 7, 21), None))));
    assert_eq!(
        sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Resume(step("S-4", d(2026, 7, 22), None))))),
        SubscriptionRejection::NotSuspended
    );
    let q2 = ok(&mut k, &bill("S-4", d(2026, 9, 30)));
    assert_eq!(by_account(&q2), amounts(&[("180300", "96760"), ("865000", "-82000"), ("233500", "-14760")]));
    // Not renewed automatically: the renewal run does not list it.
    assert!(renewals_due(&k.state, d(2027, 3, 31)).is_empty());
}

/// SAL-070h with SAL-070c, SAL-070d, SAL-070e: a subscription with a revenue contract. Monthly in
/// advance, 30,000, term of 3 months from 1 Apr, renewal +10 %.
/// - Contract RC-S2 created with obligation S-2-T1 over 3 months, priced 90,000.
/// - April and May billed to the billing clearing account 274800 (30,000 + 5,400 tax each);
///   run 31 May: 90,000 x 2/3 = 60,000 revenue, billings 60,000 taken over, no balance.
/// - June billed; upgrade to 60,000 from 16 Jun: June = 15,000 + 30,000 = 45,000, true-up
///   15,000 (+ 2,700 tax). Prospective modification on 15 Jun: recognised then 90,000 x
///   (2 + 15/30) / 3 = 75,000; S-2-T1 priced 30,000 + 30,000 + 45,000 = 1,05,000, the 30,000 left
///   recognised to 30 Jun. Run 30 Jun: 1,05,000 - 60,000 = 45,000 revenue = billed 45,000.
/// - Renewal on 30 Jun (listed by the renewal run): 60,000 + 10 % = 66,000 from 1 Jul;
///   obligation S-2-T2 over Jul-Sep priced 1,98,000.
/// - July, August billed 66,000 (+ 11,880); run 31 Aug: 1,98,000 x 2/3 = 1,32,000.
/// - September billed; cancellation from 16 Sep: September = 66,000 x 15/30 = 33,000, credit
///   33,000 + 5,940 tax; termination on 15 Sep freezes S-2-T2 at 1,98,000 x 2.5/3 = 1,65,000.
///   Run 30 Sep: 33,000 revenue. Revenue total 2,70,000 = billed 2,70,000; clearing, contract
///   asset and liability all zero.
#[test]
fn sales_070h_contract_subscription_recognised_over_the_service_period() {
    let mut k = skernel();
    let mut x = sub("S-2", d(2026, 4, 1), Cycle::Monthly, Timing::Advance, 3, "30000");
    x.renewal = RenewalPrice::Uplift(dec("10"));
    x.contract = Some(s("RC-S2"));
    create_sub(&mut k, x);
    let cs = k.state.contracts.contracts.get("RC-S2").cloned().unwrap_or_else(|| panic!("no contract"));
    assert_eq!(cs.contract.obligations.iter().map(|o| (o.id.clone(), o.price)).collect::<Vec<_>>(), vec![(s("S-2-T1"), Some(dec("90000")))]);
    let (r0, t0) = (bal(&k, "180300"), bal(&k, "233500"));
    for m in [4, 5] {
        let b = ok(&mut k, &bill("S-2", d(2026, m, 1)));
        assert_eq!(by_account(&b), amounts(&[("180300", "35400"), ("274800", "-30000"), ("233500", "-5400")]));
    }
    let run = ok(&mut k, &run_of(d(2026, 5, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "60000"), ("865000", "-60000")]));
    ok(&mut k, &bill("S-2", d(2026, 6, 1)));
    // A change of a contract subscription takes effect at the latest the day after posting.
    assert_eq!(
        sub_refusal(refused(
            &mut k,
            &sreq(SubscriptionRequest::Change(Box::new(SubscriptionChange {
                subscription: s("S-2"),
                date: d(2026, 6, 10),
                effective: Some(d(2026, 6, 16)),
                price: Some(dec("60000")),
                ..SubscriptionChange::default()
            })))
        )),
        SubscriptionRejection::FutureEffective(d(2026, 6, 16))
    );
    let up = ok(&mut k, &price_change("S-2", d(2026, 6, 16), "60000"));
    assert_eq!(by_account(&up), amounts(&[("180300", "17700"), ("274800", "-15000"), ("233500", "-2700")]));
    assert!(matches!(up.revenue.as_deref(), Some(ledger_kernel::revenue::RevenueRecord::Modification(_))));
    let run = ok(&mut k, &run_of(d(2026, 6, 30)));
    assert_eq!(by_account(&run), amounts(&[("274800", "45000"), ("865000", "-45000")]));
    assert!(renewals_due(&k.state, d(2026, 6, 29)).is_empty());
    assert_eq!(renewals_due(&k.state, d(2026, 6, 30)), vec![s("S-2")]);
    assert_eq!(
        sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Renew(step("S-2", d(2026, 6, 29), None))))),
        SubscriptionRejection::RenewalNotDue(d(2026, 6, 30))
    );
    let renewal = ok(&mut k, &sreq(SubscriptionRequest::Renew(step("S-2", d(2026, 6, 30), None))));
    assert!(renewal.lines.is_empty());
    assert!(renewals_due(&k.state, d(2026, 6, 30)).is_empty());
    let cs = k.state.contracts.contracts.get("RC-S2").cloned().unwrap_or_else(|| panic!("no contract"));
    assert_eq!(
        cs.contract.obligations.iter().map(|o| (o.id.clone(), o.price)).collect::<Vec<_>>(),
        vec![(s("S-2-T1"), Some(dec("105000"))), (s("S-2-T2"), Some(dec("198000")))]
    );
    for m in [7, 8] {
        let b = ok(&mut k, &bill("S-2", d(2026, m, 1)));
        assert_eq!(by_account(&b), amounts(&[("180300", "77880"), ("274800", "-66000"), ("233500", "-11880")]));
    }
    let run = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "132000"), ("865000", "-132000")]));
    ok(&mut k, &bill("S-2", d(2026, 9, 1)));
    let end = ok(&mut k, &sreq(SubscriptionRequest::Cancel(step("S-2", d(2026, 9, 15), Some(d(2026, 9, 16))))));
    assert_eq!(by_account(&end), amounts(&[("180300", "-38940"), ("274800", "33000"), ("233500", "5940")]));
    let run = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&run), amounts(&[("274800", "33000"), ("865000", "-33000")]));
    assert_eq!(bal(&k, "865000"), dec("-270000"));
    for a in ["274800", "201200", "843300"] {
        assert_eq!(bal(&k, a), Decimal::ZERO, "{a}");
    }
    // Billed 2,70,000 + tax (3 x 5,400 + 2,700 + 3 x 11,880 - 5,940 = 48,600).
    assert_eq!(bal(&k, "180300") - r0, dec("318600"));
    assert_eq!(bal(&k, "233500") - t0, dec("-48600"));
    assert_eq!(
        sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Renew(step("S-2", d(2026, 9, 30), None))))),
        SubscriptionRejection::Cancelled(s("S-2"))
    );
}

fn igst() -> TaxComponent {
    TaxComponent {
        key: s("OUT-IGST"),
        head: Some(s("IGST")),
        calc: TaxCalc::Percent,
        rates: vec![(d(2017, 7, 1), dec("18"))],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

/// Tax through the tax module: G18 mapped onto the tax module's code S2 (18 % on 233500). A
/// monthly invoice of 30,000 carries a tax line with the code and a tax item (base 30,000,
/// tax 5,400); a downgrade credit from 16 Jun (June 30 days: 15 x 1,000 + 15 x 500 = 22,500,
/// credit 7,500) carries a negative tax item (base -7,500, tax -1,350).
#[test]
fn sales_070a_070c_tax_from_the_tax_module() {
    let mut c = scfg();
    c.tax.codes.insert(
        s("S2"),
        TaxCode {
            description: s("Output 18"),
            kind: TaxKind::Output,
            country: None,
            supply: Supply::Taxable,
            components: vec![igst()],
            tolerance_abs: None,
            tolerance_pct: None,
            deferred: false,
            gst: true,
            reverse_charge: false,
            lut_required: false,
            common_credit: false,
            valid_from: None,
            valid_to: None,
        },
    );
    c.tax.accounts.insert(s("233500"), AccountTax { category: TaxCategory::OutputTax, code_optional: false });
    c.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("233500"),
        credit_account: None,
        modifier: Some(s("OUT-IGST")),
    });
    c.sales.tax_code_map.insert(s("G18"), s("S2"));
    let mut k = Kernel::new(c);
    create_sub(&mut k, sub("S-5", d(2026, 6, 1), Cycle::Monthly, Timing::Advance, 12, "30000"));
    let inv = ok(&mut k, &bill("S-5", d(2026, 6, 1)));
    assert_eq!(by_account(&inv), amounts(&[("180300", "35400"), ("865000", "-30000"), ("233500", "-5400")]));
    let items: Vec<(String, ItemKind, Decimal, Decimal)> =
        inv.tax_items.iter().map(|t| (t.code.clone(), t.item, t.base_local, t.tax_local)).collect();
    assert_eq!(items, vec![(s("S2"), ItemKind::Normal, dec("-30000"), dec("-5400"))]);
    let down = ok(&mut k, &price_change("S-5", d(2026, 6, 16), "15000"));
    assert_eq!(by_account(&down), amounts(&[("180300", "-8850"), ("865000", "7500"), ("233500", "1350")]));
    let items: Vec<(String, Decimal, Decimal)> = down.tax_items.iter().map(|t| (t.code.clone(), t.base_local, t.tax_local)).collect();
    assert_eq!(items, vec![(s("S2"), dec("7500"), dec("1350"))]);
}

/// Set-up checks: duplicate number, anchor outside the first cycle, tiers without an open last
/// tier, unknown subscription.
#[test]
fn sales_070a_invalid_subscriptions_are_refused() {
    let mut k = skernel();
    create_sub(&mut k, sub("S-6", d(2026, 4, 1), Cycle::Monthly, Timing::Advance, 12, "1000"));
    let again = sreq(SubscriptionRequest::Create(Box::new(sub("S-6", d(2026, 4, 1), Cycle::Monthly, Timing::Advance, 12, "1000"))));
    assert_eq!(sub_refusal(refused(&mut k, &again)), SubscriptionRejection::Exists(s("S-6")));
    let mut x = sub("S-7", d(2026, 4, 10), Cycle::Monthly, Timing::Advance, 12, "1000");
    x.anchor = Some(d(2026, 6, 1));
    assert!(matches!(sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Create(Box::new(x))))), SubscriptionRejection::Invalid(_)));
    let mut x = sub("S-8", d(2026, 4, 1), Cycle::Monthly, Timing::Arrears, 12, "1000");
    x.components = vec![UsageComponent {
        id: s("API"),
        description: String::new(),
        rating: Rating::Graduated,
        tiers: vec![tier(Some("10"), "1")],
        included: Decimal::ZERO,
        account: None,
        tax_code: None,
    }];
    assert!(matches!(sub_refusal(refused(&mut k, &sreq(SubscriptionRequest::Create(Box::new(x))))), SubscriptionRejection::Invalid(_)));
    assert_eq!(sub_refusal(refused(&mut k, &bill("S-X", d(2026, 4, 1)))), SubscriptionRejection::Unknown(s("S-X")));
}

/// Contract subscription `id` with revenue contract `rc`, in advance for a term of 12 months.
fn contract_sub(id: &str, rc: &str, start: Date, cycle: Cycle, price: &str) -> Subscription {
    let mut x = sub(id, start, cycle, Timing::Advance, 12, price);
    x.contract = Some(s(rc));
    x
}

fn cancel(id: &str, date: Date, effective: Date) -> Request {
    sreq(SubscriptionRequest::Cancel(step(id, date, Some(effective))))
}

/// The terminated contract keeps no contract balance and no billing clearing.
fn no_contract_balance(k: &Kernel) {
    for a in ["274800", "201200", "843300"] {
        assert_eq!(bal(k, a), Decimal::ZERO, "{a}");
    }
}

/// SAL-070d, SAL-070h: quarterly contract subscription cancelled inside its first quarter.
/// 90,000 per quarter from 1 Jan 2027 for 12 months: the obligation is 4 x 90,000 = 3,60,000
/// over 12 months. Billed 1 Jan: 90,000 (tax 16,200, customer 1,06,200). Run 31 Jan: revenue
/// 3,60,000 / 12 = 30,000; liability 90,000 - 30,000 = 60,000. Cancelled from 1 Feb (posted
/// 31 Jan): Q1 has 31 + 28 + 31 = 90 days, 31 served: 90,000 x 31 / 90 = 31,000; credit
/// 59,000 (tax 10,620, customer 69,620). The termination keeps 31,000 as revenue (the fees of
/// the days served; by months it was 30,000 and 1,000 stayed as liability). Run 28 Feb:
/// billings taken over -59,000, revenue 1,000, liability 60,000 released; no balance left.
#[test]
fn sales_070h_quarterly_contract_cancelled_mid_period_leaves_no_balance() {
    let mut k = skernel();
    create_sub(&mut k, contract_sub("S-Q", "RC-Q", d(2027, 1, 1), Cycle::Quarterly, "90000"));
    let b = ok(&mut k, &bill("S-Q", d(2027, 1, 1)));
    assert_eq!(by_account(&b), amounts(&[("180300", "106200"), ("274800", "-90000"), ("233500", "-16200")]));
    let run = ok(&mut k, &run_of(d(2027, 1, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "90000"), ("865000", "-30000"), ("843300", "-60000")]));
    let end = ok(&mut k, &cancel("S-Q", d(2027, 1, 31), d(2027, 2, 1)));
    assert_eq!(by_account(&end), amounts(&[("180300", "-69620"), ("274800", "59000"), ("233500", "10620")]));
    let run = ok(&mut k, &run_of(d(2027, 2, 28)));
    assert_eq!(by_account(&run), amounts(&[("274800", "-59000"), ("865000", "-1000"), ("843300", "60000")]));
    assert_eq!(bal(&k, "865000"), dec("-31000"));
    no_contract_balance(&k);
}

/// SAL-070d, SAL-070h: annual contract subscription cancelled inside its year. 3,66,000 per year
/// from 1 Apr 2027 (the year to 31 Mar 2028 has 366 days, 1,000 a day), 12 months: the
/// obligation is 3,66,000, 30,500 a month. Billed 1 Apr: 3,66,000 (tax 65,880, customer
/// 4,31,880). Run 30 Apr: revenue 30,500, liability 3,35,500. Cancelled from 16 Jun (posted
/// 15 Jun): 30 + 31 + 15 = 76 days served, 76,000; credit 2,90,000 (tax 52,200, customer
/// 3,42,200). By months the revenue would be 30,500 x 2.5 = 76,250 (250 left as contract
/// asset); the termination keeps 76,000. Run 30 Jun: billings -2,90,000, revenue 45,500
/// (76,000 - 30,500), liability 3,35,500 released.
#[test]
fn sales_070h_annual_contract_cancelled_mid_period_leaves_no_balance() {
    let mut k = skernel();
    create_sub(&mut k, contract_sub("S-A", "RC-A", d(2027, 4, 1), Cycle::Annual, "366000"));
    let b = ok(&mut k, &bill("S-A", d(2027, 4, 1)));
    assert_eq!(by_account(&b), amounts(&[("180300", "431880"), ("274800", "-366000"), ("233500", "-65880")]));
    let run = ok(&mut k, &run_of(d(2027, 4, 30)));
    assert_eq!(by_account(&run), amounts(&[("274800", "366000"), ("865000", "-30500"), ("843300", "-335500")]));
    let end = ok(&mut k, &cancel("S-A", d(2027, 6, 15), d(2027, 6, 16)));
    assert_eq!(by_account(&end), amounts(&[("180300", "-342200"), ("274800", "290000"), ("233500", "52200")]));
    let run = ok(&mut k, &run_of(d(2027, 6, 30)));
    assert_eq!(by_account(&run), amounts(&[("274800", "-290000"), ("865000", "-45500"), ("843300", "335500")]));
    assert_eq!(bal(&k, "865000"), dec("-76000"));
    no_contract_balance(&k);
}

/// SAL-070c, SAL-070d, SAL-070h: quarterly contract subscription upgraded, then cancelled. 90,000
/// per quarter from 1 Jan 2027 (obligation 3,60,000 over 12 months). Billed 1 Jan 90,000; run
/// 31 Jan: revenue 30,000, liability 60,000. Upgrade to 1,80,000 from 1 Feb (posted 31 Jan):
/// Q1 (90 days) = 90,000 x 31 / 90 + 1,80,000 x 59 / 90 = 31,000 + 1,18,000 = 1,49,000; debit
/// 59,000 (tax 10,620, customer 69,620); obligation 1,49,000 + 3 x 1,80,000 = 6,89,000,
/// prospective from 31 Jan (30,000 kept, 1/12 elapsed). Cancelled from 1 Mar (posted 28 Feb):
/// Q1 = 31,000 + 1,80,000 x 28 / 90 = 31,000 + 56,000 = 87,000; credit 62,000 (tax 11,160,
/// customer 73,160). By months the revenue would be 30,000 + 6,59,000 x 1/11 = 89,909.09
/// (2,909.09 left as contract asset); the termination keeps 87,000. Run 31 Mar: billings
/// 59,000 - 62,000 = -3,000, revenue 57,000, liability 60,000 released.
#[test]
fn sales_070h_quarterly_contract_cancelled_after_upgrade_leaves_no_balance() {
    let mut k = skernel();
    create_sub(&mut k, contract_sub("S-U", "RC-U", d(2027, 1, 1), Cycle::Quarterly, "90000"));
    ok(&mut k, &bill("S-U", d(2027, 1, 1)));
    let run = ok(&mut k, &run_of(d(2027, 1, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "90000"), ("865000", "-30000"), ("843300", "-60000")]));
    let up = ok(
        &mut k,
        &sreq(SubscriptionRequest::Change(Box::new(SubscriptionChange {
            subscription: s("S-U"),
            date: d(2027, 1, 31),
            effective: Some(d(2027, 2, 1)),
            price: Some(dec("180000")),
            ..SubscriptionChange::default()
        }))),
    );
    assert_eq!(by_account(&up), amounts(&[("180300", "69620"), ("274800", "-59000"), ("233500", "-10620")]));
    let cs = k.state.contracts.contracts.get("RC-U").cloned().unwrap_or_else(|| panic!("no contract"));
    assert_eq!(cs.contract.obligations.iter().map(|o| (o.id.clone(), o.price)).collect::<Vec<_>>(), vec![(s("S-U-T1"), Some(dec("689000")))]);
    let end = ok(&mut k, &cancel("S-U", d(2027, 2, 28), d(2027, 3, 1)));
    assert_eq!(by_account(&end), amounts(&[("180300", "-73160"), ("274800", "62000"), ("233500", "11160")]));
    let run = ok(&mut k, &run_of(d(2027, 3, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "-3000"), ("865000", "-57000"), ("843300", "60000")]));
    assert_eq!(bal(&k, "865000"), dec("-87000"));
    no_contract_balance(&k);
}
