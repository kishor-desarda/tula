//! materials: GR/IR regrouping with expected input tax (MAT-152) and foreign-currency valuation
//! of open receipts (MAT-153). Company: `materials_common` with the sample regrouping accounts
//! (adjustment 270600, received-not-invoiced 270800), input IGST 18 % (code P2) and the sample
//! USD rates (83 until 30 Nov, 84 from 1 Dec, 85 from 10 Dec).

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_regroup::{GrirRegroupRun, RegroupSettings};
use ledger_kernel::sample::dec;
use ledger_kernel::tax::{Calc, Supply, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRounding};
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn igst18() -> TaxCode {
    TaxCode {
        description: s("Input IGST 18"),
        kind: TaxKind::Input,
        country: None,
        supply: Supply::Taxable,
        components: vec![TaxComponent {
            key: s("IN-IGST"),
            head: Some(s("IGST")),
            calc: Calc::Percent,
            rates: vec![(Date::new(2017, 7, 1), dec("18"))],
            on_steps: vec![],
            with_net: false,
            posting: TaxPosting::Separate,
            negative: false,
            rounding: TaxRounding::Commercial,
            unit: None,
            discount_relevant: true,
            itc_2b: false,
        }],
        tolerance_abs: None,
        tolerance_pct: None,
        deferred: false,
        gst: true,
        reverse_charge: false,
        lut_required: false,
        common_credit: false,
        valid_from: None,
        valid_to: None,
    }
}

fn kernel_r() -> Kernel {
    let mut c = cfg();
    for (no, name) in [("238500", "Expected input tax"), ("880200", "Unrealised exchange loss"), ("780200", "Unrealised exchange gain")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
    }
    c.tax.country = s("IN");
    c.tax.codes.insert(s("P2"), igst18());
    c.inventory.regroup =
        Some(RegroupSettings { expected_tax_account: Some(s("238500")), fx_loss_account: Some(s("880200")), fx_gain_account: Some(s("780200")) });
    Kernel::new(c)
}

fn run(date: Date, expected_tax: bool, fx_valuation: bool) -> Request {
    Request::Logistics(LogisticsRequest::GrirRegroupRun(GrirRegroupRun { date, expected_tax, fx_valuation }))
}

#[test]
fn materials_152_153_regrouping_with_expected_tax_and_fx_valuation() {
    let mut k = kernel_r();
    // PO-152: 10 plates at 1,000 INR with input IGST 18 %, received, not invoiced: 10,000.
    ok(&mut k, &po("PO-152", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(s("P2")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-152", 10, "10")]));
    // PO-153: 10 bearings at 10 USD received on 2 Nov at 83: 8,300 INR.
    ok(&mut k, &po_req(order("PO-153", "V-1", "USD", nov(1), vec![ol(10, "M-200", "10", "10")])));
    ok(&mut k, &gr(nov(2), vec![rl("PO-153", 10, "10")]));
    assert_eq!(open(&k, "PO-153/10"), (dec("10"), dec("8300")));
    // Plain regrouping only: 18,300 received-not-invoiced.
    let plain = ok(&mut k, &run(de(10), false, false));
    same(&plain, vec![row(L::Entered, "270600", "18300"), row(L::Entered, "270800", "-18300")]);
    // Reversed on its planned date, the next day (GL-062: no other date, not even its own
    // posting date); the regrouping moves no GR/IR, so the next run sees the same balances.
    ok(&mut k, &reverse(de(11), &plain));
    // With expected tax: 18 % of 10,000 = 1,800 more liability against input tax not yet
    // invoiced (PO-153 has no tax code). With valuation at 85 on 10 Dec: 100 USD = 8,500, 200
    // more liability, unrealised loss 200.
    let g = ok(&mut k, &run(de(10), true, true));
    same(
        &g,
        vec![
            row(L::Entered, "270600", "18300"),
            row(L::Entered, "270800", "-18300"),
            row(L::Entered, "238500", "1800"),
            row(L::Entered, "270800", "-1800"),
            row(L::Entered, "880200", "200"),
            row(L::Entered, "270800", "-200"),
        ],
    );
    assert_eq!(bal(&k, "270800"), dec("-20300"));
    // Reversed the next day: everything back to zero.
    ok(&mut k, &reverse(de(11), &g));
    for a in ["270600", "270800", "238500", "880200"] {
        assert_eq!(bal(&k, a), dec("0"), "{a}");
    }
}

#[test]
fn materials_153_invoiced_ahead_in_foreign_currency_is_a_gain_when_the_rate_rises() {
    let mut k = kernel_r();
    // 10 bearings at 10 USD invoiced on 2 Nov at 83 before any receipt: GR/IR debit 8,300.
    ok(&mut k, &po_req(order("PO-154", "V-1", "USD", nov(1), vec![ol(10, "M-200", "10", "10")])));
    ok(&mut k, &iv_with(nov(2), vec![il("PO-154", 10, "10", "100")], |i| i.currency = s("USD")));
    assert_eq!(open(&k, "PO-154/10"), (dec("-10"), dec("-8300")));
    // At 85 the 100 USD of goods to come are worth 8,500: asset up 200, unrealised gain 200.
    let g = ok(&mut k, &run(de(10), false, true));
    same(
        &g,
        vec![
            row(L::Entered, "270600", "-8300"),
            row(L::Entered, "271000", "8300"),
            row(L::Entered, "780200", "-200"),
            row(L::Entered, "271000", "200"),
        ],
    );
}

/// MAT-006 on the purchasing side: plant P1 in valuation group EXP has its own stock (300200)
/// and GR/IR (191120) accounts. 10 plates at 1,000 with input tax 18 % not deductible:
/// receipt Dr 300200 10,000 / Cr 191120 10,000; invoice Dr 191120 10,000 / Dr 300200 1,800
/// (tax into stock) / Cr vendor 11,800. The audit reconciles both grouped accounts.
#[test]
fn materials_006_grouped_plant_receipt_and_invoice_with_tax_into_stock() {
    let mut c = cfg();
    for (no, name) in [("300200", "Raw materials (export unit)"), ("191120", "GR/IR (export unit)")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
    }
    for (key, acc) in [(AutoKey::Stock, "300200"), (AutoKey::GrIr, "191120")] {
        c.account_determination.push(AccountRule {
            key,
            valuation_class: Some(s("RAW@EXP")),
            account: s(acc),
            credit_account: None,
            modifier: None,
        });
    }
    c.inventory.valuation_groups.insert(s("P1"), s("EXP"));
    c.tax.country = s("IN");
    let mut nd = igst18();
    if let Some(x) = nd.components.first_mut() {
        x.key = s("IN-ND");
        x.posting = TaxPosting::Distributed;
    }
    c.tax.codes.insert(s("PN"), nd);
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-160", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(s("PN")))]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-160", 10, "10")]));
    same(&g, vec![row(L::Stock, "300200", "10000"), row(L::GrIr, "191120", "-10000")]);
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-160", 10, "10", "10000")]));
    same(&i, vec![row(L::GrIr, "191120", "10000"), row(L::Stock, "300200", "1800"), row(L::Vendor, "220900", "-11800")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("11800")));
    assert_eq!(bal(&k, "441400"), dec("0"));
    assert_eq!(bal(&k, "270200"), dec("0"));
}

/// MAT-152 / TAX-033 / GL-151: one implementation of expected input tax. The run's switch
/// delegates to the tax-settings regrouping; a company that sets both is refused, so the tax
/// can never post twice. With only the tax setting, the plain run posts it once.
#[test]
fn materials_152_expected_tax_set_in_both_places_is_refused() {
    let mut k = kernel_r();
    k.config.tax.grir_expected_tax = Some(s("238500"));
    ok(&mut k, &po("PO-155", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(s("P2")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-155", 10, "10")]));
    assert!(matches!(no(&mut k, &run(de(10), true, false)), Rejection::StockRule { .. }));
    let g = ok(&mut k, &run(de(10), false, false));
    same(
        &g,
        vec![
            row(L::Entered, "270600", "10000"),
            row(L::Entered, "270800", "-10000"),
            row(L::Entered, "238500", "1800"),
            row(L::Entered, "270800", "-1800"),
        ],
    );
    assert_eq!(bal(&k, "238500"), dec("1800"));
}
