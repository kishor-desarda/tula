//! Trade, export regimes: the bond / letter of undertaking register, the net
//! foreign-exchange position of a unit in a special economic zone and merchanting trade
//! (the trade spec TRD-039, 040, 069).

mod tax_common;
mod trade_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::trade::regime::*;
use ledger_kernel::trade::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;
use trade_common::*;

const JUL1: Date = Date::new(2026, 7, 1);
const JUL31: Date = Date::new(2026, 7, 31);

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

/// Trade sample with the overseas buyer C-9.
fn kernel_c9() -> Kernel {
    let mut k = trade_kernel();
    let base = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    k.config.partners.insert(s("C-9"), base);
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    k
}

/// Export of USD `usd` (at 83) to C-9 without payment of tax under bond / undertaking `bond`.
fn under(k: &mut Kernel, date: Date, usd: &str, bond: &str) -> Document {
    let neg = format!("-{usd}");
    let h = TaxHeader { lut: Some(s(bond)), ..Default::default() };
    ok(k, &tj("SI", date, "USD", &[("180300", Some("C-9"), usd, None), ("864500", None, &neg, code_of("S0"))], h))
}

fn entries(r: &BondRegister) -> Vec<(Date, Decimal, Decimal, Option<Decimal>)> {
    r.entries.iter().map(|e| (e.date, e.debit, e.credit, e.balance)).collect()
}

/// TRD-039: running bond B-1 of 30,000 securing IGST 18 %. Exports of USD 1,000 (83,000)
/// debit 14,940 each: A on 1 July (restored by its shipping bill on 2 July), B on 3 July, C on 4
/// July (free balance 120), D of USD 100 on 5 July (1,494) takes the bond below zero: exceeded,
/// outstanding 31,374. Bond B-2 restores only on realisation (10 August). A letter of
/// undertaking carries no amount.
#[test]
fn trd_039_bond_and_undertaking_register() {
    let mut k = kernel_c9();
    k.config.trade.bonds.insert(s("B-1"), Bond { kind: BondKind::Running, amount: dec("30000"), ..Bond::default() });
    k.config.trade.bonds.insert(s("B-2"), Bond { kind: BondKind::Running, amount: dec("50000"), restore_on_realisation: true, ..Bond::default() });
    k.config.trade.bonds.insert(s("LUT-1"), Bond { kind: BondKind::Undertaking, ..Bond::default() });
    let a = under(&mut k, JUL1, "1000", "B-1");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-1", d(2026, 7, 2), vec![partner_item(&a, "180300")], "1000"))));
    under(&mut k, d(2026, 7, 3), "1000", "B-1");
    under(&mut k, d(2026, 7, 4), "1000", "B-1");
    under(&mut k, d(2026, 7, 5), "100", "B-1");
    let r = bond_register(&k.config, &k.state, "B-1", JUL31).unwrap_or_else(|| panic!("no bond"));
    let some = |x: &str| Some(dec(x));
    assert_eq!(
        entries(&r),
        vec![
            (JUL1, dec("14940"), Decimal::ZERO, some("15060")),
            (d(2026, 7, 2), Decimal::ZERO, dec("14940"), some("30000")),
            (d(2026, 7, 3), dec("14940"), Decimal::ZERO, some("15060")),
            (d(2026, 7, 4), dec("14940"), Decimal::ZERO, some("120")),
            (d(2026, 7, 5), dec("1494"), Decimal::ZERO, some("-1374")),
        ]
    );
    assert_eq!((r.outstanding, r.exceeded), (dec("31374"), true));
    // Restored on realisation.
    let g = under(&mut k, JUL1, "1000", "B-2");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-2", d(2026, 7, 2), vec![partner_item(&g, "180300")], "1000"))));
    let r2 = bond_register(&k.config, &k.state, "B-2", JUL31).unwrap_or_else(|| panic!("no bond"));
    assert_eq!((entries(&r2), r2.outstanding), (vec![(JUL1, dec("14940"), Decimal::ZERO, some("35060"))], dec("14940")));
    ok(&mut k, &Request::Clearing(clearing(d(2026, 8, 10), "USD", "180300", "C-9", vec![partner_item(&g, "180300")], "1000", ClearingMode::Full)));
    let r2 = bond_register(&k.config, &k.state, "B-2", d(2026, 8, 31)).unwrap_or_else(|| panic!("no bond"));
    assert_eq!(r2.entries.last().map(|e| (e.date, e.credit, e.balance)), Some((d(2026, 8, 10), dec("14940"), some("50000"))));
    assert_eq!(r2.outstanding, Decimal::ZERO);
    // Letter of undertaking: listed, nothing secured.
    under(&mut k, d(2026, 7, 6), "1000", "LUT-1");
    let u = bond_register(&k.config, &k.state, "LUT-1", JUL31).unwrap_or_else(|| panic!("no undertaking"));
    assert_eq!((entries(&u), u.outstanding, u.exceeded), (vec![(d(2026, 7, 6), Decimal::ZERO, Decimal::ZERO, None)], Decimal::ZERO, false));
    assert!(bond_register(&k.config, &k.state, "B-9", JUL31).is_none());
}

/// TRD-040: block April 2026 - March 2027 (one year). Exports FOB USD 20,000 at 84 =
/// 16,80,000; imported inputs USD 1,000 FOB (assessable 1,01,745); imported capital goods
/// USD 10,000 FOB (assessable 10,17,450) spread over 10 years: 1,01,745 in the block. Net
/// foreign exchange 14,76,510, positive.
#[test]
fn trd_040_net_foreign_exchange_of_a_zone_unit() {
    let mut k = trade_kernel();
    k.config.trade.capital_accounts.insert(s("694900"));
    let inv = export_invoice(&mut k, JUL1, "20000");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-40", JUL1, vec![partner_item(&inv, "180300")], "20000"))));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-401", JUL1, vec![boe_item()]))));
    let input = BoeItem { fob: dec("1000"), target: DutyTarget::Account { account: s("600500"), cost_center: None }, ..boe_item() };
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-402", JUL1, vec![input]))));
    let n = net_foreign_exchange(&k.config, &k.state, d(2026, 4, 1), d(2027, 3, 31));
    assert_eq!((n.exports, n.imports, n.capital_goods, n.capital_share), (dec("1680000"), dec("101745"), dec("1017450"), dec("101745")));
    assert_eq!((n.net, n.positive), (dec("1476510"), true));
    // The next block still carries a tenth of the capital goods imported in July 2026 (from
    // their import date, not from the block), and nothing else moved.
    let n2 = net_foreign_exchange(&k.config, &k.state, d(2027, 4, 1), d(2028, 3, 31));
    assert_eq!((n2.exports, n2.imports, n2.capital_goods, n2.capital_share), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, dec("101745")));
    assert_eq!((n2.net, n2.positive), (dec("-101745"), false));
}

/// TRD-069: M-1 bought USD 10,000 (8,30,000) on 1 July and sold USD 11,000 (9,13,000) on 5
/// July: margin 83,000; supplier paid 1 August, proceeds realised 1 September: outlay 31
/// days, completed. M-2: supplier paid 10 July, sale not realised at 1 December: outlay 144
/// days, over the four months, still open (completion due 1 April 2027).
#[test]
fn trd_069_merchanting_trade() {
    let mut k = trade_kernel();
    // The limits are configuration (the kernel has none): 9 months overall, 4 months outlay.
    k.config.trade.merchanting_limits =
        vec![MerchantingLimit { from: d(2000, 1, 1), completion_months: Some(9), outlay_months: 4, either_order: false }];
    let buy = |k: &mut Kernel, date: Date| ok(k, &jr("PI", date, "USD", &[("220900", Some("V-1"), "-10000", None), ("510900", None, "10000", None)]));
    let p1 = buy(&mut k, JUL1);
    let s1 = export_invoice(&mut k, d(2026, 7, 5), "11000");
    let p2 = buy(&mut k, JUL1);
    let s2 = export_invoice(&mut k, d(2026, 7, 5), "11000");
    for (id, p, sl) in [("M-1", &p1, &s1), ("M-2", &p2, &s2)] {
        k.config.trade.merchanting.insert(s(id), Merchanting { purchase: partner_item(p, "220900"), sale: partner_item(sl, "180300") });
    }
    let pay = |date: Date, doc: &Document| {
        Request::Clearing(clearing(date, "USD", "220900", "V-1", vec![partner_item(doc, "220900")], "10000", ClearingMode::Full))
    };
    ok(&mut k, &pay(d(2026, 8, 1), &p1));
    ok(&mut k, &pay(d(2026, 7, 10), &p2));
    ok(&mut k, &Request::Clearing(clearing(d(2026, 9, 1), "USD", "180300", "C-1", vec![partner_item(&s1, "180300")], "11000", ClearingMode::Full)));
    let rows = merchanting(&k.config, &k.state, d(2026, 12, 1));
    let got: Vec<(String, Decimal, Decimal, Decimal, i64, bool, MerchantingStatus)> =
        rows.iter().map(|r| (r.trade.clone(), r.purchase, r.sale, r.margin, r.outlay_days, r.outlay_exceeded, r.status)).collect();
    assert_eq!(
        got,
        vec![
            (s("M-1"), dec("830000"), dec("913000"), dec("83000"), 31, false, MerchantingStatus::Completed),
            (s("M-2"), dec("830000"), dec("913000"), dec("83000"), 144, true, MerchantingStatus::Open),
        ]
    );
    assert_eq!(rows[1].due, d(2027, 4, 1));
}

fn grant_run(date: Date) -> Request {
    treq(TradeRequest::CapitalGrant(ledger_kernel::trade::grant::CapitalGrant {
        doc_type: s("CU"),
        date,
        licence: s("EPCG-1"),
        asset_account: s("694900"),
    }))
}

/// TRD-038: capital goods imported under licence EPCG-1 save basic duty 1,01,745 and
/// surcharge 10,175: grant 1,11,920 (IGST saved is no grant). Recognised gross on 30 June
/// (asset / deferred income). Exports of 9,24,000 against the obligation of 18,91,242
/// release 1,11,920 x 9,24,000 / 18,91,242 = 54,680.51; a further 25,200 releases 1,491.29.
/// After a default the unmet share 55,748.20 is reversed against the asset and the deferred
/// income is nil. Without the setting the run is refused (contingent liability only).
#[test]
fn trd_038_capital_goods_duty_saved_as_grant() {
    let mut k = trade_kernel();
    k.config.trade.licences.insert(s("EPCG-1"), Licence { scheme: Scheme::CapitalGoods, issued: d(2026, 6, 2), ..Default::default() });
    let mut it = boe_item();
    it.licence = Some(s("EPCG-1"));
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-E1", d(2026, 6, 2), vec![it]))));
    assert!(trade_err(refuse(&mut k, &grant_run(d(2026, 6, 30)))).contains("not chosen"));
    for (no, name) in [("403200", "Deferred government grants"), ("811000", "Government grant income")] {
        k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
    }
    k.config.trade.grant = Some(ledger_kernel::trade::grant::GrantAccounts { deferred: s("403200"), income: s("811000") });
    let g = ok(&mut k, &grant_run(d(2026, 6, 30)));
    assert_eq!(local_lines(&g), ll(&[("694900", "111920"), ("403200", "-111920")]));
    let inv = export_invoice(&mut k, JUL1, "11000");
    let mut s1 = sb("SB-E1", JUL1, vec![partner_item(&inv, "180300")], "11000");
    s1.licence = Some(s("EPCG-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    let g = ok(&mut k, &grant_run(d(2026, 12, 1)));
    assert_eq!(local_lines(&g), ll(&[("403200", "54680.51"), ("811000", "-54680.51")]));
    assert!(trade_err(refuse(&mut k, &grant_run(d(2026, 12, 1)))).contains("nothing to post"));
    let inv2 = export_invoice(&mut k, JUL1, "300");
    let mut s2 = sb("SB-E2", JUL1, vec![partner_item(&inv2, "180300")], "300");
    s2.licence = Some(s("EPCG-1"));
    ok(&mut k, &treq(TradeRequest::ShippingBill(s2)));
    let default = LicenceDefault {
        doc_type: s("CU"),
        date: d(2027, 1, 15),
        licence: s("EPCG-1"),
        duty_account: s("694900"),
        payable_account: s("426010"),
        payable_partner: None,
    };
    ok(&mut k, &treq(TradeRequest::LicenceDefault(default)));
    let g = ok(&mut k, &grant_run(d(2027, 1, 31)));
    assert_eq!(local_lines(&g), ll(&[("403200", "1491.29"), ("811000", "-1491.29"), ("403200", "55748.20"), ("694900", "-55748.20")]));
    assert_eq!(balance(&k, "403200"), Decimal::ZERO);
    assert_eq!(balance(&k, "811000"), dec("-56171.80"));
}
