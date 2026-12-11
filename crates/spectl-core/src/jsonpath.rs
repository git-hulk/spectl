//! Deterministic RFC 9535 JSONPath compiler and evaluator over `SpecValue`.

use crate::parser::MAX_NESTING_DEPTH;
use crate::value::{SpecNumber, SpecValue};
use std::borrow::Cow;
use std::fmt;

/// Sensitive HTTP header names whose values must not be asserted by value, captured, or compared (§12.2).
pub fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "authorization" | "cookie" | "set-cookie" | "proxy-authorization" | "www-authenticate"
    ) {
        return true;
    }
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("api_key")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonPathCompileError {
    pub message: String,
}

impl JsonPathCompileError {
    fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

impl fmt::Display for JsonPathCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Compiled RFC 9535 JSONPath expression rooted at `$`.
#[derive(Debug, Clone)]
pub struct JsonPath {
    raw: String,
    canonical: String,
    segments: Vec<Segment>,
}

impl PartialEq for JsonPath {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical && self.segments == other.segments
    }
}

impl Eq for JsonPath {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Child(Vec<Selector>),
    Descendant(Vec<Selector>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Name(String),
    Wildcard,
    Index(i64),
    Slice {
        start: Option<i64>,
        end: Option<i64>,
        step: i64,
    },
    Filter(FilterExpr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterExpr {
    Or(Vec<FilterExpr>),
    And(Vec<FilterExpr>),
    Not(Box<FilterExpr>),
    Exists(FilterQuery),
    Compare {
        left: Comparable,
        op: FilterCmpOp,
        right: Comparable,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterCmpOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterQuery {
    pub relative: bool,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparable {
    Literal(SpecValue),
    SingularQuery(FilterQuery),
}

/// Evaluation outcome of a JSONPath or Observation selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved<'a> {
    Missing,
    Present(Cow<'a, SpecValue>),
}

impl JsonPath {
    /// Compile an RFC 9535 JSONPath string (must begin with `$`).
    pub fn compile(raw: &str) -> Result<Self, JsonPathCompileError> {
        if raw.is_empty() {
            return Err(JsonPathCompileError::new("JSONPath must not be empty"));
        }
        if raw.starts_with('/') {
            return Err(JsonPathCompileError::new(format!(
                "JSONPath must start with '$' (got RFC 6901 pointer '{raw}')"
            )));
        }
        let mut parser = Parser::new(raw);
        let segments = parser.parse_root_query(0)?;
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(JsonPathCompileError::new(format!(
                "unexpected trailing characters in JSONPath '{raw}' at byte {}",
                parser.pos
            )));
        }
        if segments.len() > MAX_NESTING_DEPTH {
            return Err(JsonPathCompileError::new(format!(
                "JSONPath exceeds maximum segment depth of {MAX_NESTING_DEPTH}"
            )));
        }
        let canonical = format_canonical_segments("$", &segments);
        Ok(Self {
            raw: raw.to_string(),
            canonical,
            segments,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn canonical_str(&self) -> &str {
        &self.canonical
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// True iff this query is an RFC 9535 Singular Query (at most 1 node can ever match).
    pub fn is_singular(&self) -> bool {
        segments_are_singular(&self.segments)
    }

    /// True iff the first segment targets a child member `name` (e.g. `$.errors` or `$['errors'][0]`).
    pub fn starts_with_member(&self, member: &str) -> bool {
        matches!(
            self.segments.first(),
            Some(Segment::Child(sels))
                if sels.len() == 1 && matches!(&sels[0], Selector::Name(n) if n == member)
        )
    }

    /// Evaluate and return the ordered RFC 9535 nodelist of matched `SpecValue` references.
    pub fn select<'a>(&self, root: &'a SpecValue) -> Vec<&'a SpecValue> {
        eval_segments(&self.segments, root, root, 0)
    }

    /// Resolve for an assertion or comparison projection:
    /// - Singular queries return `Present(Borrowed(val))` or `Missing`.
    /// - Non-singular queries return `Missing` if 0 nodes match, or `Present(Owned(Array(values)))`.
    pub fn resolve<'a>(&self, root: &'a SpecValue) -> Resolved<'a> {
        let nodes = self.select(root);
        if self.is_singular() {
            match nodes.first() {
                Some(&v) => Resolved::Present(Cow::Borrowed(v)),
                None => Resolved::Missing,
            }
        } else if nodes.is_empty() {
            Resolved::Missing
        } else {
            let arr = nodes.into_iter().cloned().collect();
            Resolved::Present(Cow::Owned(SpecValue::Array(arr)))
        }
    }

    /// Resolve for variable `capture`: requires exactly 1 matched node.
    pub fn resolve_single<'a>(&self, root: &'a SpecValue) -> Result<Option<&'a SpecValue>, String> {
        let nodes = self.select(root);
        match nodes.len() {
            0 => Ok(None),
            1 => Ok(Some(nodes[0])),
            n => Err(format!(
                "JSONPath '{}' matched {n} values, but capture requires a single value",
                self.raw
            )),
        }
    }
}

impl fmt::Display for JsonPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn segments_are_singular(segments: &[Segment]) -> bool {
    segments.iter().all(|seg| match seg {
        Segment::Child(sels) if sels.len() == 1 => {
            matches!(sels[0], Selector::Name(_) | Selector::Index(_))
        }
        _ => false,
    })
}

fn eval_segments<'a>(
    segments: &[Segment],
    start: &'a SpecValue,
    root: &'a SpecValue,
    depth: usize,
) -> Vec<&'a SpecValue> {
    let mut current = vec![start];
    for seg in segments {
        if current.is_empty() {
            break;
        }
        let mut next = Vec::new();
        match seg {
            Segment::Child(sels) => {
                for node in current {
                    apply_selectors(sels, node, root, depth, &mut next);
                }
            }
            Segment::Descendant(sels) => {
                for node in current {
                    collect_descendants_and_apply(sels, node, root, depth, &mut next);
                }
            }
        }
        current = next;
    }
    current
}

fn collect_descendants_and_apply<'a>(
    sels: &[Selector],
    node: &'a SpecValue,
    root: &'a SpecValue,
    depth: usize,
    out: &mut Vec<&'a SpecValue>,
) {
    if depth > MAX_NESTING_DEPTH {
        return;
    }
    apply_selectors(sels, node, root, depth + 1, out);
    match node {
        SpecValue::Array(items) => {
            for item in items {
                collect_descendants_and_apply(sels, item, root, depth + 1, out);
            }
        }
        SpecValue::Object(map) => {
            for val in map.values() {
                collect_descendants_and_apply(sels, val, root, depth + 1, out);
            }
        }
        _ => {}
    }
}

fn apply_selectors<'a>(
    sels: &[Selector],
    node: &'a SpecValue,
    root: &'a SpecValue,
    depth: usize,
    out: &mut Vec<&'a SpecValue>,
) {
    for sel in sels {
        match sel {
            Selector::Name(key) => {
                if let SpecValue::Object(map) = node
                    && let Some(val) = map.get(key)
                {
                    out.push(val);
                }
            }
            Selector::Wildcard => match node {
                SpecValue::Array(items) => {
                    out.extend(items.iter());
                }
                SpecValue::Object(map) => {
                    // `BTreeMap` iterates in deterministic lexicographical key order.
                    out.extend(map.values());
                }
                _ => {}
            },
            Selector::Index(idx) => {
                if let SpecValue::Array(items) = node
                    && let Some(resolved_idx) = resolve_array_index(*idx, items.len())
                {
                    out.push(&items[resolved_idx]);
                }
            }
            Selector::Slice { start, end, step } => {
                if let SpecValue::Array(items) = node {
                    eval_slice(items, *start, *end, *step, out);
                }
            }
            Selector::Filter(expr) => match node {
                SpecValue::Array(items) => {
                    for item in items {
                        if eval_filter_expr(expr, item, root, depth + 1) {
                            out.push(item);
                        }
                    }
                }
                SpecValue::Object(map) => {
                    for val in map.values() {
                        if eval_filter_expr(expr, val, root, depth + 1) {
                            out.push(val);
                        }
                    }
                }
                _ => {}
            },
        }
    }
}

fn resolve_array_index(idx: i64, len: usize) -> Option<usize> {
    let len_i64 = i64::try_from(len).ok()?;
    let actual = if idx >= 0 {
        idx
    } else {
        len_i64.checked_add(idx)?
    };
    if actual >= 0 && actual < len_i64 {
        usize::try_from(actual).ok()
    } else {
        None
    }
}

/// RFC 9535 §2.3.4.2.2 array slice evaluation.
fn eval_slice<'a>(
    items: &'a [SpecValue],
    start: Option<i64>,
    end: Option<i64>,
    step: i64,
    out: &mut Vec<&'a SpecValue>,
) {
    if step == 0 || items.is_empty() {
        return;
    }
    let Ok(len) = i64::try_from(items.len()) else {
        return;
    };
    let normalize = |i: i64| -> i64 { if i >= 0 { i } else { len.saturating_add(i) } };

    if step > 0 {
        let s = start.map(normalize).unwrap_or(0).clamp(0, len);
        let e = end.map(normalize).unwrap_or(len).clamp(0, len);
        let mut i = s;
        while i < e {
            if let Ok(u) = usize::try_from(i) {
                out.push(&items[u]);
            }
            let Some(next) = i.checked_add(step) else {
                break;
            };
            i = next;
        }
    } else {
        let s = start.map(normalize).unwrap_or(len - 1).clamp(-1, len - 1);
        let e = end.map(normalize).unwrap_or(-1).clamp(-1, len - 1);
        let mut i = s;
        while i > e {
            if i >= 0
                && let Ok(u) = usize::try_from(i)
            {
                out.push(&items[u]);
            }
            let Some(next) = i.checked_add(step) else {
                break;
            };
            i = next;
        }
    }
}

fn eval_filter_expr(
    expr: &FilterExpr,
    current: &SpecValue,
    root: &SpecValue,
    depth: usize,
) -> bool {
    if depth > MAX_NESTING_DEPTH {
        return false;
    }
    match expr {
        FilterExpr::Or(items) => items
            .iter()
            .any(|e| eval_filter_expr(e, current, root, depth + 1)),
        FilterExpr::And(items) => items
            .iter()
            .all(|e| eval_filter_expr(e, current, root, depth + 1)),
        FilterExpr::Not(inner) => !eval_filter_expr(inner, current, root, depth + 1),
        FilterExpr::Exists(q) => {
            let base = if q.relative { current } else { root };
            !eval_segments(&q.segments, base, root, depth + 1).is_empty()
        }
        FilterExpr::Compare { left, op, right } => {
            let lv = eval_comparable(left, current, root, depth + 1);
            let rv = eval_comparable(right, current, root, depth + 1);
            compare_values(lv.as_deref(), *op, rv.as_deref())
        }
    }
}

fn eval_comparable<'a>(
    c: &'a Comparable,
    current: &'a SpecValue,
    root: &'a SpecValue,
    depth: usize,
) -> Option<Cow<'a, SpecValue>> {
    match c {
        Comparable::Literal(v) => Some(Cow::Borrowed(v)),
        Comparable::SingularQuery(q) => {
            let base = if q.relative { current } else { root };
            let nodes = eval_segments(&q.segments, base, root, depth + 1);
            nodes.first().copied().map(Cow::Borrowed)
        }
    }
}

/// RFC 9535 §2.3.5.2.2 comparison semantics (`Nothing` = `None`).
fn compare_values(left: Option<&SpecValue>, op: FilterCmpOp, right: Option<&SpecValue>) -> bool {
    match op {
        FilterCmpOp::Eq => match (left, right) {
            (None, None) => true,
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
        FilterCmpOp::Neq => !compare_values(left, FilterCmpOp::Eq, right),
        FilterCmpOp::Lt => match (left, right) {
            (Some(SpecValue::Number(a)), Some(SpecValue::Number(b))) => a < b,
            (Some(SpecValue::String(a)), Some(SpecValue::String(b))) => a < b,
            _ => false,
        },
        FilterCmpOp::Lte => {
            compare_values(left, FilterCmpOp::Lt, right)
                || compare_values(left, FilterCmpOp::Eq, right)
        }
        FilterCmpOp::Gt => compare_values(right, FilterCmpOp::Lt, left),
        FilterCmpOp::Gte => compare_values(right, FilterCmpOp::Lte, left),
    }
}

fn format_canonical_segments(prefix: &str, segments: &[Segment]) -> String {
    let mut out = prefix.to_string();
    for seg in segments {
        match seg {
            Segment::Child(sels) => {
                out.push('[');
                format_canonical_selectors(sels, &mut out);
                out.push(']');
            }
            Segment::Descendant(sels) => {
                out.push_str("..[");
                format_canonical_selectors(sels, &mut out);
                out.push(']');
            }
        }
    }
    out
}

fn format_canonical_selectors(sels: &[Selector], out: &mut String) {
    for (i, sel) in sels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match sel {
            Selector::Name(n) => {
                out.push('\'');
                for ch in n.chars() {
                    match ch {
                        '\'' => out.push_str("\\'"),
                        '\\' => out.push_str("\\\\"),
                        '\u{0008}' => out.push_str("\\b"),
                        '\u{000C}' => out.push_str("\\f"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        c if (c as u32) < 0x20 => {
                            use std::fmt::Write;
                            let _ = write!(out, "\\u{:04x}", c as u32);
                        }
                        c => out.push(c),
                    }
                }
                out.push('\'');
            }
            Selector::Wildcard => out.push('*'),
            Selector::Index(idx) => out.push_str(&idx.to_string()),
            Selector::Slice { start, end, step } => {
                if let Some(s) = start {
                    out.push_str(&s.to_string());
                }
                out.push(':');
                if let Some(e) = end {
                    out.push_str(&e.to_string());
                }
                out.push(':');
                out.push_str(&step.to_string());
            }
            Selector::Filter(expr) => {
                out.push('?');
                format_canonical_filter(expr, out);
            }
        }
    }
}

fn format_canonical_filter(expr: &FilterExpr, out: &mut String) {
    match expr {
        FilterExpr::Or(items) => {
            out.push('(');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str("||");
                }
                format_canonical_filter(it, out);
            }
            out.push(')');
        }
        FilterExpr::And(items) => {
            out.push('(');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str("&&");
                }
                format_canonical_filter(it, out);
            }
            out.push(')');
        }
        FilterExpr::Not(inner) => {
            out.push_str("!(");
            format_canonical_filter(inner, out);
            out.push(')');
        }
        FilterExpr::Exists(q) => {
            let root = if q.relative { "@" } else { "$" };
            out.push_str(&format_canonical_segments(root, &q.segments));
        }
        FilterExpr::Compare { left, op, right } => {
            format_canonical_comparable(left, out);
            let op_s = match op {
                FilterCmpOp::Eq => "==",
                FilterCmpOp::Neq => "!=",
                FilterCmpOp::Lt => "<",
                FilterCmpOp::Lte => "<=",
                FilterCmpOp::Gt => ">",
                FilterCmpOp::Gte => ">=",
            };
            out.push_str(op_s);
            format_canonical_comparable(right, out);
        }
    }
}

fn format_canonical_comparable(c: &Comparable, out: &mut String) {
    match c {
        Comparable::Literal(v) => out.push_str(&v.to_canonical_json()),
        Comparable::SingularQuery(q) => {
            let root = if q.relative { "@" } else { "$" };
            out.push_str(&format_canonical_segments(root, &q.segments));
        }
    }
}

// ============================================================================
// Recursive-descent RFC 9535 parser
// ============================================================================

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_root_query(&mut self, depth: usize) -> Result<Vec<Segment>, JsonPathCompileError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(JsonPathCompileError::new("JSONPath nesting too deep"));
        }
        if self.peek_byte() != Some(b'$') {
            return Err(JsonPathCompileError::new("JSONPath must start with '$'"));
        }
        self.pos += 1;
        self.parse_segments(depth)
    }

    fn parse_filter_query(&mut self, depth: usize) -> Result<FilterQuery, JsonPathCompileError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(JsonPathCompileError::new(
                "JSONPath filter nesting too deep",
            ));
        }
        let relative = match self.peek_byte() {
            Some(b'@') => {
                self.pos += 1;
                true
            }
            Some(b'$') => {
                self.pos += 1;
                false
            }
            _ => {
                return Err(JsonPathCompileError::new(
                    "expected '@' or '$' in filter query",
                ));
            }
        };
        let segments = self.parse_segments(depth)?;
        Ok(FilterQuery { relative, segments })
    }

    fn parse_segments(&mut self, depth: usize) -> Result<Vec<Segment>, JsonPathCompileError> {
        let mut segments = Vec::new();
        loop {
            // Note: RFC 9535 allows optional blank space before segments.
            let saved = self.pos;
            self.skip_ws();
            match self.peek_byte() {
                Some(b'.') => {
                    if self.src[self.pos..].starts_with("..") {
                        self.pos += 2;
                        let sels = self.parse_descendant_tail(depth + 1)?;
                        segments.push(Segment::Descendant(sels));
                    } else {
                        self.pos += 1;
                        if self.peek_byte() == Some(b'*') {
                            self.pos += 1;
                            segments.push(Segment::Child(vec![Selector::Wildcard]));
                        } else {
                            let name = self.parse_member_name_shorthand()?;
                            segments.push(Segment::Child(vec![Selector::Name(name)]));
                        }
                    }
                }
                Some(b'[') => {
                    let sels = self.parse_bracketed_selection(depth + 1)?;
                    segments.push(Segment::Child(sels));
                }
                _ => {
                    self.pos = saved;
                    break;
                }
            }
            if segments.len() > MAX_NESTING_DEPTH {
                return Err(JsonPathCompileError::new(format!(
                    "JSONPath exceeds maximum segment depth of {MAX_NESTING_DEPTH}"
                )));
            }
        }
        Ok(segments)
    }

    fn parse_descendant_tail(
        &mut self,
        depth: usize,
    ) -> Result<Vec<Selector>, JsonPathCompileError> {
        match self.peek_byte() {
            Some(b'[') => self.parse_bracketed_selection(depth),
            Some(b'*') => {
                self.pos += 1;
                Ok(vec![Selector::Wildcard])
            }
            _ => {
                let name = self.parse_member_name_shorthand()?;
                Ok(vec![Selector::Name(name)])
            }
        }
    }

    fn parse_member_name_shorthand(&mut self) -> Result<String, JsonPathCompileError> {
        let start = self.pos;
        let Some(first) = self.peek_char() else {
            return Err(JsonPathCompileError::new(
                "expected member name after '.' in JSONPath",
            ));
        };
        if !is_name_first(first) {
            return Err(JsonPathCompileError::new(format!(
                "invalid member name character '{first}' after '.' in JSONPath (use bracket notation ['...'] for special characters)"
            )));
        }
        self.advance_char();
        while let Some(ch) = self.peek_char() {
            if is_name_char(ch) {
                self.advance_char();
            } else {
                break;
            }
        }
        Ok(self.src[start..self.pos].to_string())
    }

    fn parse_bracketed_selection(
        &mut self,
        depth: usize,
    ) -> Result<Vec<Selector>, JsonPathCompileError> {
        if self.peek_byte() != Some(b'[') {
            return Err(JsonPathCompileError::new("expected '['"));
        }
        self.pos += 1;
        let mut selectors = Vec::new();
        loop {
            self.skip_ws();
            if self.peek_byte() == Some(b']') && selectors.is_empty() {
                return Err(JsonPathCompileError::new(
                    "empty bracket selector '[]' is invalid in JSONPath",
                ));
            }
            let sel = self.parse_selector(depth)?;
            selectors.push(sel);
            self.skip_ws();
            match self.peek_byte() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(JsonPathCompileError::new(format!(
                        "expected ',' or ']' in bracketed JSONPath selector at byte {}",
                        self.pos
                    )));
                }
            }
        }
        Ok(selectors)
    }

    fn parse_selector(&mut self, depth: usize) -> Result<Selector, JsonPathCompileError> {
        self.skip_ws();
        match self.peek_byte() {
            Some(b'\'') | Some(b'"') => {
                let s = self.parse_quoted_string()?;
                Ok(Selector::Name(s))
            }
            Some(b'*') => {
                self.pos += 1;
                Ok(Selector::Wildcard)
            }
            Some(b'?') => {
                self.pos += 1;
                self.skip_ws();
                let expr = self.parse_logical_or(depth + 1)?;
                Ok(Selector::Filter(expr))
            }
            Some(b':') | Some(b'-') | Some(b'0'..=b'9') => self.parse_index_or_slice(),
            _ => Err(JsonPathCompileError::new(format!(
                "invalid JSONPath selector at byte {}",
                self.pos
            ))),
        }
    }

    fn parse_index_or_slice(&mut self) -> Result<Selector, JsonPathCompileError> {
        let first_int = if self.peek_byte() == Some(b':') {
            None
        } else {
            Some(self.parse_strict_i64()?)
        };
        self.skip_ws();
        if self.peek_byte() != Some(b':') {
            let Some(idx) = first_int else {
                return Err(JsonPathCompileError::new("expected index or slice"));
            };
            return Ok(Selector::Index(idx));
        }
        // Slice!
        self.pos += 1; // consume first ':'
        self.skip_ws();
        let end = if matches!(self.peek_byte(), Some(b'-') | Some(b'0'..=b'9')) {
            Some(self.parse_strict_i64()?)
        } else {
            None
        };
        self.skip_ws();
        let step = if self.peek_byte() == Some(b':') {
            self.pos += 1;
            self.skip_ws();
            if matches!(self.peek_byte(), Some(b'-') | Some(b'0'..=b'9')) {
                self.parse_strict_i64()?
            } else {
                1
            }
        } else {
            1
        };
        Ok(Selector::Slice {
            start: first_int,
            end,
            step,
        })
    }

    fn parse_strict_i64(&mut self) -> Result<i64, JsonPathCompileError> {
        let start = self.pos;
        if self.peek_byte() == Some(b'-') {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek_byte() {
            self.pos += 1;
        }
        if self.pos == digit_start {
            return Err(JsonPathCompileError::new(
                "expected integer in JSONPath selector",
            ));
        }
        let token = &self.src[start..self.pos];
        if token == "-0"
            || (token.len() > 1 && token.starts_with('0'))
            || (token.len() > 2 && token.starts_with("-0"))
        {
            return Err(JsonPathCompileError::new(format!(
                "invalid integer '{token}' in JSONPath selector (leading zeros and -0 are disallowed)"
            )));
        }
        let val: i64 = token.parse().map_err(|_| {
            JsonPathCompileError::new(format!("integer '{token}' out of i64 range in JSONPath"))
        })?;
        // RFC 9535 I-JSON range: [-(2^53)+1, (2^53)-1]
        const MAX_IJSON: i64 = 9_007_199_254_740_991;
        if !(-MAX_IJSON..=MAX_IJSON).contains(&val) {
            return Err(JsonPathCompileError::new(format!(
                "integer '{token}' exceeds RFC 9535 I-JSON safe integer range"
            )));
        }
        Ok(val)
    }

    fn parse_quoted_string(&mut self) -> Result<String, JsonPathCompileError> {
        let quote = match self.peek_byte() {
            Some(q @ (b'\'' | b'"')) => {
                self.pos += 1;
                q as char
            }
            _ => return Err(JsonPathCompileError::new("expected quoted string")),
        };
        let mut out = String::new();
        while let Some(ch) = self.advance_char() {
            if ch == quote {
                return Ok(out);
            }
            if (ch as u32) < 0x20 {
                return Err(JsonPathCompileError::new(
                    "unescaped control character in JSONPath string literal",
                ));
            }
            if ch == '\\' {
                let Some(esc) = self.advance_char() else {
                    return Err(JsonPathCompileError::new(
                        "unterminated escape sequence in JSONPath string",
                    ));
                };
                match esc {
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\'' if quote == '\'' => out.push('\''),
                    '"' if quote == '"' => out.push('"'),
                    'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate must be followed by \uDC00..\uDFFF
                            if !self.src[self.pos..].starts_with("\\u") {
                                return Err(JsonPathCompileError::new(
                                    "unpaired high UTF-16 surrogate in JSONPath string",
                                ));
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(JsonPathCompileError::new(
                                    "invalid low UTF-16 surrogate in JSONPath string",
                                ));
                            }
                            let combined =
                                0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let Some(decoded) = char::from_u32(combined) else {
                                return Err(JsonPathCompileError::new("invalid Unicode scalar"));
                            };
                            out.push(decoded);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(JsonPathCompileError::new(
                                "unpaired low UTF-16 surrogate in JSONPath string",
                            ));
                        } else {
                            let Some(decoded) = char::from_u32(code as u32) else {
                                return Err(JsonPathCompileError::new("invalid Unicode scalar"));
                            };
                            out.push(decoded);
                        }
                    }
                    other => {
                        return Err(JsonPathCompileError::new(format!(
                            "invalid escape '\\{other}' in JSONPath string literal"
                        )));
                    }
                }
            } else {
                out.push(ch);
            }
        }
        Err(JsonPathCompileError::new(
            "unterminated string literal in JSONPath",
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonPathCompileError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(JsonPathCompileError::new(
                "incomplete \\uXXXX escape in JSONPath string",
            ));
        }
        let slice = &self.src[self.pos..self.pos + 4];
        if !slice.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(JsonPathCompileError::new(format!(
                "invalid hex digits '{slice}' in \\uXXXX escape"
            )));
        }
        self.pos += 4;
        u16::from_str_radix(slice, 16)
            .map_err(|_| JsonPathCompileError::new("invalid \\uXXXX escape"))
    }

    // ---- Filter expressions (RFC 9535 §2.3.5) ----

    fn parse_logical_or(&mut self, depth: usize) -> Result<FilterExpr, JsonPathCompileError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(JsonPathCompileError::new("filter expression too deep"));
        }
        let first = self.parse_logical_and(depth + 1)?;
        let mut items = vec![first];
        loop {
            self.skip_ws();
            if self.src[self.pos..].starts_with("||") {
                self.pos += 2;
                self.skip_ws();
                items.push(self.parse_logical_and(depth + 1)?);
            } else {
                break;
            }
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(FilterExpr::Or(items))
        }
    }

    fn parse_logical_and(&mut self, depth: usize) -> Result<FilterExpr, JsonPathCompileError> {
        let first = self.parse_basic_expr(depth + 1)?;
        let mut items = vec![first];
        loop {
            self.skip_ws();
            if self.src[self.pos..].starts_with("&&") {
                self.pos += 2;
                self.skip_ws();
                items.push(self.parse_basic_expr(depth + 1)?);
            } else {
                break;
            }
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(FilterExpr::And(items))
        }
    }

    fn parse_basic_expr(&mut self, depth: usize) -> Result<FilterExpr, JsonPathCompileError> {
        self.skip_ws();
        if self.peek_byte() == Some(b'!') {
            self.pos += 1;
            self.skip_ws();
            if self.peek_byte() == Some(b'(') {
                self.pos += 1;
                let inner = self.parse_logical_or(depth + 1)?;
                self.skip_ws();
                if self.peek_byte() != Some(b')') {
                    return Err(JsonPathCompileError::new(
                        "expected ')' after negated filter group",
                    ));
                }
                self.pos += 1;
                return Ok(FilterExpr::Not(Box::new(inner)));
            }
            let q = self.parse_filter_query(depth + 1)?;
            return Ok(FilterExpr::Not(Box::new(FilterExpr::Exists(q))));
        }

        if self.peek_byte() == Some(b'(') {
            self.pos += 1;
            let inner = self.parse_logical_or(depth + 1)?;
            self.skip_ws();
            if self.peek_byte() != Some(b')') {
                return Err(JsonPathCompileError::new(
                    "expected ')' in filter expression",
                ));
            }
            self.pos += 1;
            return Ok(inner);
        }

        // Either `<comparable> <op> <comparable>` or `<filter-query>` existence test!
        if matches!(self.peek_byte(), Some(b'@') | Some(b'$')) {
            let q = self.parse_filter_query(depth + 1)?;
            self.skip_ws();
            if let Some(op) = self.try_parse_cmp_op() {
                if !segments_are_singular(&q.segments) {
                    return Err(JsonPathCompileError::new(
                        "non-singular query cannot appear in a filter comparison (RFC 9535 §2.3.5.1)",
                    ));
                }
                self.skip_ws();
                let right = self.parse_comparable(depth + 1)?;
                return Ok(FilterExpr::Compare {
                    left: Comparable::SingularQuery(q),
                    op,
                    right,
                });
            }
            return Ok(FilterExpr::Exists(q));
        }

        let left = self.parse_comparable(depth + 1)?;
        self.skip_ws();
        let Some(op) = self.try_parse_cmp_op() else {
            return Err(JsonPathCompileError::new(
                "literal in filter expression must be part of a comparison",
            ));
        };
        self.skip_ws();
        let right = self.parse_comparable(depth + 1)?;
        Ok(FilterExpr::Compare { left, op, right })
    }

    fn try_parse_cmp_op(&mut self) -> Option<FilterCmpOp> {
        let rest = &self.src[self.pos..];
        for (tok, op) in [
            ("==", FilterCmpOp::Eq),
            ("!=", FilterCmpOp::Neq),
            ("<=", FilterCmpOp::Lte),
            (">=", FilterCmpOp::Gte),
            ("<", FilterCmpOp::Lt),
            (">", FilterCmpOp::Gt),
        ] {
            if rest.starts_with(tok) {
                self.pos += tok.len();
                return Some(op);
            }
        }
        None
    }

    fn parse_comparable(&mut self, depth: usize) -> Result<Comparable, JsonPathCompileError> {
        self.skip_ws();
        match self.peek_byte() {
            Some(b'@') | Some(b'$') => {
                let q = self.parse_filter_query(depth + 1)?;
                if !segments_are_singular(&q.segments) {
                    return Err(JsonPathCompileError::new(
                        "comparison operand in JSONPath filter must be a singular query",
                    ));
                }
                Ok(Comparable::SingularQuery(q))
            }
            Some(b'\'') | Some(b'"') => {
                let s = self.parse_quoted_string()?;
                Ok(Comparable::Literal(SpecValue::String(s)))
            }
            Some(b't') if self.src[self.pos..].starts_with("true") => {
                self.pos += 4;
                Ok(Comparable::Literal(SpecValue::Bool(true)))
            }
            Some(b'f') if self.src[self.pos..].starts_with("false") => {
                self.pos += 5;
                Ok(Comparable::Literal(SpecValue::Bool(false)))
            }
            Some(b'n') if self.src[self.pos..].starts_with("null") => {
                self.pos += 4;
                Ok(Comparable::Literal(SpecValue::Null))
            }
            Some(b'-') | Some(b'0'..=b'9') => {
                let num = self.parse_filter_number()?;
                Ok(Comparable::Literal(SpecValue::Number(num)))
            }
            _ => Err(JsonPathCompileError::new(format!(
                "expected comparable value in JSONPath filter at byte {}",
                self.pos
            ))),
        }
    }

    fn parse_filter_number(&mut self) -> Result<SpecNumber, JsonPathCompileError> {
        let start = self.pos;
        if self.peek_byte() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b'0'..=b'9') = self.peek_byte() {
            self.pos += 1;
        }
        if self.peek_byte() == Some(b'.') {
            self.pos += 1;
            while let Some(b'0'..=b'9') = self.peek_byte() {
                self.pos += 1;
            }
        }
        if matches!(self.peek_byte(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek_byte(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            while let Some(b'0'..=b'9') = self.peek_byte() {
                self.pos += 1;
            }
        }
        let raw = &self.src[start..self.pos];
        SpecNumber::parse_strict(raw).map_err(|e| {
            JsonPathCompileError::new(format!("invalid number '{raw}' in JSONPath filter: {e}"))
        })
    }
}

fn is_name_first(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || (ch as u32) >= 0x80
}

fn is_name_char(ch: char) -> bool {
    is_name_first(ch) || ch.is_ascii_digit()
}
