//! Validation and substitution rules, held as data in the configuration.
//!
//! A company adds its own checks ("validations") and automatic field fills ("substitutions")
//! without changing engine code. The rules are plain data (JSON), evaluated by a small,
//! deterministic interpreter: no user code runs inside the engine.
//!
//! Order for one posting (see docs/rules/validation-substitution.md):
//!   1. header substitutions, 2. header validations,
//!   3. for each line: line substitutions, then line validations,
//!   4. document validations (may look across all lines).
//!
//! A validation step: if `when` is true and `check` is false, the step raises its message.
//! Errors refuse the posting (all errors are reported together); warnings and information
//! messages are returned with the posting.

use crate::model::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

// ---------------------------------------------------------------- configuration

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    #[serde(default)]
    pub substitutions: Vec<Substitution>,
    #[serde(default)]
    pub validations: Vec<Validation>,
    /// Named value sets for `InSet`: single values or inclusive ranges written "low..high".
    #[serde(default)]
    pub sets: std::collections::BTreeMap<String, Vec<String>>,
    /// Named lookup tables for `Source::Lookup` (key -> value), e.g. account -> cost center.
    #[serde(default)]
    pub tables: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

/// Where a rule runs. A header rule may read header fields only; a line rule reads header
/// and the current line; a document rule reads the header and, through `AnyLine` /
/// `EveryLine`, all lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Point {
    Header,
    Line,
    Document,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validation {
    pub name: String,
    pub point: Point,
    #[serde(default = "yes")]
    pub active: bool,
    /// Active for normal postings but not for imports (data migration, bulk loads), which
    /// carry their own controls.
    #[serde(default)]
    pub skip_on_import: bool,
    pub steps: Vec<ValidationStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationStep {
    /// Prerequisite. The check applies only when this is true.
    #[serde(default = "always")]
    pub when: Cond,
    /// Must hold, otherwise the message is raised.
    pub check: Cond,
    #[serde(default)]
    pub severity: Severity,
    /// Text with `{field}` placeholders, e.g. "Account {line.account} needs a cost center".
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Substitution {
    pub name: String,
    pub point: Point,
    #[serde(default = "yes")]
    pub active: bool,
    /// Active for normal postings but not for imports (data migration, bulk loads), which
    /// carry their own controls.
    #[serde(default)]
    pub skip_on_import: bool,
    pub steps: Vec<SubstitutionStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstitutionStep {
    #[serde(default = "always")]
    pub when: Cond,
    pub set: Vec<Assign>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assign {
    pub target: Target,
    pub value: Source,
}

/// Fields a substitution may fill. Amounts, quantities, dates, currencies, partners and
/// automatic lines are never substitutable: they decide balances and subledgers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// Header text.
    Text,
    /// Cost center of a line on a general-ledger account.
    LineCostCenter,
    /// Account of an entered journal line; old and new must both be general-ledger
    /// accounts that may be posted to manually.
    LineAccount,
    /// Assignment (sort field) of a line (GL-184).
    LineAssignment,
    /// Text of a line (GL-184).
    LineText,
    /// Profit centre of a line (GL-184, ledger dimensions).
    LineProfitCenter,
    /// Segment of a line (GL-184, ledger dimensions).
    LineSegment,
    /// Functional area of a line (GL-189).
    LineFunctionalArea,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Const(String),
    Field(Field),
    /// Value from a named table, keyed by a field. No entry: `default`, or no change.
    Lookup {
        table: String,
        key: Field,
        default: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    Info,
    Warning,
    #[default]
    Error,
}

fn yes() -> bool {
    true
}
fn always() -> Cond {
    Cond::True
}

// ---------------------------------------------------------------- conditions

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    DocType,
    Currency,
    Text,
    FiscalYear,
    Period,
    /// "YYYY-materials-DD"; compares correctly as text.
    Date,
    /// Journal, GoodsReceipt, GoodsIssue, VendorInvoice, Reversal.
    Transaction,
    /// "X" when the posting reverses another document, else empty. Lets a rule exempt
    /// reversals on purpose.
    Reversal,
    /// "X" when the posting is an import (migration, bulk load), else empty.
    Import,
    LineAccount,
    /// Gl, Vendor, Customer.
    LineAccountKind,
    /// Entered, Stock, GrIr, ...
    LineRole,
    LinePartner,
    LineMaterial,
    LinePlant,
    LinePo,
    LineCostCenter,
    LineQuantity,
    /// Signed, debit positive.
    LineDoc,
    LineLocal,
    LineGroup,
    /// "Debit" or "Credit" (by local amount, then document amount).
    LineSide,
    LineProfitCenter,
    LineSegment,
    LineFunctionalArea,
}

impl Field {
    fn is_line(self) -> bool {
        !matches!(
            self,
            Field::DocType
                | Field::Currency
                | Field::Text
                | Field::FiscalYear
                | Field::Period
                | Field::Date
                | Field::Transaction
                | Field::Reversal
                | Field::Import
        )
    }
    fn is_number(self) -> bool {
        matches!(self, Field::FiscalYear | Field::Period | Field::LineQuantity | Field::LineDoc | Field::LineLocal | Field::LineGroup)
    }
    fn key(self) -> &'static str {
        match self {
            Field::DocType => "doc_type",
            Field::Currency => "currency",
            Field::Text => "text",
            Field::FiscalYear => "fiscal_year",
            Field::Period => "period",
            Field::Date => "date",
            Field::Transaction => "transaction",
            Field::Reversal => "reversal",
            Field::Import => "import",
            Field::LineAccount => "line.account",
            Field::LineAccountKind => "line.account_kind",
            Field::LineRole => "line.role",
            Field::LinePartner => "line.partner",
            Field::LineMaterial => "line.material",
            Field::LinePlant => "line.plant",
            Field::LinePo => "line.po",
            Field::LineCostCenter => "line.cost_center",
            Field::LineQuantity => "line.quantity",
            Field::LineDoc => "line.doc",
            Field::LineLocal => "line.local",
            Field::LineGroup => "line.group",
            Field::LineSide => "line.side",
            Field::LineProfitCenter => "line.profit_center",
            Field::LineSegment => "line.segment",
            Field::LineFunctionalArea => "line.functional_area",
        }
    }
    const ALL: [Field; 25] = [
        Field::Reversal,
        Field::Import,
        Field::DocType,
        Field::Currency,
        Field::Text,
        Field::FiscalYear,
        Field::Period,
        Field::Date,
        Field::Transaction,
        Field::LineAccount,
        Field::LineAccountKind,
        Field::LineRole,
        Field::LinePartner,
        Field::LineMaterial,
        Field::LinePlant,
        Field::LinePo,
        Field::LineCostCenter,
        Field::LineQuantity,
        Field::LineDoc,
        Field::LineLocal,
        Field::LineGroup,
        Field::LineSide,
        Field::LineProfitCenter,
        Field::LineSegment,
        Field::LineFunctionalArea,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cond {
    True,
    Not(Box<Cond>),
    All(Vec<Cond>),
    Any(Vec<Cond>),
    /// Compare a field with a constant. Number fields compare as numbers, others as text.
    /// An empty field compares as "" (text) and never matches a number comparison.
    Cmp {
        field: Field,
        op: Op,
        value: String,
    },
    /// Field equals one of the values.
    In {
        field: Field,
        values: Vec<String>,
    },
    /// Inclusive range, e.g. accounts 510900..664883.
    Between {
        field: Field,
        low: String,
        high: String,
    },
    /// Pattern: `*` any run of characters, `+` exactly one character.
    Like {
        field: Field,
        pattern: String,
    },
    /// Field is filled.
    Filled(Field),
    /// Field value is in a named set from `Rules::sets`.
    InSet {
        field: Field,
        set: String,
    },
    /// Document rules only: some line satisfies the condition.
    AnyLine(Box<Cond>),
    /// Document rules only: every line satisfies the condition.
    EveryLine(Box<Cond>),
}

// ---------------------------------------------------------------- results

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub rule: String,
    pub step: usize,
    /// Line number (1-based) for line rules.
    pub line: Option<u32>,
    pub severity: Severity,
    pub text: String,
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {}/{}", self.severity, self.rule, self.step)?;
        if let Some(l) = self.line {
            write!(f, " line {l}")?;
        }
        write!(f, ": {}", self.text)
    }
}

/// The parts of a posting the rules see and may change.
pub struct Subject<'a> {
    pub transaction: &'static str,
    pub doc_type: &'a str,
    pub currency: &'a str,
    pub fiscal_year: i32,
    pub period: u32,
    pub date: Date,
    pub reversal: bool,
    pub import: bool,
    pub text: &'a mut String,
    pub lines: &'a mut [Line],
}

// ---------------------------------------------------------------- configuration check

/// Problems in the rule configuration: a line field in a header rule, line quantifiers
/// outside document rules, numbers that do not parse, targets at the wrong point.
/// The engine refuses to post while the rules have problems (it fails closed).
pub fn problems(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    for v in &cfg.rules.validations {
        for (i, s) in v.steps.iter().enumerate() {
            let at = format!("validation {} step {}", v.name, i + 1);
            check_cond(&s.when, v.point, false, &at, &mut out);
            check_cond(&s.check, v.point, false, &at, &mut out);
            for f in Field::ALL {
                if f.is_line() && v.point != Point::Line && s.message.contains(&format!("{{{}}}", f.key())) {
                    out.push(format!("{at}: message uses {} outside a line rule", f.key()));
                }
            }
        }
    }
    for sub in &cfg.rules.substitutions {
        if sub.point == Point::Document {
            out.push(format!("substitution {}: only Header or Line", sub.name));
        }
        for (i, s) in sub.steps.iter().enumerate() {
            let at = format!("substitution {} step {}", sub.name, i + 1);
            check_cond(&s.when, sub.point, false, &at, &mut out);
            for a in &s.set {
                let line_target = matches!(
                    a.target,
                    Target::LineCostCenter
                        | Target::LineAccount
                        | Target::LineAssignment
                        | Target::LineText
                        | Target::LineProfitCenter
                        | Target::LineSegment
                        | Target::LineFunctionalArea
                );
                if line_target != (sub.point == Point::Line) {
                    out.push(format!("{at}: {:?} cannot be set at {:?}", a.target, sub.point));
                }
                match &a.value {
                    Source::Field(f) | Source::Lookup { key: f, .. } if f.is_line() && sub.point != Point::Line => {
                        out.push(format!("{at}: {} read outside a line rule", f.key()));
                    }
                    Source::Const(c) if a.target == Target::LineAccount => match cfg.accounts.get(c) {
                        Some(acc) if acc.kind == AccountKind::Gl && !acc.automatic_only => {}
                        _ => out.push(format!("{at}: {c} is not a manual general-ledger account")),
                    },
                    _ => {}
                }
                if let Source::Lookup { table, .. } = &a.value {
                    if !cfg.rules.tables.contains_key(table) {
                        out.push(format!("{at}: table {table} not found"));
                    }
                }
            }
        }
    }
    // Sets used anywhere must exist.
    let mut used = Vec::new();
    for v in &cfg.rules.validations {
        for st in &v.steps {
            sets_in(&st.when, &mut used);
            sets_in(&st.check, &mut used);
        }
    }
    for sub in &cfg.rules.substitutions {
        for st in &sub.steps {
            sets_in(&st.when, &mut used);
        }
    }
    for name in used {
        if !cfg.rules.sets.contains_key(&name) {
            out.push(format!("set {name} not found"));
        }
    }
    out
}

fn sets_in(c: &Cond, out: &mut Vec<String>) {
    match c {
        Cond::InSet { set, .. } => out.push(set.clone()),
        Cond::Not(x) | Cond::AnyLine(x) | Cond::EveryLine(x) => sets_in(x, out),
        Cond::All(xs) | Cond::Any(xs) => xs.iter().for_each(|x| sets_in(x, out)),
        _ => {}
    }
}

fn check_cond(c: &Cond, point: Point, in_quantifier: bool, at: &str, out: &mut Vec<String>) {
    let field = |f: Field, out: &mut Vec<String>| {
        if f.is_line() && point != Point::Line && !in_quantifier {
            out.push(format!("{at}: {} used outside a line rule", f.key()));
        }
    };
    let number = |f: Field, v: &str, out: &mut Vec<String>| {
        if f.is_number() && Decimal::from_str(v).is_err() {
            out.push(format!("{at}: {v:?} is not a number for {}", f.key()));
        }
    };
    match c {
        Cond::True => {}
        Cond::Not(x) => check_cond(x, point, in_quantifier, at, out),
        Cond::All(xs) | Cond::Any(xs) => {
            for x in xs {
                check_cond(x, point, in_quantifier, at, out);
            }
        }
        Cond::Cmp { field: f, value, .. } => {
            field(*f, out);
            number(*f, value, out);
        }
        Cond::In { field: f, values } => {
            field(*f, out);
            for v in values {
                number(*f, v, out);
            }
        }
        Cond::Between { field: f, low, high } => {
            field(*f, out);
            number(*f, low, out);
            number(*f, high, out);
        }
        Cond::Like { field: f, .. } | Cond::Filled(f) => field(*f, out),
        Cond::InSet { field: f, .. } => field(*f, out),
        Cond::AnyLine(x) | Cond::EveryLine(x) => {
            if point != Point::Document {
                out.push(format!("{at}: AnyLine/EveryLine only in document rules"));
            }
            check_cond(x, point, true, at, out);
        }
    }
}

// ---------------------------------------------------------------- evaluation

enum Value {
    Text(String),
    Num(Decimal),
    Empty,
}

struct Ctx<'a> {
    cfg: &'a Config,
    transaction: &'static str,
    doc_type: &'a str,
    currency: &'a str,
    fiscal_year: i32,
    period: u32,
    date: Date,
    reversal: bool,
    import: bool,
    text: &'a str,
    lines: &'a [Line],
    line: Option<&'a Line>,
}

impl Ctx<'_> {
    fn get(&self, f: Field) -> Result<Value, Rejection> {
        let opt = |o: &Option<String>| o.clone().map_or(Value::Empty, Value::Text);
        let flag = |b: bool| if b { Value::Text("X".to_string()) } else { Value::Empty };
        if f.is_line() && self.line.is_none() {
            return Err(Rejection::RuleError(format!("{} read outside a line", f.key())));
        }
        let l = self.line;
        Ok(match (f, l) {
            (Field::DocType, _) => Value::Text(self.doc_type.to_string()),
            (Field::Currency, _) => Value::Text(self.currency.to_string()),
            (Field::Text, _) => Value::Text(self.text.to_string()),
            (Field::FiscalYear, _) => Value::Num(Decimal::from(self.fiscal_year)),
            (Field::Period, _) => Value::Num(Decimal::from(self.period)),
            (Field::Date, _) => Value::Text(self.date.to_string()),
            (Field::Transaction, _) => Value::Text(self.transaction.to_string()),
            (Field::Reversal, _) => flag(self.reversal),
            (Field::Import, _) => flag(self.import),
            (Field::LineAccount, Some(l)) => Value::Text(l.account.clone()),
            (Field::LineAccountKind, Some(l)) => match self.cfg.accounts.get(&l.account) {
                Some(a) => Value::Text(format!("{:?}", a.kind)),
                None => Value::Empty,
            },
            (Field::LineRole, Some(l)) => Value::Text(format!("{:?}", l.role)),
            (Field::LinePartner, Some(l)) => opt(&l.partner),
            (Field::LineMaterial, Some(l)) => opt(&l.material),
            (Field::LinePlant, Some(l)) => opt(&l.plant),
            (Field::LinePo, Some(l)) => opt(&l.po),
            (Field::LineCostCenter, Some(l)) => opt(&l.cost_center),
            (Field::LineProfitCenter, Some(l)) => opt(&l.profit_center),
            (Field::LineSegment, Some(l)) => opt(&l.segment),
            (Field::LineFunctionalArea, Some(l)) => opt(&l.functional_area),
            (Field::LineQuantity, Some(l)) => l.quantity.map_or(Value::Empty, Value::Num),
            (Field::LineDoc, Some(l)) => Value::Num(l.doc),
            (Field::LineLocal, Some(l)) => Value::Num(l.local),
            (Field::LineGroup, Some(l)) => Value::Num(l.group),
            (Field::LineSide, Some(l)) => {
                let debit = if l.local.is_zero() { l.doc > Decimal::ZERO } else { l.local > Decimal::ZERO };
                Value::Text(if debit { "Debit" } else { "Credit" }.to_string())
            }
            (_, None) => Value::Empty,
        })
    }

    fn text_of(&self, f: Field) -> Result<String, Rejection> {
        Ok(match self.get(f)? {
            Value::Text(t) => t,
            Value::Num(n) => n.normalize().to_string(),
            Value::Empty => String::new(),
        })
    }

    fn compare(&self, f: Field, value: &str) -> Result<Option<Ordering>, Rejection> {
        Ok(match self.get(f)? {
            Value::Num(n) => {
                let v = Decimal::from_str(value).map_err(|_| Rejection::RuleError(format!("{value:?} is not a number")))?;
                Some(n.cmp(&v))
            }
            Value::Text(t) => Some(key_cmp(&t, value)),
            Value::Empty if f.is_number() => None,
            Value::Empty => Some("".cmp(value)),
        })
    }

    fn eval(&self, c: &Cond) -> Result<bool, Rejection> {
        Ok(match c {
            Cond::True => true,
            Cond::Not(x) => !self.eval(x)?,
            Cond::All(xs) => {
                for x in xs {
                    if !self.eval(x)? {
                        return Ok(false);
                    }
                }
                true
            }
            Cond::Any(xs) => {
                for x in xs {
                    if self.eval(x)? {
                        return Ok(true);
                    }
                }
                false
            }
            Cond::Cmp { field, op, value } => match self.compare(*field, value)? {
                None => false,
                Some(o) => match op {
                    Op::Eq => o == Ordering::Equal,
                    Op::Ne => o != Ordering::Equal,
                    Op::Lt => o == Ordering::Less,
                    Op::Le => o != Ordering::Greater,
                    Op::Gt => o == Ordering::Greater,
                    Op::Ge => o != Ordering::Less,
                },
            },
            Cond::In { field, values } => {
                for v in values {
                    if self.compare(*field, v)? == Some(Ordering::Equal) {
                        return Ok(true);
                    }
                }
                false
            }
            Cond::Between { field, low, high } => {
                matches!(self.compare(*field, low)?, Some(Ordering::Greater | Ordering::Equal))
                    && matches!(self.compare(*field, high)?, Some(Ordering::Less | Ordering::Equal))
            }
            Cond::Like { field, pattern } => {
                let t: Vec<char> = self.text_of(*field)?.chars().collect();
                let p: Vec<char> = pattern.chars().collect();
                like(&t, &p)
            }
            Cond::InSet { field, set } => {
                let values = self.cfg.rules.sets.get(set).ok_or_else(|| Rejection::RuleError(format!("set {set} not found")))?;
                for v in values {
                    let hit = match v.split_once("..") {
                        Some((low, high)) => {
                            matches!(self.compare(*field, low)?, Some(Ordering::Greater | Ordering::Equal))
                                && matches!(self.compare(*field, high)?, Some(Ordering::Less | Ordering::Equal))
                        }
                        None => self.compare(*field, v)? == Some(Ordering::Equal),
                    };
                    if hit {
                        return Ok(true);
                    }
                }
                false
            }
            Cond::Filled(f) => match self.get(*f)? {
                Value::Empty => false,
                Value::Text(t) => !t.is_empty(),
                Value::Num(_) => true,
            },
            Cond::AnyLine(x) => {
                for l in self.lines {
                    if self.with_line(l).eval(x)? {
                        return Ok(true);
                    }
                }
                false
            }
            Cond::EveryLine(x) => {
                for l in self.lines {
                    if !self.with_line(l).eval(x)? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    fn with_line<'b>(&'b self, l: &'b Line) -> Ctx<'b> {
        Ctx {
            cfg: self.cfg,
            transaction: self.transaction,
            doc_type: self.doc_type,
            currency: self.currency,
            fiscal_year: self.fiscal_year,
            period: self.period,
            date: self.date,
            reversal: self.reversal,
            import: self.import,
            text: self.text,
            lines: self.lines,
            line: Some(l),
        }
    }

    /// The value a substitution assigns; `None` = leave the field unchanged.
    fn source(&self, src: &Source) -> Result<Option<String>, Rejection> {
        Ok(match src {
            Source::Const(v) => Some(v.clone()),
            Source::Field(f) => Some(self.text_of(*f)?),
            Source::Lookup { table, key, default } => {
                let t = self.cfg.rules.tables.get(table).ok_or_else(|| Rejection::RuleError(format!("table {table} not found")))?;
                t.get(&self.text_of(*key)?).cloned().or_else(|| default.clone())
            }
        })
    }

    fn fill(&self, template: &str) -> Result<String, Rejection> {
        let mut s = template.to_string();
        for f in Field::ALL {
            let key = format!("{{{}}}", f.key());
            if s.contains(&key) {
                s = s.replace(&key, &self.text_of(f)?);
            }
        }
        Ok(s)
    }
}

/// `*` = any run of characters, `+` = exactly one character. Iterative, no recursion.
/// Order of two keys (accounts, partners, cost centres, ...): keys of digits only compare by
/// their numeric value, so that `4500` lies below `510900` whatever the key length; equal
/// values written differently (leading zeros) still differ, by their text. Any other key
/// compares as text.
pub fn key_cmp(a: &str, b: &str) -> Ordering {
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit());
    if digits(a) && digits(b) {
        let (x, y) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
        x.len().cmp(&y.len()).then_with(|| x.cmp(y)).then_with(|| a.cmp(b))
    } else {
        a.cmp(b)
    }
}

fn like(t: &[char], p: &[char]) -> bool {
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(c) if *c == '+' || Some(c) == t.get(ti) => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    while p.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == p.len()
}

/// Run all active rules on a posting. Returns warnings and information messages, or a
/// `Validation` rejection carrying every error message.
pub fn run(cfg: &Config, s: Subject<'_>) -> Result<Vec<Message>, Rejection> {
    let field_status = !cfg.field_status_groups.is_empty() || !cfg.role_field_status.is_empty() || !cfg.gl.key_field_status.is_empty();
    if cfg.rules.substitutions.is_empty() && cfg.rules.validations.is_empty() && !field_status {
        return Ok(Vec::new());
    }
    if let Some(p) = problems(cfg).into_iter().next() {
        return Err(Rejection::RuleError(p));
    }
    // A reversal must mirror its original exactly, so substitutions never run on it.
    // Validations do run: a reversal posts real values again, and the company may have
    // blocked an account or cost object since. A rule can exempt reversals on purpose with
    // the `Reversal` field.
    let reversal = s.reversal;
    let import = s.import;
    let on = |active: bool, skip_on_import: bool| active && !(skip_on_import && import);
    let mut msgs = Vec::new();
    let Subject { transaction, doc_type, currency, fiscal_year, period, date, text, lines, .. } = s;
    macro_rules! context {
        ($text:expr, $lines:expr, $line:expr) => {
            Ctx { cfg, transaction, doc_type, currency, fiscal_year, period, date, reversal, import, text: $text, lines: $lines, line: $line }
        };
    }

    // 1. Header substitution.
    for sub in cfg.rules.substitutions.iter().filter(|x| !reversal && on(x.active, x.skip_on_import) && x.point == Point::Header) {
        for step in &sub.steps {
            let snapshot = lines.to_vec();
            let c = context!(text.as_str(), &snapshot, None);
            if c.eval(&step.when)? {
                let mut new_text = None;
                for a in &step.set {
                    if let (Some(v), Target::Text) = (c.source(&a.value)?, a.target) {
                        new_text = Some(v);
                    }
                }
                if let Some(t) = new_text {
                    *text = t;
                }
            }
        }
    }
    // 2. Header validation.
    {
        let snapshot = lines.to_vec();
        let c = context!(text.as_str(), &snapshot, None);
        for v in cfg.rules.validations.iter().filter(|x| on(x.active, x.skip_on_import) && x.point == Point::Header) {
            validate(&c, v, None, &mut msgs)?;
        }
    }
    // 3. Each line: substitution, then validation. Header is read-only here.
    for i in 0..lines.len() {
        for sub in cfg.rules.substitutions.iter().filter(|x| !reversal && on(x.active, x.skip_on_import) && x.point == Point::Line) {
            for step in &sub.steps {
                let snapshot = lines.to_vec();
                let Some(cur) = snapshot.get(i) else { continue };
                // Lines with no amount in any currency are left alone.
                if cur.doc.is_zero() && cur.local.is_zero() && cur.group.is_zero() {
                    continue;
                }
                let c = context!(text.as_str(), &snapshot, Some(cur));
                if !c.eval(&step.when)? {
                    continue;
                }
                let mut updated = cur.clone();
                for a in &step.set {
                    if let Some(v) = c.source(&a.value)? {
                        assign(cfg, &mut updated, a.target, v, &sub.name)?;
                    }
                }
                if let Some(slot) = lines.get_mut(i) {
                    *slot = updated;
                }
            }
        }
        // Field status after substitution, before validation: required fields must be filled,
        // hidden fields are cleared (also values a substitution derived). A reversal is only
        // checked, never changed, so it still mirrors the original.
        if field_status {
            if let Some(l) = lines.get_mut(i) {
                apply_field_status(cfg, l, !reversal)?;
            }
        }
        let snapshot = lines.to_vec();
        if let Some(cur) = snapshot.get(i) {
            let c = context!(text.as_str(), &snapshot, Some(cur));
            for v in cfg.rules.validations.iter().filter(|x| on(x.active, x.skip_on_import) && x.point == Point::Line) {
                validate(&c, v, Some(cur.no), &mut msgs)?;
            }
        }
    }
    // 4. Whole document.
    {
        let snapshot = lines.to_vec();
        let c = context!(text.as_str(), &snapshot, None);
        for v in cfg.rules.validations.iter().filter(|x| on(x.active, x.skip_on_import) && x.point == Point::Document) {
            validate(&c, v, None, &mut msgs)?;
        }
    }

    let errors: Vec<Message> = msgs.iter().filter(|m| m.severity == Severity::Error).cloned().collect();
    if errors.is_empty() {
        Ok(msgs)
    } else {
        Err(Rejection::Validation(errors))
    }
}

/// Combine the account's field status with the line role's: optional means "no opinion",
/// equal statuses stand, required against hidden is a configuration conflict.
pub fn combine(a: FieldStatus, b: FieldStatus) -> Option<FieldStatus> {
    use FieldStatus::*;
    match (a, b) {
        (Optional, x) | (x, Optional) => Some(x),
        (x, y) if x == y => Some(x),
        _ => None,
    }
}

fn apply_field_status(cfg: &Config, l: &mut Line, clear: bool) -> Result<(), Rejection> {
    let acc = cfg.accounts.get(&l.account).ok_or_else(|| Rejection::UnknownAccount(l.account.clone()))?;
    let group = match &acc.field_status_group {
        Some(g) => Some(cfg.field_status_groups.get(g).ok_or_else(|| Rejection::RuleError(format!("field rule set {g} not found")))?),
        None => None,
    };
    let role = cfg.role_field_status.get(&l.role);
    for f in [LineField::CostCenter, LineField::Assignment, LineField::Text] {
        let a = group.and_then(|g| g.get(&f)).copied().unwrap_or(FieldStatus::Optional);
        let b = role.and_then(|r| r.get(&f)).copied().unwrap_or(FieldStatus::Optional);
        let mut status = combine(a, b).ok_or(Rejection::FieldStatusConflict { line: l.no, field: f })?;
        // Posting-key side: by debit/credit, line category and account kind (GL-033).
        for k in crate::gl::controls::key_status(cfg, l, acc.kind) {
            let c = k.fields.get(&f).copied().unwrap_or(FieldStatus::Optional);
            status = combine(status, c).ok_or(Rejection::FieldStatusConflict { line: l.no, field: f })?;
        }
        let slot = match f {
            LineField::CostCenter => &mut l.cost_center,
            LineField::Assignment => &mut l.assignment,
            LineField::Text => &mut l.text,
            LineField::TaxCode => &mut l.tax_code,
            // Checked by the ledger dimensions after derivation and splitting (GL-034).
            LineField::ProfitCenter => &mut l.profit_center,
            LineField::Segment => &mut l.segment,
            LineField::FunctionalArea => &mut l.functional_area,
        };
        match status {
            FieldStatus::Hidden if clear => *slot = None,
            FieldStatus::Required if slot.as_deref().is_none_or(|v| v.trim().is_empty()) => {
                return Err(Rejection::FieldRequired { line: l.no, field: f });
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate(c: &Ctx<'_>, v: &Validation, line: Option<u32>, msgs: &mut Vec<Message>) -> Result<(), Rejection> {
    for (i, step) in v.steps.iter().enumerate() {
        if c.eval(&step.when)? && !c.eval(&step.check)? {
            msgs.push(Message { rule: v.name.clone(), step: i + 1, line, severity: step.severity, text: c.fill(&step.message)? });
        }
    }
    Ok(())
}

fn assign(cfg: &Config, l: &mut Line, target: Target, v: String, rule: &str) -> Result<(), Rejection> {
    let refuse = |why: String| Rejection::SubstitutionRefused { rule: rule.to_string(), reason: why };
    let gl = |a: &str| matches!(cfg.accounts.get(a), Some(x) if x.kind == AccountKind::Gl);
    match target {
        Target::Text => return Err(refuse("header text cannot be set by a line rule".into())),
        Target::LineCostCenter => {
            if !gl(&l.account) {
                return Err(refuse(format!("account {} is not a general-ledger account", l.account)));
            }
            l.cost_center = if v.is_empty() { None } else { Some(v) };
        }
        Target::LineAccount => {
            if l.role != LineRole::Entered {
                return Err(refuse(format!("line {} was generated by the system", l.no)));
            }
            if !gl(&l.account) {
                return Err(refuse(format!("account {} is not a general-ledger account", l.account)));
            }
            match cfg.accounts.get(&v) {
                Some(a) if a.kind == AccountKind::Gl && !a.automatic_only => l.account = v,
                _ => return Err(refuse(format!("{v} is not a manual general-ledger account"))),
            }
        }
        Target::LineAssignment => l.assignment = if v.is_empty() { None } else { Some(v) },
        Target::LineText => l.text = if v.is_empty() { None } else { Some(v) },
        Target::LineProfitCenter => l.profit_center = if v.is_empty() { None } else { Some(v) },
        Target::LineSegment => l.segment = if v.is_empty() { None } else { Some(v) },
        Target::LineFunctionalArea => l.functional_area = if v.is_empty() { None } else { Some(v) },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::like;
    fn m(t: &str, p: &str) -> bool {
        like(&t.chars().collect::<Vec<_>>(), &p.chars().collect::<Vec<_>>())
    }
    #[test]
    fn patterns() {
        assert!(m("400100", "4*"));
        assert!(m("400100", "40+1*"));
        assert!(!m("400100", "5*"));
        assert!(m("", "*"));
        assert!(!m("", "+"));
        assert!(m("abc", "a*c"));
        assert!(m("abbbc", "a*b*c"));
        assert!(!m("abc", "a*d"));
        assert!(m("PM01", "PM++"));
    }
}
