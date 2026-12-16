//! A small sample company (INR company currency, USD group currency, April-March year) and
//! request helpers, used by tests and examples.

pub mod chart;

use crate::model::*;
use rust_decimal::Decimal;

pub fn config() -> Config {
    let acc = Account::new;
    let rate = |from: &str, to: &str, valid_from: Date, rate: Decimal| Rate {
        rate_type: "M".to_string(),
        from: from.to_string(),
        to: to.to_string(),
        valid_from,
        rate,
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    };
    let series = Series::new;
    let rule = |key: AutoKey, class: Option<&str>, account: &str| AccountRule {
        key,
        valuation_class: class.map(str::to_string),
        account: account.to_string(),
        credit_account: None,
        modifier: None,
    };
    let mat = |description: &str, class: &str| Material {
        description: description.to_string(),
        valuation_class: class.to_string(),
        price_control: PriceControl::Moving,
        standard_price: None,
    };
    let fy0 = Date::new(2026, 4, 1);
    use AccountKind::*;
    let mut c = Config {
        company: "PM01".to_string(),
        local_currency: "INR".to_string(),
        group_currency: "USD".to_string(),
        currency_decimals: [("INR", 2), ("USD", 2), ("EUR", 2), ("JPY", 0)].into_iter().map(|(c, d)| (c.to_string(), d)).collect(),
        fiscal_year_start_month: 4,
        rate_type: "M".to_string(),
        rates: vec![
            rate("USD", "INR", fy0, Decimal::new(8300, 2)),
            rate("USD", "INR", Date::new(2026, 12, 1), Decimal::new(8400, 2)),
            rate("USD", "INR", Date::new(2026, 12, 10), Decimal::new(8500, 2)),
            rate("EUR", "INR", fy0, Decimal::new(901_234, 4)),
            rate("EUR", "USD", fy0, Decimal::new(10_850, 4)),
            rate("JPY", "INR", fy0, Decimal::new(5555, 4)),
            rate("JPY", "USD", fy0, Decimal::new(66, 4)),
        ],
        accounts: [
            ("111400", acc("Bank", Gl, false)),
            ("180300", acc("Customers (reconciliation)", Customer, false)),
            ("220900", acc("Vendors (reconciliation)", Vendor, false)),
            ("270200", acc("Goods received / invoice received", Gl, true)),
            ("330300", acc("Exchange rate differences", Gl, true)),
            ("333300", acc("Price differences", Gl, true)),
            ("337200", acc("Rounding differences", Gl, true)),
            ("441400", acc("Raw material stock", Gl, true)),
            ("510900", acc("Material consumption", Gl, false)),
            ("600500", acc("Office expenses", Gl, false)),
            ("840300", acc("Semi-finished stock", Gl, true)),
            ("860500", acc("Sales revenue", Gl, false)),
            ("123600", Account { open_items: true, ..acc("Bank clearing incoming", Gl, false) }),
            ("124800", Account { open_items: true, ..acc("Bank clearing outgoing", Gl, false) }),
            ("330600", acc("Realised exchange loss", Gl, true)),
            ("330900", acc("Realised exchange gain", Gl, true)),
            ("564900", acc("Cash discount granted", Gl, true)),
            ("952400", acc("Cash discount received", Gl, true)),
            ("406400", acc("Payment differences (loss)", Gl, true)),
            ("408010", acc("Payment differences (gain)", Gl, true)),
            ("621100", acc("Bank charges", Gl, false)),
            ("336000", acc("Stock revaluation (loss)", Gl, true)),
            ("336300", acc("Stock revaluation (gain)", Gl, true)),
            ("516300", acc("Scrapping", Gl, true)),
            ("278010", acc("Initial stock entry clearing", Gl, true)),
            ("271200", acc("Receipt without order clearing", Gl, true)),
            ("270600", acc("GR/IR adjustment", Gl, false)),
            ("270800", acc("Goods received, not invoiced", Gl, false)),
            ("271000", acc("Invoiced, goods not received", Gl, false)),
            ("672400", acc("Freight", Gl, false)),
            ("180600", acc("Receivables: foreign currency valuation", Gl, true)),
            ("221800", acc("Payables: foreign currency valuation", Gl, true)),
            ("331200", acc("Unrealised exchange loss", Gl, true)),
            ("331500", acc("Unrealised exchange gain", Gl, true)),
            ("473310", acc("Retained earnings", Gl, false)),
        ]
        .into_iter()
        .map(|(n, a)| (n.to_string(), a))
        .collect(),
        periods: vec![
            // Header row ("all") and one row per account kind; 13-16 are the special periods.
            PeriodRule::new(None, 2026, 1, 16),
            PeriodRule::new(Some(PeriodKind::Gl), 2026, 1, 16),
            PeriodRule::new(Some(PeriodKind::Vendor), 2026, 1, 16),
            PeriodRule::new(Some(PeriodKind::Customer), 2026, 1, 16),
            // Stock movements are open only up to December (period 9).
            PeriodRule::new(Some(PeriodKind::Material), 2026, 1, 9),
        ],
        series: [
            ("JE", series("10", 8, false, None)),
            ("GRN", series("50", 8, false, None)),
            ("GIN", series("49", 8, false, None)),
            ("PI", series("51", 8, false, None)),
            ("SI", series("INV", 7, true, Some("CN"))),
            ("CN", series("CN", 7, true, None)),
            ("PY", series("15", 8, false, None)),
            ("AJ", series("05", 8, false, None)),
            ("BR", series("16", 8, false, None)),
            (DOC_PRICE_CHANGE, series("PR", 8, false, None)),
            (DOC_GRIR_MAINTENANCE, series("GM", 8, false, None)),
            ("GU", series("GU", 8, false, None)),
            ("FV", series("FV", 8, false, None)),
            (DOC_CHANGE, series("CH", 8, false, None)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        materials: [
            ("M-100", mat("Steel plate", "RAW")),
            ("M-200", mat("Bearing", "RAW")),
            ("M-300", mat("Gearbox housing", "SEMI")),
            (
                "M-400",
                Material { price_control: PriceControl::Standard, standard_price: Some(Decimal::TEN), ..mat("Shaft (standard price)", "RAW") },
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        account_determination: vec![
            rule(AutoKey::Stock, Some("RAW"), "441400"),
            rule(AutoKey::Stock, Some("SEMI"), "840300"),
            rule(AutoKey::GrIr, None, "270200"),
            rule(AutoKey::Consumption, None, "510900"),
            rule(AutoKey::PriceDifference, None, "333300"),
            rule(AutoKey::ExchangeDifference, None, "330300"),
            rule(AutoKey::DiscountGranted, None, "564900"),
            rule(AutoKey::DiscountReceived, None, "952400"),
            AccountRule { credit_account: Some("408010".to_string()), ..rule(AutoKey::PaymentDifference, None, "406400") },
            AccountRule { credit_account: Some("330900".to_string()), ..rule(AutoKey::RealisedExchange, None, "330600") },
            AccountRule { credit_account: Some("336300".to_string()), ..rule(AutoKey::Revaluation, None, "336000") },
            AccountRule { modifier: Some("CONS".to_string()), ..rule(AutoKey::Offsetting, None, "510900") },
            AccountRule { modifier: Some("SCRAP".to_string()), ..rule(AutoKey::Offsetting, None, "516300") },
            AccountRule { modifier: Some("INIT".to_string()), ..rule(AutoKey::Offsetting, None, "278010") },
            AccountRule { modifier: Some("NOPO".to_string()), ..rule(AutoKey::Offsetting, None, "271200") },
        ],
        rounding_account: "337200".to_string(),
        exchange_difference_separate: false,
        tolerances: vec![
            Tolerance {
                key: ToleranceKey::PriceVariance,
                lower_abs: Some(Decimal::new(500, 0)),
                upper_abs: Some(Decimal::new(500, 0)),
                lower_pct: Some(Decimal::new(10, 0)),
                upper_pct: Some(Decimal::new(5, 0)),
            },
            Tolerance {
                key: ToleranceKey::QuantityVariance,
                lower_abs: None,
                upper_abs: Some(Decimal::new(1000, 0)),
                lower_pct: None,
                upper_pct: Some(Decimal::new(10, 0)),
            },
        ],
        rules: Default::default(),
        field_status_groups: Default::default(),
        role_field_status: Default::default(),
        rate_types: Default::default(),
        group_translation: Default::default(),
        max_rate_deviation_pct: Some(Decimal::TEN),
        rate_deviation_is_error: false,
        special_periods: 4,
        material_period: None,
        account_keys: [(AutoKey::Offsetting, KeySettings { uses_valuation_class: false, uses_modifier: true })].into_iter().collect(),
        reversal_reasons: [
            ("01", "Wrong entry, same date", false, false),
            ("02", "Wrong entry, later date", true, false),
            ("03", "Wrong entry, negative posting", true, true),
        ]
        .into_iter()
        .map(|(k, d, a, n)| (k.to_string(), ReversalReason { description: d.to_string(), alternative_date: a, negative_posting: n }))
        .collect(),
        negative_postings_allowed: false,
        max_lines: None,
        localization: Default::default(),
        partners: [
            (
                "C-1",
                Partner {
                    name: "Shree Paper Mills".to_string(),
                    kind: Customer,
                    account: Some("180300".to_string()),
                    tolerance_group: None,
                    payment_terms: Some("2-10N30".to_string()),
                    bank_account: Some("50100012345678/HDFC0000001".to_string()),
                    credit: Some(CreditData {
                        limit: Decimal::new(10_000_000, 0),
                        risk_category: Some("LOW".to_string()),
                        blocked: false,
                        next_review: None,
                        seasonal: None,
                    }),
                    interest: Some("18".to_string()),
                },
            ),
            (
                "V-1",
                Partner {
                    name: "Steel Supplier".to_string(),
                    kind: Vendor,
                    account: Some("220900".to_string()),
                    tolerance_group: None,
                    payment_terms: Some("2-10N30".to_string()),
                    bank_account: Some("00012345678/SBIN0000001".to_string()),
                    credit: None,
                    interest: None,
                },
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        user_tolerances: [(
            "",
            ToleranceGroup {
                loss_abs: Some(Decimal::new(5000, 0)),
                loss_pct: Some(Decimal::TWO),
                gain_abs: Some(Decimal::new(5000, 0)),
                gain_pct: Some(Decimal::TWO),
                max_discount_pct: Some(Decimal::new(3, 0)),
                ..Default::default()
            },
        )]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        partner_tolerances: [(
            "",
            ToleranceGroup {
                loss_abs: Some(Decimal::new(1000, 0)),
                loss_pct: Some(Decimal::new(5, 1)),
                gain_abs: Some(Decimal::new(1000, 0)),
                gain_pct: Some(Decimal::new(5, 1)),
                discount_adjust_loss: Some(Decimal::new(200, 0)),
                discount_adjust_gain: Some(Decimal::new(200, 0)),
                ..Default::default()
            },
        )]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        payment_terms: [
            (
                "N30",
                PaymentTerm {
                    description: "Net 30 days".to_string(),
                    baseline: BaselineRule::DocumentDate,
                    entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1: None, discount2: None, net_days: 30 }],
                    customers_only: false,
                    vendors_only: false,
                    payment_block: false,
                },
            ),
            (
                "2-10N30",
                PaymentTerm {
                    description: "2% within 10 days, net 30".to_string(),
                    baseline: BaselineRule::DocumentDate,
                    entries: vec![TermEntry {
                        up_to_day: 31,
                        fixed_day: None,
                        add_months: 0,
                        discount1: Some((10, Decimal::TWO)),
                        discount2: None,
                        net_days: 30,
                    }],
                    customers_only: false,
                    vendors_only: false,
                    payment_block: false,
                },
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        difference_reasons: [
            ("BC", DifferenceReason { text: "Bank charges".to_string(), account: Some("621100".to_string()), disputed: false }),
            ("QD", DifferenceReason { text: "Quality deduction".to_string(), account: None, disputed: true }),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        risk_categories: [
            ("LOW", RiskCategory { refuse: false, ..Default::default() }),
            ("HIGH", RiskCategory { refuse: true, max_document_value: Some(Decimal::new(500_000, 0)), ..Default::default() }),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        interest_terms: [(
            "18",
            InterestTerms {
                day_count: DayCount::ActualActual,
                rates: vec![(Date::new(2020, 1, 1), Decimal::new(18, 0))],
                tolerance_days: 0,
                minimum_amount: Some(Decimal::new(100, 0)),
                only_debit_items: true,
                compounding: None,
            },
        )]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        bank_rules: [
            ("NEFT+", BankRule { clearing_account: "123600".to_string(), doc_type: "BR".to_string(), interpretation: Interpretation::Standard }),
            ("NEFT-", BankRule { clearing_account: "124800".to_string(), doc_type: "BR".to_string(), interpretation: Interpretation::Standard }),
            ("CHG-", BankRule { clearing_account: "124800".to_string(), doc_type: "BR".to_string(), interpretation: Interpretation::None }),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        payment_methods: vec![PaymentMethod {
            code: "NEFT".to_string(),
            bank_account: "111400".to_string(),
            currencies: vec!["INR".to_string()],
            min_amount: None,
            max_amount: None,
            needs_bank_details: true,
        }],
        payment_tolerance_days: 0,
        min_discount_pct: None,
        always_max_discount: false,
        movement_types: [
            (
                "GI_CC",
                MovementType {
                    description: "Issue to cost centre".to_string(),
                    kind: MovementKind::Issue,
                    modifier: Some("CONS".to_string()),
                    reason_required: false,
                    account_override_allowed: true,
                    cost_center_required: true,
                },
            ),
            (
                "GI_SCRAP",
                MovementType {
                    description: "Scrapping".to_string(),
                    kind: MovementKind::Issue,
                    modifier: Some("SCRAP".to_string()),
                    reason_required: true,
                    account_override_allowed: false,
                    cost_center_required: true,
                },
            ),
            (
                "GR_INITIAL",
                MovementType {
                    description: "Initial stock entry".to_string(),
                    kind: MovementKind::Receipt,
                    modifier: Some("INIT".to_string()),
                    reason_required: false,
                    account_override_allowed: false,
                    cost_center_required: false,
                },
            ),
            (
                "GR_NO_PO",
                MovementType {
                    description: "Receipt without order".to_string(),
                    kind: MovementKind::Receipt,
                    modifier: Some("NOPO".to_string()),
                    reason_required: false,
                    account_override_allowed: false,
                    cost_center_required: false,
                },
            ),
            (
                "TR_PLANT",
                MovementType {
                    description: "Transfer plant to plant".to_string(),
                    kind: MovementKind::Transfer,
                    modifier: None,
                    reason_required: false,
                    account_override_allowed: false,
                    cost_center_required: false,
                },
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        moving_price_tolerance_pct: Some(Decimal::new(50, 0)),
        moving_price_change_is_error: false,
        grir_regroup: Some(GrirRegroup {
            doc_type: "GU".to_string(),
            adjustment_account: "270600".to_string(),
            received_target: "270800".to_string(),
            invoiced_target: "271000".to_string(),
        }),
        fx_methods: [(
            "INDAS".to_string(),
            FxMethod {
                description: "Ind AS 21 closing rate, gains and losses".to_string(),
                doc_type: "FV".to_string(),
                principle: FxPrinciple::Always,
                level: FxLevel::Invoice,
                min_difference: Decimal::ZERO,
                rate_type_debit: None,
                rate_type_credit: None,
                per_item: false,
                reverse_balances: false,
                delta: false,
                reverse_items: None,
                split_by_dims: None,
            },
        )]
        .into_iter()
        .collect(),
        fx_accounts: vec![
            FxAccountRule {
                account: "180300".to_string(),
                currency: None,
                adjustment: Some("180600".to_string()),
                gain: "331500".to_string(),
                loss: "331200".to_string(),
            },
            FxAccountRule {
                account: "220900".to_string(),
                currency: None,
                adjustment: Some("221800".to_string()),
                gain: "331500".to_string(),
                loss: "331200".to_string(),
            },
            FxAccountRule { account: "111400".to_string(), currency: None, adjustment: None, gain: "331500".to_string(), loss: "331200".to_string() },
        ],
        retained_earnings: [("X".to_string(), "473310".to_string())].into_iter().collect(),
        banking: Default::default(),
        apar: Default::default(),
        tax: Default::default(),
        sales: Default::default(),
        gl: Default::default(),
        logistics: Default::default(),
        trade: Default::default(),
        commerce: None,
        statutory: Default::default(),
        controls: None,
        quality: Default::default(),
        maint: Default::default(),
        payroll: None,
        benefits: None,
        grants: None,
        assets: Default::default(),
        planning: Default::default(),
        controlling: Default::default(),
        projects: Default::default(),
        treasury: Default::default(),
        lease: Default::default(),
        property: None,
        income_tax: None,
        accrual_objects: None,
        encumbrance: None,
        programmes: None,
        dims: Default::default(),
        inventory: Default::default(),
        contracts: Default::default(),
        service: Default::default(),
        materials_options: Default::default(),
        expenses: None,
        assurance: Default::default(),
    };
    // Profit-and-loss accounts: their balances go to retained earnings at year end.
    for no in [
        "330300", "333300", "337200", "510900", "600500", "860500", "330600", "330900", "564900", "952400", "406400", "408010", "621100", "336000",
        "336300", "516300", "672400", "331200", "331500",
    ] {
        if let Some(a) = c.accounts.get_mut(no) {
            a.pl_type = Some("X".to_string());
        }
    }
    c
}

/// Parse a decimal literal (helpers only; a typo gives zero, which the engine then rejects).
pub fn dec(s: &str) -> Decimal {
    s.parse().unwrap_or_default()
}

pub fn journal(doc_type: &str, date: Date, currency: &str, lines: &[(&str, Option<&str>, &str)]) -> Request {
    Request::Journal(Journal {
        doc_type: doc_type.to_string(),
        date,
        currency: currency.to_string(),
        text: String::new(),
        lines: lines
            .iter()
            .map(|(a, p, amt)| JournalLine { account: a.to_string(), partner: p.map(str::to_string), amount: dec(amt), ..Default::default() })
            .collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

pub fn receipt(date: Date, po: &str, material: &str, plant: &str, qty: &str, price: &str, currency: &str) -> Request {
    Request::GoodsReceipt(GoodsReceipt {
        date,
        po: po.to_string(),
        material: material.to_string(),
        plant: plant.to_string(),
        quantity: dec(qty),
        unit_price: dec(price),
        currency: currency.to_string(),
    })
}

pub fn issue(date: Date, material: &str, plant: &str, qty: &str) -> Request {
    Request::GoodsIssue(GoodsIssue {
        date,
        material: material.to_string(),
        plant: plant.to_string(),
        quantity: dec(qty),
        cost_center: "CC-100".to_string(),
    })
}

pub fn invoice(date: Date, po: &str, qty: &str, amount: &str) -> Request {
    Request::VendorInvoice(VendorInvoice {
        date,
        po: po.to_string(),
        vendor_account: "220900".to_string(),
        vendor: "V-1".to_string(),
        quantity: dec(qty),
        amount: dec(amount),
        gr_based: false,
        reference: None,
        terms: None,
    })
}

pub fn reverse(date: Date, number: &str) -> Request {
    Request::Reversal(Reversal { date, document: number.to_string(), reason: "02".to_string() })
}
