//! Lease: tax on lease payments (LSE-041), the lease spec. The rent of each
//! payment is the base of the contract's tax code (generic tax module) and the lessor's
//! invoice-time withholding types are deducted (generic withholding module). The codes and
//! types here are sample configuration: an input tax of 18 % on rent ("RT"), the same not
//! deductible ("RN"), an output tax of 18 % on rent ("RS") and a withholding type of 10 % on
//! the rent without tax ("RENT").

mod try_common;

use ledger_kernel::lease::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

const APR1: Date = Date::new(2026, 4, 1);

fn month(k: u32) -> Date {
    APR1.add_months(k, Some(1))
}

fn component(key: &str, posting: TaxPosting) -> TaxComponent {
    TaxComponent {
        key: s(key),
        head: None,
        calc: Calc::Percent,
        rates: vec![(d(2020, 1, 1), dec("18"))],
        on_steps: vec![],
        with_net: false,
        posting,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

fn code(description: &str, kind: TaxKind, c: TaxComponent) -> TaxCode {
    TaxCode {
        description: s(description),
        kind,
        country: None,
        supply: Supply::Taxable,
        components: vec![c],
        tolerance_abs: None,
        tolerance_pct: None,
        deferred: false,
        gst: false,
        reverse_charge: false,
        lut_required: false,
        common_credit: false,
        valid_from: None,
        valid_to: None,
    }
}

fn kernel2() -> Kernel {
    let mut c = cfg();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    c.accounts.insert(s("237500"), gl("Input tax on rent"));
    c.accounts.insert(s("275500"), gl("Output tax on rent"));
    c.accounts.insert(s("277100"), gl("Withholding tax payable on rent"));
    c.accounts.insert(s("473400"), Account { pl_type: Some(s("X")), ..gl("Non-deductible tax on rent") });
    c.tax.codes.insert(s("RT"), code("Input tax on rent", TaxKind::Input, component("IN-RENT", TaxPosting::Separate)));
    c.tax.codes.insert(s("RN"), code("Input tax on rent, not deductible", TaxKind::Input, component("IN-RENT-ND", TaxPosting::Distributed)));
    c.tax.codes.insert(s("RS"), code("Output tax on rent", TaxKind::Output, component("OUT-RENT", TaxPosting::Separate)));
    let rule = |key: AutoKey, modifier: &str, account: &str| AccountRule {
        key,
        valuation_class: None,
        account: s(account),
        credit_account: None,
        modifier: Some(s(modifier)),
    };
    c.account_determination.push(rule(AutoKey::Tax, "IN-RENT", "237500"));
    c.account_determination.push(rule(AutoKey::Tax, "OUT-RENT", "275500"));
    c.account_determination.push(rule(AutoKey::Withholding, "RENT", "277100"));
    c.tax.withholding.types.insert(
        s("RENT"),
        WhtType {
            description: s("Withholding on rent"),
            section: s("RENT"),
            at: WhtTime::Invoice,
            base: WhtBase::Net,
            base_pct: Decimal::ONE_HUNDRED,
            rate: dec("10"),
            rate_individual: None,
            no_pan_rate: None,
            single_limit: None,
            aggregate_limit: None,
            accumulation: Accumulation::FiscalYear,
            exempt_base: None,
            min_amount: None,
            max_amount: None,
            rounding: TaxRounding::Commercial,
            unit: None,
            posting: WhtPosting::Reduce,
            collect: false,
            customer: false,
            depends_on: None,
            manual_allowed: false,
            rate_type: None,
            after_discount: false,
            partial: PartialRule::Proportional,
            form: None,
            base_tax_keys: vec![],
        },
    );
    c.tax.partners.insert(
        s("V-1"),
        PartnerTax {
            pan: Some(s("ABCDE1234F")),
            wht: vec![PartnerWht { wtype: s("RENT"), recipient: Recipient::Company, exemption: None }],
            ..Default::default()
        },
    );
    c.lease.accounts.insert(LRole::NonDeductibleTax, s("473400"));
    Kernel::new(c)
}

/// The office of tests/lse.rs: 36 months from 1 Apr 2026, 1,00,000 a month in advance, 5 %
/// escalation every 12 months, 9 % a year.
fn office(id: &str, tax: Option<PaymentTax>) -> LeaseContract {
    LeaseContract {
        id: s(id),
        role: LeaseRole::Lessee,
        partner: s("V-1"),
        partner_account: s("220900"),
        class: s("OFFICE"),
        currency: s("INR"),
        start: APR1,
        months: 36,
        payment: dec("100000"),
        frequency_months: 1,
        in_arrears: false,
        escalation_pct: dec("5"),
        escalation_every_months: 12,
        payments: vec![],
        rate: dec("9"),
        prepaid: Decimal::ZERO,
        direct_costs: Decimal::ZERO,
        incentives: Decimal::ZERO,
        restoration: Decimal::ZERO,
        offset_account: None,
        useful_life_months: None,
        exemption: None,
        asset_value: None,
        asset_carrying: None,
        security_deposit: None,
        head_lease: None,
        sale_leaseback: None,
        payment_tax: tax,
    }
}

fn taxed(code: &str, withholding: bool) -> Option<PaymentTax> {
    Some(PaymentTax { tax_code: Some(s(code)), withholding })
}

fn create(c: LeaseContract) -> Request {
    ls(LeaseRequest::Create(Box::new(c)))
}

fn pay(id: &str, date: Date) -> Request {
    ls(LeaseRequest::Pay(LeaseDate { id: s(id), date }))
}

fn run(id: &str, date: Date) -> Request {
    ls(LeaseRequest::Run(LeaseDate { id: s(id), date }))
}

/// (account, document, company, group currency) per line, sorted.
fn lines3(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<(String, Decimal, Decimal, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn rows(x: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<(String, Decimal, Decimal, Decimal)> = x.iter().map(|(a, b, c, g)| (s(a), dec(b), dec(c), dec(g))).collect();
    v.sort();
    v
}

/// LSE-041: every payment of the office carries input tax of 18 % on the rent (18,000 on
/// 1,00,000) and 10 % withholding on the rent without tax (10,000): the lessor's item is
/// 1,00,000 + 18,000 - 10,000 = 1,08,000; the lease liability and the right-of-use asset are
/// those of the untaxed office (32,19,629.58 and 33,19,629.58), the tax is input tax and the
/// withholding a payable. The same holds for each monthly payment; the 13th payment
/// (1,05,000 after the escalation) carries 18,900 tax and 10,500 withholding.
#[test]
fn lse_041_input_tax_and_withholding_on_lease_payments() {
    let mut k = kernel2();
    let c = ok(&mut k, &create(office("OFF-T", taxed("RT", true))));
    assert_eq!(
        net(&c),
        want(&[("146300", "3319629.58"), ("347000", "-3219629.58"), ("220900", "-108000.00"), ("237500", "18000.00"), ("277100", "-10000.00")])
    );
    assert_eq!((c.tax_items.len(), c.wht_items.len()), (1, 1));
    assert_eq!((c.tax_items[0].base_local, c.tax_items[0].tax_local), (dec("100000"), dec("18000")));
    assert_eq!((c.wht_items[0].base_local, c.wht_items[0].amount_local), (dec("100000"), dec("-10000")));
    ok(&mut k, &run("OFF-T", month(1)));
    let p1 = ok(&mut k, &pay("OFF-T", month(1)));
    assert_eq!(net(&p1), want(&[("347000", "100000.00"), ("220900", "-108000.00"), ("237500", "18000.00"), ("277100", "-10000.00")]));
    for m in 2..12 {
        ok(&mut k, &pay("OFF-T", month(m)));
    }
    let p12 = ok(&mut k, &pay("OFF-T", month(12)));
    let p12_net = net(&p12);
    assert_eq!((p12_net["220900"], p12_net["237500"], p12_net["277100"]), (dec("-113400"), dec("18900"), dec("-10500")));
    // Thirteen payments: tax 12 x 18,000 + 18,900; withholding 12 x 10,000 + 10,500.
    assert_eq!((bal(&k, "237500"), bal(&k, "277100")), (dec("234900"), dec("-130500")));
}

/// LSE-041: a non-deductible tax code: the 18,000 is expensed (non-deductible tax account),
/// not added to the lease; no withholding without the switch. A lessor (operating lease)
/// charges output tax on the rent: the customer owes 1,18,000. A lessee with an output code is
/// refused; a contract without `payment_tax` posts as before.
#[test]
fn lse_041_non_deductible_tax_and_lessor_output_tax() {
    let mut k = kernel2();
    let c = ok(&mut k, &create(office("OFF-N", taxed("RN", false))));
    assert_eq!(net(&c), want(&[("146300", "3319629.58"), ("347000", "-3219629.58"), ("220900", "-118000.00"), ("473400", "18000.00")]));
    assert!(c.wht_items.is_empty());

    let let_t = LeaseContract {
        id: s("LET-T"),
        role: LeaseRole::LessorOperating,
        partner: s("C-1"),
        partner_account: s("180300"),
        months: 24,
        ..office("LET-T", taxed("RS", false))
    };
    ok(&mut k, &create(let_t));
    ok(&mut k, &run("LET-T", month(1)));
    let p = ok(&mut k, &pay("LET-T", month(1)));
    assert_eq!(net(&p), want(&[("180300", "118000.00"), ("427200", "-100000.00"), ("275500", "-18000.00")]));

    let e = refuse(&mut k, &create(office("OFF-X", taxed("RS", false))));
    assert!(matches!(e, Rejection::LeaseInvalid(_)), "{e:?}");
    let plain = ok(&mut k, &create(office("OFF-P", None)));
    assert_eq!(net(&plain), want(&[("146300", "3319629.58"), ("347000", "-3219629.58"), ("220900", "-100000.00")]));
}

/// LSE-041 in a foreign currency: USD 1,000 a month for 12 months (rate 0) from 1 Apr at 83.
/// The commencement payment carries 18 % tax (USD 180, on the company-currency base 83,000:
/// 14,940) and 10 % withholding (USD 100 = 8,300): the lessor's item is USD 1,080 = 89,640;
/// the liability (USD 11,000 = 9,13,000) and the asset (USD 12,000 = 9,96,000) carry no tax.
/// Group currency USD: the document amounts.
#[test]
fn lse_041_tax_on_a_foreign_currency_lease() {
    let mut k = kernel2();
    let c = LeaseContract {
        currency: s("USD"),
        months: 12,
        payment: dec("1000"),
        escalation_pct: Decimal::ZERO,
        escalation_every_months: 0,
        rate: Decimal::ZERO,
        ..office("SRV-T", taxed("RT", true))
    };
    let doc = ok(&mut k, &create(c));
    assert_eq!(
        lines3(&doc),
        rows(&[
            ("146300", "12000.00", "996000.00", "12000.00"),
            ("347000", "-11000.00", "-913000.00", "-11000.00"),
            ("220900", "-1080.00", "-89640.00", "-1080.00"),
            ("237500", "180.00", "14940.00", "180.00"),
            ("277100", "-100.00", "-8300.00", "-100.00"),
        ])
    );
}
