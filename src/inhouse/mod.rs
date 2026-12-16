//! In-house cash (the in-house cash spec): a company of the group acts as the group's
//! in-house bank. Every other member company holds a current account with it, in one or more
//! currencies. The in-house bank pays and collects on behalf of the members through its own
//! external bank accounts; payments between members run through their current accounts; the
//! balances earn credit interest or pay debit interest; statements list every movement and
//! reconcile the bank's books with the member's.
//!
//! Built on the group layer (`crate::group`): a current account is the company-pair clearing
//! relationship between the member and the bank company (`GroupConfig.clearing`, both
//! directions; receivable and payable may be one and the same account). Every posting is an
//! inter-company transaction of the group, so both sides are posted together or not at all,
//! the lines carry the trading partner and the group audit and reconciliation cover them.
//!
//! The module keeps no state of its own: balances, interest runs and statements are read from
//! the documents of the two companies. Off unless used: a group that defines no
//! `InHouseBank` is unchanged.

use crate::engine::{decimals, round_to};
use crate::group::{CompanyLines, CrossCompany, CrossPayment, Group, GroupKind, GroupRejection, Head, OwnerItems};
use crate::model::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, GroupRejection>;
type Docs = Vec<(String, Document)>;

/// Prefix of the reference of interest postings: `INT <account id> <to yyyy-mm-dd>`.
pub const INTEREST_REF: &str = "INT";

/// The group's in-house bank and its current accounts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InHouseBank {
    /// Company that runs the in-house bank.
    pub bank_company: String,
    /// The bank company's external bank account that pays and receives for the members.
    pub bank_account: String,
    /// Document type of the transactions; default the group's.
    #[serde(default)]
    pub doc_type: Option<String>,
    pub accounts: Vec<CurrentAccount>,
}

/// Current account of a member company at the in-house bank, in one currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentAccount {
    pub id: String,
    pub member: String,
    pub currency: String,
    /// Interest rates by validity date (percent a year).
    #[serde(default)]
    pub rates: Vec<RateStep>,
    /// Days of the interest year: 365 (default) or 360; interest counts actual days.
    #[serde(default = "basis_365")]
    pub day_basis: u32,
    /// Interest accounts; none = no interest on this account.
    #[serde(default)]
    pub interest: Option<InterestAccounts>,
}

fn basis_365() -> u32 {
    365
}

/// Interest rates valid from a date until the next step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateStep {
    pub from: Date,
    /// Paid by the bank on a balance in favour of the member.
    pub credit: Decimal,
    /// Charged by the bank on a balance the member owes.
    pub debit: Decimal,
}

/// Interest accounts on both sides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestAccounts {
    /// Bank company: interest paid on members' deposits.
    pub bank_expense: String,
    /// Bank company: interest earned on members' overdrafts.
    pub bank_income: String,
    /// Member: interest earned on its deposit.
    pub member_income: String,
    /// Member: interest paid on its overdraft.
    pub member_expense: String,
}

/// Payment or collection by the in-house bank on behalf of a member: the member clears its
/// vendor or customer items against its current account, the bank company pays or receives
/// through its external bank account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnBehalf {
    pub date: Date,
    pub currency: String,
    pub member: String,
    /// The member's items (vendor or customer reconciliation account and partner).
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    pub items: Vec<ItemRef>,
    /// Amount that moved through the bank (positive).
    pub amount: Decimal,
    #[serde(default)]
    pub mode: ClearingMode,
    /// Document type of the member's clearing.
    pub doc_type: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
}

/// A member moves money between its own external bank account and its current account
/// (concentration of cash at the in-house bank, or a withdrawal).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub date: Date,
    /// Current account id.
    pub account: String,
    /// The member's external bank account.
    pub member_bank: String,
    /// Positive: deposit into the current account; negative: withdrawal from it.
    pub amount: Decimal,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
}

/// Items of one member settled through its current account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberItems {
    pub member: String,
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    pub items: Vec<ItemRef>,
    #[serde(default)]
    pub mode: ClearingMode,
    pub doc_type: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Payment between two members through the in-house bank: the payer clears its payable
/// against its current account, the payee clears its receivable against its current account,
/// the bank moves the amount from one current account to the other. No external bank moves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalPayment {
    pub date: Date,
    pub currency: String,
    pub payer: MemberItems,
    pub payee: MemberItems,
    pub amount: Decimal,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
}

/// Interest run of one current account for the days `from` to `to` (both included), posted on
/// `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestRun {
    pub account: String,
    pub from: Date,
    pub to: Date,
    pub date: Date,
}

/// Interest of a period: in favour of the member (credit) and owed by it (debit), in the
/// account currency, with the day sums of the balances they were calculated on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterestCalc {
    pub credit: Decimal,
    pub debit: Decimal,
    /// Sum over the days of the balance in favour of the member (credit days).
    pub credit_numbers: Decimal,
    /// Sum over the days of the balance owed by the member (debit days, positive).
    pub debit_numbers: Decimal,
}

/// One movement of a current account (member's view: positive = in favour of the member).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementRow {
    pub date: Date,
    /// Document of the bank company.
    pub document: String,
    /// Group transaction of the document.
    pub transaction: Option<String>,
    pub text: String,
    pub amount: Decimal,
    pub balance: Decimal,
    /// An interest posting of this account.
    pub interest: bool,
}

/// Statement of a current account for a period (member's view; positive = in favour of the
/// member), with the member's own books at the end for the balance confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub account: String,
    pub member: String,
    pub currency: String,
    pub from: Date,
    pub to: Date,
    pub opening: Decimal,
    pub rows: Vec<StatementRow>,
    pub closing: Decimal,
    /// Net interest of the period (credit positive).
    pub interest: Decimal,
    /// Balance of the current account in the member's books at `to`.
    pub member_books: Decimal,
    /// `member_books - closing`; zero when both sides agree.
    pub difference: Decimal,
}

/// A movement of a current account in one company's books.
struct Move {
    date: Date,
    document: String,
    transaction: Option<String>,
    text: String,
    reference: Option<String>,
    amount: Decimal,
}

fn iso(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.y, d.m, d.d)
}

/// Reference of an interest posting.
pub fn interest_reference(account: &str, to: Date) -> String {
    format!("{INTEREST_REF} {account} {}", iso(to))
}

fn invalid(what: &'static str) -> GroupRejection {
    GroupRejection::Invalid(what)
}

fn part(company: &str, rejection: Rejection) -> GroupRejection {
    GroupRejection::Part { company: company.to_string(), rejection }
}

impl InHouseBank {
    /// The current account with this id.
    pub fn account(&self, id: &str) -> R<&CurrentAccount> {
        self.accounts.iter().find(|a| a.id == id).ok_or(invalid("unknown current account"))
    }

    /// The current account of a member in a currency.
    pub fn account_for(&self, member: &str, currency: &str) -> R<&CurrentAccount> {
        self.accounts
            .iter()
            .find(|a| a.member == member && a.currency == currency)
            .ok_or(invalid("no current account of the member in this currency"))
    }

    fn doc_type(&self, g: &Group) -> R<String> {
        let t = self.doc_type.clone().unwrap_or_else(|| g.config.doc_type.clone());
        if t.is_empty() {
            return Err(invalid("no document type for in-house bank postings"));
        }
        Ok(t)
    }

    /// The settings fit the group: the bank company and every member are companies of the
    /// group, no member is the bank, account ids are unique, one account per member and
    /// currency, each currency is known to the bank company, the pair accounts between the
    /// member and the bank exist in both directions and are G/L accounts, the day basis is
    /// 365 or 360 and rates are not negative.
    pub fn validate(&self, g: &Group) -> R<()> {
        let bank = g.kernel(&self.bank_company).ok_or_else(|| GroupRejection::UnknownCompany(self.bank_company.clone()))?;
        if self.bank_account.is_empty() {
            return Err(invalid("no external bank account of the in-house bank"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for a in &self.accounts {
            if a.id.is_empty() || a.id.contains(' ') || !seen.insert(a.id.clone()) {
                return Err(invalid("current account ids must be unique and without spaces"));
            }
            if self.accounts.iter().filter(|b| b.member == a.member && b.currency == a.currency).count() > 1 {
                return Err(invalid("one current account per member and currency"));
            }
            if a.member == self.bank_company {
                return Err(GroupRejection::SameCompany(a.member.clone()));
            }
            let member = g.kernel(&a.member).ok_or_else(|| GroupRejection::UnknownCompany(a.member.clone()))?;
            decimals(&bank.config, &a.currency).map_err(|e| part(&self.bank_company, e))?;
            decimals(&member.config, &a.currency).map_err(|e| part(&a.member, e))?;
            for (company, partner, cfg) in [(&a.member, &self.bank_company, &member.config), (&self.bank_company, &a.member, &bank.config)] {
                let p = g
                    .config
                    .pair(company, partner)
                    .ok_or_else(|| GroupRejection::NoPairAccounts { company: company.clone(), partner: partner.clone() })?;
                for acc in [&p.receivable, &p.payable] {
                    if cfg.accounts.get(acc).map(|x| x.kind) != Some(AccountKind::Gl) {
                        return Err(GroupRejection::PairAccountNotGl(acc.clone()));
                    }
                }
            }
            if a.day_basis != 365 && a.day_basis != 360 {
                return Err(invalid("day basis must be 365 or 360"));
            }
            if a.rates.iter().any(|r| r.credit < Decimal::ZERO || r.debit < Decimal::ZERO) {
                return Err(invalid("interest rates cannot be negative"));
            }
        }
        Ok(())
    }

    /// Pay or collect on behalf of a member (INH-002): an inter-company payment of the group
    /// with the in-house bank as the paying company.
    pub fn on_behalf(&self, g: &mut Group, r: &OnBehalf) -> R<Docs> {
        self.validate(g)?;
        self.account_for(&r.member, &r.currency)?;
        let p = CrossPayment {
            date: r.date,
            currency: r.currency.clone(),
            paying_company: self.bank_company.clone(),
            bank_account: self.bank_account.clone(),
            doc_type: Some(self.doc_type(g)?),
            text: r.text.clone(),
            reference: r.reference.clone(),
            owners: vec![OwnerItems {
                company: r.member.clone(),
                account: r.account.clone(),
                partner: r.partner.clone(),
                items: r.items.clone(),
                amount: r.amount,
                mode: r.mode,
                doc_type: r.doc_type.clone(),
                reason: r.reason.clone(),
            }],
        };
        g.cross_payment(&p)
    }

    /// Deposit into or withdraw from a current account through the member's external bank
    /// account (INH-001).
    pub fn transfer(&self, g: &mut Group, r: &Transfer) -> R<Docs> {
        self.validate(g)?;
        let a = self.account(&r.account)?;
        if r.amount.is_zero() {
            return Err(invalid("nothing to transfer"));
        }
        let jl = |account: &str, amount: Decimal| JournalLine { account: account.to_string(), amount, ..Default::default() };
        let c = CrossCompany {
            date: r.date,
            currency: a.currency.clone(),
            text: r.text.clone(),
            reference: r.reference.clone(),
            doc_type: Some(self.doc_type(g)?),
            parts: vec![
                CompanyLines { company: self.bank_company.clone(), lines: vec![jl(&self.bank_account, r.amount)] },
                CompanyLines { company: a.member.clone(), lines: vec![jl(&r.member_bank, -r.amount)] },
            ],
        };
        g.cross_company(&c)
    }

    /// Pair account of `company` toward `partner` for a debit or a credit.
    fn side(g: &Group, company: &str, partner: &str, debit: bool) -> R<String> {
        let p = g
            .config
            .pair(company, partner)
            .ok_or_else(|| GroupRejection::NoPairAccounts { company: company.to_string(), partner: partner.to_string() })?;
        Ok(if debit { p.receivable.clone() } else { p.payable.clone() })
    }

    /// Payment between two members through their current accounts (INH-003).
    pub fn internal_payment(&self, g: &mut Group, r: &InternalPayment) -> R<Docs> {
        self.validate(g)?;
        if r.payer.member == r.payee.member {
            return Err(GroupRejection::SameCompany(r.payer.member.clone()));
        }
        self.account_for(&r.payer.member, &r.currency)?;
        self.account_for(&r.payee.member, &r.currency)?;
        if r.amount <= Decimal::ZERO {
            return Err(invalid("the amount of an internal payment must be positive"));
        }
        let doc_type = self.doc_type(g)?;
        let bank = self.bank_company.clone();
        g.run(Head::new(GroupKind::Payment), |tx| {
            let gr = tx.group();
            // The payer's current account is credited (its deposit goes down), the payee's
            // debited.
            for (m, debit) in [(&r.payer, false), (&r.payee, true)] {
                let ca = Self::side(gr, &m.member, &bank, debit)?;
                let req = Request::Clearing(Clearing {
                    date: r.date,
                    doc_type: m.doc_type.clone(),
                    currency: r.currency.clone(),
                    account: m.account.clone(),
                    partner: m.partner.clone(),
                    items: m.items.clone(),
                    bank: Some((ca, r.amount)),
                    mode: m.mode,
                    user_group: None,
                    reason: m.reason.clone(),
                    text: r.text.clone(),
                    reference: r.reference.clone(),
                    assignment: None,
                    discount_override: Vec::new(),
                    payment_run: false,
                });
                tx.post(&m.member, &req)?;
            }
            let tp = |c: &str| Some(gr.config.trading_partner(c));
            let lines = vec![
                JournalLine {
                    account: Self::side(gr, &bank, &r.payer.member, true)?,
                    amount: r.amount,
                    trading_partner: tp(&r.payer.member),
                    ..Default::default()
                },
                JournalLine {
                    account: Self::side(gr, &bank, &r.payee.member, false)?,
                    amount: -r.amount,
                    trading_partner: tp(&r.payee.member),
                    ..Default::default()
                },
            ];
            let j = Request::Journal(Journal {
                doc_type: doc_type.clone(),
                date: r.date,
                currency: r.currency.clone(),
                text: r.text.clone(),
                lines,
                import: false,
                reference: r.reference.clone(),
                special_period: None,
                translation_date: None,
                rate: None,
                number: None,
            });
            tx.post(&bank, &j)?;
            Ok(())
        })
    }

    /// Movements of a current account in the books of `company` toward `partner`, in the
    /// account currency (amount debit positive), in posting order.
    fn moves(g: &Group, company: &str, partner: &str, currency: &str) -> R<Vec<Move>> {
        let k = g.kernel(company).ok_or_else(|| GroupRejection::UnknownCompany(company.to_string()))?;
        let p = g
            .config
            .pair(company, partner)
            .ok_or_else(|| GroupRejection::NoPairAccounts { company: company.to_string(), partner: partner.to_string() })?;
        let tp = g.config.trading_partner(partner);
        let mut out = Vec::new();
        for n in &k.state.order {
            let Some(d) = k.state.documents.get(n) else { continue };
            let amount: Decimal = d
                .lines
                .iter()
                .filter(|l| (l.account == p.receivable || l.account == p.payable) && d.line_currency(l) == currency)
                .filter(|l| l.trading_partner.as_deref().is_none_or(|t| t == tp))
                .map(|l| l.doc)
                .sum();
            if amount.is_zero() {
                continue;
            }
            let txn = d.group.as_ref().map(|x| x.transaction.clone());
            out.push(Move {
                date: d.date,
                document: d.number.clone(),
                transaction: txn,
                text: d.text.clone(),
                reference: d.reference.clone(),
                amount,
            });
        }
        Ok(out)
    }

    /// Balance of a current account at the end of `at` in the bank's books (member's view:
    /// positive = in favour of the member).
    pub fn balance(&self, g: &Group, id: &str, at: Date) -> R<Decimal> {
        let a = self.account(id)?;
        Ok(-Self::moves(g, &self.bank_company, &a.member, &a.currency)?.iter().filter(|m| m.date <= at).map(|m| m.amount).sum::<Decimal>())
    }

    /// Interest of a current account for the days `from` to `to` (INH-004): each day's closing
    /// balance in the bank's books times the rate of that day; credit interest on balances in
    /// favour of the member, debit interest on balances it owes; actual days over the day
    /// basis; rounded once to the currency's decimals.
    pub fn calculate(&self, g: &Group, id: &str, from: Date, to: Date) -> R<InterestCalc> {
        let a = self.account(id)?;
        if !from.valid() || !to.valid() || to < from {
            return Err(invalid("interest period"));
        }
        if from.days_until(to) > 3660 {
            return Err(invalid("interest period longer than ten years"));
        }
        let bank = g.kernel(&self.bank_company).ok_or_else(|| GroupRejection::UnknownCompany(self.bank_company.clone()))?;
        let dp = decimals(&bank.config, &a.currency).map_err(|e| part(&self.bank_company, e))?;
        let moves = Self::moves(g, &self.bank_company, &a.member, &a.currency)?;
        let overflow = || invalid("interest out of range");
        let mut balance: Decimal = -moves.iter().filter(|m| m.date < from).map(|m| m.amount).sum::<Decimal>();
        let mut c = InterestCalc::default();
        let (mut credit_sum, mut debit_sum) = (Decimal::ZERO, Decimal::ZERO);
        let mut day = from;
        while day <= to {
            for m in moves.iter().filter(|m| m.date == day) {
                balance = balance.checked_sub(m.amount).ok_or_else(overflow)?;
            }
            let rate = a.rates.iter().filter(|r| r.from <= day).max_by_key(|r| r.from);
            if balance > Decimal::ZERO {
                c.credit_numbers = c.credit_numbers.checked_add(balance).ok_or_else(overflow)?;
                let pct = rate.map_or(Decimal::ZERO, |r| r.credit);
                credit_sum = credit_sum.checked_add(balance.checked_mul(pct).ok_or_else(overflow)?).ok_or_else(overflow)?;
            } else if balance < Decimal::ZERO {
                c.debit_numbers = c.debit_numbers.checked_sub(balance).ok_or_else(overflow)?;
                let pct = rate.map_or(Decimal::ZERO, |r| r.debit);
                debit_sum = debit_sum.checked_sub(balance.checked_mul(pct).ok_or_else(overflow)?).ok_or_else(overflow)?;
            }
            day = day.add_days(1);
        }
        let base = Decimal::from(a.day_basis) * Decimal::ONE_HUNDRED;
        c.credit = round_to(credit_sum.checked_div(base).ok_or_else(overflow)?, dp);
        c.debit = round_to(debit_sum.checked_div(base).ok_or_else(overflow)?, dp);
        Ok(c)
    }

    /// Last day interest was posted to for an account (interest postings not reversed).
    pub fn interest_to(&self, g: &Group, id: &str) -> R<Option<Date>> {
        let a = self.account(id)?;
        let k = g.kernel(&self.bank_company).ok_or_else(|| GroupRejection::UnknownCompany(self.bank_company.clone()))?;
        let prefix = format!("{INTEREST_REF} {} ", a.id);
        let mut last: Option<String> = None;
        for d in k.state.documents.values() {
            if d.reverses.is_some() || k.state.reversed.contains(&d.number) {
                continue;
            }
            if let Some(to) = d.reference.as_deref().and_then(|r| r.strip_prefix(&prefix)) {
                if last.as_deref().is_none_or(|l| to > l) {
                    last = Some(to.to_string());
                }
            }
        }
        Ok(last.and_then(|s| {
            let mut p = s.split('-').map(str::parse::<u32>);
            match (p.next(), p.next(), p.next()) {
                (Some(Ok(y)), Some(Ok(m)), Some(Ok(d))) => i32::try_from(y).ok().map(|y| Date::new(y, m, d)),
                _ => None,
            }
        }))
    }

    /// Post the interest of a period on both sides (INH-004): credit interest Dr interest
    /// expense of the bank / Cr interest income of the member, debit interest Dr interest
    /// expense of the member / Cr interest income of the bank, each against the current
    /// account. A period that overlaps one already posted is refused.
    pub fn post_interest(&self, g: &mut Group, r: &InterestRun) -> R<Docs> {
        self.validate(g)?;
        let a = self.account(&r.account)?.clone();
        let acc = a.interest.clone().ok_or(invalid("no interest accounts for this current account"))?;
        if let Some(last) = self.interest_to(g, &a.id)? {
            if r.from <= last {
                return Err(invalid("interest already posted for part of the period"));
            }
        }
        let c = self.calculate(g, &a.id, r.from, r.to)?;
        if c.credit.is_zero() && c.debit.is_zero() {
            return Err(invalid("no interest for the period"));
        }
        let jl = |account: &str, amount: Decimal| JournalLine { account: account.to_string(), amount, ..Default::default() };
        let (mut bank, mut member) = (Vec::new(), Vec::new());
        if !c.credit.is_zero() {
            bank.push(jl(&acc.bank_expense, c.credit));
            member.push(jl(&acc.member_income, -c.credit));
        }
        if !c.debit.is_zero() {
            bank.push(jl(&acc.bank_income, -c.debit));
            member.push(jl(&acc.member_expense, c.debit));
        }
        let x = CrossCompany {
            date: r.date,
            currency: a.currency.clone(),
            text: format!("Interest on current account {} {} to {}", a.id, iso(r.from), iso(r.to)),
            reference: Some(interest_reference(&a.id, r.to)),
            doc_type: Some(self.doc_type(g)?),
            parts: vec![CompanyLines { company: self.bank_company.clone(), lines: bank }, CompanyLines { company: a.member.clone(), lines: member }],
        };
        g.cross_company(&x)
    }

    /// Statement of a current account for the days `from` to `to` (INH-005): opening balance,
    /// every movement in the bank's books, closing balance, interest of the period, and the
    /// member's own balance at `to` with the difference (balance confirmation). A year-end
    /// statement is the statement of the fiscal year.
    pub fn statement(&self, g: &Group, id: &str, from: Date, to: Date) -> R<Statement> {
        let a = self.account(id)?;
        if to < from {
            return Err(invalid("statement period"));
        }
        let moves = Self::moves(g, &self.bank_company, &a.member, &a.currency)?;
        let opening: Decimal = -moves.iter().filter(|m| m.date < from).map(|m| m.amount).sum::<Decimal>();
        let prefix = format!("{INTEREST_REF} {} ", a.id);
        let mut balance = opening;
        let mut rows = Vec::new();
        let mut interest = Decimal::ZERO;
        let mut period: Vec<Move> = moves.into_iter().filter(|m| m.date >= from && m.date <= to).collect();
        period.sort_by_key(|m| m.date);
        for Move { date, document, transaction, text, reference, amount } in period {
            let member_view = -amount;
            balance += member_view;
            let is_interest = reference.as_deref().is_some_and(|r| r.starts_with(&prefix));
            if is_interest {
                interest += member_view;
            }
            rows.push(StatementRow { date, document, transaction, text, amount: member_view, balance, interest: is_interest });
        }
        let member_books: Decimal =
            Self::moves(g, &a.member, &self.bank_company, &a.currency)?.iter().filter(|m| m.date <= to).map(|m| m.amount).sum();
        Ok(Statement {
            account: a.id.clone(),
            member: a.member.clone(),
            currency: a.currency.clone(),
            from,
            to,
            opening,
            rows,
            closing: balance,
            interest,
            member_books,
            difference: member_books - balance,
        })
    }
}
