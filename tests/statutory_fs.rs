//! Statutory, part 2 of the financial statements: the Division II statement of profit
//! and loss with other comprehensive income and earnings per share, and the cash flow
//! statement under the Division II headings (the statutory spec STA-061, 068).

mod tax_common;
use ledger_kernel::gl::model::{CashFlowRule, CashFlowSection, CashFlowSettings, StatementAssignment};
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::sch3::*;
use ledger_kernel::statutory::statements::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

const APR1: Date = Date::new(2026, 4, 1);
const MAR31: Date = Date::new(2027, 3, 31);

fn asg(from: &str, to: &str, node: &str) -> StatementAssignment {
    StatementAssignment { from_account: s(from), to_account: s(to), debit_node: s(node), credit_node: None, by_partner: false }
}

fn rule(from: &str, to: &str, section: CashFlowSection, text: &str) -> CashFlowRule {
    CashFlowRule { from_account: s(from), to_account: s(to), section, text: s(text) }
}

/// Fiscal year 2026 of a company with share capital 10,00,000; plant 6,00,000 bought for
/// cash, depreciation 60,000; cash sales 9,00,000; other income 20,000; salaries 3,00,000;
/// an exceptional loss 40,000; current tax 1,30,000 (1,00,000 paid in advance); deferred tax
/// 10,000; remeasurement loss on the defined-benefit plan 8,000 in other comprehensive income
/// with its deferred tax 2,000.
fn year() -> Kernel {
    let mut k = kernel();
    // The statements read the ledger: revenue is posted here as a plain journal without a tax
    // code, so the revenue account is kept outside the tax categories of the shared fixture.
    k.config.tax.accounts.remove("860500");
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, name) in [
        ("101900", "Plant and machinery"),
        ("103800", "Accumulated depreciation"),
        ("107600", "Equity share capital"),
        ("405028", "Current tax payable"),
        ("405485", "Deferred tax liability"),
        ("405942", "Defined-benefit obligation"),
    ] {
        k.config.accounts.insert(s(no), gl(name));
    }
    for (no, name) in [
        ("860500", "Sales revenue"),
        ("886400", "Interest income"),
        ("633066", "Salaries"),
        ("641600", "Depreciation"),
        ("897757", "Exceptional loss"),
        ("903471", "Current tax"),
        ("909185", "Deferred tax"),
        ("914900", "Remeasurement of defined-benefit plans"),
        ("924900", "Tax on remeasurement"),
    ] {
        k.config.accounts.insert(s(no), pl(name));
    }
    let v = division_ii(vec![
        asg("101900", "105700", "A.NC.PPE"),
        asg("107600", "109500", "EL.EQ.SH"),
        asg("111400", "116305", "A.C.CASH"),
        asg("405028", "405257", "EL.CL.TAX"),
        asg("405485", "405714", "EL.NCL.DTL"),
        asg("405942", "406171", "EL.NCL.PROV"),
        asg("633066", "637333", "PL.EMP"),
        asg("641600", "645600", "PL.DEP"),
        asg("860500", "861255", "PL.REV"),
        asg("886400", "886800", "PL.OI"),
        asg("897757", "900614", "PL.EXC"),
        asg("903471", "906328", "PL.TAX.CUR"),
        asg("909185", "912042", "PL.TAX.DEF"),
        asg("914900", "919900", "OCI.NR"),
        asg("924900", "929900", "OCI.NR.TAX"),
    ]);
    k.config.gl.statement_versions.insert(s("DIV2"), v);
    k.config.gl.cash_flow = Some(CashFlowSettings {
        cash_accounts: vec![s("111400")],
        rules: vec![
            rule("101900", "101900", CashFlowSection::Investing, "Purchase of property, plant and equipment"),
            rule("103800", "103800", CashFlowSection::NonCash, "Depreciation"),
            rule("107600", "109500", CashFlowSection::Financing, "Proceeds from issue of equity shares"),
            rule("405942", "406171", CashFlowSection::NonCash, "Remeasurement"),
            rule("641600", "645600", CashFlowSection::NonCash, "Depreciation and amortisation"),
        ],
    });
    let d = |m: u32, day: u32| Date::new(if m < 4 { 2027 } else { 2026 }, m, day);
    for (date, dr, cr, amt) in [
        (d(4, 1), "111400", "107600", "1000000"),
        (d(4, 5), "101900", "111400", "600000"),
        (d(7, 1), "111400", "860500", "900000"),
        (d(9, 30), "633066", "111400", "300000"),
        (d(10, 1), "111400", "886400", "20000"),
        (d(11, 1), "897757", "111400", "40000"),
        (d(12, 15), "405028", "111400", "100000"),
        (d(3, 31), "641600", "103800", "60000"),
        (d(3, 31), "903471", "405028", "130000"),
        (d(3, 31), "909185", "405485", "10000"),
        (d(3, 31), "914900", "405942", "8000"),
        (d(3, 31), "405485", "924900", "2000"),
    ] {
        let neg = format!("-{amt}");
        ok(&mut k, &jr("JE", date, "INR", &[(dr, None, amt, None), (cr, None, &neg, None)]));
    }
    k
}

/// STA-061: total income 9,20,000; expenses 3,60,000 (salaries 3,00,000, depreciation
/// 60,000); profit before exceptional items and tax 5,60,000; exceptional loss 40,000; profit
/// before tax 5,20,000; current tax 1,30,000, deferred tax 10,000; profit 3,80,000; other
/// comprehensive income (not reclassified) -6,000 after tax credit 2,000; total comprehensive
/// income 3,74,000; basic earnings per share 3,80,000 / 1,00,000 = 3.80, diluted over
/// 1,10,000 shares = 3.45. The balance check counts other comprehensive income.
#[test]
fn sta_061_profit_and_loss_with_oci_and_eps() {
    let k = year();
    let (rows, check) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(check.balanced, "{check:?}");
    assert_eq!((check.assets, check.equity_liabilities, check.profit), (dec("1420000"), dec("1046000"), dec("380000")));
    let eps = EpsData { weighted_shares: dec("100000"), diluted_shares: Some(dec("110000")), ..EpsData::default() };
    let p = profit_and_loss(&rows, Some(&eps));
    assert_eq!((p.revenue, p.other_income, p.total_income), (dec("900000"), dec("20000"), dec("920000")));
    let emp = p.expenses.iter().find(|e| e.0 == "PL.EMP").map(|e| e.2);
    let dep = p.expenses.iter().find(|e| e.0 == "PL.DEP").map(|e| e.2);
    assert_eq!((emp, dep, p.total_expenses), (Some(dec("300000")), Some(dec("60000")), dec("360000")));
    assert_eq!((p.before_exceptional, p.exceptional, p.before_tax), (dec("560000"), dec("-40000"), dec("520000")));
    assert_eq!((p.current_tax, p.deferred_tax, p.other_tax, p.profit), (dec("130000"), dec("10000"), Decimal::ZERO, dec("380000")));
    assert_eq!((p.oci_not_reclassified, p.oci_not_reclassified_tax, p.oci_reclassified), (dec("-6000"), dec("-2000"), Decimal::ZERO));
    assert_eq!((p.oci, p.total_comprehensive_income), (dec("-6000"), dec("374000")));
    assert_eq!((p.eps_basic, p.eps_diluted), (Some(dec("3.80")), Some(dec("3.45"))));
    assert_eq!(profit_and_loss(&rows, None).eps_basic, None);
}

/// STA-068: profit before tax 5,20,000 + depreciation 60,000 = operating profit before
/// working-capital changes 5,80,000; income taxes paid 1,00,000 (current 1,30,000 + deferred
/// 10,000 - 2,000 on other comprehensive income, less the increase of the tax liabilities
/// 38,000); net cash from operating activities 4,80,000; investing -6,00,000; financing
/// 10,00,000; net increase 8,80,000 = closing cash.
#[test]
fn sta_068_cash_flow_under_division_ii_headings() {
    let k = year();
    let c = cash_flow_ii(&k.config, &k.state, "DIV2", APR1, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(c.profit_before_tax, dec("520000"));
    assert_eq!(c.adjustments, vec![(s("Depreciation and amortisation"), dec("60000"))]);
    assert_eq!((c.operating_before_working_capital, c.working_capital.len(), c.cash_generated), (dec("580000"), 0, dec("580000")));
    assert_eq!((c.taxes_paid, c.operating), (dec("-100000"), dec("480000")));
    assert_eq!(c.investing, vec![(s("Purchase of property, plant and equipment"), dec("-600000"))]);
    assert_eq!((c.investing_total, c.financing_total), (dec("-600000"), dec("1000000")));
    assert_eq!((c.net_change, c.opening_cash, c.closing_cash, c.not_classified), (dec("880000"), Decimal::ZERO, dec("880000"), Decimal::ZERO));
    // Second half: opening cash carried, only the depreciation and tax of March move.
    let h2 = cash_flow_ii(&k.config, &k.state, "DIV2", Date::new(2027, 1, 1), MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((h2.opening_cash, h2.net_change, h2.closing_cash), (dec("880000"), Decimal::ZERO, dec("880000")));
}
