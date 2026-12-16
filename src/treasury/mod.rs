//! Treasury and cash management (the treasury spec): term loans and other borrowings or
//! loans given at amortised cost (effective interest), fixed deposits, cash-credit and overdraft
//! interest, foreign-exchange forwards and options with hedge-reserve accounting, letters of
//! credit, bank guarantees, and the cash position, liquidity forecast, cash concentration and
//! registers built from them.
//!
//! Every request becomes a draft that the engine's `finish` checks, numbers and hashes. Each
//! document carries the treasury records it creates (`Document.treasury`); the instrument
//! register is re-derived from them (`state`), and the audit replays it (`audit`). All lines of
//! an instrument carry its id as assignment, so balances per instrument come from the ledger.

pub mod cash;
pub mod deposit;
pub mod fund;
pub mod fx;
pub mod hedge_cost;
pub mod loan;
pub mod math;
pub mod orders;
pub mod security;
pub mod state;
pub mod swap;
pub mod trade;
pub mod transfer;

use crate::engine::{account, decimals, new_line, round_to, to_group, translate, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use state::{audit, check_reversal, TreasuryState};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

/// Treasury settings (`Config.treasury`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreasuryConfig {
    /// Document type of treasury postings and records.
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    /// Products: the account of each role of an instrument kind.
    #[serde(default)]
    pub products: BTreeMap<String, Product>,
    /// Bank accounts for cash position and concentration (TRY-001), by G/L account.
    #[serde(default)]
    pub bank_accounts: BTreeMap<String, BankAccountInfo>,
    /// Cash-credit / overdraft limits by bank G/L account (TRY-030).
    #[serde(default)]
    pub limits: BTreeMap<String, CreditLimit>,
}

impl Default for TreasuryConfig {
    fn default() -> Self {
        Self { doc_type: default_doc_type(), products: BTreeMap::new(), bank_accounts: BTreeMap::new(), limits: BTreeMap::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    Loan,
    Deposit,
    Forward,
    Lc,
    Guarantee,
    /// Interest-rate swap (TRY-062).
    Swap,
    /// Mutual-fund units (TRY-045).
    Fund,
    /// Securities held as investments: debt and equity (TRY-083).
    Security,
}

/// Account roles of a product. Fallbacks: fee contra -> principal, loss -> gain, derivative
/// liability -> derivative asset, penalty -> interest, commission -> charges. Realised exchange
/// differences go to the realised account if one is set, else to gain or loss by sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Role {
    /// Loan or deposit principal; LC / guarantee margin money.
    Principal,
    /// Accrued interest (payable or receivable).
    Accrued,
    /// Interest expense or income (P&L).
    Interest,
    /// Unamortised transaction costs (if kept apart from the principal).
    FeeContra,
    /// Current maturities of long-term borrowings / loans given.
    Current,
    /// Prepayment penalty, premature-withdrawal or cancellation charges.
    Penalty,
    /// Withholding tax on interest (payable for borrowings, receivable for deposits/loans given).
    Withholding,
    /// Bank charges and commissions expensed at once.
    Charges,
    /// Prepaid commission (guarantees).
    Prepaid,
    /// Commission expense (amortised).
    Commission,
    /// Derivative asset (fair value), option premium.
    Asset,
    /// Derivative liability (fair value).
    Liability,
    /// Fair-value / realised gain (P&L).
    Gain,
    /// Fair-value / realised loss (P&L).
    Loss,
    /// Cash-flow hedge reserve (OCI).
    Reserve,
    /// Hedge reserve reclassified to P&L.
    Reclass,
    /// Realised exchange difference (LC acceptance, export bills).
    Realised,
    /// Acceptance liability under a usance LC.
    Acceptance,
    /// Export bills negotiated with recourse (liability to the bank).
    Negotiated,
    /// Loss or claim on an invoked guarantee.
    Claim,
    /// Difference between the amount and the fair value of a below-market loan at inception
    /// (TRY-026): grant or contribution received (borrowing), employee benefit or investment
    /// (loan given).
    Inception,
    /// Fair-value hedge adjustment of the hedged item (firm commitment, TRY-058).
    HedgedItem,
    /// Loss allowance for expected credit losses of debt securities (TRY-083): a contra-asset
    /// account at amortised cost, an account in other comprehensive income at FVOCI.
    Allowance,
    /// Impairment loss (expected credit loss) in profit or loss.
    Impairment,
    /// Retained earnings: the reserve of equity at FVOCI is moved here on sale.
    Retained,
    /// Dividend income (fallback: interest).
    Dividend,
    /// Exchange differences on foreign-currency securities (fallback: realised, then gain or
    /// loss).
    Exchange,
    /// Cost-of-hedging reserve (OCI): the element of a forward excluded from the designation
    /// (TRY-084).
    CostReserve,
    /// Cost of hedging amortised to profit or loss (fallback: gain or loss).
    HedgeCost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Product {
    pub kind: Kind,
    pub accounts: BTreeMap<Role, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankAccountInfo {
    #[serde(default)]
    pub house_bank: String,
    /// Grouping for the cash position (e.g. "INR-OPERATING", "EEFC").
    #[serde(default)]
    pub grouping: String,
    /// Head account of the concentration pool.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    /// Cash concentration: a balance left below it is reported as a warning (no transfer).
    #[serde(default)]
    pub minimum: Option<Decimal>,
    /// Cash concentration: the planned balance each transfer brings the account to (0 if none).
    #[serde(default)]
    pub target: Option<Decimal>,
    /// Kept for the cash position; cash concentration does not use it.
    #[serde(default)]
    pub maximum: Option<Decimal>,
    /// Cash concentration: an account is concentrated when its balance is at least this amount
    /// or negative (none: every account).
    #[serde(default)]
    pub min_transfer: Option<Decimal>,
    /// Cash concentration: transfers up to this amount are dropped.
    #[serde(default)]
    pub tolerance: Option<Decimal>,
    /// Cash concentration: transfers below this amount are not advised.
    #[serde(default)]
    pub min_advice: Option<Decimal>,
    /// Open-item clearing accounts whose items are expected bank movements of this account
    /// (outgoing cheques not yet cashed, incoming not yet credited).
    #[serde(default)]
    pub clearing_accounts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditLimit {
    pub bank: String,
    /// Sanctioned limit (positive).
    pub limit: Decimal,
    /// Drawing power (lower of limit and stock/debtor-backed amount); none = the limit.
    #[serde(default)]
    pub drawing_power: Option<Decimal>,
    /// Interest % per year on the debit balance.
    pub rate: Decimal,
    /// Additional % per year on the part above drawing power.
    #[serde(default)]
    pub penal_rate: Option<Decimal>,
    /// % per year on the unused part of the limit.
    #[serde(default)]
    pub commitment_rate: Option<Decimal>,
    /// P&L account for interest and for commitment charges.
    pub interest_account: String,
    #[serde(default)]
    pub charges_account: Option<String>,
    #[serde(default)]
    pub valid_to: Option<Date>,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreasuryRequest {
    LoanCreate(loan::LoanContract),
    LoanDraw(loan::LoanDraw),
    LoanPay(loan::LoanPay),
    LoanRate(loan::LoanRate),
    /// Current / non-current split of loans at a key date (reversed next day).
    LoanReclass(loan::LoanReclass),
    DepositCreate(deposit::DepositContract),
    DepositClose(deposit::DepositClose),
    /// Periodic interest payout of a deposit on its due date, with tax deducted at source.
    DepositInterest(deposit::DepositPayout),
    /// Interest accrual (loans, deposits) or commission amortisation (guarantees) up to a date.
    Accrue(Accrue),
    OdInterest(cash::OdInterest),
    ForwardCreate(fx::ForwardDeal),
    ForwardValue(fx::ForwardValue),
    ForwardSettle(fx::ForwardSettle),
    ForwardClose(fx::ForwardClose),
    HedgeReclass(fx::HedgeReclass),
    Dedesignate(fx::Dedesignate),
    LcOpen(trade::LcOpen),
    LcAmend(trade::LcAmend),
    LcRetire(trade::LcRetire),
    LcPay(trade::LcPay),
    LcClose(trade::LcClose),
    ExportNegotiate(trade::ExportNegotiate),
    ExportRealise(trade::ExportRealise),
    GuaranteeIssue(trade::Guarantee),
    GuaranteeAmend(trade::GuaranteeAmend),
    GuaranteeInvoke(trade::GuaranteeInvoke),
    GuaranteeClose(trade::GuaranteeClose),
    /// Key-date valuation of a foreign-currency loan or deposit at the closing rate (TRY-023).
    Revalue(Revalue),
    /// Commercial paper / treasury bills are deposits with a face value (TRY-044); liquid
    /// mutual-fund units (TRY-045).
    FundBuy(fund::FundTrade),
    FundValue(fund::FundValue),
    FundRedeem(fund::FundTrade),
    /// Interest-rate swaps (TRY-062).
    SwapCreate(swap::SwapDeal),
    SwapSettle(swap::SwapSettle),
    SwapValue(swap::SwapValue),
    /// Securities held as investments (TRY-083): purchase, key-date valuation (interest,
    /// exchange rate, expected credit loss, fair value), coupon, dividend, sale or redemption.
    SecurityBuy(security::SecurityBuy),
    SecurityValue(security::SecurityValue),
    SecurityCoupon(security::SecurityCoupon),
    SecurityDividend(security::SecurityDividend),
    SecuritySell(security::SecuritySell),
    /// Several treasury flows with one bank on one value date settled by one net payment
    /// (TRY-081).
    Net(Netting),
}

impl TreasuryRequest {
    pub fn transaction(&self) -> &'static str {
        "Treasury"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revalue {
    pub id: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Netting {
    pub date: Date,
    /// The bank account every flow moves money on; its lines become one net line.
    pub bank: String,
    /// At least two flows of different instruments, each with a line on `bank`.
    pub requests: Vec<TreasuryRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accrue {
    pub id: String,
    pub date: Date,
}

/// A bank charge posted with a treasury event (TRY-080): amount in company currency, to the
/// product's charges account unless an account is given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    pub amount: Decimal,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

// ---------------------------------------------------------------- records

/// What a document did to the register.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrRecord {
    pub id: String,
    pub event: TrEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrEvent {
    LoanCreated(Box<loan::LoanContract>),
    /// A new schedule segment (drawdown, prepayment, rate reset).
    LoanSegment(Box<loan::Segment>),
    /// Accrual: cumulative amounts posted within the current segment, up to a date.
    LoanAccrued {
        to: Date,
        eir: Decimal,
        contractual: Decimal,
    },
    LoanDrawn {
        amount: Decimal,
    },
    /// Realised result of a hedge taken into the reserve (gain positive).
    HedgeRealised {
        amount: Decimal,
    },
    /// Instalment `row` of the current segment paid.
    LoanPaid {
        row: usize,
    },
    LoanClosed {
        date: Date,
    },
    DepositCreated(Box<deposit::DepositContract>),
    DepositAccrued {
        to: Date,
        interest: Decimal,
    },
    DepositClosed {
        date: Date,
    },
    /// Interest paid out up to `to`; `interest` is the cumulative amount paid (gross).
    DepositInterestPaid {
        to: Date,
        interest: Decimal,
    },
    /// Tax at source deducted on the interest up to `to` (cumulative `interest` taxed);
    /// `withheld`: tax booked against accrued interest not yet paid out.
    DepositTaxed {
        to: Date,
        interest: Decimal,
        withheld: Decimal,
    },
    OdCharged {
        from: Date,
        to: Date,
    },
    ForwardCreated(Box<fx::ForwardDeal>),
    /// A key-date valuation (reversed next day; its reversal removes this record).
    ForwardValued {
        date: Date,
        fair_value: Decimal,
        reserve: Decimal,
    },
    ForwardSettled {
        date: Date,
        amount: Decimal,
    },
    HedgeReclassified {
        date: Date,
        amount: Decimal,
    },
    HedgeDedesignated {
        date: Date,
        expected: bool,
        frozen: Decimal,
    },
    LcOpened(Box<trade::LcOpen>),
    LcAmended {
        date: Date,
        amount: Decimal,
        expiry: Date,
    },
    LcUtilised {
        date: Date,
        amount: Decimal,
        acceptance: bool,
    },
    LcAcceptancePaid {
        date: Date,
        amount: Decimal,
    },
    LcClosed {
        date: Date,
    },
    ExportNegotiated {
        date: Date,
        amount: Decimal,
        recourse: bool,
        items: Vec<ItemRef>,
        partner: String,
        currency: String,
    },
    ExportRealised {
        date: Date,
        amount: Decimal,
    },
    GuaranteeIssued(Box<trade::Guarantee>),
    GuaranteeAmended {
        date: Date,
        amount: Decimal,
        expiry: Date,
        commission: Decimal,
    },
    GuaranteeAmortised {
        to: Date,
        amount: Decimal,
    },
    GuaranteeInvoked {
        date: Date,
        amount: Decimal,
    },
    GuaranteeClosed {
        date: Date,
    },
    /// Key-date valuation of a foreign-currency instrument (no register change; it orders the
    /// instrument's events for reversals).
    Revalued {
        date: Date,
    },
    FundBought(Box<fund::FundTrade>),
    FundRedeemed {
        date: Date,
        units: Decimal,
        amount: Decimal,
    },
    FundValued {
        date: Date,
        nav: Decimal,
    },
    SwapCreated(Box<swap::SwapDeal>),
    /// Net interest accrued in the current period (cumulative, gain positive).
    SwapAccrued {
        to: Date,
        amount: Decimal,
    },
    SwapSettled {
        date: Date,
        next_rate: Option<Decimal>,
    },
    /// A key-date valuation (reversed next day; its reversal removes this record).
    SwapValued {
        date: Date,
        fair_value: Decimal,
        reserve: Decimal,
    },
    /// A security bought (the first purchase opens the holding); the effective rate per month
    /// of a debt lot at amortised cost or FVOCI.
    SecurityBought {
        buy: Box<security::SecurityBuy>,
        eir: Option<Decimal>,
    },
    /// The coupon of a coupon date received.
    SecurityCouponReceived {
        coupon: Date,
        date: Date,
    },
    /// Interest run, valuation or dividend (orders the holding's events).
    SecurityMeasured {
        date: Date,
    },
    SecuritySold {
        date: Date,
        quantity: Decimal,
    },
    /// Transfer of a debt security to a credit-risk stage (TRY-085).
    SecurityStaged {
        date: Date,
        stage: security::CreditStage,
    },
    /// Cost of hedging amortised from the cost-of-hedging reserve to profit or loss up to `to`
    /// (TRY-084; gain positive).
    HedgeCostAmortised {
        to: Date,
        amount: Decimal,
    },
}

// ---------------------------------------------------------------- dispatch

pub(crate) fn draft(cfg: &Config, st: &State, r: &TreasuryRequest) -> R<Draft> {
    match r {
        TreasuryRequest::LoanCreate(c) => loan::create(cfg, st, c),
        TreasuryRequest::LoanDraw(x) => loan::draw(cfg, st, x),
        TreasuryRequest::LoanPay(x) => loan::pay(cfg, st, x),
        TreasuryRequest::LoanRate(x) => loan::rate(cfg, st, x),
        TreasuryRequest::LoanReclass(x) => loan::reclass(cfg, st, x),
        TreasuryRequest::DepositCreate(c) => deposit::create(cfg, st, c),
        TreasuryRequest::DepositClose(x) => deposit::close(cfg, st, x),
        TreasuryRequest::DepositInterest(x) => deposit::payout(cfg, st, x),
        TreasuryRequest::Accrue(a) => accrue(cfg, st, a),
        TreasuryRequest::OdInterest(x) => cash::od_interest(cfg, st, x),
        TreasuryRequest::ForwardCreate(x) => fx::create(cfg, st, x),
        TreasuryRequest::ForwardValue(x) => fx::value(cfg, st, x),
        TreasuryRequest::ForwardSettle(x) => fx::settle(cfg, st, x),
        TreasuryRequest::ForwardClose(x) => fx::close(cfg, st, x),
        TreasuryRequest::HedgeReclass(x) => fx::reclass(cfg, st, x),
        TreasuryRequest::Dedesignate(x) => fx::dedesignate(cfg, st, x),
        TreasuryRequest::LcOpen(x) => trade::lc_open(cfg, st, x),
        TreasuryRequest::LcAmend(x) => trade::lc_amend(cfg, st, x),
        TreasuryRequest::LcRetire(x) => trade::lc_retire(cfg, st, x),
        TreasuryRequest::LcPay(x) => trade::lc_pay(cfg, st, x),
        TreasuryRequest::LcClose(x) => trade::lc_close(cfg, st, x),
        TreasuryRequest::ExportNegotiate(x) => trade::export_negotiate(cfg, st, x),
        TreasuryRequest::ExportRealise(x) => trade::export_realise(cfg, st, x),
        TreasuryRequest::GuaranteeIssue(x) => trade::guarantee_issue(cfg, st, x),
        TreasuryRequest::GuaranteeAmend(x) => trade::guarantee_amend(cfg, st, x),
        TreasuryRequest::GuaranteeInvoke(x) => trade::guarantee_invoke(cfg, st, x),
        TreasuryRequest::GuaranteeClose(x) => trade::guarantee_close(cfg, st, x),
        TreasuryRequest::Revalue(x) => revalue(cfg, st, x),
        TreasuryRequest::FundBuy(x) => fund::buy(cfg, st, x),
        TreasuryRequest::FundValue(x) => fund::value(cfg, st, x),
        TreasuryRequest::FundRedeem(x) => fund::redeem(cfg, st, x),
        TreasuryRequest::SwapCreate(x) => swap::create(cfg, st, x),
        TreasuryRequest::SwapSettle(x) => swap::settle(cfg, st, x),
        TreasuryRequest::SwapValue(x) => swap::value(cfg, st, x),
        TreasuryRequest::SecurityBuy(x) => security::buy(cfg, st, x),
        TreasuryRequest::SecurityValue(x) => security::value(cfg, st, x),
        TreasuryRequest::SecurityCoupon(x) => security::receive_coupon(cfg, st, x),
        TreasuryRequest::SecurityDividend(x) => security::dividend(cfg, st, x),
        TreasuryRequest::SecuritySell(x) => security::sell(cfg, st, x),
        TreasuryRequest::Net(x) => net(cfg, st, x),
    }
}

fn accrue(cfg: &Config, st: &State, a: &Accrue) -> R<Draft> {
    let i = st.treasury.get(&a.id)?;
    match i.kind {
        Kind::Loan => loan::accrue_only(cfg, st, &a.id, a.date),
        Kind::Deposit => deposit::accrue_only(cfg, st, &a.id, a.date),
        Kind::Guarantee => trade::guarantee_amortise(cfg, st, &a.id, a.date),
        Kind::Swap => swap::accrue_only(cfg, st, &a.id, a.date),
        Kind::Security => security::accrue_only(cfg, st, &a.id, a.date),
        Kind::Forward => hedge_cost::amortise(cfg, st, &a.id, a.date),
        Kind::Lc | Kind::Fund => Err(invalid(format!("{} has nothing to accrue", a.id))),
    }
}

/// Accrual requests for every open loan, deposit and guarantee not yet accrued up to `date`
/// (TRY-082), preceded by the deposit interest payouts due by then (TRY-039). The caller
/// executes them in order.
pub fn due_runs(st: &State, date: Date) -> Vec<Request> {
    let mut out = Vec::new();
    for (id, i) in &st.treasury.instruments {
        if i.closed.is_some() || i.created > date {
            continue;
        }
        let mut paid_to = None;
        if let Some(dep) = &i.deposit {
            let mut s = dep.clone();
            while let Some(due) = deposit::next_payout(&s) {
                if due > date || s.contract.maturity.is_some_and(|m| due >= m) || due <= s.paid_to {
                    break;
                }
                out.push(Request::Treasury(Box::new(TreasuryRequest::DepositInterest(deposit::DepositPayout { id: id.clone(), date: due }))));
                s.paid_to = due;
                paid_to = Some(due);
            }
        }
        let last = match i.kind {
            Kind::Loan => i.loan.as_ref().filter(|l| l.segment.is_some()).map(|l| l.accrued_to),
            Kind::Deposit => i.deposit.as_ref().map(|d| paid_to.map_or(d.accrued_to, |p| p.max(d.accrued_to))),
            Kind::Guarantee => i.guarantee.as_ref().map(|g| g.amortised_to),
            Kind::Swap => i.swap.as_ref().map(|w| w.accrued_to),
            Kind::Security => i.security.as_ref().filter(|x| x.buy.debt.is_some()).map(|x| x.last),
            Kind::Forward => i.forward.as_ref().and_then(hedge_cost::amortised_to),
            Kind::Lc | Kind::Fund => None,
        };
        if last.is_some_and(|l| l < date) {
            out.push(Request::Treasury(Box::new(TreasuryRequest::Accrue(Accrue { id: id.clone(), date }))));
        }
    }
    out
}

/// Key-date valuation of a foreign-currency loan or deposit (TRY-023, Ind AS 21): the
/// balances of its principal, fee, accrued-interest and current-maturity accounts are brought
/// to the closing rate of the date (company and group currency); the difference goes to the
/// product's gain or loss account. Monetary items stay at the closing rate (not reversed), so
/// a later repayment realises only the difference since this valuation.
fn revalue(cfg: &Config, st: &State, x: &Revalue) -> R<Draft> {
    let i = st.treasury.get(&x.id)?;
    if !matches!(i.kind, Kind::Loan | Kind::Deposit) {
        return Err(invalid(format!("{} is a {:?}; only loans and deposits are revalued here", x.id, i.kind)));
    }
    let i = st.treasury.open(&x.id, i.kind)?;
    if i.currency == cfg.local_currency {
        return Err(invalid(format!("{} is in company currency", x.id)));
    }
    if i.events.iter().any(|(_, e)| matches!(e, TrEvent::Revalued { date } if *date >= x.date)) {
        return Err(invalid(format!("{} is valued on or after {} already", x.id, x.date)));
    }
    let mut accounts = vec![acct(cfg, &i.product, Role::Principal)?, acct(cfg, &i.product, Role::Accrued)?];
    if i.kind == Kind::Loan {
        accounts.push(acct(cfg, &i.product, Role::FeeContra)?);
        if let Ok(c) = acct(cfg, &i.product, Role::Current) {
            accounts.push(c);
        }
    }
    accounts.sort();
    accounts.dedup();
    let cur = i.currency.clone();
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    let mut d = base(cfg, x.date, &cur, format!("Valuation of {} at the closing rate of {}", x.id, x.date));
    let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
    for a in &accounts {
        let (bd, bl, bg) = balance(st, a, &x.id);
        let tl = round_to(translate(cfg, bd, &cur, &cfg.local_currency, x.date)?, dl);
        let tg = round_to(to_group(cfg, &cfg.rate_type, bd, tl, &cur, x.date)?, dg);
        let (dl_, dg_) = (tl - bl, tg - bg);
        if dl_.is_zero() && dg_.is_zero() {
            continue;
        }
        let mut l = line(cfg, a, &cur, Decimal::ZERO, x.date, &x.id, "Valuation at the closing rate")?;
        (l.local, l.group) = (dl_, dg_);
        d.lines.push(l);
        sl += dl_;
        sg += dg_;
    }
    if !(sl.is_zero() && sg.is_zero()) {
        let role = if sl > Decimal::ZERO { Role::Gain } else { Role::Loss };
        let mut l = line(cfg, &acct(cfg, &i.product, role)?, &cur, Decimal::ZERO, x.date, &x.id, "Unrealised exchange difference")?;
        (l.local, l.group) = (-sl, -sg);
        d.lines.push(l);
    } else {
        d.event = true;
    }
    d.treasury.push(TrRecord { id: x.id.clone(), event: TrEvent::Revalued { date: x.date } });
    Ok(d)
}

/// One payment for several treasury flows with the same bank on the same value date (TRY-081):
/// each flow is drafted on its own, then their lines on the bank account become one net line.
fn net(cfg: &Config, st: &State, x: &Netting) -> R<Draft> {
    account(cfg, &x.bank)?;
    if x.requests.len() < 2 {
        return Err(invalid("netting needs at least two flows".into()));
    }
    let mut out: Option<Draft> = None;
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for r in &x.requests {
        if matches!(r, TreasuryRequest::Net(_)) {
            return Err(invalid("a netting cannot contain another netting".into()));
        }
        let d = draft(cfg, st, r)?;
        if d.date != x.date {
            return Err(invalid(format!("flow dated {} is not on the value date {}", d.date, x.date)));
        }
        if d.event || d.reverse_on.is_some() || !d.clears.is_empty() || !d.clears_own.is_empty() || !d.reopens.is_empty() || !d.changes.is_empty() {
            return Err(invalid("only plain cash flows are netted (no records, valuations or clearings)".into()));
        }
        if !d.lines.iter().any(|l| l.account == x.bank) {
            return Err(invalid(format!("a flow does not move money on {}", x.bank)));
        }
        let ids: std::collections::BTreeSet<String> = d.treasury.iter().map(|t| t.id.clone()).collect();
        if ids.iter().any(|i| seen.contains(i)) {
            return Err(invalid("each instrument may appear in one flow of a netting only".into()));
        }
        seen.extend(ids);
        match &mut out {
            None => out = Some(d),
            Some(o) => {
                if o.currency != d.currency {
                    return Err(invalid("flows of one netting share a currency".into()));
                }
                o.lines.extend(d.lines);
                o.treasury.extend(d.treasury);
            }
        }
    }
    let mut d = out.ok_or_else(|| invalid("netting needs at least two flows".into()))?;
    let (bank, mut rest): (Vec<Line>, Vec<Line>) = d.lines.into_iter().partition(|l| l.account == x.bank);
    let (doc, local, group) = bank.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    if !(doc.is_zero() && local.is_zero() && group.is_zero()) {
        let text = format!("Net settlement of {} treasury flows", x.requests.len());
        let mut l = new_line(LineRole::Entered, x.bank.clone());
        (l.doc, l.local, l.group) = (doc, local, group);
        l.text = Some(text);
        rest.push(l);
    }
    d.lines = rest;
    d.text = format!("Net settlement with {} on {}", x.bank, x.date);
    Ok(d)
}

// ---------------------------------------------------------------- helpers

pub(crate) fn invalid(s: String) -> Rejection {
    Rejection::TreasuryInvalid(s)
}

pub(crate) fn product<'a>(cfg: &'a Config, name: &str, kind: Kind) -> R<&'a Product> {
    let p = cfg.treasury.products.get(name).ok_or_else(|| invalid(format!("unknown treasury product {name}")))?;
    if p.kind != kind {
        return Err(invalid(format!("product {name} is a {:?} product, not {kind:?}", p.kind)));
    }
    Ok(p)
}

/// The account of a role, with the documented fallbacks.
pub(crate) fn acct(cfg: &Config, product_name: &str, role: Role) -> R<String> {
    let p = cfg.treasury.products.get(product_name).ok_or_else(|| invalid(format!("unknown treasury product {product_name}")))?;
    let fallback = match role {
        Role::FeeContra => Some(Role::Principal),
        Role::Loss => Some(Role::Gain),
        Role::Liability => Some(Role::Asset),
        Role::Penalty => Some(Role::Interest),
        Role::Commission => Some(Role::Charges),
        _ => None,
    };
    let a = p.accounts.get(&role).or_else(|| fallback.and_then(|f| p.accounts.get(&f)));
    let a = a.ok_or_else(|| invalid(format!("product {product_name} has no {role:?} account")))?;
    account(cfg, a)?;
    Ok(a.clone())
}

/// A line of `doc` (document currency) translated at the date's rate, assigned to the instrument.
pub(crate) fn line(cfg: &Config, account: &str, cur: &str, doc: Decimal, date: Date, id: &str, text: &str) -> R<Line> {
    let dd = decimals(cfg, cur)?;
    let doc = round_to(doc, dd);
    let local = translate(cfg, doc, cur, &cfg.local_currency, date)?;
    let group = to_group(cfg, &cfg.rate_type, doc, local, cur, date)?;
    let mut l = new_line(LineRole::Entered, account.to_string());
    (l.doc, l.local, l.group) = (doc, local, group);
    l.assignment = Some(id.to_string());
    l.text = Some(text.to_string());
    Ok(l)
}

/// A line with a given company-currency amount (historical values of foreign items).
#[allow(clippy::too_many_arguments)]
pub(crate) fn line_local(cfg: &Config, account: &str, cur: &str, doc: Decimal, local: Decimal, date: Date, id: &str, text: &str) -> R<Line> {
    let mut l = line(cfg, account, cur, doc, date, id, text)?;
    l.local = round_to(local, decimals(cfg, &cfg.local_currency)?);
    l.group = to_group(cfg, &cfg.rate_type, l.doc, l.local, cur, date)?;
    Ok(l)
}

/// Charge lines: Dr charges account / Cr `offset`. Charges are company-currency amounts; in a
/// foreign-currency document their document amount is translated back at the day's rate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn charge_lines(cfg: &Config, product_name: &str, charges: &[Charge], offset: &str, cur: &str, date: Date, id: &str) -> R<Vec<Line>> {
    let mut out = Vec::new();
    for c in charges {
        if c.amount < Decimal::ZERO {
            return Err(invalid("a charge must not be negative".into()));
        }
        bounded(&[c.amount])?;
        if c.amount.is_zero() {
            continue;
        }
        let acc = match &c.account {
            Some(a) => {
                account(cfg, a)?;
                a.clone()
            }
            None => acct(cfg, product_name, Role::Charges)?,
        };
        let text = c.text.clone().unwrap_or_else(|| "Bank charges".to_string());
        let doc = if cur == cfg.local_currency { c.amount } else { translate(cfg, c.amount, &cfg.local_currency, cur, date)? };
        out.push(line_local(cfg, &acc, cur, doc, c.amount, date, id, &text)?);
        out.push(line_local(cfg, offset, cur, -doc, -c.amount, date, id, &text)?);
    }
    Ok(out)
}

/// A draft of the treasury document type.
pub(crate) fn base(cfg: &Config, date: Date, currency: &str, text: String) -> Draft {
    Draft { doc_type: cfg.treasury.doc_type.clone(), date, currency: currency.to_string(), text, ..Draft::default() }
}

/// A value-less register record (deal without posting): no lines, no open period needed.
pub(crate) fn record_only(cfg: &Config, date: Date, currency: &str, text: String, rec: TrRecord) -> Draft {
    let mut d = base(cfg, date, currency, text);
    d.event = true;
    d.treasury.push(rec);
    d
}

/// Ledger balance of an account for an instrument (document, local, group), as of the state.
pub(crate) fn balance(st: &State, account: &str, id: &str) -> (Decimal, Decimal, Decimal) {
    st.treasury.balances.get(&(account.to_string(), id.to_string())).copied().unwrap_or_default()
}

/// The same plus the lines of a draft not yet posted.
pub(crate) fn balance_with(st: &State, lines: &[Line], account: &str, id: &str) -> (Decimal, Decimal, Decimal) {
    let (mut a, mut b, mut c) = balance(st, account, id);
    for l in lines.iter().filter(|l| l.account == account && l.assignment.as_deref() == Some(id)) {
        a += l.doc;
        b += l.local;
        c += l.group;
    }
    (a, b, c)
}

/// Refuse amounts beyond the engine's line limit (sums of a few of them cannot overflow).
pub(crate) fn bounded(xs: &[Decimal]) -> R<()> {
    if xs.iter().any(|x| x.abs() > crate::engine::MAX_AMOUNT) {
        return Err(invalid("amount too large".into()));
    }
    Ok(())
}

/// Term (months, instalments, periods) within `math::MAX_PERIODS`.
pub(crate) fn term(n: u32, what: &str) -> R<()> {
    if n > math::MAX_PERIODS {
        return Err(invalid(format!("{what} {n} is above the limit of {}", math::MAX_PERIODS)));
    }
    Ok(())
}

/// Rates (% per year) not negative and within `math::MAX_RATE_PCT`.
pub(crate) fn rates(xs: &[Decimal]) -> R<()> {
    if xs.iter().any(|x| *x < Decimal::ZERO || *x > math::MAX_RATE_PCT) {
        return Err(invalid(format!("rate must be between 0 and {} % a year", math::MAX_RATE_PCT)));
    }
    Ok(())
}

pub(crate) fn positive(x: Decimal, what: &str) -> R<()> {
    if x <= Decimal::ZERO {
        return Err(invalid(format!("{what} must be positive")));
    }
    Ok(())
}

pub(crate) fn new_id(st: &State, id: &str) -> R<()> {
    if id.trim().is_empty() {
        return Err(invalid("an instrument needs an id".into()));
    }
    if st.treasury.instruments.contains_key(id) {
        return Err(invalid(format!("instrument {id} exists already")));
    }
    Ok(())
}

/// A line that takes `doc` off an instrument's account at its historical company-currency
/// value (proportional to the account's balance for the instrument); in company currency the
/// plain line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn relieve(cfg: &Config, st: &State, lines: &[Line], account: &str, id: &str, cur: &str, doc: Decimal, date: Date, text: &str) -> R<Line> {
    let mut l = line(cfg, account, cur, doc, date, id, text)?;
    if cur == cfg.local_currency {
        return Ok(l);
    }
    let (bd, bl, bg) = balance_with(st, lines, account, id);
    if bd.is_zero() {
        return Ok(l);
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    l.local = round_to(crate::engine::div(crate::engine::mul(bl, l.doc)?, bd)?, dl);
    l.group = round_to(crate::engine::div(crate::engine::mul(bg, l.doc)?, bd)?, dg);
    Ok(l)
}

/// In a foreign-currency document, the company-currency difference left by lines at historical
/// values goes to the product's realised exchange account (a line without document amount).
pub(crate) fn realise(cfg: &Config, product_name: &str, lines: &mut Vec<Line>, cur: &str, date: Date, id: &str) -> R<()> {
    if cur == cfg.local_currency {
        return Ok(());
    }
    let sl: Decimal = lines.iter().map(|l| l.local).sum();
    let sg: Decimal = lines.iter().map(|l| l.group).sum();
    if sl.is_zero() && sg.is_zero() {
        return Ok(());
    }
    let side = if sl > Decimal::ZERO { Role::Gain } else { Role::Loss };
    let acc = acct(cfg, product_name, Role::Realised).or_else(|_| acct(cfg, product_name, side))?;
    let mut l = line(cfg, &acc, cur, Decimal::ZERO, date, id, "Realised exchange difference")?;
    l.local = -sl;
    l.group = -sg;
    lines.push(l);
    Ok(())
}
