//! Order invoices taxed by the tax module after the merge (the materials spec MAT-122, MAT-143;
//! the tax spec TAX-031): the order line's (or invoice line's) tax code, deductible input
//! tax on its own line with a tax item, non-deductible tax into stock (or price differences
//! when the goods are gone), and the tax code of a planned delivery cost.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::{AccountTax, Calc, ItemKind, Supply, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRounding};
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn comp(key: &str, rate: &str, posting: TaxPosting) -> TaxComponent {
    TaxComponent {
        key: s(key),
        head: Some(s("IGST")),
        calc: Calc::Percent,
        rates: vec![(Date::new(2017, 7, 1), dec(rate))],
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

fn code(description: &str, components: Vec<TaxComponent>) -> TaxCode {
    TaxCode {
        description: s(description),
        kind: TaxKind::Input,
        country: None,
        supply: Supply::Taxable,
        components,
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

/// The materials test company with input IGST 18 % (P2, deductible, 235500) and 18 % not
/// deductible (PN, distributed into the cost); P5 5 % for freight.
fn kernel_t() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("235500"), Account::new("Input IGST", AccountKind::Gl, false));
    c.tax.country = s("IN");
    c.tax.codes.insert(s("P2"), code("Input IGST 18", vec![comp("IN-IGST", "18", TaxPosting::Separate)]));
    c.tax.codes.insert(s("P5"), code("Input IGST 5", vec![comp("IN-IGST", "5", TaxPosting::Separate)]));
    c.tax.codes.insert(s("PN"), code("Input IGST 18 not deductible", vec![comp("IN-ND", "18", TaxPosting::Distributed)]));
    c.tax.accounts.insert(s("235500"), AccountTax { category: TaxCategory::InputTax, code_optional: false });
    c.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("235500"),
        credit_account: None,
        modifier: Some(s("IN-IGST")),
    });
    Kernel::new(c)
}

/// MAT-143, TAX-031: 10 plates at 1,000 with code P2 on the order line; received, then
/// invoiced at 10,000: Dr GR/IR 10,000 / Dr input IGST 1,800 / Cr V-1 11,800, with one tax item
/// (base 10,000, tax 1,800). The header total typed as 11,800 agrees.
#[test]
fn materials_143_order_line_tax_code_gives_input_tax() {
    let mut k = kernel_t();
    ok(&mut k, &po("PO-910", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.tax_code = Some(s("P2")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-910", 10, "10")]));
    let i = ok(&mut k, &iv_with(nov(3), vec![il("PO-910", 10, "10", "10000")], |r| r.gross = Some(dec("11800"))));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::Tax, "235500", "1800"), row(L::Vendor, "220900", "-11800")]);
    let items: Vec<_> = i.tax_items.iter().map(|t| (t.code.clone(), t.kind, t.item, t.base_local, t.tax_local)).collect();
    assert_eq!(items, vec![(s("P2"), TaxKind::Input, ItemKind::Normal, dec("10000"), dec("1800"))]);
    assert_eq!(i.tax_data.as_ref().and_then(|t| t.partner.clone()), Some(s("V-1")));
    assert_eq!(bal(&k, "270200"), dec("0"));
    // A credit memo for 2 plates takes the tax back: Dr V-1 2,360 / Cr GR/IR 2,000 / Cr IGST 360.
    let cm = ok(&mut k, &iv_with(nov(4), vec![il("PO-910", 10, "2", "2000")], |r| r.kind = ledger_kernel::po_invoice::InvoiceKind::CreditMemo));
    assert!(cm.lines.iter().any(|l| l.role == L::Tax && l.local == dec("-360")));
    assert_eq!(vendor_line(&cm).local, dec("2360"));
    assert_eq!(bal(&k, "235500"), dec("1440"));
}

/// MAT-122: the same plates with code PN (input tax not deductible): the 1,800 is part of the
/// goods' cost. All ten plates are still on hand, so it goes to stock: Dr GR/IR 10,000 / Dr
/// stock 1,800 / Cr V-1 11,800, stock value 11,800; the tax item has no account. When the
/// plates are already issued, the tax goes to price differences instead.
#[test]
fn materials_122_non_deductible_tax_into_stock() {
    let mut k = kernel_t();
    ok(&mut k, &po("PO-911", nov(1), vec![with_line(ol(10, "M-200", "10", "1000"), |l| l.tax_code = Some(s("PN")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-911", 10, "10")]));
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-911", 10, "10", "10000")]));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::Stock, "441400", "1800"), row(L::Vendor, "220900", "-11800")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("10"), dec("11800")));
    assert_eq!(i.tax_items.len(), 1);
    assert_eq!((i.tax_items[0].account.clone(), i.tax_items[0].posting, i.tax_items[0].tax_local), (None, TaxPosting::Distributed, dec("1800")));

    // Goods issued before the invoice: no stock left to carry the tax.
    ok(&mut k, &po("PO-912", nov(1), vec![with_line(ol(10, "M-300", "5", "1000"), |l| l.tax_code = Some(s("PN")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-912", 10, "5")]));
    ok(&mut k, &ledger_kernel::sample::issue(nov(2), "M-300", "P1", "5"));
    let j = ok(&mut k, &iv(nov(3), vec![il("PO-912", 10, "5", "5000")]));
    same(&j, vec![row(L::GrIr, "270200", "5000"), row(L::PriceDifference, "333300", "900"), row(L::Vendor, "220900", "-5900")]);
}

/// MAT-122 (planned delivery costs): freight of 500 planned at 5 % with code P5 on the
/// condition: the carrier's invoice of 500 carries input IGST 25: Dr freight clearing 500 / Dr
/// IGST 25 / Cr V-9 525.
#[test]
fn materials_122_delivery_cost_tax_code() {
    let mut k = kernel_t();
    let l = with_line(ol(10, "M-100", "10", "1000"), |l| {
        l.conditions = vec![DeliveryCost {
            condition: s("FRT"),
            basis: CostBasis::Percent,
            rate: dec("5"),
            vendor: Some(s("V-9")),
            currency: None,
            tax_code: Some(s("P5")),
            ..DeliveryCost::default()
        }];
    });
    ok(&mut k, &po("PO-913", nov(1), vec![l]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-913", 10, "10")]));
    let f = ok(&mut k, &iv_req(invoice(nov(3), "V-9", "INR", vec![il_with(il("PO-913", 10, "10", "500"), |x| x.condition = Some(s("FRT")))])));
    same(&f, vec![row(L::DeliveryCost, "273200", "500"), row(L::Tax, "235500", "25"), row(L::Vendor, "220900", "-525")]);
    assert_eq!(f.tax_items.iter().map(|t| (t.code.clone(), t.tax_local)).collect::<Vec<_>>(), vec![(s("P5"), dec("25"))]);
}
