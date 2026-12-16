//! Sample asset configuration for the sample company (India, April-March year): book area per
//! Schedule II / Ind AS 16 posting in real time, a statistical income-tax block area, a group
//! area in USD and a derived area (book minus tax). Used by tests and examples.

use super::*;
use crate::sample::dec;

/// Account group of plant and machinery.
pub const PM: &str = "PM";
pub const BUILDINGS: &str = "BLD";
pub const CWIP: &str = "CWIP";
pub const LVA: &str = "LVA";
pub const ROU: &str = "ROU";
pub const GROUP: &str = "GRP";

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::new(y, m, dd)
}

fn ttype(description: &str, category: Category, column: Column, event: EventKind) -> TransactionType {
    TransactionType { description: description.into(), category: Some(category), column, event, ..TransactionType::default() }
}

fn key(description: &str, method: Method) -> DepreciationKey {
    DepreciationKey { description: description.into(), method, ..DepreciationKey::default() }
}

fn terms(k: &str, years: u32) -> Terms {
    Terms { key: k.into(), life_years: years, ..Terms::default() }
}

/// The sample company with asset accounting.
pub fn config() -> Config {
    let mut c = crate::sample::config();
    let acc = |name: &str, auto: bool| Account::new(name, AccountKind::Gl, auto);
    for (n, a) in [
        ("121200", acc("Buildings", true)),
        ("122400", acc("Buildings: accumulated depreciation", true)),
        ("140710", acc("Plant and machinery", true)),
        ("141400", acc("Plant and machinery: accumulated depreciation", true)),
        ("142110", acc("Plant and machinery: accumulated impairment", true)),
        ("142800", acc("Plant and machinery: revaluation surplus on cost", true)),
        ("143500", acc("Plant and machinery: grants deducted", true)),
        ("144200", acc("Plant and machinery (income-tax area offset)", true)),
        ("144900", acc("Low-value assets", true)),
        ("145600", acc("Low-value assets: accumulated depreciation", true)),
        ("146300", acc("Right-of-use assets", true)),
        ("147010", acc("Right-of-use assets: accumulated depreciation", true)),
        ("147700", Account::new("Capital advances (down payments on assets)", AccountKind::Vendor, true)),
        ("148400", acc("Capital work in progress", true)),
        ("231520", acc("Input GST", false)),
        ("237500", acc("Output GST", false)),
        ("238000", acc("Tax on capital advances: clearing", false)),
        ("270400", acc("GR/IR assets", true)),
        ("276800", Account { open_items: true, ..acc("Asset acquisition clearing", false) }),
        ("277010", Account { open_items: true, ..acc("Asset retirement clearing", false) }),
        ("277200", acc("Legacy data transfer clearing", false)),
        ("277400", acc("Depreciation book offset", true)),
        ("277600", Account { open_items: true, ..acc("Inter-company asset clearing", true) }),
        ("347000", acc("Lease liabilities", true)),
        ("403200", acc("Deferred government grants", true)),
        ("457200", acc("Revaluation reserve", true)),
        ("641600", acc("Depreciation", true)),
        ("643200", acc("Impairment loss", true)),
        ("644800", acc("Special depreciation", true)),
        ("646400", acc("Trial-run expenses", false)),
        ("753300", acc("Borrowing costs capitalised", true)),
        ("754400", acc("Interest on lease liabilities", true)),
        ("755500", acc("Short-term lease expense", true)),
        ("841200", acc("Loss on sale of assets", true)),
        ("841500", acc("Net book value of assets sold", true)),
        ("841800", acc("Revaluation loss", true)),
        ("957200", acc("Grant income", true)),
        ("973600", acc("Gain on sale of assets", true)),
        ("974200", acc("Revenue from asset sales", true)),
        ("974800", acc("Revenue from asset sales (affiliated)", true)),
        ("975400", acc("Write-up of impairment", true)),
        ("977800", acc("Own work capitalised", true)),
    ] {
        c.accounts.insert(n.to_string(), a);
    }
    // Rates before the sample year for older values, and periods open 2020-2031.
    c.rates.push(old_rate());
    c.rates.sort_by_key(|r| (r.rate_type.clone(), r.from.clone(), r.to.clone(), r.valid_from));
    for r in &mut c.periods {
        if r.kind != Some(PeriodKind::Material) {
            r.fiscal_year = 2020;
            r.from_period = 1;
            r.to_fiscal_year = Some(2031);
        }
    }
    c.series.insert("AT".into(), crate::model::Series::new("AT", 8, false, None));
    c.series.insert("DP".into(), crate::model::Series::new("DP", 8, false, None));
    c.assets = assets();
    // Vendor down payments on assets: special-ledger indicator M, special reconciliation
    // account 147700 (capital advances, Schedule III) for vendors on 220900 (AST-028).
    c.apar.special_ledger.push(crate::items::SpecialLedger {
        kind: AccountKind::Vendor,
        indicator: "M".into(),
        description: "Down payment on assets".into(),
        class: crate::items::SpecialClass::DownPayment,
        accounts: [("220900".to_string(), "147700".to_string())].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: Vec::new(),
        offset_account: None,
    });
    c
}

fn old_rate() -> crate::model::Rate {
    crate::model::Rate {
        rate_type: "M".into(),
        from: "USD".into(),
        to: "INR".into(),
        valid_from: d(2015, 4, 1),
        rate: dec("83"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: crate::model::Quotation::Direct,
    }
}

fn assets() -> AssetConfig {
    let mut a = AssetConfig {
        chart: "IN".into(),
        leading_area: "01".into(),
        doc_type: "AT".into(),
        run_doc_type: "DP".into(),
        down_payment_indicator: "M".into(),
        // Used capital goods: the sample company's rule, 5 points per quarter or part (the
        // India pack's `used_goods_rule` values, written out as sample configuration).
        used_goods_rule: Some(super::gst::UsedGoodsRule { reduction_pct: dec("5"), period_months: 3, part_counts: true }),
        ..AssetConfig::default()
    };
    a.areas.insert(
        "01".into(),
        Area {
            description: "Book (Schedule II, Ind AS 16)".into(),
            posting: AreaPosting::RealTime,
            rhythm: 1,
            nbv_at_retirement: false,
            ..Area::default()
        },
    );
    a.areas.insert(
        "15".into(),
        Area {
            description: "Income tax (block of assets)".into(),
            purpose: AreaPurpose::Tax,
            posting: AreaPosting::None,
            rhythm: 1,
            values_from: Some("01".into()),
            values_identical: false,
            ..Area::default()
        },
    );
    a.areas.insert(
        "30".into(),
        Area {
            description: "Group (USD)".into(),
            purpose: AreaPurpose::Group,
            currency: Some("USD".into()),
            terms_from: Some("01".into()),
            rhythm: 1,
            ..Area::default()
        },
    );
    a.areas.insert(
        "D1".into(),
        Area {
            description: "Book minus tax".into(),
            purpose: AreaPurpose::Derived,
            derived: vec![("01".into(), 1), ("15".into(), -1)],
            ..Area::default()
        },
    );
    // Depreciation keys.
    let sl_periods = PeriodControl {
        acquisition: Timing::ProRata,
        post_capitalisation: Timing::ProRata,
        retirement: Timing::ProRata,
        transfer: Timing::ProRata,
        intercompany: Timing::ProRata,
        revaluation: Timing::ProRata,
    };
    let keys = [
        ("SL", DepreciationKey { scrap: ScrapRule::ReducesBase, periods: sl_periods, ..key("Straight line, Schedule II", Method::StraightLine) }),
        (
            "SLR",
            DepreciationKey { scrap: ScrapRule::ReducesBase, periods: sl_periods, ..key("Straight line over remaining life", Method::RemainingLife) },
        ),
        (
            "SLS",
            DepreciationKey {
                scrap: ScrapRule::ReducesBase,
                periods: sl_periods,
                shift: ShiftRule::Increase,
                ..key("Straight line with shift", Method::StraightLine)
            },
        ),
        (
            "DB3",
            DepreciationKey {
                periods: sl_periods,
                changeover: Changeover::StraightLineHigher,
                ..key("Declining balance 3x with changeover", Method::Declining { factor: dec("3"), max_pct: dec("100"), min_pct: Decimal::ZERO })
            },
        ),
        ("WDV", DepreciationKey { periods: sl_periods, ..key("Written-down value 18.10 %", Method::WrittenDown(dec("18.10"))) }),
        ("IT15", key("Income tax WDV 15 %", Method::IncomeTax(dec("15")))),
        ("IT40", key("Income tax WDV 40 %", Method::IncomeTax(dec("40")))),
        ("ITADD", key("Additional depreciation 20 %", Method::IncomeTaxAdditional(dec("20")))),
        (
            "UOP",
            DepreciationKey { scrap: ScrapRule::ReducesBase, periods: sl_periods, ..key("Unit of production", Method::Units { remaining: false }) },
        ),
        ("LVA", DepreciationKey { periods: sl_periods, ..key("Low-value asset, full write-off", Method::Immediate) }),
        ("NONE", key("No depreciation", Method::None)),
        ("SYD", DepreciationKey { periods: sl_periods, ..key("Sum of the years' digits", Method::SumOfYearsDigits) }),
        ("PCT", DepreciationKey { periods: sl_periods, ..key("10 % of cost", Method::Percentage(dec("10"))) }),
        ("SPEC", DepreciationKey { periods: sl_periods, ..key("Special 20 % first year", Method::TotalPercent { pct: dec("20"), years: 1 }) }),
    ];
    for (k, v) in keys {
        a.keys.insert(k.into(), v);
    }
    // Classes.
    let class = |description: &str, group: &str, kind: ClassKind, prefix: &str, t: Vec<(&str, Terms)>| AssetClass {
        description: description.into(),
        account_group: group.into(),
        kind,
        number_prefix: prefix.into(),
        number_digits: 4,
        terms: t.into_iter().map(|(a, t)| (a.to_string(), t)).collect(),
        locked: false,
    };
    let sch2 = Terms { scrap_pct: Some(dec("5")), ..terms("SL", 10) };
    a.classes.insert("PM".into(), class("Plant and machinery", PM, ClassKind::Normal, "PM", vec![("01", sch2.clone()), ("15", terms("IT15", 0))]));
    a.classes.insert(
        "BLD".into(),
        class(
            "Factory buildings",
            BUILDINGS,
            ClassKind::Normal,
            "BL",
            vec![("01", Terms { scrap_pct: Some(dec("5")), ..terms("SL", 30) }), ("15", terms("IT15", 0))],
        ),
    );
    a.classes.insert(
        "CWIP".into(),
        class("Capital work in progress", CWIP, ClassKind::Construction, "CW", vec![("01", terms("NONE", 0)), ("15", terms("NONE", 0))]),
    );
    a.classes.insert("LVA".into(), class("Low-value assets", LVA, ClassKind::LowValue, "LV", vec![("01", terms("LVA", 0))]));
    a.classes.insert("ROU".into(), class("Right-of-use assets", ROU, ClassKind::RightOfUse, "RU", vec![("01", terms("SL", 5))]));
    a.classes.insert("GRP".into(), class("Group asset (tax block)", GROUP, ClassKind::Group, "GR", vec![("15", terms("IT15", 0))]));
    if let Some(l) = a.areas.get_mut("01") {
        l.lva_limit = Some(dec("5000"));
        l.lva_check = LvaCheck::ValuePerUnit;
        l.lva_is_error = true;
    }
    // Transaction types.
    use Category as C;
    use Column as K;
    use EventKind as E;
    let types = [
        ("ACQ", ttype("Acquisition", C::Acquisition, K::Acquisition, E::Acquisition)),
        (
            "ACQ-CY",
            TransactionType {
                year: YearRule::CurrentYear,
                ..ttype("Acquisition, current year only", C::Acquisition, K::Acquisition, E::Acquisition)
            },
        ),
        (
            "ACQ-PY",
            TransactionType {
                year: YearRule::PriorYear,
                ..ttype("Post-capitalisation (prior-year acquisition)", C::PostCapitalisation, K::PostCapitalisation, E::PostCapitalisation)
            },
        ),
        (
            "ACQ-01",
            TransactionType { areas: vec!["01".into()], ..ttype("Acquisition, book area only", C::Acquisition, K::Acquisition, E::Acquisition) },
        ),
        (
            "ACQ-AFF",
            TransactionType { affiliated: true, ..ttype("Acquisition from affiliated company", C::Acquisition, K::Acquisition, E::Intercompany) },
        ),
        ("CRM", ttype("Credit memo", C::CreditMemo, K::Acquisition, E::Acquisition)),
        ("RET", TransactionType { current_year_type: Some("RET-CY".into()), ..ttype("Retirement", C::Retirement, K::Retirement, E::Retirement) }),
        ("RET-CY", ttype("Retirement of current-year acquisitions", C::Retirement, K::Acquisition, E::Retirement)),
        (
            "RET-AFF",
            TransactionType {
                affiliated: true,
                current_year_type: Some("RET-CY".into()),
                ..ttype("Retirement to affiliated company", C::Retirement, K::Retirement, E::Intercompany)
            },
        ),
        (
            "RET-R",
            TransactionType {
                reason_required: true,
                current_year_type: Some("RET-CY".into()),
                ..ttype("Retirement with statutory reason", C::Retirement, K::Retirement, E::Retirement)
            },
        ),
        ("TRO", TransactionType { current_year_type: Some("TRO-CY".into()), ..ttype("Transfer out", C::TransferOut, K::Transfer, E::Transfer) }),
        ("TRO-CY", ttype("Transfer out of current-year acquisitions", C::TransferOut, K::Acquisition, E::Transfer)),
        ("TRI", TransactionType { current_year_type: Some("TRI-CY".into()), ..ttype("Transfer in", C::TransferIn, K::Transfer, E::Transfer) }),
        ("TRI-CY", ttype("Transfer in of current-year acquisitions", C::TransferIn, K::Acquisition, E::Transfer)),
        ("UNP", ttype("Unplanned depreciation", C::Unplanned, K::Depreciation, E::Acquisition)),
        ("IMP", TransactionType { reason_required: true, ..ttype("Impairment (Ind AS 36)", C::Unplanned, K::Depreciation, E::Acquisition) }),
        ("MAN", ttype("Manual depreciation", C::ManualDepreciation, K::Depreciation, E::Acquisition)),
        ("WUP", ttype("Write-up (reversal of impairment)", C::WriteUp, K::WriteUp, E::Acquisition)),
        ("REV", ttype("Revaluation (Ind AS 16 revaluation model)", C::Revaluation, K::Revaluation, E::Revaluation)),
        ("GRT", ttype("Government grant", C::Grant, K::Grant, E::Acquisition)),
        ("DPY", ttype("Down payment (capital advance)", C::DownPayment, K::DownPayment, E::Acquisition)),
        ("RCO", ttype("Costs after retirement", C::RetirementCosts, K::GainLoss, E::Retirement)),
        ("RRV", ttype("Revenue after retirement", C::SubsequentRevenue, K::GainLoss, E::Retirement)),
        ("ADJ", ttype("Adjustment", C::Adjustment, K::Acquisition, E::Acquisition)),
        ("SET", ttype("Settlement of construction in progress", C::Settlement, K::Transfer, E::Transfer)),
        ("SETI", ttype("Capitalisation from construction in progress", C::SettlementIn, K::Acquisition, E::Acquisition)),
        ("LEG", ttype("Legacy data transfer", C::Legacy, K::Opening, E::Acquisition)),
        ("DEP", ttype("Depreciation", C::Depreciation, K::Depreciation, E::Acquisition)),
        ("LSE", ttype("Right-of-use asset (Ind AS 116)", C::Lease, K::Acquisition, E::Acquisition)),
        ("OLD", TransactionType { locked: true, ..ttype("Locked type", C::Acquisition, K::Acquisition, E::Acquisition) }),
    ];
    for (k, v) in types {
        a.transaction_types.insert(k.into(), v);
    }
    for (cat, t) in [
        (C::Acquisition, "ACQ"),
        (C::PostCapitalisation, "ACQ-PY"),
        (C::CreditMemo, "CRM"),
        (C::Retirement, "RET"),
        (C::TransferOut, "TRO"),
        (C::TransferIn, "TRI"),
        (C::Unplanned, "UNP"),
        (C::ManualDepreciation, "MAN"),
        (C::WriteUp, "WUP"),
        (C::Revaluation, "REV"),
        (C::Grant, "GRT"),
        (C::DownPayment, "DPY"),
        (C::RetirementCosts, "RCO"),
        (C::SubsequentRevenue, "RRV"),
        (C::Adjustment, "ADJ"),
        (C::Settlement, "SET"),
        (C::SettlementIn, "SETI"),
        (C::Legacy, "LEG"),
        (C::Depreciation, "DEP"),
        (C::Lease, "LSE"),
    ] {
        a.default_types.insert(cat, t.into());
    }
    a.reasons.insert("IMP1".into(), "Impairment loss (Ind AS 36)".into());
    a.reasons.insert("SCR1".into(), "Scrapped: obsolete".into());
    // Account derivation per account group and area.
    use AssetKey as Y;
    let common: [(Y, &str); 26] = [
        (Y::AccUnplanned, "142110"),
        (Y::ExpOrdinary, "641600"),
        (Y::ExpSpecial, "644800"),
        (Y::ExpUnplanned, "643200"),
        (Y::AccSpecial, "142110"),
        (Y::WriteUpRevenue, "975400"),
        (Y::Gain, "973600"),
        (Y::Loss, "841200"),
        (Y::RetirementClearing, "277010"),
        (Y::SaleRevenue, "974200"),
        (Y::SaleRevenueAffiliated, "974800"),
        (Y::NbvRetired, "841500"),
        (Y::DownPayment, "147700"),
        (Y::AcquisitionClearing, "276800"),
        (Y::OwnWork, "977800"),
        (Y::BorrowingCost, "753300"),
        (Y::RevaluationReserve, "457200"),
        (Y::RetainedEarnings, "473310"),
        (Y::RevaluationLoss, "841800"),
        (Y::GrantDeferred, "403200"),
        (Y::GrantIncome, "957200"),
        (Y::GrIr, "270400"),
        (Y::LeaseLiability, "347000"),
        (Y::LeaseInterest, "754400"),
        (Y::Intercompany, "277600"),
        (Y::LegacyClearing, "277200"),
    ];
    let specific = [
        (PM, "140710", "141400"),
        (BUILDINGS, "121200", "122400"),
        (CWIP, "148400", "141400"),
        (LVA, "144900", "145600"),
        (ROU, "146300", "147010"),
        (GROUP, "140710", "141400"),
    ];
    for (group, cost, accd) in specific {
        let mut rules: Vec<(Y, &str)> = common.to_vec();
        rules.push((Y::Cost, cost));
        rules.push((Y::AccOrdinary, accd));
        rules.push((Y::Revaluation, "142800"));
        rules.push((Y::Grant, "143500"));
        rules.push((Y::LeaseExpense, "755500"));
        rules.push((Y::AreaOffset, "277400"));
        for (k, account) in rules {
            a.accounts.push(AssetAccountRule { account_group: group.into(), area: "01".into(), key: k, account: account.into() });
        }
    }
    a
}

/// A plant-and-machinery asset in cost centre CC-100.
pub fn machine(description: &str) -> AssetMaster {
    AssetMaster {
        class: "PM".into(),
        description: description.into(),
        assignments: vec![Assignment { from: d(2000, 1, 1), cost_center: Some("CC-100".into()), ..Assignment::default() }],
        ..AssetMaster::default()
    }
}

/// Asset master of a class with cost centre CC-100.
pub fn asset_of(class: &str, description: &str) -> AssetMaster {
    AssetMaster { class: class.into(), ..machine(description) }
}

/// Acquisition from vendor V-1 in company currency, value date = posting date.
pub fn acquisition(asset: &str, date: Date, amount: &str) -> Acquisition {
    Acquisition {
        asset: asset.into(),
        date,
        value_date: None,
        ttype: None,
        currency: "INR".into(),
        amount: dec(amount),
        offset: Offset::Vendor { account: "220900".into(), partner: "V-1".into() },
        quantity: None,
        area_amounts: BTreeMap::new(),
        accumulated: None,
        orig_date: None,
        tax: Vec::new(),
        reason: None,
        reference: None,
        text: String::new(),
    }
}

/// Sale of a whole asset to customer C-1 without tax.
pub fn sale(asset: &str, date: Date, amount: &str) -> Retirement {
    Retirement {
        items: vec![RetireItem { asset: asset.into(), share: Share::Full }],
        date,
        value_date: None,
        ttype: None,
        proceeds: Proceeds::Customer { account: "180300".into(), partner: "C-1".into(), amount: dec(amount), tax: Vec::new() },
        split: RevenueSplit::ByCost,
        reason: None,
        text: String::new(),
        used_goods_gst: None,
        output_tax: None,
    }
}

/// Regular depreciation run of a period.
pub fn run(fiscal_year: i32, period: u32) -> DepreciationRun {
    DepreciationRun { fiscal_year, period, mode: RunMode::Next, date: None }
}

/// Wrap an asset request.
pub fn req(r: AssetRequest) -> Request {
    Request::Asset(r)
}
