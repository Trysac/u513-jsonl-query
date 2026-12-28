//! The query language: parser and evaluator.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Number, Value};

/// Longest accepted query text, in bytes.
pub const MAX_QUERY_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_TERMS: usize = 256;
/// 2^53: every integer below it has an exact `f64`.
const EXACT_FLOAT_LIMIT: f64 = 9_007_199_254_740_992.0;

static NULL: Value = Value::Null;

/// Why a query text was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// The text is not a valid query.
    Syntax {
        /// Byte offset of the problem in the query text.
        offset: usize,
        /// Short description; never contains query text.
        message: &'static str,
    },
    /// The text is longer than [`MAX_QUERY_BYTES`].
    TooLong {
        /// The limit that was exceeded.
        max: usize,
    },
}

impl QueryError {
    /// Stable machine-readable code of the error.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Syntax { .. } => "query_syntax",
            Self::TooLong { .. } => "query_too_long",
        }
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { offset, message } => {
                write!(f, "syntax error at byte {offset}: {message}")
            }
            Self::TooLong { max } => write!(f, "query is longer than {max} bytes"),
        }
    }
}

impl std::error::Error for QueryError {}

/// A query that cannot be applied to a particular record, such as indexing a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalError {
    message: String,
}

impl EvalError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Short description of the failure; never contains record data.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EvalError {}

#[derive(Debug, Clone)]
struct Seg {
    kind: SegKind,
    opt: bool,
}

#[derive(Debug, Clone)]
enum SegKind {
    Field(String),
    Index(i64),
    Iter,
}

type Path = Vec<Seg>;

#[derive(Debug, Clone)]
enum Operand {
    Path(Path),
    Lit(Value),
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone)]
enum Cond {
    Or(Box<Cond>, Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Not(Box<Cond>),
    Cmp(Operand, Op, Operand),
    Truthy(Operand),
}

#[derive(Debug, Clone)]
enum Stage {
    Path(Path),
    Object(Vec<(String, Operand)>),
    Select(Cond),
}

#[derive(Debug, Clone)]
enum AggKind {
    Count,
    Sum(Path),
    Min(Path),
    Max(Path),
}

#[derive(Debug, Clone)]
enum Aggregate {
    Plain(AggKind),
    Group(Path, AggKind),
}

/// A compiled query: filter stages optionally ended by one aggregate.
#[derive(Debug, Clone)]
pub struct Query {
    stages: Vec<Stage>,
    aggregate: Option<Aggregate>,
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn mismatch(kind: &SegKind, v: &Value) -> String {
    match kind {
        SegKind::Field(_) => format!("cannot index {} with a field name", type_name(v)),
        SegKind::Index(_) => format!("cannot index {} with a number", type_name(v)),
        SegKind::Iter => format!("cannot iterate over {}", type_name(v)),
    }
}

fn pick(a: &[Value], i: i64) -> &Value {
    let len = i64::try_from(a.len()).unwrap_or(i64::MAX);
    let idx = if i < 0 { len.saturating_add(i) } else { i };
    usize::try_from(idx)
        .ok()
        .and_then(|k| a.get(k))
        .unwrap_or(&NULL)
}

/// Follows a path. Only `[]` recurses, so the depth is bounded by the nesting of the record and not
/// by the length of the path.
fn walk<'a>(segs: &[Seg], v: &'a Value, out: &mut Vec<&'a Value>) -> Result<(), EvalError> {
    let mut cur = v;
    for (i, seg) in segs.iter().enumerate() {
        cur = match (&seg.kind, cur) {
            (SegKind::Field(name), Value::Object(m)) => m.get(name).unwrap_or(&NULL),
            (SegKind::Field(_) | SegKind::Index(_), Value::Null) => &NULL,
            (SegKind::Index(n), Value::Array(a)) => pick(a, *n),
            (SegKind::Iter, Value::Array(a)) => {
                return a.iter().try_for_each(|x| walk(&segs[i + 1..], x, out));
            }
            (SegKind::Iter, Value::Object(m)) => {
                return m.values().try_for_each(|x| walk(&segs[i + 1..], x, out));
            }
            _ if seg.opt => return Ok(()),
            (kind, other) => return Err(EvalError::new(mismatch(kind, other))),
        };
    }
    out.push(cur);
    Ok(())
}

fn first_of<'a>(p: &[Seg], v: &'a Value) -> Result<&'a Value, EvalError> {
    let mut out = Vec::new();
    walk(p, v, &mut out)?;
    Ok(out.first().copied().unwrap_or(&NULL))
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(false) => 1,
        Value::Bool(true) => 2,
        Value::Number(_) => 3,
        Value::String(_) => 4,
        Value::Array(_) => 5,
        Value::Object(_) => 6,
    }
}

fn integer(n: &Number) -> Option<i128> {
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
}

/// Compares an integer with a float by their exact values.
fn cmp_int_float(int: i128, rounded: f64, float: f64) -> Ordering {
    // Rounding is monotonic, so only a tie between large numbers can hide a difference.
    match rounded.partial_cmp(&float) {
        Some(Ordering::Equal) if float.abs() >= EXACT_FLOAT_LIMIT => format!("{float:.0}")
            .parse()
            .map_or(Ordering::Equal, |exact: i128| int.cmp(&exact)),
        Some(ord) => ord,
        None => Ordering::Equal,
    }
}

fn cmp_numbers(ln: &Number, rn: &Number) -> Ordering {
    let (lf, rf) = (ln.as_f64().unwrap_or(0.0), rn.as_f64().unwrap_or(0.0));
    match (integer(ln), integer(rn)) {
        (Some(li), Some(ri)) => li.cmp(&ri),
        (Some(li), None) => cmp_int_float(li, lf, rf),
        (None, Some(ri)) => cmp_int_float(ri, rf, lf).reverse(),
        (None, None) => lf.partial_cmp(&rf).unwrap_or(Ordering::Equal),
    }
}

/// Total order: null < false < true < numbers < strings < arrays < objects.
pub(crate) fn cmp_values(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Number(ln), Value::Number(rn)) => cmp_numbers(ln, rn),
        (Value::String(ls), Value::String(rs)) => ls.cmp(rs),
        (Value::Array(la), Value::Array(ra)) => {
            for (lv, rv) in la.iter().zip(ra) {
                let ord = cmp_values(lv, rv);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            la.len().cmp(&ra.len())
        }
        (Value::Object(lm), Value::Object(rm)) => {
            for ((lk, lv), (rk, rv)) in lm.iter().zip(rm.iter()) {
                let ord = lk.cmp(rk).then_with(|| cmp_values(lv, rv));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            lm.len().cmp(&rm.len())
        }
        _ => rank(left).cmp(&rank(right)),
    }
}

impl Operand {
    fn first<'a>(&'a self, v: &'a Value) -> Result<&'a Value, EvalError> {
        match self {
            Self::Lit(l) => Ok(l),
            Self::Path(p) => first_of(p, v),
        }
    }
}

impl Op {
    fn holds(self, o: Ordering) -> bool {
        match self {
            Self::Eq => o == Ordering::Equal,
            Self::Ne => o != Ordering::Equal,
            Self::Lt => o == Ordering::Less,
            Self::Le => o != Ordering::Greater,
            Self::Gt => o == Ordering::Greater,
            Self::Ge => o != Ordering::Less,
        }
    }
}

impl Cond {
    fn eval(&self, v: &Value) -> Result<bool, EvalError> {
        match self {
            Self::Or(a, b) => Ok(a.eval(v)? || b.eval(v)?),
            Self::And(a, b) => Ok(a.eval(v)? && b.eval(v)?),
            Self::Not(a) => Ok(!a.eval(v)?),
            Self::Cmp(l, op, r) => Ok(op.holds(cmp_values(l.first(v)?, r.first(v)?))),
            Self::Truthy(o) => Ok(!matches!(o.first(v)?, Value::Null | Value::Bool(false))),
        }
    }
}

impl Stage {
    fn apply(&self, v: &Value, out: &mut Vec<Value>) -> Result<(), EvalError> {
        match self {
            Self::Path(p) => {
                let mut found = Vec::new();
                walk(p, v, &mut found)?;
                out.extend(found.into_iter().cloned());
            }
            Self::Object(entries) => {
                let mut m = Map::new();
                for (k, o) in entries {
                    m.insert(k.clone(), o.first(v)?.clone());
                }
                out.push(Value::Object(m));
            }
            Self::Select(c) => {
                if c.eval(v)? {
                    out.push(v.clone());
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn of(n: &Number) -> Self {
        n.as_i64()
            .map_or_else(|| Self::Float(n.as_f64().unwrap_or(0.0)), Self::Int)
    }

    fn as_float(self) -> f64 {
        match self {
            Self::Int(i) => Number::from(i).as_f64().unwrap_or(0.0),
            Self::Float(f) => f,
        }
    }

    fn plus(self, o: Self) -> Self {
        let exact = match (self, o) {
            (Self::Int(a), Self::Int(b)) => a.checked_add(b),
            _ => None,
        };
        if let Some(s) = exact {
            return Self::Int(s);
        }
        Self::Float(self.as_float() + o.as_float())
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Acc {
    Count(u64),
    Sum(Num),
    Min(Option<Value>),
    Max(Option<Value>),
}

impl Acc {
    fn add(&mut self, found: &[&Value]) {
        for x in found {
            match self {
                Self::Count(n) => *n = n.saturating_add(1),
                Self::Sum(s) => {
                    if let Value::Number(n) = x {
                        *s = s.plus(Num::of(n));
                    }
                }
                Self::Min(cur) => {
                    if cur
                        .as_ref()
                        .is_none_or(|c| cmp_values(x, c) == Ordering::Less)
                    {
                        *cur = Some((*x).clone());
                    }
                }
                Self::Max(cur) => {
                    if cur
                        .as_ref()
                        .is_none_or(|c| cmp_values(x, c) == Ordering::Greater)
                    {
                        *cur = Some((*x).clone());
                    }
                }
            }
        }
    }

    fn merge(&mut self, other: Self) {
        match (self, other) {
            (Self::Count(a), Self::Count(b)) => *a = a.saturating_add(b),
            (Self::Sum(a), Self::Sum(b)) => *a = a.plus(b),
            (Self::Min(a), Self::Min(Some(b)))
                if a.as_ref()
                    .is_none_or(|x| cmp_values(&b, x) == Ordering::Less) =>
            {
                *a = Some(b);
            }
            (Self::Max(a), Self::Max(Some(b)))
                if a.as_ref()
                    .is_none_or(|x| cmp_values(&b, x) == Ordering::Greater) =>
            {
                *a = Some(b);
            }
            _ => {}
        }
    }

    fn into_value(self) -> Value {
        match self {
            Self::Count(n) => Value::from(n),
            Self::Sum(Num::Int(i)) => Value::from(i),
            Self::Sum(Num::Float(f)) => Number::from_f64(f).map_or(Value::Null, Value::Number),
            Self::Min(o) | Self::Max(o) => o.unwrap_or(Value::Null),
        }
    }
}

impl AggKind {
    fn init(&self) -> Acc {
        match self {
            Self::Count => Acc::Count(0),
            Self::Sum(_) => Acc::Sum(Num::Int(0)),
            Self::Min(_) => Acc::Min(None),
            Self::Max(_) => Acc::Max(None),
        }
    }

    /// Collects the values this aggregate reads from one result. Nothing is counted yet.
    fn collect<'a>(&self, v: &'a Value, found: &mut Vec<&'a Value>) -> Result<(), EvalError> {
        match self {
            Self::Count => {
                found.push(v);
                Ok(())
            }
            Self::Sum(p) | Self::Min(p) | Self::Max(p) => walk(p, v, found),
        }
    }
}

/// Why feeding an aggregate failed.
#[derive(Debug)]
pub(crate) enum AggError {
    Eval(EvalError),
    Groups,
}

/// Group key ordered like the query language, so keys that are `==` share a group.
#[derive(Debug)]
pub(crate) struct GroupKey(Value);

impl Ord for GroupKey {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_values(&self.0, &other.0)
    }
}

impl PartialOrd for GroupKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for GroupKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for GroupKey {}

/// Partial aggregate state of a chunk or of the whole stream.
#[derive(Debug)]
pub(crate) enum AggState {
    Plain(Acc),
    Groups(BTreeMap<GroupKey, Acc>),
}

impl AggState {
    pub(crate) fn merge(&mut self, other: Self, max_groups: usize) -> Result<(), AggError> {
        match (self, other) {
            (Self::Plain(a), Self::Plain(b)) => a.merge(b),
            (Self::Groups(a), Self::Groups(b)) => {
                for (key, acc) in b {
                    if let Some(e) = a.get_mut(&key) {
                        e.merge(acc);
                        continue;
                    }
                    if a.len() >= max_groups {
                        return Err(AggError::Groups);
                    }
                    a.insert(key, acc);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Vec<Value> {
        match self {
            Self::Plain(acc) => vec![acc.into_value()],
            Self::Groups(map) => map
                .into_iter()
                .map(|(k, a)| {
                    let mut m = Map::new();
                    m.insert("key".to_string(), k.0);
                    m.insert("value".to_string(), a.into_value());
                    Value::Object(m)
                })
                .collect(),
        }
    }
}

impl Query {
    /// Compiles a query.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Syntax`] with the byte offset of the problem, or
    /// [`QueryError::TooLong`] when the text exceeds [`MAX_QUERY_BYTES`].
    pub fn parse(text: &str) -> Result<Self, QueryError> {
        if text.len() > MAX_QUERY_BYTES {
            return Err(QueryError::TooLong {
                max: MAX_QUERY_BYTES,
            });
        }
        let mut p = Parser {
            text,
            src: text.as_bytes(),
            pos: 0,
            depth: 0,
            terms: 0,
        };
        p.query()
    }

    /// True when the query ends with an aggregate (`count`, `sum`, `min`, `max`, `group_by`).
    #[must_use]
    pub fn is_aggregate(&self) -> bool {
        self.aggregate.is_some()
    }

    /// Applies the filter stages to one record and returns the results in order.
    /// A trailing aggregate is not applied here.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] when a path does not fit the record, such as indexing a number.
    pub fn evaluate(&self, value: &Value) -> Result<Vec<Value>, EvalError> {
        let Some((first, rest)) = self.stages.split_first() else {
            return Ok(vec![value.clone()]);
        };
        let mut cur = Vec::new();
        first.apply(value, &mut cur)?;
        for stage in rest {
            let mut next = Vec::new();
            for v in &cur {
                stage.apply(v, &mut next)?;
            }
            cur = next;
        }
        Ok(cur)
    }

    pub(crate) fn evaluate_owned(&self, value: Value) -> Result<Vec<Value>, EvalError> {
        if self.stages.is_empty() {
            Ok(vec![value])
        } else {
            self.evaluate(&value)
        }
    }

    pub(crate) fn new_state(&self) -> Option<AggState> {
        match self.aggregate.as_ref()? {
            Aggregate::Plain(kind) => Some(AggState::Plain(kind.init())),
            Aggregate::Group(..) => Some(AggState::Groups(BTreeMap::new())),
        }
    }

    /// Feeds all results of one record. A record that fails leaves the state unchanged, so a skipped
    /// record never counts in part.
    pub(crate) fn feed(
        &self,
        state: &mut AggState,
        results: &[Value],
        max_groups: usize,
    ) -> Result<(), AggError> {
        match (self.aggregate.as_ref(), state) {
            (Some(Aggregate::Plain(kind)), AggState::Plain(acc)) => {
                let mut found = Vec::new();
                for v in results {
                    kind.collect(v, &mut found).map_err(AggError::Eval)?;
                }
                acc.add(&found);
            }
            (Some(Aggregate::Group(key, kind)), AggState::Groups(map)) => {
                let mut rows = Vec::with_capacity(results.len());
                for v in results {
                    let k = first_of(key, v).map_err(AggError::Eval)?;
                    let mut found = Vec::new();
                    kind.collect(v, &mut found).map_err(AggError::Eval)?;
                    rows.push((k, found));
                }
                for (k, found) in rows {
                    let id = GroupKey(k.clone());
                    if !map.contains_key(&id) && map.len() >= max_groups {
                        return Err(AggError::Groups);
                    }
                    map.entry(id).or_insert_with(|| kind.init()).add(&found);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

type PResult<T> = Result<T, QueryError>;

fn ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

struct Parser<'a> {
    text: &'a str,
    src: &'a [u8],
    pos: usize,
    depth: usize,
    terms: usize,
}

impl<'a> Parser<'a> {
    fn err<T>(&self, message: &'static str) -> PResult<T> {
        Err(QueryError::Syntax {
            offset: self.pos,
            message,
        })
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, b: u8, message: &'static str) -> PResult<()> {
        if self.eat(b) {
            Ok(())
        } else {
            self.err(message)
        }
    }

    fn word(&mut self) -> &'a str {
        let text = self.text;
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'_') {
            self.pos += 1;
        }
        &text[start..self.pos]
    }

    fn keyword(&mut self, kw: &str) -> bool {
        self.ws();
        let start = self.pos;
        if self.word() == kw {
            true
        } else {
            self.pos = start;
            false
        }
    }

    fn bump(&mut self) -> PResult<()> {
        self.terms += 1;
        if self.terms > MAX_TERMS {
            return self.err("expression too large");
        }
        Ok(())
    }

    fn query(&mut self) -> PResult<Query> {
        let mut stages = Vec::new();
        let mut aggregate = None;
        loop {
            self.ws();
            let start = self.pos;
            self.bump()?;
            match self.peek() {
                Some(b'.') => stages.push(Stage::Path(self.path()?)),
                Some(b'{') => stages.push(self.object()?),
                Some(c) if ident_start(c) => {
                    let w = self.word();
                    if w == "select" {
                        self.expect(b'(', "expected '('")?;
                        let c = self.cond()?;
                        self.ws();
                        self.expect(b')', "expected ')'")?;
                        stages.push(Stage::Select(c));
                    } else if w == "group_by" {
                        self.expect(b'(', "expected '('")?;
                        self.ws();
                        let key = self.path_required()?;
                        self.ws();
                        self.expect(b';', "expected ';'")?;
                        self.ws();
                        let inner = self.word();
                        let Some(kind) = self.agg_kind(inner)? else {
                            return self.err("expected an aggregate");
                        };
                        self.ws();
                        self.expect(b')', "expected ')'")?;
                        aggregate = Some(Aggregate::Group(key, kind));
                    } else if let Some(kind) = self.agg_kind(w)? {
                        aggregate = Some(Aggregate::Plain(kind));
                    } else {
                        self.pos = start;
                        return self.err("unknown function");
                    }
                }
                _ => return self.err("expected a query stage"),
            }
            self.ws();
            if self.eat(b'|') {
                if aggregate.is_some() {
                    self.pos -= 1;
                    return self.err("an aggregate must be the last stage");
                }
                continue;
            }
            break;
        }
        if self.pos < self.src.len() {
            return self.err("unexpected character");
        }
        Ok(Query { stages, aggregate })
    }

    fn agg_kind(&mut self, w: &str) -> PResult<Option<AggKind>> {
        if w == "count" {
            return Ok(Some(AggKind::Count));
        }
        if !matches!(w, "sum" | "min" | "max") {
            return Ok(None);
        }
        self.expect(b'(', "expected '('")?;
        self.ws();
        let p = self.path_required()?;
        self.ws();
        self.expect(b')', "expected ')'")?;
        Ok(Some(match w {
            "sum" => AggKind::Sum(p),
            "min" => AggKind::Min(p),
            _ => AggKind::Max(p),
        }))
    }

    fn path_required(&mut self) -> PResult<Path> {
        if self.peek() == Some(b'.') {
            self.path()
        } else {
            self.err("expected a path")
        }
    }

    fn path(&mut self) -> PResult<Path> {
        self.pos += 1;
        let mut segs = Vec::new();
        let mut first = true;
        loop {
            let kind = match self.peek() {
                Some(c) if first && ident_start(c) => SegKind::Field(self.word().to_string()),
                Some(b'[') => self.bracket()?,
                Some(b'.') if !first => {
                    self.pos += 1;
                    match self.peek() {
                        Some(c) if ident_start(c) => SegKind::Field(self.word().to_string()),
                        Some(b'[') => self.bracket()?,
                        _ => return self.err("expected a field name"),
                    }
                }
                _ => break,
            };
            let opt = self.eat(b'?');
            segs.push(Seg { kind, opt });
            first = false;
        }
        Ok(segs)
    }

    fn bracket(&mut self) -> PResult<SegKind> {
        self.pos += 1;
        self.ws();
        let kind = match self.peek() {
            Some(b']') => {
                self.pos += 1;
                return Ok(SegKind::Iter);
            }
            Some(b'"') => SegKind::Field(self.string()?),
            Some(c) if c == b'-' || c.is_ascii_digit() => {
                let s = self.pos;
                self.pos += 1;
                while matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                    self.pos += 1;
                }
                if let Ok(n) = self.text[s..self.pos].parse::<i64>() {
                    SegKind::Index(n)
                } else {
                    self.pos = s;
                    return self.err("invalid index");
                }
            }
            _ => return self.err("expected an index, a string or ']'"),
        };
        self.ws();
        self.expect(b']', "expected ']'")?;
        Ok(kind)
    }

    fn string(&mut self) -> PResult<String> {
        let start = self.pos;
        self.pos += 1;
        loop {
            match self.peek() {
                None => return self.err("unterminated string"),
                Some(b'\\') => self.pos = (self.pos + 2).min(self.src.len()),
                Some(b'"') => {
                    self.pos += 1;
                    break;
                }
                Some(_) => self.pos += 1,
            }
        }
        if let Ok(s) = serde_json::from_str::<String>(&self.text[start..self.pos]) {
            Ok(s)
        } else {
            self.pos = start;
            self.err("invalid string literal")
        }
    }

    fn object(&mut self) -> PResult<Stage> {
        self.pos += 1;
        let mut entries = Vec::new();
        self.ws();
        if self.eat(b'}') {
            return Ok(Stage::Object(entries));
        }
        loop {
            self.ws();
            let key = match self.peek() {
                Some(b'"') => self.string()?,
                Some(c) if ident_start(c) => self.word().to_string(),
                _ => return self.err("expected an object key"),
            };
            self.ws();
            let value = if self.eat(b':') {
                self.ws();
                self.operand()?
            } else {
                Operand::Path(vec![Seg {
                    kind: SegKind::Field(key.clone()),
                    opt: false,
                }])
            };
            entries.push((key, value));
            self.ws();
            if self.eat(b',') {
                continue;
            }
            self.expect(b'}', "expected ',' or '}'")?;
            break;
        }
        Ok(Stage::Object(entries))
    }

    fn operand(&mut self) -> PResult<Operand> {
        match self.peek() {
            Some(b'.') => Ok(Operand::Path(self.path()?)),
            Some(b'"') => Ok(Operand::Lit(Value::String(self.string()?))),
            Some(c) if c == b'-' || c.is_ascii_digit() => {
                let start = self.pos;
                self.pos += 1;
                while matches!(self.peek(), Some(d) if d.is_ascii_digit() || matches!(d, b'.' | b'e' | b'E' | b'+' | b'-'))
                {
                    self.pos += 1;
                }
                match serde_json::from_str::<Value>(&self.text[start..self.pos]) {
                    Ok(v) if v.is_number() => Ok(Operand::Lit(v)),
                    _ => {
                        self.pos = start;
                        self.err("invalid number")
                    }
                }
            }
            Some(c) if ident_start(c) => {
                let start = self.pos;
                match self.word() {
                    "true" => Ok(Operand::Lit(Value::Bool(true))),
                    "false" => Ok(Operand::Lit(Value::Bool(false))),
                    "null" => Ok(Operand::Lit(Value::Null)),
                    _ => {
                        self.pos = start;
                        self.err("expected a value")
                    }
                }
            }
            _ => self.err("expected a value"),
        }
    }

    fn cond(&mut self) -> PResult<Cond> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        let r = self.or();
        self.depth -= 1;
        r
    }

    fn or(&mut self) -> PResult<Cond> {
        let mut l = self.and()?;
        while self.keyword("or") {
            self.bump()?;
            let r = self.and()?;
            l = Cond::Or(Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn and(&mut self) -> PResult<Cond> {
        let mut l = self.not_()?;
        while self.keyword("and") {
            self.bump()?;
            let r = self.not_()?;
            l = Cond::And(Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn not_(&mut self) -> PResult<Cond> {
        if self.keyword("not") {
            self.bump()?;
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return self.err("nesting too deep");
            }
            let inner = self.not_()?;
            self.depth -= 1;
            return Ok(Cond::Not(Box::new(inner)));
        }
        self.cmp()
    }

    fn cmp(&mut self) -> PResult<Cond> {
        self.ws();
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let c = self.cond()?;
            self.ws();
            self.expect(b')', "expected ')'")?;
            return Ok(c);
        }
        let l = self.operand()?;
        self.ws();
        let (op, n) = match (self.peek(), self.src.get(self.pos + 1).copied()) {
            (Some(b'='), Some(b'=')) => (Op::Eq, 2),
            (Some(b'!'), Some(b'=')) => (Op::Ne, 2),
            (Some(b'<'), Some(b'=')) => (Op::Le, 2),
            (Some(b'>'), Some(b'=')) => (Op::Ge, 2),
            (Some(b'<'), _) => (Op::Lt, 1),
            (Some(b'>'), _) => (Op::Gt, 1),
            _ => return Ok(Cond::Truthy(l)),
        };
        self.pos += n;
        self.ws();
        let r = self.operand()?;
        Ok(Cond::Cmp(l, op, r))
    }
}
