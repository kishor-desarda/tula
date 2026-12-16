//! Cash management (TRY-001 to TRY-011, TRY-030 to TRY-034): cash-credit / overdraft interest
//! from daily balances, limit utilisation, cash position, liquidity forecast and cash
//! concentration. Everything except the interest run is a pure report or a list of requests
//! for the caller to execute.

use super::*;
use crate::engine::{div, mul};
use crate::treasury::math;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OdInterest {
    /// Bank G/L account with a limit in `Config.treasury.limits`.
    pub account: String,
    /// First and last day charged (both included).
    pub from: Date,
    pub to: Date,
    /// Posting date (normally the last day or the bank's debit date).
    pub date: Date,
}

/// Company-currency balance of an account at the end of each day.
fn day_balance(st: &State, account: &str, day: Date) -> Decimal {
    st.daily.iter().filter(|((a, _), _)| a == account).flat_map(|(_, days)| days.range(..=day).map(|(_, v)| v.1)).sum()
}

/// Interest, penal interest and commitment charge for the days of a period (unrounded).
pub fn od_amounts(cfg: &Config, st: &State, account: &str, from: Date, to: Date) -> R<(Decimal, Decimal, Decimal)> {
    let l = cfg.treasury.limits.get(account).ok_or_else(|| invalid(format!("{account} has no credit limit")))?;
    let dp = l.drawing_power.unwrap_or(l.limit).min(l.limit);
    let (mut interest, mut penal, mut commitment) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let year = Decimal::from(36_500);
    let mut day = from;
    let mut bal = day_balance(st, account, from.add_days(-1));
    while day <= to {
        bal += st.daily.iter().filter(|((a, _), _)| a == account).filter_map(|(_, days)| days.get(&day)).map(|v| v.1).sum::<Decimal>();
        let debit = (-bal).max(Decimal::ZERO);
        interest += div(mul(debit, l.rate)?, year)?;
        if let Some(p) = l.penal_rate {
            let excess = (debit - dp).max(Decimal::ZERO);
            penal += div(mul(excess, p)?, year)?;
        }
        if let Some(c) = l.commitment_rate {
            let unused = (l.limit - debit).max(Decimal::ZERO);
            commitment += div(mul(unused, c)?, year)?;
        }
        day = day.add_days(1);
    }
    Ok((interest, penal, commitment))
}

pub(crate) fn od_interest(cfg: &Config, st: &State, x: &OdInterest) -> R<Draft> {
    let l = cfg.treasury.limits.get(&x.account).ok_or_else(|| invalid(format!("{} has no credit limit", x.account)))?;
    account(cfg, &x.account)?;
    account(cfg, &l.interest_account)?;
    if x.to < x.from || x.date < x.to {
        return Err(invalid("interest period or posting date invalid".into()));
    }
    if let Some((_, _, last)) = st.treasury.od_runs.get(&x.account).and_then(|v| v.last()) {
        if x.from <= *last {
            return Err(invalid(format!("{} is charged up to {last} already", x.account)));
        }
    }
    let lc = cfg.local_currency.clone();
    let dl = decimals(cfg, &lc)?;
    let (i, p, c) = od_amounts(cfg, st, &x.account, x.from, x.to)?;
    let (interest, commitment) = (round_to(i + p, dl), round_to(c, dl));
    let mut d = base(cfg, x.date, &lc, format!("Interest on {} from {} to {}", x.account, x.from, x.to));
    let text = format!("Interest {} to {}", x.from, x.to);
    if !interest.is_zero() {
        d.lines.push(line(cfg, &l.interest_account, &lc, interest, x.date, &x.account, &text)?);
        d.lines.push(line(cfg, &x.account, &lc, -interest, x.date, &x.account, &text)?);
    }
    if !commitment.is_zero() {
        let acc = l.charges_account.clone().unwrap_or_else(|| l.interest_account.clone());
        account(cfg, &acc)?;
        d.lines.push(line(cfg, &acc, &lc, commitment, x.date, &x.account, "Commitment charge on the unused limit")?);
        d.lines.push(line(cfg, &x.account, &lc, -commitment, x.date, &x.account, "Commitment charge on the unused limit")?);
    }
    d.treasury.push(TrRecord { id: x.account.clone(), event: TrEvent::OdCharged { from: x.from, to: x.to } });
    if d.lines.is_empty() {
        d.event = true;
    }
    Ok(d)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitRow {
    pub account: String,
    pub bank: String,
    pub limit: Decimal,
    pub drawing_power: Decimal,
    /// Debit balance used (company currency).
    pub utilised: Decimal,
    pub available: Decimal,
    /// Use above the drawing power.
    pub excess: Decimal,
    pub expired: bool,
}

/// Utilisation of every working-capital limit at the end of a day (TRY-011).
pub fn limit_utilisation(cfg: &Config, st: &State, date: Date) -> Vec<LimitRow> {
    cfg.treasury
        .limits
        .iter()
        .map(|(a, l)| {
            let dp = l.drawing_power.unwrap_or(l.limit).min(l.limit);
            let used = (-day_balance(st, a, date)).max(Decimal::ZERO);
            LimitRow {
                account: a.clone(),
                bank: l.bank.clone(),
                limit: l.limit,
                drawing_power: dp,
                utilised: used,
                available: (dp - used).max(Decimal::ZERO),
                excess: (used - dp).max(Decimal::ZERO),
                expired: l.valid_to.is_some_and(|v| v < date),
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionRow {
    pub account: String,
    pub grouping: String,
    pub currency: String,
    /// Ledger balance at the end of the day (account currency).
    pub balance: Decimal,
    /// Open items on the account's clearing accounts (expected bank movements).
    pub expected: Decimal,
    pub projected: Decimal,
}

/// Cash position by bank account at the end of a day (TRY-001 to TRY-003). Deposits under lien
/// are not cash and are not shown here (see the contingent register).
pub fn cash_position(cfg: &Config, st: &State, date: Date) -> Vec<PositionRow> {
    let mut out = Vec::new();
    for (a, b) in &cfg.treasury.bank_accounts {
        let cur = b.currency.clone().unwrap_or_else(|| cfg.local_currency.clone());
        let by_doc = cur != cfg.local_currency;
        let pick = |v: &(Decimal, Decimal, Decimal)| if by_doc { v.0 } else { v.1 };
        let balance: Decimal = st
            .daily
            .iter()
            .filter(|((acc, c), _)| acc == a && (!by_doc || *c == cur))
            .flat_map(|(_, days)| days.range(..=date).map(|(_, v)| pick(v)))
            .sum();
        let mut expected = Decimal::ZERO;
        for ca in &b.clearing_accounts {
            for it in st.open_by_account.get(&(ca.clone(), cur.clone())).into_iter().flatten() {
                let Ok((d, l)) = crate::terms::item_line(st, it) else { continue };
                // An open credit on the clearing account (cheque issued) becomes a credit on the
                // bank, an open debit (cheque deposited) a debit: same sign.
                if d.date <= date {
                    expected += if by_doc { l.doc } else { l.local };
                }
            }
        }
        out.push(PositionRow { account: a.clone(), grouping: b.grouping.clone(), currency: cur, balance, expected, projected: balance + expected });
    }
    out
}

/// A planned flow for the forecast: a memo record (TRY-006) or an order / milestone the
/// caller derives from sales (TRY-005). Inflows positive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memo {
    pub level: String,
    pub date: Date,
    pub currency: String,
    pub amount: Decimal,
    /// Not used after this date (memo records expire automatically).
    #[serde(default)]
    pub expiry: Option<Date>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForecastInput {
    pub from: Date,
    pub to: Date,
    /// Days per column (7 = weeks, 30 ~ months).
    pub bucket_days: u32,
    #[serde(default)]
    pub memos: Vec<Memo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForecastRow {
    pub level: String,
    pub currency: String,
    pub buckets: Vec<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forecast {
    /// Column start dates.
    pub columns: Vec<Date>,
    pub rows: Vec<ForecastRow>,
    /// Per column: the sum of all rows translated to company currency at the start date's rate.
    pub total_local: Vec<Decimal>,
}

/// Liquidity forecast (TRY-004 to TRY-008): opening bank balances, customer and vendor open
/// items by net due date, open purchase- and sales-order values at their expected payment dates
/// (`orders::order_flows`), treasury schedules (loan
/// instalments, deposit maturities, forward settlements, acceptances), and memo records.
/// Overdue amounts fall into the first column.
pub fn liquidity_forecast(cfg: &Config, st: &State, x: &ForecastInput) -> R<Forecast> {
    if x.bucket_days == 0 || x.to < x.from {
        return Err(invalid("forecast period or column width invalid".into()));
    }
    let width = i64::from(x.bucket_days);
    let n = usize::try_from(x.from.days_until(x.to) / width + 1).map_err(|_| Rejection::Overflow)?;
    let columns: Vec<Date> = (0..n).map(|k| x.from.add_days(i64::try_from(k).unwrap_or(0) * width)).collect();
    let mut rows: BTreeMap<(String, String), Vec<Decimal>> = BTreeMap::new();
    let mut add = |level: &str, cur: &str, date: Date, amount: Decimal| {
        if date > x.to || amount.is_zero() {
            return;
        }
        let k = usize::try_from((x.from.days_until(date).max(0)) / width).unwrap_or(0).min(n - 1);
        let v = rows.entry((level.to_string(), cur.to_string())).or_insert_with(|| vec![Decimal::ZERO; n]);
        if let Some(b) = v.get_mut(k) {
            *b += amount;
        }
    };
    // Opening bank balances (end of the day before).
    for p in cash_position(cfg, st, x.from.add_days(-1)) {
        add("Bank balances", &p.currency, x.from, p.balance);
    }
    // Open customer and vendor items by net due date.
    for it in &st.open {
        let Ok((d, l)) = crate::terms::item_line(st, it) else { continue };
        if d.date >= x.from {
            continue;
        }
        let kind = cfg.accounts.get(&l.account).map(|a| a.kind);
        let level = match kind {
            Some(AccountKind::Customer) => "Customers",
            Some(AccountKind::Vendor) => "Vendors",
            _ => continue,
        };
        if l.noted.is_some() {
            continue;
        }
        let due = crate::terms::item_due(cfg, st, it).map(|x| x.net).unwrap_or(d.date);
        add(level, d.line_currency(l), due, l.doc);
    }
    // Open purchase and sales orders at their expected payment dates (TRY-005).
    for f in super::orders::order_flows(cfg, st)? {
        add(&f.level, &f.currency, f.date.max(x.from), f.amount);
    }
    // Treasury schedules.
    for i in st.treasury.instruments.values() {
        if i.closed.is_some() {
            continue;
        }
        if let Some(l) = &i.loan {
            let s = if l.contract.direction == loan::Direction::Borrow { -Decimal::ONE } else { Decimal::ONE };
            for r in l.remaining().iter().filter(|r| !r.capitalised && r.date >= x.from) {
                add("Loans", &l.contract.currency, r.date, s * (r.interest + r.principal));
            }
        }
        if let Some(dep) = &i.deposit {
            if let Some(m) = dep.contract.maturity {
                let interest = deposit::interest_to(&dep.contract, dep.contract.rate, m)?;
                add("Deposits", &dep.contract.currency, m, dep.contract.principal + interest);
            }
        }
        if let Some(f) = &i.forward {
            let open = f.open_amount();
            if f.deal.kind == fx::DealKind::Forward && !open.is_zero() {
                let local = mul(open, f.deal.rate)?;
                let (fs, ls) = match f.deal.side {
                    fx::Side::Sell => (-open, local),
                    fx::Side::Buy => (open, -local),
                };
                add("Forwards", &f.deal.currency, f.deal.maturity, fs);
                add("Forwards", &cfg.local_currency, f.deal.maturity, ls);
            }
        }
        if let Some(lc) = &i.lc {
            if !lc.accepted.is_zero() {
                // Acceptances fall due usance days after the last acceptance.
                let last =
                    i.events
                        .iter()
                        .rev()
                        .find_map(|(_, e)| if let TrEvent::LcUtilised { date, acceptance: true, .. } = e { Some(*date) } else { None });
                let due = last.unwrap_or(x.from).add_days(i64::from(lc.open.usance_days));
                add("Letters of credit", &lc.open.currency, due, -lc.accepted);
            }
        }
    }
    for m in &x.memos {
        if m.expiry.is_some_and(|e| e < x.from) {
            continue;
        }
        add(&m.level, &m.currency, m.date, m.amount);
    }
    let mut total_local = vec![Decimal::ZERO; n];
    let mut out = Vec::new();
    for ((level, cur), buckets) in rows {
        for (t, b) in total_local.iter_mut().zip(&buckets) {
            *t += translate(cfg, *b, &cur, &cfg.local_currency, x.from)?;
        }
        out.push(ForecastRow { level, currency: cur, buckets });
    }
    Ok(Forecast { columns, rows: out, total_local })
}

/// Proposal of a cash concentration: the transfers and the warnings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Concentration {
    pub requests: Vec<Request>,
    /// Sub-accounts whose balance after the concentration is below their minimum balance.
    pub warnings: Vec<String>,
}

/// Cash concentration (TRY-009): journals bringing every sub-account whose balance is at least
/// its minimum transfer amount, or negative, to its target (planned) balance; the head account
/// takes the difference. Transfers within the tolerance or below the minimum advice amount are
/// dropped. A balance left below the minimum balance is only a warning. Company-currency
/// accounts only.
pub fn concentration(cfg: &Config, st: &State, date: Date) -> R<Vec<Request>> {
    Ok(concentration_proposal(cfg, st, date)?.requests)
}

/// Cash concentration with its warnings (see `concentration`).
pub fn concentration_proposal(cfg: &Config, st: &State, date: Date) -> R<Concentration> {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for (a, b) in &cfg.treasury.bank_accounts {
        let Some(parent) = &b.parent else { continue };
        if b.currency.as_ref().is_some_and(|c| *c != cfg.local_currency) {
            continue;
        }
        account(cfg, parent)?;
        let bal = day_balance(st, a, date);
        let target = b.target.unwrap_or(Decimal::ZERO);
        let eligible = bal < Decimal::ZERO || bal >= b.min_transfer.unwrap_or(Decimal::ZERO);
        let mut mv = if eligible { math::sub(bal, target)? } else { Decimal::ZERO };
        if mv.abs() <= b.tolerance.unwrap_or(Decimal::ZERO) || mv.abs() < b.min_advice.unwrap_or(Decimal::ZERO) {
            mv = Decimal::ZERO;
        }
        let end = math::sub(bal, mv)?;
        if let Some(min) = b.minimum.filter(|m| end < *m) {
            warnings.push(format!("{a}: balance {end} after the concentration is below the minimum {min}"));
        }
        if mv.is_zero() {
            continue;
        }
        let jl = |acc: &str, amount: Decimal| JournalLine {
            account: acc.to_string(),
            partner: None,
            amount,
            assignment: Some(format!("CONC-{date}")),
            text: Some(format!("Cash concentration {a} -> {parent}")),
            ..Default::default()
        };
        out.push(Request::Journal(Journal {
            doc_type: cfg.treasury.doc_type.clone(),
            date,
            currency: cfg.local_currency.clone(),
            text: format!("Cash concentration {a} -> {parent}"),
            lines: vec![jl(parent, mv), jl(a, -mv)],
            import: false,
            reference: None,
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        }));
    }
    Ok(Concentration { requests: out, warnings })
}
