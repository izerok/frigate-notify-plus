//! Go `text/template` compatibility layer, M2 productised surface
//! (SPEC §3.2 template row; TEMPLATE-PARITY 210-render baseline).
//!
//! Supported: field chains (`.Extra.X`, `$`, `$var.X`), pipelines,
//! `if`/`else if`/`else`, `range` (with index/value vars and `else`),
//! `with`, `define`/`template`/`block`, variable declaration and
//! assignment, trim markers, comments, string/raw/char/number/bool/nil
//! literals, parentheses, and the builtins `and or not len index
//! slice print printf println eq ne lt le gt ge html js urlquery
//! call` plus `env` (only `FN_` prefixed names, empty otherwise —
//! the single custom function in Go, TEMPLATE-PARITY §1.2).
//!
//! Semantics kept from Go: struct missing field errors while map
//! missing key yields `<no value>`; `len` counts string bytes; `eq`
//! across int/float errors instead of coercing; `and`/`or` return
//! operand values; no HTML escaping; float printing follows Go `%g`
//! shape (`1.7356896e+09`). Unknown functions (sprig etc.) are parse
//! errors, exactly as in Go — a template using them never ran there.
//!
//! Differential gate: `fixtures/templates/` holds the 80-sample
//! parity corpus plus the M2 battery, each with vendored Go
//! reference outputs; `tests/template_corpus.rs` asserts byte-exact
//! renders or both-error for every entry (zero DIFF-OUTPUT, zero
//! silent divergence). Constructs outside this surface error
//! explicitly with line/column/field location instead of silently
//! diverging. Failure policy (message fallback, header/param raw
//! value, ledger reason `template_render_failed`) is exposed as
//! core result types at the bottom of this module; ledger wiring
//! itself lives in the runtime (line A).

use std::collections::HashMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Nil `interface{}` value (e.g. unset `PlusID`). Prints
    /// `<no value>` as an action, `<nil>` nested/`%v`; field access
    /// through it is an execution error in Go.
    Null,
    /// Invalid value: map missing key / `index` miss. Prints
    /// `<no value>` as an action, `<nil>` nested/`%v`; field chains
    /// through it stay invalid (Go parity), but `len`/`index`/`slice`
    /// on it error.
    Invalid,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// Complex literal value (`1i`); Go prints `(0+1i)`.
    Complex(f64, f64),
    Str(String),
    List(Vec<Value>),
    /// Typed nil slice (e.g. `Zones` absent): prints `[]`, `len` 0,
    /// ranges empty, and `eq .Zones nil` is true — distinct from an
    /// empty non-nil `List`.
    NilList,
    /// Map: missing key is `<no value>`, not an error.
    Map(Vec<(String, Value)>),
    /// Struct: missing field is an execution error (Go parity).
    Struct(Vec<(String, Value)>),
}

impl Value {
    pub fn s(v: impl Into<String>) -> Self {
        Value::Str(v.into())
    }
    pub fn get(&self, field: &str) -> Result<Value, TemplateError> {
        match self {
            Value::Map(pairs) => Ok(pairs
                .iter()
                .find(|(k, _)| k == field)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Invalid)),
            Value::Struct(pairs) => pairs
                .iter()
                .find(|(k, _)| k == field)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| {
                    TemplateError::exec_field(
                        format!("can't evaluate field {field} in type struct"),
                        field,
                    )
                }),
            // Go: field chain through an invalid (map-miss) value
            // stays invalid and prints <no value>...
            Value::Invalid => Ok(Value::Invalid),
            // ...but field access through a nil interface errors.
            Value::Null => Err(TemplateError::exec_field(
                format!("nil pointer evaluating interface {{}}.{field}"),
                field,
            )),
            other => Err(TemplateError::exec_field(
                format!("can't evaluate field {field} in type {}", other.type_name()),
                field,
            )),
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null | Value::Invalid => "nil",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float64",
            Value::Complex(..) => "complex128",
            Value::Str(_) => "string",
            Value::List(_) | Value::NilList => "slice",
            Value::Map(_) => "map",
            Value::Struct(_) => "struct",
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null | Value::Invalid => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Complex(re, im) => *re != 0.0 || *im != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::NilList => false,
            Value::Map(m) => !m.is_empty(),
            Value::Struct(_) => true,
        }
    }
    /// Go default formatting when printed by an action: nil/invalid
    /// print `<no value>`.
    pub fn go_string(&self) -> String {
        match self {
            Value::Null | Value::Invalid => "<no value>".into(),
            other => other.go_string_nested(),
        }
    }

    /// Go `fmt` `%v` formatting inside composites, `print`/`printf`:
    /// nil/invalid print `<nil>`. Struct fields print in stored
    /// order — callers must construct `Struct` in Go field order.
    pub fn go_string_nested(&self) -> String {
        match self {
            Value::Null | Value::Invalid => "<nil>".into(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => go_float(*f),
            Value::Complex(re, im) => format!(
                "({}{}i)",
                go_float(*re),
                if *im < 0.0 {
                    go_float(*im)
                } else {
                    format!("+{}", go_float(*im))
                }
            ),
            Value::Str(s) => s.clone(),
            Value::NilList => "[]".into(),
            Value::List(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.go_string_nested()).collect();
                format!("[{}]", inner.join(" "))
            }
            Value::Map(pairs) => {
                let mut sorted: Vec<&(String, Value)> = pairs.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                let inner: Vec<String> = sorted
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", v.go_string_nested()))
                    .collect();
                format!("map[{}]", inner.join(" "))
            }
            Value::Struct(pairs) => {
                let inner: Vec<String> = pairs.iter().map(|(_, v)| v.go_string_nested()).collect();
                format!("{{{}}}", inner.join(" "))
            }
        }
    }

    /// Go `%+v`: struct fields carry names; otherwise `%v`.
    pub fn go_string_plus(&self) -> String {
        match self {
            Value::Struct(pairs) => {
                let inner: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", v.go_string_plus()))
                    .collect();
                format!("{{{}}}", inner.join(" "))
            }
            Value::NilList => "[]".into(),
            Value::List(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.go_string_plus()).collect();
                format!("[{}]", inner.join(" "))
            }
            Value::Map(pairs) => {
                let mut sorted: Vec<&(String, Value)> = pairs.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                let inner: Vec<String> = sorted
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", v.go_string_plus()))
                    .collect();
                format!("map[{}]", inner.join(" "))
            }
            other => other.go_string_nested(),
        }
    }

    /// Go `%#v` (Go-syntax). Element/map types are inferred from the
    /// values (context maps are `map[string]interface{}`); struct
    /// type names are not carried by `Value`, so `%#v` of a struct
    /// value is the one documented long-tail divergence — migration
    /// scan flags it via [`lint_warnings`].
    pub fn go_string_sharp(&self) -> String {
        match self {
            Value::Null | Value::Invalid => "<nil>".into(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => go_float(*f),
            Value::Complex(re, im) => format!("({}+{}i)", go_float(*re), go_float(*im)),
            Value::Str(s) => go_quote(s),
            Value::NilList => "[]string(nil)".into(),
            Value::List(items) => {
                let elem = if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Str(_)))
                {
                    "[]string"
                } else if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Float(_))) {
                    "[]float64"
                } else if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Int(_))) {
                    "[]int"
                } else {
                    "[]interface {}"
                };
                let inner: Vec<String> = items.iter().map(|v| v.go_string_sharp()).collect();
                format!("{elem}{{{}}}", inner.join(", "))
            }
            Value::Map(pairs) => {
                let mut sorted: Vec<&(String, Value)> = pairs.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                let inner: Vec<String> = sorted
                    .iter()
                    .map(|(k, v)| format!("{}:{}", go_quote(k), v.go_string_sharp()))
                    .collect();
                format!("map[string]interface {{}}{{{}}}", inner.join(", "))
            }
            Value::Struct(pairs) => {
                let inner: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", v.go_string_sharp()))
                    .collect();
                format!("struct {{{}}}", inner.join(", "))
            }
        }
    }
}

/// Go `%g`/`%v` float shape: shortest digits, exponent form when the
/// decimal exponent is < -4 or >= 6 (`1735689600` -> `1.7356896e+09`,
/// `0.92` -> `0.92`, `90` -> `90`).
pub fn go_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    // Shortest round-trip digits via Rust's Display, then re-shape.
    let raw = format!("{f}");
    let (sign, raw) = match raw.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", raw.as_str()),
    };
    if raw.contains('e') || raw.contains('E') {
        // Rust already chose exponent form for very large/small.
        return format!("{sign}{}", normalize_exponent(raw));
    }
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, fr)) => (i, fr),
        None => (raw, ""),
    };
    let digits_all = format!("{int_part}{frac_part}");
    let first_sig = digits_all.find(|c: char| c != '0').unwrap_or(0);
    let exponent = int_part.len() as i64 - 1 - first_sig as i64;
    if !(-4..6).contains(&exponent) {
        let sig = digits_all[first_sig..].trim_end_matches('0');
        let sig = if sig.is_empty() { "0" } else { sig };
        let mantissa = if sig.len() == 1 {
            sig.to_string()
        } else {
            format!("{}.{}", &sig[..1], &sig[1..])
        };
        format!("{sign}{mantissa}e{exponent:+03}")
    } else {
        format!("{sign}{raw}")
    }
}

fn normalize_exponent(raw: &str) -> String {
    if let Some((mantissa, exp)) = raw.split_once(['e', 'E']) {
        if let Ok(exp) = exp.parse::<i64>() {
            return format!("{mantissa}e{exp:+03}");
        }
    }
    raw.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    pub message: String,
    /// 1-based line in the template, when known (0 = unknown).
    pub line: usize,
    /// 1-based column of the action in the template, when known.
    pub column: usize,
    /// Field name the failure is located at (e.g. missing struct
    /// field), when applicable — migration reports point at it.
    pub field: Option<String>,
}

impl TemplateError {
    fn parse(message: impl Into<String>, line: usize) -> Self {
        Self {
            message: message.into(),
            line,
            column: 0,
            field: None,
        }
    }
    fn exec(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            line: 0,
            column: 0,
            field: None,
        }
    }
    fn exec_field(message: impl Into<String>, field: &str) -> Self {
        Self {
            message: message.into(),
            line: 0,
            column: 0,
            field: Some(field.to_string()),
        }
    }
    /// Fill in location from the enclosing action when unset.
    fn at(mut self, line: usize, column: usize) -> Self {
        if self.line == 0 {
            self.line = line;
        }
        if self.column == 0 {
            self.column = column;
        }
        self
    }
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 && self.column > 0 {
            write!(
                f,
                "template line {}:{}: {}",
                self.line, self.column, self.message
            )
        } else if self.line > 0 {
            write!(f, "template line {}: {}", self.line, self.message)
        } else {
            write!(f, "template: {}", self.message)
        }
    }
}
impl std::error::Error for TemplateError {}

const BUILTINS: [&str; 20] = [
    "and", "or", "not", "len", "index", "slice", "print", "printf", "println", "eq", "ne", "lt",
    "le", "gt", "ge", "html", "js", "urlquery", "call", "env",
];

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Text(String),
    Action(Pipeline, usize, usize),
    If {
        /// `{{if $x := pipeline}}` / `{{if $x = pipeline}}`.
        var: Option<(String, bool)>,
        cond: Pipeline,
        body: Vec<Node>,
        else_body: Vec<Node>,
        line: usize,
        column: usize,
    },
    Range {
        vars: Vec<String>,
        declare: bool,
        pipeline: Pipeline,
        body: Vec<Node>,
        else_body: Vec<Node>,
        line: usize,
        column: usize,
    },
    With {
        vars: Vec<String>,
        declare: bool,
        pipeline: Pipeline,
        body: Vec<Node>,
        else_body: Vec<Node>,
        line: usize,
        column: usize,
    },
    Template {
        name: String,
        pipeline: Option<Pipeline>,
        line: usize,
        column: usize,
    },
    Define {
        name: String,
        body: Vec<Node>,
    },
    Assign {
        var: String,
        pipeline: Pipeline,
        declare: bool,
        line: usize,
        column: usize,
    },
    Break,
    Continue,
}

type Pipeline = Vec<Command>;
type Command = Vec<Operand>;

#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Literal(Value),
    /// `.`, `.Extra.X`, `$`, `$var.X`
    Field {
        base: Base,
        path: Vec<String>,
    },
    Func(String),
    Paren(Pipeline, Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
enum Base {
    Dot,
    Root,
    Var(String),
}

struct Segment {
    text: Option<String>,
    action: Option<String>,
    line: usize,
    column: usize,
}

fn split_segments(template: &str) -> Result<Vec<Segment>, TemplateError> {
    let mut segments = Vec::new();
    let mut rest = template;
    let mut line = 1usize;
    let mut trim_next_left = false;
    loop {
        let Some(start) = rest.find("{{") else {
            let mut text = rest.to_string();
            if trim_next_left {
                text = text.trim_start().to_string();
            }
            if !text.is_empty() {
                segments.push(Segment {
                    text: Some(text),
                    action: None,
                    line,
                    column: 1,
                });
            }
            break;
        };
        let mut before = rest[..start].to_string();
        if trim_next_left {
            before = before.trim_start().to_string();
            trim_next_left = false;
        }
        let after_open = &rest[start + 2..];
        let (trim_left, after_open) = match after_open.strip_prefix('-') {
            Some(s) => (true, s),
            None => (false, after_open),
        };
        if trim_left {
            before = before.trim_end().to_string();
        }
        if !before.is_empty() {
            segments.push(Segment {
                text: Some(before.clone()),
                action: None,
                line,
                column: 1,
            });
        }
        // Column of `{{` within its line (1-based, in chars).
        let column = rest[..start]
            .rsplit('\n')
            .next()
            .map(|tail| tail.chars().count() + 1)
            .unwrap_or(1);
        line += before.matches('\n').count();
        // Comment: {{/* ... */}} possibly with trim markers.
        let trimmed = after_open.trim_start();
        if let Some(comment) = trimmed.strip_prefix("/*") {
            let Some(end) = comment.find("*/") else {
                return Err(TemplateError::parse("unclosed comment", line).at(line, column));
            };
            let tail = &comment[end + 2..];
            let tail = tail.trim_start();
            let (trim_right, tail) = match tail.strip_prefix('-') {
                Some(s) => (true, s),
                None => (false, tail),
            };
            let Some(tail) = tail.strip_prefix("}}") else {
                return Err(
                    TemplateError::parse("comment not closed with }}", line).at(line, column)
                );
            };
            trim_next_left = trim_right;
            line += rest[..rest.len() - tail.len()].matches('\n').count()
                - before.matches('\n').count();
            rest = tail;
            continue;
        }
        // Find the closing }} outside string/raw/char literals.
        let end = find_action_end(after_open)
            .ok_or_else(|| TemplateError::parse("unclosed action", line).at(line, column))?;
        let mut action = &after_open[..end];
        if let Some(stripped) = action.strip_suffix('-') {
            trim_next_left = true;
            action = stripped;
        }
        segments.push(Segment {
            text: None,
            action: Some(action.trim().to_string()),
            line,
            column,
        });
        line += action.matches('\n').count();
        rest = &after_open[end + 2..];
    }
    Ok(segments)
}

/// Byte index of the `}}` closing an action, skipping literals so a
/// `}}` inside a string does not end the action early (Go parity).
fn find_action_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'`' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    i += 1;
                }
                i += 1;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Decode one Go escape sequence starting after the backslash.
/// Returns (char, chars consumed after the backslash).
fn decode_escape(chars: &[char], line: usize) -> Result<(char, usize), TemplateError> {
    let bad = |what: &str| TemplateError::parse(format!("unknown escape sequence: {what}"), line);
    let Some(&esc) = chars.first() else {
        return Err(bad("\\"));
    };
    let simple = match esc {
        'a' => Some('\u{7}'),
        'b' => Some('\u{8}'),
        'f' => Some('\u{c}'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'v' => Some('\u{b}'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    };
    if let Some(c) = simple {
        return Ok((c, 1));
    }
    match esc {
        'x' => {
            let hex: String = chars[1..3.min(chars.len())].iter().collect();
            let n = u8::from_str_radix(&hex, 16).map_err(|_| bad("\\x"))?;
            if hex.len() != 2 {
                return Err(bad("\\x"));
            }
            Ok((n as char, 3))
        }
        'u' | 'U' => {
            let width = if esc == 'u' { 4 } else { 8 };
            let hex: String = chars[1..(1 + width).min(chars.len())].iter().collect();
            if hex.len() != width {
                return Err(bad("\\u"));
            }
            let n = u32::from_str_radix(&hex, 16).map_err(|_| bad("\\u"))?;
            char::from_u32(n)
                .map(|c| (c, 1 + width))
                .ok_or_else(|| bad("\\u"))
        }
        '0'..='7' => {
            let oct: String = chars[..3.min(chars.len())]
                .iter()
                .take_while(|c| ('0'..='7').contains(c))
                .collect();
            if oct.len() != 3 {
                return Err(bad("\\ooo"));
            }
            let n = u8::from_str_radix(&oct, 8).map_err(|_| bad("\\ooo"))?;
            Ok((n as char, 3))
        }
        other => Err(bad(&format!("\\{other}"))),
    }
}

/// Tokenize one action body. String/char literal contents are stored
/// decoded inside their quotes; `parse_operand` unwraps them.
fn tokenize(action: &str, line: usize) -> Result<Vec<String>, TemplateError> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = action.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '|' | '(' | ')' | ',' => {
                tokens.push(c.to_string());
                i += 1;
            }
            ':' if chars.get(i + 1) == Some(&'=') => {
                tokens.push(":=".into());
                i += 2;
            }
            '=' => {
                tokens.push("=".into());
                i += 1;
            }
            '"' | '\'' => {
                let quote = c;
                let mut j = i + 1;
                let mut out = String::new();
                loop {
                    let Some(&ch) = chars.get(j) else {
                        return Err(TemplateError::parse(
                            if quote == '"' {
                                "unterminated string"
                            } else {
                                "unterminated character constant"
                            },
                            line,
                        ));
                    };
                    if ch == quote {
                        break;
                    }
                    if ch == '\\' {
                        let (decoded, used) = decode_escape(&chars[j + 1..], line)?;
                        out.push(decoded);
                        j += 1 + used;
                    } else {
                        out.push(ch);
                        j += 1;
                    }
                }
                if quote == '\'' && out.chars().count() != 1 {
                    return Err(TemplateError::parse(
                        "invalid character literal (more than one character)",
                        line,
                    ));
                }
                tokens.push(format!("{quote}{out}{quote}"));
                i = j + 1;
            }
            '`' => {
                let mut j = i + 1;
                let mut out = String::new();
                loop {
                    let Some(&ch) = chars.get(j) else {
                        return Err(TemplateError::parse("unterminated raw string", line));
                    };
                    if ch == '`' {
                        break;
                    }
                    // Go strips carriage returns from raw strings.
                    if ch != '\r' {
                        out.push(ch);
                    }
                    j += 1;
                }
                tokens.push(format!("`{out}`"));
                i = j + 1;
            }
            _ => {
                let mut j = i;
                while j < chars.len()
                    && !chars[j].is_whitespace()
                    && !matches!(chars[j], '|' | '(' | ')' | ',')
                {
                    if chars[j] == ':' && chars.get(j + 1) == Some(&'=') && j > i {
                        break;
                    }
                    j += 1;
                }
                tokens.push(chars[i..j].iter().collect());
                i = j;
            }
        }
    }
    Ok(tokens)
}

/// Parse a Go numeric literal: decimal/hex/octal/binary integers
/// with `_` separators, floats, and imaginary literals.
fn parse_number(token: &str) -> Option<Value> {
    let cleaned: String = token.chars().filter(|c| *c != '_').collect();
    let t = cleaned.as_str();
    if let Some(imag) = t.strip_suffix('i') {
        if let Ok(f) = imag.parse::<f64>() {
            return Some(Value::Complex(0.0, f));
        }
        return None;
    }
    let (sign, unsigned) = match t.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, t.strip_prefix('+').unwrap_or(t)),
    };
    let radix = if let Some(hex) = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        Some((hex, 16))
    } else if let Some(oct) = unsigned
        .strip_prefix("0o")
        .or_else(|| unsigned.strip_prefix("0O"))
    {
        Some((oct, 8))
    } else if let Some(bin) = unsigned
        .strip_prefix("0b")
        .or_else(|| unsigned.strip_prefix("0B"))
    {
        Some((bin, 2))
    } else if unsigned.len() > 1
        && unsigned.starts_with('0')
        && unsigned.chars().all(|c| c.is_ascii_digit())
    {
        Some((&unsigned[1..], 8))
    } else {
        None
    };
    if let Some((digits, base)) = radix {
        return i64::from_str_radix(digits, base)
            .ok()
            .map(|i| Value::Int(sign * i));
    }
    if let Ok(i) = t.parse::<i64>() {
        return Some(Value::Int(i));
    }
    // Floats: must look like a number (digit or .digit start).
    let first = t.chars().next()?;
    let second = t.chars().nth(1);
    let numeric_start = first.is_ascii_digit()
        || (first == '.' && second.is_some_and(|c| c.is_ascii_digit()))
        || ((first == '-' || first == '+')
            && second.is_some_and(|c| c.is_ascii_digit() || c == '.'));
    if numeric_start {
        if let Ok(f) = t.parse::<f64>() {
            return Some(Value::Float(f));
        }
    }
    None
}

fn parse_operand(token: &str, line: usize) -> Result<Operand, TemplateError> {
    if let Some(s) = token.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        return Ok(Operand::Literal(Value::Str(s.to_string())));
    }
    if let Some(s) = token.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
        return Ok(Operand::Literal(Value::Str(s.to_string())));
    }
    if let Some(s) = token.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        let ch = s.chars().next().unwrap_or('\0');
        return Ok(Operand::Literal(Value::Int(ch as i64)));
    }
    match token {
        "true" => return Ok(Operand::Literal(Value::Bool(true))),
        "false" => return Ok(Operand::Literal(Value::Bool(false))),
        "nil" => return Ok(Operand::Literal(Value::Null)),
        _ => {}
    }
    if let Some(value) = parse_number(token) {
        return Ok(Operand::Literal(value));
    }
    if token == "." {
        return Ok(Operand::Field {
            base: Base::Dot,
            path: vec![],
        });
    }
    if let Some(rest) = token.strip_prefix('.') {
        // `.5` was handled as a number above; a field must start
        // with a letter or underscore.
        if rest.is_empty()
            || !rest
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            return Err(TemplateError::parse(format!("bad field {token}"), line));
        }
        return Ok(Operand::Field {
            base: Base::Dot,
            path: rest.split('.').map(str::to_string).collect(),
        });
    }
    if token == "$" {
        return Ok(Operand::Field {
            base: Base::Root,
            path: vec![],
        });
    }
    if let Some(rest) = token.strip_prefix("$.") {
        return Ok(Operand::Field {
            base: Base::Root,
            path: rest.split('.').map(str::to_string).collect(),
        });
    }
    if let Some(rest) = token.strip_prefix('$') {
        let mut parts = rest.split('.');
        let var = parts.next().unwrap_or_default().to_string();
        if var.is_empty() {
            return Err(TemplateError::parse(format!("bad variable {token}"), line));
        }
        return Ok(Operand::Field {
            base: Base::Var(var),
            path: parts.map(str::to_string).collect(),
        });
    }
    if BUILTINS.contains(&token) {
        return Ok(Operand::Func(token.to_string()));
    }
    if token.chars().all(|c| c.is_alphanumeric() || c == '_') {
        // Go parse error, same as sprig functions that never ran.
        return Err(TemplateError::parse(
            format!("function \"{token}\" not defined"),
            line,
        ));
    }
    Err(TemplateError::parse(
        format!("unexpected token {token:?}"),
        line,
    ))
}

struct TokenParser {
    tokens: Vec<String>,
    pos: usize,
    line: usize,
}

impl TokenParser {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }
    fn next(&mut self) -> Option<String> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn parse_pipeline(&mut self) -> Result<Pipeline, TemplateError> {
        let mut commands = vec![self.parse_command()?];
        while self.peek() == Some("|") {
            self.next();
            // Go tolerates a trailing pipe (`{{ .Label | }}`).
            if matches!(self.peek(), None | Some(")")) {
                break;
            }
            commands.push(self.parse_command()?);
        }
        Ok(commands)
    }
    fn parse_command(&mut self) -> Result<Command, TemplateError> {
        let mut operands = Vec::new();
        while let Some(tok) = self.peek() {
            if tok == "|" || tok == ")" {
                break;
            }
            if tok == "(" {
                self.next();
                let inner = self.parse_pipeline()?;
                if self.next().as_deref() != Some(")") {
                    return Err(TemplateError::parse("missing closing paren", self.line));
                }
                // Field chain after paren: (pipeline).Field
                let mut path = Vec::new();
                if let Some(next) = self.peek() {
                    if let Some(rest) = next.strip_prefix('.') {
                        if !rest.is_empty()
                            && rest
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_alphabetic() || c == '_')
                        {
                            path = rest.split('.').map(str::to_string).collect();
                            self.next();
                        }
                    }
                }
                operands.push(Operand::Paren(inner, path));
                continue;
            }
            let tok = self.next().unwrap();
            operands.push(parse_operand(&tok, self.line)?);
        }
        if operands.is_empty() {
            return Err(TemplateError::parse("missing value for command", self.line));
        }
        Ok(operands)
    }
}

/// Split `{{range $i, $v := pipeline}}` / `{{if $x = pipeline}}`
/// style heads. Returns (vars, declare, pipeline tokens).
fn split_vars(tokens: &[String]) -> (Vec<String>, bool, &[String]) {
    if let Some(pos) = tokens.iter().position(|t| t == ":=" || t == "=") {
        let vars: Vec<String> = tokens[..pos]
            .iter()
            .filter(|t| *t != ",")
            .map(|t| t.trim_start_matches('$').to_string())
            .collect();
        let heads_ok = tokens[..pos]
            .iter()
            .all(|t| t == "," || (t.starts_with('$') && t.len() > 1 && !t.contains('.')));
        if heads_ok && !vars.is_empty() && vars.iter().all(|v| !v.is_empty()) {
            return (vars, tokens[pos] == ":=", &tokens[pos + 1..]);
        }
    }
    (vec![], true, tokens)
}

struct Parser {
    segments: Vec<Segment>,
    pos: usize,
    /// Variable scopes for Go's parse-time undefined-variable check.
    scopes: Vec<std::collections::HashSet<String>>,
    range_depth: usize,
}

type BlockParse = (Vec<Node>, Option<(String, usize, usize)>);

impl Parser {
    fn var_defined(&self, var: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains(var))
    }
    fn declare(&mut self, var: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(var.to_string());
        }
    }
    /// Parse a pipeline and reject uses of undefined variables
    /// (Go reports these at parse time, even in dead branches).
    fn pipeline(&mut self, tokens: &[String], line: usize) -> Result<Pipeline, TemplateError> {
        let mut parser = TokenParser {
            tokens: tokens.to_vec(),
            pos: 0,
            line,
        };
        let pipeline = parser.parse_pipeline()?;
        if parser.pos != parser.tokens.len() {
            return Err(TemplateError::parse("unexpected trailing tokens", line));
        }
        self.check_vars(&pipeline, line)?;
        Ok(pipeline)
    }
    fn check_vars(&self, pipeline: &Pipeline, line: usize) -> Result<(), TemplateError> {
        for command in pipeline {
            for operand in command {
                match operand {
                    Operand::Field {
                        base: Base::Var(var),
                        ..
                    } if !self.var_defined(var) => {
                        return Err(TemplateError::parse(
                            format!("undefined variable \"${var}\""),
                            line,
                        ));
                    }
                    Operand::Paren(inner, _) => self.check_vars(inner, line)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Parse nodes until `end`/`else` (returned as terminator).
    /// `top` is true only at template top level, where `define`
    /// is legal (Go rejects nested define at parse time).
    fn parse_block(&mut self, top: bool) -> Result<BlockParse, TemplateError> {
        let mut nodes = Vec::new();
        while self.pos < self.segments.len() {
            let seg = &self.segments[self.pos];
            if let Some(text) = &seg.text {
                nodes.push(Node::Text(text.clone()));
                self.pos += 1;
                continue;
            }
            let action = seg.action.clone().unwrap_or_default();
            let line = seg.line;
            let column = seg.column;
            let tokens = tokenize(&action, line).map_err(|e| e.at(line, column))?;
            let head = tokens.first().map(String::as_str).unwrap_or("");
            match head {
                "end" => {
                    self.pos += 1;
                    return Ok((nodes, Some(("end".into(), line, column))));
                }
                "else" => {
                    // Caller consumes the else segment itself.
                    return Ok((nodes, Some((action, line, column))));
                }
                "if" => {
                    self.pos += 1;
                    nodes.push(self.parse_if(&tokens[1..], line, column)?);
                }
                "range" | "with" => {
                    self.pos += 1;
                    nodes.push(self.parse_range_with(head, &tokens[1..], line, column)?);
                }
                "define" => {
                    if !top {
                        return Err(TemplateError::parse("unexpected <define> in command", line)
                            .at(line, column));
                    }
                    self.pos += 1;
                    let name = string_literal(tokens.get(1), line, "define")?;
                    // Define bodies get a fresh variable scope and
                    // are not inside any enclosing range.
                    let saved_scopes =
                        std::mem::replace(&mut self.scopes, vec![std::collections::HashSet::new()]);
                    let saved_range = std::mem::replace(&mut self.range_depth, 0);
                    let parsed = self.parse_block(true);
                    self.scopes = saved_scopes;
                    self.range_depth = saved_range;
                    let (body, term) = parsed?;
                    expect_end(term, line, "define")?;
                    nodes.push(Node::Define { name, body });
                }
                "template" | "block" => {
                    self.pos += 1;
                    let name = string_literal(tokens.get(1), line, head)?;
                    let pipeline = if tokens.len() > 2 {
                        Some(self.pipeline(&tokens[2..], line)?)
                    } else {
                        None
                    };
                    if head == "block" {
                        // Block body is a define: fresh scope.
                        let saved_scopes = std::mem::replace(
                            &mut self.scopes,
                            vec![std::collections::HashSet::new()],
                        );
                        let saved_range = std::mem::replace(&mut self.range_depth, 0);
                        let parsed = self.parse_block(false);
                        self.scopes = saved_scopes;
                        self.range_depth = saved_range;
                        let (body, term) = parsed?;
                        expect_end(term, line, "block")?;
                        nodes.push(Node::Define {
                            name: name.clone(),
                            body,
                        });
                    }
                    nodes.push(Node::Template {
                        name,
                        pipeline,
                        line,
                        column,
                    });
                }
                "break" | "continue" => {
                    if self.range_depth == 0 {
                        return Err(TemplateError::parse(
                            format!("{{{{{head}}}}} outside {{{{range}}}}"),
                            line,
                        )
                        .at(line, column));
                    }
                    self.pos += 1;
                    nodes.push(if head == "break" {
                        Node::Break
                    } else {
                        Node::Continue
                    });
                }
                _ => {
                    self.pos += 1;
                    // Variable declaration / assignment?
                    if head.starts_with('$')
                        && !head.contains('.')
                        && tokens.get(1).is_some_and(|t| t == ":=" || t == "=")
                    {
                        let var = head.trim_start_matches('$').to_string();
                        let declare = tokens[1] == ":=";
                        let pipeline = self.pipeline(&tokens[2..], line)?;
                        if declare {
                            self.declare(&var);
                        }
                        nodes.push(Node::Assign {
                            var,
                            pipeline,
                            declare,
                            line,
                            column,
                        });
                    } else {
                        let pipeline = self.pipeline(&tokens, line)?;
                        nodes.push(Node::Action(pipeline, line, column));
                    }
                }
            }
        }
        Ok((nodes, None))
    }

    fn parse_if(
        &mut self,
        cond_tokens: &[String],
        line: usize,
        column: usize,
    ) -> Result<Node, TemplateError> {
        let (vars, declare, pipeline_tokens) = split_vars(cond_tokens);
        if vars.len() > 1 {
            return Err(TemplateError::parse(
                "if accepts at most one variable",
                line,
            ));
        }
        let cond = self.pipeline(pipeline_tokens, line)?;
        let var = vars.into_iter().next().map(|v| (v, declare));
        self.scopes.push(std::collections::HashSet::new());
        if let Some((name, true)) = &var {
            self.declare(name);
        }
        let parsed = self.parse_block(false);
        let (body, term) = match parsed {
            Ok(pair) => pair,
            Err(e) => {
                self.scopes.pop();
                return Err(e);
            }
        };
        let mut else_body = Vec::new();
        let result = (|| -> Result<(), TemplateError> {
            match term {
                Some((t, _, _)) if t == "end" => Ok(()),
                Some((t, else_line, else_column)) if t.starts_with("else") => {
                    self.pos += 1;
                    let tokens = tokenize(&t, else_line)?;
                    if tokens.get(1).map(String::as_str) == Some("if") {
                        let nested = self.parse_if(&tokens[2..], else_line, else_column)?;
                        else_body = vec![nested];
                        Ok(())
                    } else {
                        let (body, term) = self.parse_block(false)?;
                        expect_end(term, line, "if")?;
                        else_body = body;
                        Ok(())
                    }
                }
                _ => Err(TemplateError::parse(
                    "unexpected EOF; expected {{end}}",
                    line,
                )),
            }
        })();
        self.scopes.pop();
        result?;
        Ok(Node::If {
            var,
            cond,
            body,
            else_body,
            line,
            column,
        })
    }

    fn parse_range_with(
        &mut self,
        kind: &str,
        rest: &[String],
        line: usize,
        column: usize,
    ) -> Result<Node, TemplateError> {
        let (vars, declare, pipeline_tokens) = split_vars(rest);
        if vars.len() > 2 || (kind == "with" && vars.len() > 1) {
            return Err(TemplateError::parse(
                format!(
                    "{kind} accepts at most {} variables",
                    if kind == "with" { 1 } else { 2 }
                ),
                line,
            ));
        }
        let pipeline = self.pipeline(pipeline_tokens, line)?;
        self.scopes.push(std::collections::HashSet::new());
        if declare {
            for var in &vars {
                self.declare(var);
            }
        }
        if kind == "range" {
            self.range_depth += 1;
        }
        let parsed = self.parse_block(false);
        if kind == "range" {
            self.range_depth -= 1;
        }
        let (body, term) = match parsed {
            Ok(pair) => pair,
            Err(e) => {
                self.scopes.pop();
                return Err(e);
            }
        };
        let mut else_body = Vec::new();
        let result = (|| -> Result<(), TemplateError> {
            match term {
                Some((t, _, _)) if t == "end" => Ok(()),
                Some((t, _, _)) if t.starts_with("else") => {
                    self.pos += 1;
                    if kind == "range" {
                        self.range_depth += 1;
                    }
                    let parsed = self.parse_block(false);
                    if kind == "range" {
                        self.range_depth -= 1;
                    }
                    let (body, term) = parsed?;
                    expect_end(term, line, kind)?;
                    else_body = body;
                    Ok(())
                }
                _ => Err(TemplateError::parse(
                    "unexpected EOF; expected {{end}}",
                    line,
                )),
            }
        })();
        self.scopes.pop();
        result?;
        if kind == "range" {
            Ok(Node::Range {
                vars,
                declare,
                pipeline,
                body,
                else_body,
                line,
                column,
            })
        } else {
            Ok(Node::With {
                vars,
                declare,
                pipeline,
                body,
                else_body,
                line,
                column,
            })
        }
    }
}

fn expect_end(
    term: Option<(String, usize, usize)>,
    line: usize,
    what: &str,
) -> Result<(), TemplateError> {
    match term {
        Some((t, _, _)) if t == "end" => Ok(()),
        _ => Err(TemplateError::parse(
            format!("unexpected EOF in {what}; expected {{{{end}}}}"),
            line,
        )),
    }
}

fn string_literal(
    token: Option<&String>,
    line: usize,
    what: &str,
) -> Result<String, TemplateError> {
    let token = token.ok_or_else(|| TemplateError::parse(format!("{what} needs a name"), line))?;
    token
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .map(str::to_string)
        .ok_or_else(|| TemplateError::parse(format!("{what} name must be a string"), line))
}

struct Exec<'a> {
    root: Value,
    defines: HashMap<String, Vec<Node>>,
    env: &'a dyn Fn(&str) -> Option<String>,
    depth: usize,
    iterations: usize,
}

#[derive(Clone)]
struct Scope {
    dot: Value,
    vars: Vec<HashMap<String, Value>>,
}

impl Scope {
    fn lookup(&self, var: &str) -> Option<Value> {
        self.vars.iter().rev().find_map(|m| m.get(var).cloned())
    }
    /// `declare` writes the current frame (shadowing); assignment
    /// writes the nearest frame holding the variable and errors
    /// when undeclared (Go execution error, dead branches exempt).
    fn set(&mut self, var: &str, value: Value, declare: bool) -> Result<(), TemplateError> {
        if !declare {
            for frame in self.vars.iter_mut().rev() {
                if frame.contains_key(var) {
                    frame.insert(var.to_string(), value);
                    return Ok(());
                }
            }
            return Err(TemplateError::exec(format!("undefined variable: ${var}")));
        }
        if let Some(frame) = self.vars.last_mut() {
            frame.insert(var.to_string(), value);
        }
        Ok(())
    }
}

#[derive(PartialEq)]
enum Flow {
    Normal,
    Break,
    Continue,
}

impl Exec<'_> {
    fn exec_nodes(
        &mut self,
        nodes: &[Node],
        scope: &mut Scope,
        out: &mut String,
    ) -> Result<Flow, TemplateError> {
        if out.len() > 1_000_000 {
            return Err(TemplateError::exec("template output too large"));
        }
        for node in nodes {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Break => return Ok(Flow::Break),
                Node::Continue => return Ok(Flow::Continue),
                Node::Action(pipeline, line, column) => {
                    let value = self
                        .eval_pipeline(pipeline, scope)
                        .map_err(|e| e.at(*line, *column))?;
                    out.push_str(&value.go_string());
                }
                Node::Assign {
                    var,
                    pipeline,
                    declare,
                    line,
                    column,
                } => {
                    let value = self
                        .eval_pipeline(pipeline, scope)
                        .map_err(|e| e.at(*line, *column))?;
                    scope
                        .set(var, value, *declare)
                        .map_err(|e| e.at(*line, *column))?;
                }
                Node::If {
                    var,
                    cond,
                    body,
                    else_body,
                    line,
                    column,
                } => {
                    let value = self
                        .eval_pipeline(cond, scope)
                        .map_err(|e| e.at(*line, *column))?;
                    let truthy = value.truthy();
                    scope.vars.push(HashMap::new());
                    if let Some((name, declare)) = var {
                        // Assignment form writes through to the
                        // enclosing frame; the variable stays
                        // visible in both branches either way.
                        if *declare {
                            let _ = scope.set(name, value, true);
                        } else if let Err(e) = scope.set(name, value.clone(), false) {
                            scope.vars.pop();
                            return Err(e.at(*line, *column));
                        } else {
                            let _ = scope.set(name, value, true);
                        }
                    }
                    let branch = if truthy { body } else { else_body };
                    let result = self.exec_nodes(branch, scope, out);
                    scope.vars.pop();
                    match result? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                }
                Node::Range {
                    vars,
                    declare,
                    pipeline,
                    body,
                    else_body,
                    line,
                    column,
                } => {
                    let value = self
                        .eval_pipeline(pipeline, scope)
                        .map_err(|e| e.at(*line, *column))?;
                    let items: Vec<(Value, Value)> = match &value {
                        Value::List(items) => items
                            .iter()
                            .enumerate()
                            .map(|(i, v)| (Value::Int(i as i64), v.clone()))
                            .collect(),
                        Value::Map(pairs) => {
                            let mut sorted = pairs.clone();
                            sorted.sort_by(|a, b| a.0.cmp(&b.0));
                            sorted
                                .into_iter()
                                .map(|(k, v)| (Value::Str(k), v))
                                .collect()
                        }
                        // Range over integer (Go >= 1.23 templates;
                        // older Go errors — see B-REPORT).
                        Value::Int(n) => (0..*n).map(|i| (Value::Int(i), Value::Int(i))).collect(),
                        Value::Null | Value::Invalid | Value::NilList => Vec::new(),
                        other => {
                            return Err(TemplateError::exec(format!(
                                "range can't iterate over {}",
                                other.go_string_nested()
                            ))
                            .at(*line, *column));
                        }
                    };
                    if !declare {
                        // Go assignment form: variables hold the
                        // pipeline value until the first iteration
                        // (and after zero iterations).
                        for var in vars {
                            scope
                                .set(var, value.clone(), false)
                                .map_err(|e| e.at(*line, *column))?;
                        }
                    }
                    if items.is_empty() {
                        scope.vars.push(HashMap::new());
                        if *declare {
                            for var in vars {
                                let _ = scope.set(var, value.clone(), true);
                            }
                        }
                        let result = self.exec_nodes(else_body, scope, out);
                        scope.vars.pop();
                        match result? {
                            Flow::Normal => {}
                            flow => return Ok(flow),
                        }
                    } else {
                        for (key, item) in items {
                            self.iterations += 1;
                            if self.iterations > 100_000 {
                                return Err(TemplateError::exec("range iteration limit exceeded")
                                    .at(*line, *column));
                            }
                            let saved_dot = scope.dot.clone();
                            scope.dot = item.clone();
                            scope.vars.push(HashMap::new());
                            let bind: Vec<(&String, Value)> = match vars.len() {
                                1 => vec![(&vars[0], item.clone())],
                                2 => vec![(&vars[0], key), (&vars[1], item.clone())],
                                _ => vec![],
                            };
                            let mut bind_err = None;
                            for (name, bound) in bind {
                                if *declare {
                                    let _ = scope.set(name, bound, true);
                                } else if let Err(e) = scope.set(name, bound.clone(), false) {
                                    bind_err = Some(e);
                                    break;
                                } else {
                                    let _ = scope.set(name, bound, true);
                                }
                            }
                            let result = match bind_err {
                                Some(e) => Err(e.at(*line, *column)),
                                None => self.exec_nodes(body, scope, out),
                            };
                            scope.vars.pop();
                            scope.dot = saved_dot;
                            match result? {
                                Flow::Normal | Flow::Continue => {}
                                Flow::Break => break,
                            }
                        }
                    }
                }
                Node::With {
                    vars,
                    declare,
                    pipeline,
                    body,
                    else_body,
                    line,
                    column,
                } => {
                    let value = self
                        .eval_pipeline(pipeline, scope)
                        .map_err(|e| e.at(*line, *column))?;
                    let truthy = value.truthy();
                    scope.vars.push(HashMap::new());
                    if let Some(name) = vars.first() {
                        if *declare {
                            let _ = scope.set(name, value.clone(), true);
                        } else if let Err(e) = scope.set(name, value.clone(), false) {
                            scope.vars.pop();
                            return Err(e.at(*line, *column));
                        } else {
                            let _ = scope.set(name, value.clone(), true);
                        }
                    }
                    let saved_dot = scope.dot.clone();
                    if truthy {
                        scope.dot = value;
                    }
                    let branch = if truthy { body } else { else_body };
                    let result = self.exec_nodes(branch, scope, out);
                    scope.dot = saved_dot;
                    scope.vars.pop();
                    match result? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                }
                Node::Template {
                    name,
                    pipeline,
                    line,
                    column,
                } => {
                    let body = self.defines.get(name).cloned().ok_or_else(|| {
                        TemplateError::exec(format!("template \"{name}\" not defined"))
                            .at(*line, *column)
                    })?;
                    if self.depth > 100 {
                        return Err(TemplateError::exec("exceeded maximum template depth")
                            .at(*line, *column));
                    }
                    let dot = match pipeline {
                        Some(p) => self
                            .eval_pipeline(p, scope)
                            .map_err(|e| e.at(*line, *column))?,
                        None => Value::Invalid,
                    };
                    // Inside a defined template `$` is its argument.
                    let saved_root = std::mem::replace(&mut self.root, dot.clone());
                    let mut inner = Scope {
                        dot,
                        vars: vec![HashMap::new()],
                    };
                    self.depth += 1;
                    let result = self.exec_nodes(&body, &mut inner, out);
                    self.depth -= 1;
                    self.root = saved_root;
                    result?;
                }
                Node::Define { .. } => {}
            }
            if out.len() > 1_000_000 {
                return Err(TemplateError::exec("template output too large"));
            }
        }
        Ok(Flow::Normal)
    }

    fn eval_pipeline(
        &mut self,
        pipeline: &Pipeline,
        scope: &mut Scope,
    ) -> Result<Value, TemplateError> {
        let mut current: Option<Value> = None;
        for command in pipeline {
            current = Some(self.eval_command(command, scope, current.take())?);
        }
        Ok(current.unwrap_or(Value::Invalid))
    }

    fn eval_command(
        &mut self,
        command: &[Operand],
        scope: &mut Scope,
        piped: Option<Value>,
    ) -> Result<Value, TemplateError> {
        let (first, rest) = command
            .split_first()
            .ok_or_else(|| TemplateError::exec("empty command"))?;
        if let Operand::Func(name) = first {
            // and/or short-circuit in Go: later operands (and the
            // piped value, which is the final argument) are only
            // evaluated while the result is undecided.
            if name == "and" || name == "or" {
                return self.eval_and_or(name, rest, scope, piped);
            }
            let mut args: Vec<Value> = Vec::new();
            for operand in rest {
                args.push(self.eval_operand(operand, scope)?);
            }
            if let Some(piped) = piped {
                args.push(piped);
            }
            return self.call_builtin(name, args);
        }
        if !rest.is_empty() || piped.is_some() {
            // Method/function value call: our context has no methods;
            // Go errors here too (call env is the known example).
            return Err(TemplateError::exec(
                "can't call non-function value (no methods on template context)",
            ));
        }
        self.eval_operand(first, scope)
    }

    fn eval_and_or(
        &mut self,
        name: &str,
        rest: &[Operand],
        scope: &mut Scope,
        piped: Option<Value>,
    ) -> Result<Value, TemplateError> {
        let total = rest.len() + usize::from(piped.is_some());
        if total == 0 {
            return Err(TemplateError::exec(format!(
                "wrong number of args for {name}: want at least 1 got 0"
            )));
        }
        let mut last = Value::Bool(name == "and");
        for operand in rest {
            last = self.eval_operand(operand, scope)?;
            if (name == "and") != last.truthy() {
                return Ok(last);
            }
        }
        if let Some(piped) = piped {
            last = piped;
        }
        Ok(last)
    }

    fn eval_operand(
        &mut self,
        operand: &Operand,
        scope: &mut Scope,
    ) -> Result<Value, TemplateError> {
        match operand {
            Operand::Literal(v) => Ok(v.clone()),
            Operand::Func(name) => {
                // Bare function name as argument: Go passes the func
                // value; only `call` can use it. Represent as string
                // marker the call builtin recognises.
                Ok(Value::Str(format!("\0func:{name}")))
            }
            Operand::Field { base, path } => {
                let mut value = match base {
                    Base::Dot => scope.dot.clone(),
                    Base::Root => self.root.clone(),
                    Base::Var(var) => scope
                        .lookup(var)
                        .ok_or_else(|| TemplateError::exec(format!("undefined variable ${var}")))?,
                };
                for field in path {
                    value = value.get(field)?;
                }
                Ok(value)
            }
            Operand::Paren(pipeline, path) => {
                let mut value = self.eval_pipeline(pipeline, scope)?;
                for field in path {
                    value = value.get(field)?;
                }
                Ok(value)
            }
        }
    }

    fn call_builtin(&mut self, name: &str, args: Vec<Value>) -> Result<Value, TemplateError> {
        match name {
            "env" => {
                if args.len() != 1 {
                    return Err(TemplateError::exec(format!(
                        "wrong number of args for env: want 1 got {}",
                        args.len()
                    )));
                }
                let key = match &args[0] {
                    Value::Str(s) => s.clone(),
                    other => {
                        return Err(TemplateError::exec(format!(
                            "expected string; found {}",
                            other.go_string_nested()
                        )));
                    }
                };
                // Only FN_ prefixed names are readable (Go includeenv).
                if !key.starts_with("FN_") {
                    return Ok(Value::Str(String::new()));
                }
                Ok(Value::Str((self.env)(&key).unwrap_or_default()))
            }
            "and" | "or" => unreachable!("handled lazily in eval_command"),
            "not" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Bool(!args[0].truthy()))
            }
            "len" => {
                expect_args(name, &args, 1)?;
                match &args[0] {
                    Value::Str(s) => Ok(Value::Int(s.len() as i64)), // bytes, Go parity
                    Value::List(l) => Ok(Value::Int(l.len() as i64)),
                    Value::NilList => Ok(Value::Int(0)),
                    Value::Map(m) => Ok(Value::Int(m.len() as i64)),
                    Value::Null => Err(TemplateError::exec("len of nil pointer")),
                    Value::Invalid => Err(TemplateError::exec("len of invalid value")),
                    other => Err(TemplateError::exec(format!(
                        "len of type {}",
                        other.type_name()
                    ))),
                }
            }
            "index" => {
                if args.len() < 2 {
                    return Err(TemplateError::exec("index needs at least 2 arguments"));
                }
                let mut value = args[0].clone();
                for key in &args[1..] {
                    value = match (&value, key) {
                        (Value::List(items), Value::Int(i)) => {
                            if *i < 0 || *i as usize >= items.len() {
                                return Err(TemplateError::exec(format!(
                                    "index out of range: {i}"
                                )));
                            }
                            items[*i as usize].clone()
                        }
                        (Value::Map(_), Value::Str(k)) => value.get(k)?,
                        (Value::Str(s), Value::Int(i)) => {
                            let bytes = s.as_bytes();
                            if *i < 0 || *i as usize >= bytes.len() {
                                return Err(TemplateError::exec(format!(
                                    "index out of range: {i}"
                                )));
                            }
                            Value::Int(bytes[*i as usize] as i64)
                        }
                        (Value::NilList, Value::Int(i)) => {
                            return Err(TemplateError::exec(format!("index out of range: {i}")));
                        }
                        (Value::Null | Value::Invalid, _) => {
                            return Err(TemplateError::exec("index of untyped nil"));
                        }
                        (other, _) => {
                            return Err(TemplateError::exec(format!(
                                "index of type {}",
                                other.type_name()
                            )));
                        }
                    };
                }
                Ok(value)
            }
            "slice" => {
                if args.is_empty() || args.len() > 3 {
                    return Err(TemplateError::exec("slice needs 1 to 3 arguments"));
                }
                let bounds = |len: usize| -> Result<(usize, usize), TemplateError> {
                    let start = match args.get(1) {
                        Some(Value::Int(i)) => *i,
                        Some(other) => {
                            return Err(TemplateError::exec(format!(
                                "slice index must be int, got {}",
                                other.type_name()
                            )));
                        }
                        None => 0,
                    };
                    let end = match args.get(2) {
                        Some(Value::Int(i)) => *i,
                        Some(other) => {
                            return Err(TemplateError::exec(format!(
                                "slice index must be int, got {}",
                                other.type_name()
                            )));
                        }
                        None => len as i64,
                    };
                    if start < 0 || end < start || end as usize > len {
                        return Err(TemplateError::exec(format!(
                            "slice bounds out of range [{start}:{end}] with length {len}"
                        )));
                    }
                    Ok((start as usize, end as usize))
                };
                match &args[0] {
                    Value::List(items) => {
                        let (start, end) = bounds(items.len())?;
                        Ok(Value::List(items[start..end].to_vec()))
                    }
                    // Go slices strings by byte index.
                    Value::Str(s) => {
                        let (start, end) = bounds(s.len())?;
                        Ok(Value::Str(
                            String::from_utf8_lossy(&s.as_bytes()[start..end]).into_owned(),
                        ))
                    }
                    Value::NilList => {
                        let _ = bounds(0)?;
                        Ok(Value::NilList)
                    }
                    Value::Null | Value::Invalid => {
                        Err(TemplateError::exec("slice of untyped nil"))
                    }
                    other => Err(TemplateError::exec(format!(
                        "slice of type {}",
                        other.type_name()
                    ))),
                }
            }
            "print" => {
                // fmt.Sprint: spaces only between operands when
                // neither adjacent operand is a string.
                let mut out = String::new();
                for (i, arg) in args.iter().enumerate() {
                    if i > 0
                        && !matches!(args[i - 1], Value::Str(_))
                        && !matches!(arg, Value::Str(_))
                    {
                        out.push(' ');
                    }
                    out.push_str(&arg.go_string_nested());
                }
                Ok(Value::Str(out))
            }
            "println" => Ok(Value::Str(format!(
                "{}\n",
                args.iter()
                    .map(|a| a.go_string_nested())
                    .collect::<Vec<_>>()
                    .join(" ")
            ))),
            "printf" => {
                if args.is_empty() {
                    return Err(TemplateError::exec("printf needs a format"));
                }
                let format = match &args[0] {
                    Value::Str(s) => s.clone(),
                    other => {
                        return Err(TemplateError::exec(format!(
                            "printf format must be a string, got {}",
                            other.type_name()
                        )));
                    }
                };
                Ok(Value::Str(go_printf(&format, &args[1..])))
            }
            "eq" | "ne" | "lt" | "le" | "gt" | "ge" => compare(name, &args),
            "html" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Str(html_escape(&args[0].go_string_nested())))
            }
            "js" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Str(js_escape(&args[0].go_string_nested())))
            }
            "urlquery" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Str(url_query_escape(&args[0].go_string_nested())))
            }
            "call" => {
                if args.is_empty() {
                    return Err(TemplateError::exec("call needs a function"));
                }
                match &args[0] {
                    Value::Str(s) if s.starts_with("\0func:") => {
                        let func = s.trim_start_matches("\0func:").to_string();
                        // Go: `call env "FN_X"` errors (env is not a
                        // callable value in the FuncMap sense used by
                        // templates); keep the same failure shape.
                        Err(TemplateError::exec(format!(
                            "wrong number of args for {func}: want 1 got 0"
                        )))
                    }
                    other => Err(TemplateError::exec(format!(
                        "call of type {}",
                        other.type_name()
                    ))),
                }
            }
            _ => Err(TemplateError::exec(format!(
                "function \"{name}\" not defined"
            ))),
        }
    }
}

fn expect_args(name: &str, args: &[Value], want: usize) -> Result<(), TemplateError> {
    if args.len() != want {
        return Err(TemplateError::exec(format!(
            "wrong number of args for {name}: want {want} got {}",
            args.len()
        )));
    }
    Ok(())
}

fn compare(op: &str, args: &[Value]) -> Result<Value, TemplateError> {
    if args.len() < 2 {
        return Err(TemplateError::exec(format!(
            "{op} needs at least 2 arguments"
        )));
    }
    // Only eq accepts multiple right-hand values in Go; ne is binary.
    if op == "eq" {
        let mut any_equal = false;
        for other in &args[1..] {
            if values_equal(&args[0], other)? {
                any_equal = true;
            }
        }
        return Ok(Value::Bool(any_equal));
    }
    expect_args(op, args, 2)?;
    if op == "ne" {
        return Ok(Value::Bool(!values_equal(&args[0], &args[1])?));
    }
    let ord = values_order(&args[0], &args[1])?;
    Ok(Value::Bool(match op {
        "lt" => ord < 0,
        "le" => ord <= 0,
        "gt" => ord > 0,
        "ge" => ord >= 0,
        _ => unreachable!(),
    }))
}

fn values_equal(a: &Value, b: &Value) -> Result<bool, TemplateError> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x == y),
        (Value::Float(x), Value::Float(y)) => Ok(x == y),
        (Value::Complex(xr, xi), Value::Complex(yr, yi)) => Ok(xr == yr && xi == yi),
        (Value::Str(x), Value::Str(y)) => Ok(x == y),
        (Value::Bool(x), Value::Bool(y)) => Ok(x == y),
        // nil interface, invalid (map miss) and the nil literal all
        // compare equal in Go.
        (Value::Null | Value::Invalid, Value::Null | Value::Invalid) => Ok(true),
        (Value::NilList, Value::Null | Value::Invalid)
        | (Value::Null | Value::Invalid, Value::NilList) => Ok(true),
        (Value::NilList, Value::NilList) => Ok(true),
        // Comparing a non-nilable value with nil is false, not an
        // error (Go eq semantics); a non-empty slice likewise.
        (Value::Null | Value::Invalid, _) | (_, Value::Null | Value::Invalid) => Ok(false),
        (Value::List(_) | Value::Map(_) | Value::Struct(_), _)
        | (_, Value::List(_) | Value::Map(_) | Value::Struct(_)) => {
            Err(TemplateError::exec(format!(
                "non-comparable type {}: {}",
                a.go_string_nested(),
                a.type_name()
            )))
        }
        _ => Err(TemplateError::exec(format!(
            "incompatible types for comparison: {} and {}",
            a.type_name(),
            b.type_name()
        ))),
    }
}

fn values_order(a: &Value, b: &Value) -> Result<i64, TemplateError> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(y) as i64),
        (Value::Float(x), Value::Float(y)) => Ok(x.partial_cmp(y).map(|o| o as i64).unwrap_or(0)),
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y) as i64),
        _ => Err(TemplateError::exec(format!(
            "incompatible types for comparison: {} and {}",
            a.type_name(),
            b.type_name()
        ))),
    }
}

/// Go `fmt` printf subset: verbs `v s q d b o x X f F e E g G t c
/// U`, flags `+-# 0`, width/precision (incl. `*`), explicit argument
/// indexes `%[n]verb`, and Go bad-verb/missing/extra shapes.
/// Width is capped (output-size guard); beyond the cap the padded
/// form is truncated to the cap rather than allocating unboundedly.
pub fn go_printf(format: &str, args: &[Value]) -> String {
    const MAX_WIDTH: usize = 262_144;
    let mut out = String::new();
    let chars: Vec<char> = format.chars().collect();
    let mut i = 0;
    // Argument cursor: explicit [n] repositions it for the next
    // consuming element (width *, precision *, or the verb).
    let mut cursor = 0usize;
    let mut reordered = false;
    let take_index = |chars: &[char], j: &mut usize| -> Option<usize> {
        if chars.get(*j) != Some(&'[') {
            return None;
        }
        let mut k = *j + 1;
        let mut digits = String::new();
        while k < chars.len() && chars[k].is_ascii_digit() {
            digits.push(chars[k]);
            k += 1;
        }
        if chars.get(k) == Some(&']') && !digits.is_empty() {
            *j = k + 1;
            digits.parse::<usize>().ok().map(|n| n.saturating_sub(1))
        } else {
            None
        }
    };
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'%') {
            out.push('%');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        if let Some(n) = take_index(&chars, &mut j) {
            cursor = n;
            reordered = true;
        }
        let mut flags = String::new();
        while j < chars.len() && "+-# 0".contains(chars[j]) {
            flags.push(chars[j]);
            j += 1;
        }
        let mut width: usize = 0;
        let mut bad_width = false;
        if chars.get(j) == Some(&'*') {
            j += 1;
            match args.get(cursor) {
                Some(Value::Int(w)) => {
                    if *w < 0 {
                        flags.push('-');
                        width = w.unsigned_abs() as usize;
                    } else {
                        width = *w as usize;
                    }
                }
                _ => bad_width = true,
            }
            cursor += 1;
        } else {
            let mut w = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                w.push(chars[j]);
                j += 1;
            }
            width = w.parse().unwrap_or(0);
        }
        let mut precision: Option<usize> = None;
        if chars.get(j) == Some(&'.') {
            j += 1;
            if let Some(n) = take_index(&chars, &mut j) {
                cursor = n;
                reordered = true;
            }
            if chars.get(j) == Some(&'*') {
                j += 1;
                match args.get(cursor) {
                    Some(Value::Int(p)) if *p >= 0 => precision = Some(*p as usize),
                    Some(Value::Int(_)) => {}
                    _ => bad_width = true,
                }
                cursor += 1;
            } else {
                let mut p = String::new();
                while j < chars.len() && chars[j].is_ascii_digit() {
                    p.push(chars[j]);
                    j += 1;
                }
                precision = Some(p.parse().unwrap_or(0));
            }
        }
        if let Some(n) = take_index(&chars, &mut j) {
            cursor = n;
            reordered = true;
        }
        let Some(&verb) = chars.get(j) else {
            out.push_str("%!(NOVERB)");
            break;
        };
        j += 1;
        if bad_width {
            out.push_str("%!(BADWIDTH)");
        }
        let Some(arg) = args.get(cursor) else {
            let _ = write!(out, "%!{verb}(MISSING)");
            cursor += 1;
            i = j;
            continue;
        };
        cursor += 1;
        let rendered = format_verb(verb, arg, precision, &flags);
        out.push_str(&apply_width(&rendered, &flags, width.min(MAX_WIDTH), verb));
        i = j;
    }
    if !reordered && cursor < args.len() {
        let extra: Vec<String> = args[cursor..]
            .iter()
            .map(|a| match a {
                Value::Null | Value::Invalid => "<nil>".to_string(),
                other => format!("{}={}", other.type_name(), other.go_string_nested()),
            })
            .collect();
        let _ = write!(out, "%!(EXTRA {})", extra.join(", "));
    }
    out
}

fn bad_verb_prec(verb: char, arg: &Value, precision: Option<usize>) -> String {
    match arg {
        Value::Null | Value::Invalid => format!("%!{verb}(<nil>)"),
        // Go fmt truncates strings to precision in bad verbs and
        // zero-pads integers to precision digits.
        Value::Str(s) => {
            let shown = match precision {
                Some(p) => String::from_utf8_lossy(&s.as_bytes()[..p.min(s.len())]).into_owned(),
                None => s.clone(),
            };
            format!("%!{verb}(string={shown})")
        }
        Value::Int(i) => {
            let digits = i.unsigned_abs().to_string();
            let digits = match precision {
                Some(p) if digits.len() < p => {
                    format!("{}{digits}", "0".repeat(p - digits.len()))
                }
                _ => digits,
            };
            let sign = if *i < 0 { "-" } else { "" };
            format!("%!{verb}(int={sign}{digits})")
        }
        other => format!(
            "%!{verb}({}={})",
            other.type_name(),
            other.go_string_nested()
        ),
    }
}

fn format_verb(verb: char, arg: &Value, precision: Option<usize>, flags: &str) -> String {
    match verb {
        'v' => {
            if flags.contains('#') {
                arg.go_string_sharp()
            } else if flags.contains('+') {
                arg.go_string_plus()
            } else {
                arg.go_string_nested()
            }
        }
        's' => match arg {
            Value::Str(s) => match precision {
                // Go precision truncates by bytes.
                Some(p) => String::from_utf8_lossy(&s.as_bytes()[..p.min(s.len())]).into_owned(),
                None => s.clone(),
            },
            // fmt prints composites for %s like %v.
            Value::List(_) | Value::NilList | Value::Map(_) | Value::Struct(_) => {
                arg.go_string_nested()
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        'q' => match arg {
            Value::Str(s) => go_quote(s),
            Value::Int(i) => format!("'{}'", char::from_u32(*i as u32).unwrap_or('\u{fffd}')),
            _ => bad_verb_prec(verb, arg, precision),
        },
        'd' | 'b' | 'o' | 'x' | 'X' => match arg {
            Value::Int(i) => {
                let body = match verb {
                    'd' => i.unsigned_abs().to_string(),
                    'b' => format!("{:b}", i.unsigned_abs()),
                    'o' => format!("{:o}", i.unsigned_abs()),
                    'x' => format!("{:x}", i.unsigned_abs()),
                    _ => format!("{:X}", i.unsigned_abs()),
                };
                let prefix = if flags.contains('#') {
                    match verb {
                        'x' => "0x",
                        'X' => "0X",
                        'o' if *i != 0 => "0",
                        'b' => "0b",
                        _ => "",
                    }
                } else {
                    ""
                };
                let sign = if *i < 0 {
                    "-"
                } else if flags.contains('+') && verb == 'd' {
                    "+"
                } else if flags.contains(' ') && verb == 'd' {
                    " "
                } else {
                    ""
                };
                // Precision = minimum digit count (zero-padded).
                let body = match precision {
                    Some(p) if body.len() < p => {
                        format!("{}{body}", "0".repeat(p - body.len()))
                    }
                    _ => body,
                };
                format!("{sign}{prefix}{body}")
            }
            Value::Str(s) if verb == 'x' || verb == 'X' => {
                let hex: String = s
                    .bytes()
                    .map(|b| {
                        if verb == 'x' {
                            format!("{b:02x}")
                        } else {
                            format!("{b:02X}")
                        }
                    })
                    .collect();
                if flags.contains(' ') {
                    // %# x style spacing is out of scope; plain hex.
                    hex
                } else {
                    hex
                }
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        'f' | 'F' => match arg {
            Value::Float(f) => {
                let body = format!("{:.*}", precision.unwrap_or(6), f.abs());
                float_sign(*f, flags, body)
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        'e' | 'E' => match arg {
            Value::Float(f) => {
                let raw = format!("{:.*e}", precision.unwrap_or(6), f.abs());
                let body = normalize_exponent(&raw);
                let body = if verb == 'E' {
                    body.to_uppercase()
                } else {
                    body
                };
                float_sign(*f, flags, body)
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        'g' | 'G' => match arg {
            Value::Float(f) => {
                let body = match precision {
                    Some(p) => go_float_prec(*f, p),
                    None => go_float(*f),
                };
                let body = if verb == 'G' {
                    body.to_uppercase()
                } else {
                    body
                };
                if flags.contains('+') && !body.starts_with('-') {
                    format!("+{body}")
                } else {
                    body
                }
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        't' => match arg {
            Value::Bool(b) => b.to_string(),
            _ => bad_verb_prec(verb, arg, precision),
        },
        'c' => match arg {
            Value::Int(i) => char::from_u32(*i as u32).unwrap_or('\u{fffd}').to_string(),
            _ => bad_verb_prec(verb, arg, precision),
        },
        'U' => match arg {
            Value::Int(i) => {
                if flags.contains('#') {
                    match char::from_u32(*i as u32) {
                        Some(c) if !c.is_control() => format!("U+{i:04X} '{c}'"),
                        _ => format!("U+{i:04X}"),
                    }
                } else {
                    format!("U+{i:04X}")
                }
            }
            _ => bad_verb_prec(verb, arg, precision),
        },
        _ => bad_verb_prec(verb, arg, precision),
    }
}

fn float_sign(f: f64, flags: &str, body: String) -> String {
    if f.is_sign_negative() && f != 0.0 || (f == 0.0 && f.is_sign_negative()) {
        format!("-{body}")
    } else if flags.contains('+') {
        format!("+{body}")
    } else if flags.contains(' ') {
        format!(" {body}")
    } else {
        body
    }
}

/// Go `%.Pg`: P significant digits, exponent form when the decimal
/// exponent is < -4 or >= P, trailing zeros trimmed.
fn go_float_prec(f: f64, prec: usize) -> String {
    if f == 0.0 {
        return "0".into();
    }
    let prec = prec.max(1);
    // Scientific form with prec-1 fractional digits gives the
    // significant digits and exponent directly.
    let sci = format!("{:.*e}", prec - 1, f);
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i64 = exp.parse().unwrap_or(0);
    if exp < -4 || exp >= prec as i64 {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        format!("{mantissa}e{exp:+03}")
    } else {
        // Fixed form: fractional digits = prec-1-exp.
        let frac = (prec as i64 - 1 - exp).max(0) as usize;
        let fixed = format!("{f:.frac$}");
        if fixed.contains('.') {
            fixed
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string()
        } else {
            fixed
        }
    }
}

/// Go `%q` double-quoted string literal.
pub fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{b}' => out.push_str("\\v"),
            c if c.is_control() => {
                let n = c as u32;
                if n < 0x100 {
                    let _ = write!(out, "\\x{n:02x}");
                } else if n < 0x10000 {
                    let _ = write!(out, "\\u{n:04x}");
                } else {
                    let _ = write!(out, "\\U{n:08x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn apply_width(rendered: &str, flags: &str, width: usize, _verb: char) -> String {
    let len = rendered.chars().count();
    if width <= len {
        return rendered.to_string();
    }
    let pad = width - len;
    if flags.contains('-') {
        format!("{rendered}{}", " ".repeat(pad))
    } else if flags.contains('0') && !rendered.starts_with('%') {
        // Zero pad after any sign/prefix.
        let mut split = 0;
        let bytes = rendered.as_bytes();
        if split < bytes.len() && matches!(bytes[split], b'-' | b'+' | b' ') {
            split += 1;
        }
        if rendered[split..].starts_with("0x")
            || rendered[split..].starts_with("0X")
            || rendered[split..].starts_with("0b")
        {
            split += 2;
        }
        let (head, tail) = rendered.split_at(split);
        format!("{head}{}{tail}", "0".repeat(pad))
    } else {
        format!("{}{rendered}", " ".repeat(pad))
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

fn js_escape(s: &str) -> String {
    // Go text/template `js` builtin (JSEscapeString).
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '&' => out.push_str("\\u0026"),
            '=' => out.push_str("\\u003D"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn url_query_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Parsed template: main node list + `{{define}}` bodies by name.
type ParsedTemplate = (Vec<Node>, HashMap<String, Vec<Node>>);

fn parse_template(template: &str) -> Result<ParsedTemplate, TemplateError> {
    if template.len() > 256_000 {
        return Err(TemplateError::parse("template too large", 0));
    }
    let segments = split_segments(template)?;
    let mut parser = Parser {
        segments,
        pos: 0,
        scopes: vec![std::collections::HashSet::new()],
        range_depth: 0,
    };
    let (nodes, term) = parser.parse_block(true)?;
    if let Some((t, line, column)) = term {
        return Err(TemplateError::parse(format!("unexpected {t}"), line).at(line, column));
    }
    let mut defines = HashMap::new();
    collect_defines(&nodes, &mut defines)?;
    Ok((nodes, defines))
}

/// Parse + render with an injected env lookup (core stays zero-IO;
/// the runtime passes the process environment).
pub fn render_with_env(
    template: &str,
    context: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, TemplateError> {
    let (nodes, defines) = parse_template(template)?;
    let mut exec = Exec {
        root: context.clone(),
        defines,
        env,
        depth: 0,
        iterations: 0,
    };
    let mut scope = Scope {
        dot: context.clone(),
        vars: vec![HashMap::new()],
    };
    let mut out = String::new();
    exec.exec_nodes(&nodes, &mut scope, &mut out)?;
    Ok(out)
}

fn collect_defines(
    nodes: &[Node],
    defines: &mut HashMap<String, Vec<Node>>,
) -> Result<(), TemplateError> {
    for node in nodes {
        match node {
            Node::Define { name, body } => {
                // Go: multiple definition of a template is a parse
                // error (define/block alike).
                if defines.insert(name.clone(), body.clone()).is_some() {
                    return Err(TemplateError::parse(
                        format!("multiple definition of template \"{name}\""),
                        0,
                    ));
                }
                collect_defines(body, defines)?;
            }
            Node::If {
                body, else_body, ..
            } => {
                collect_defines(body, defines)?;
                collect_defines(else_body, defines)?;
            }
            Node::Range {
                body, else_body, ..
            }
            | Node::With {
                body, else_body, ..
            } => {
                collect_defines(body, defines)?;
                collect_defines(else_body, defines)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Render with no env access (`env` yields empty strings).
pub fn render(template: &str, context: &Value) -> Result<String, TemplateError> {
    render_with_env(template, context, &|_| None)
}

/// Parse-only validation (migration scan / save validation).
/// Duplicate definitions are reported here too.
pub fn validate(template: &str) -> Result<(), TemplateError> {
    parse_template(template).map(|_| ())
}

/// Parse + trial-execute against sample contexts (migration scan /
/// save validation, SPEC §3.2). Returns the first failure with its
/// line/column/field location; never blocks startup by itself.
pub fn check_template(
    template: &str,
    samples: &[Value],
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), TemplateError> {
    validate(template)?;
    for sample in samples {
        render_with_env(template, sample, env)?;
    }
    Ok(())
}

/// Constructs that render but may differ from Go in a documented
/// long tail; migration scan surfaces these instead of staying
/// silent. Currently: `%#v` of a struct value (Go prints the
/// concrete type name, which `Value` does not carry).
pub fn lint_warnings(template: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    if template.contains("%#v") {
        warnings.push("printf %#v of a struct value prints without the Go type name".to_string());
    }
    warnings
}

/// Ledger reason code for a template render failure (SPEC §3.1
/// registered addition; the ledger row itself is written by the
/// runtime, line A).
pub const REASON_TEMPLATE_RENDER_FAILED: &str = "template_render_failed";

/// Where a template sits in the notification pipeline; decides the
/// failure policy (SPEC §3.2 / TEMPLATE-PARITY §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateSite {
    /// Message body: failure sends the fallback text.
    Message,
    /// Title: failure sends the fallback title.
    Title,
    /// HTTP header value: failure sends the raw value.
    Header,
    /// HTTP param value: failure sends the raw value.
    Param,
}

impl TemplateSite {
    pub fn as_str(&self) -> &'static str {
        match self {
            TemplateSite::Message => "message",
            TemplateSite::Title => "title",
            TemplateSite::Header => "header",
            TemplateSite::Param => "param",
        }
    }
    /// Header/param values without an action are not templates at
    /// all and pass through untouched (Go renderHTTPKV).
    fn passes_through_plain(&self) -> bool {
        matches!(self, TemplateSite::Header | TemplateSite::Param)
    }
}

/// A template failure in ledger-ready shape: reason code plus the
/// site/field/line/column location for the migration report and
/// the ledger detail (wiring is line A's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateFailure {
    pub reason_code: &'static str,
    pub site: TemplateSite,
    /// Config field the template came from (e.g. `template`,
    /// `title`, `headers.Authorization`), when the caller knows it.
    pub field: Option<String>,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl From<(TemplateSite, Option<String>, TemplateError)> for TemplateFailure {
    fn from((site, field, error): (TemplateSite, Option<String>, TemplateError)) -> Self {
        Self {
            reason_code: REASON_TEMPLATE_RENDER_FAILED,
            site,
            field: field.or(error.field.clone()),
            line: error.line,
            column: error.column,
            message: error.message,
        }
    }
}

/// Result of rendering under the failure policy: the text to send
/// (rendered, fallback, or raw) plus the failure to ledger, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOutcome {
    pub text: String,
    pub failure: Option<TemplateFailure>,
}

impl RenderOutcome {
    pub fn is_fallback(&self) -> bool {
        self.failure.is_some()
    }
}

/// Render under the SPEC §3.2 failure policy:
/// - Message/Title failure → `fallback` text;
/// - Header/Param failure → the raw template value;
/// - Header/Param without `{{` → raw value, no failure.
///
/// The failure (if any) carries `template_render_failed` for the
/// ledger; this function never fails the send itself.
pub fn render_with_policy(
    site: TemplateSite,
    field: Option<&str>,
    template: &str,
    context: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    fallback: &str,
) -> RenderOutcome {
    if site.passes_through_plain() && !template.contains("{{") {
        return RenderOutcome {
            text: template.to_string(),
            failure: None,
        };
    }
    match render_with_env(template, context, env) {
        Ok(text) => RenderOutcome {
            text,
            failure: None,
        },
        Err(error) => RenderOutcome {
            text: match site {
                TemplateSite::Message | TemplateSite::Title => fallback.to_string(),
                TemplateSite::Header | TemplateSite::Param => template.to_string(),
            },
            failure: Some(TemplateFailure::from((
                site,
                field.map(str::to_string),
                error,
            ))),
        },
    }
}

/// Built-in message templates (verbatim Go defaults, vendored from
/// the template-parity corpus). `format`: plaintext|markdown|html.
pub fn builtin_template(format: &str) -> &'static str {
    match format {
        "markdown" => include_str!("../templates/markdown.template"),
        "html" => include_str!("../templates/html.template"),
        _ => include_str!("../templates/plaintext.template"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Value {
        Value::Struct(vec![
            ("Camera".into(), Value::s("front_door")),
            ("Label".into(), Value::s("person")),
            ("HasSnapshot".into(), Value::Bool(true)),
            ("StartTime".into(), Value::Float(1735689600.0)),
            (
                "Zones".into(),
                Value::List(vec![Value::s("yard"), Value::s("porch")]),
            ),
            (
                "Extra".into(),
                Value::Struct(vec![
                    ("CameraName".into(), Value::s("Front Door")),
                    ("LabelList".into(), Value::s("person, car")),
                    (
                        "GenAIObservations".into(),
                        Value::List(vec![Value::s("one"), Value::s("two")]),
                    ),
                ]),
            ),
            (
                "Area".into(),
                Value::Map(vec![("kind".into(), Value::s("driveway"))]),
            ),
        ])
    }

    #[test]
    fn fields_if_len_and_float_shape() {
        let out = render(
            "{{ .Extra.CameraName }} {{ .Label }} {{ if ge (len .Zones) 1 }}zones={{ .Zones }}{{ end }} {{ .StartTime }}",
            &ctx(),
        )
        .unwrap();
        assert_eq!(out, "Front Door person zones=[yard porch] 1.7356896e+09");
    }

    #[test]
    fn pipelines_range_vars_with() {
        let out = render(
            "{{ range $i, $o := .Extra.GenAIObservations }}{{ $i }}:{{ $o }};{{ end }}",
            &ctx(),
        )
        .unwrap();
        assert_eq!(out, "0:one;1:two;");
        let out = render("{{ .Label | printf \"%s!\" }}", &ctx()).unwrap();
        assert_eq!(out, "person!");
        let out = render(
            "{{ with .Extra }}{{ .CameraName }}{{ else }}none{{ end }}",
            &ctx(),
        )
        .unwrap();
        assert_eq!(out, "Front Door");
        let out = render("{{ $x := .Label }}{{ $x = \"car\" }}{{ $x }}", &ctx()).unwrap();
        assert_eq!(out, "car");
    }

    #[test]
    fn env_only_fn_prefix() {
        let env = |k: &str| match k {
            "FN_TOKEN" => Some("secret".to_string()),
            "HOME" => Some("/home/x".to_string()),
            _ => None,
        };
        assert_eq!(
            render_with_env("{{ env \"FN_TOKEN\" }}", &ctx(), &env).unwrap(),
            "secret"
        );
        assert_eq!(
            render_with_env("{{ env \"HOME\" }}", &ctx(), &env).unwrap(),
            ""
        );
        // Documented Go bug shape stays an error.
        assert!(render_with_env("{{ env.Getenv \"FN_X\" }}", &ctx(), &env).is_err());
    }

    #[test]
    fn go_semantics_edges() {
        // len counts bytes.
        assert_eq!(render("{{ len \"有人在门口\" }}", &ctx()).unwrap(), "15");
        // eq int/float errors, no coercion.
        assert!(render("{{ if eq 1 1.0 }}x{{ end }}", &ctx()).is_err());
        // and/or return operand values.
        assert_eq!(
            render("{{ or \"\" \"fallback\" }}", &ctx()).unwrap(),
            "fallback"
        );
        assert_eq!(render("{{ and \"a\" \"b\" }}", &ctx()).unwrap(), "b");
        // Map missing key is <no value>; struct missing field errors.
        assert_eq!(render("{{ .Area.missing }}", &ctx()).unwrap(), "<no value>");
        assert!(render("{{ .Extra.Nope }}", &ctx()).is_err());
        // Sprig never ran in Go: parse error.
        assert!(render("{{ .Camera | upper }}", &ctx()).is_err());
        // Trim markers and comments.
        assert_eq!(render("a {{- /* c */ -}} b", &ctx()).unwrap(), "ab");
        // printf bad verb shape.
        assert_eq!(
            render("{{ printf \"%f\" \"0.92\" }}", &ctx()).unwrap(),
            "%!f(string=0.92)"
        );
    }

    #[test]
    fn define_template_block() {
        let out = render(
            "{{ define \"greet\" }}hi {{ . }}{{ end }}{{ template \"greet\" .Label }}",
            &ctx(),
        )
        .unwrap();
        assert_eq!(out, "hi person");
    }

    #[test]
    fn m2_surface() {
        // and/or short-circuit past erroring operands.
        assert_eq!(
            render("{{ and false .Extra.Nope }}", &ctx()).unwrap(),
            "false"
        );
        assert_eq!(render("{{ or true .Extra.Nope }}", &ctx()).unwrap(), "true");
        // break/continue and range-over-int.
        assert_eq!(
            render(
                "{{ range .Zones }}{{ if eq . \"porch\" }}{{ break }}{{ end }}{{ . }};{{ end }}",
                &ctx()
            )
            .unwrap(),
            "yard;"
        );
        assert_eq!(
            render("{{ range 3 }}{{ . }}{{ end }}", &ctx()).unwrap(),
            "012"
        );
        assert!(render("{{ break }}", &ctx()).is_err());
        // if variable declaration, visible in else.
        assert_eq!(
            render("{{ if $l := .Label }}got {{ $l }}{{ end }}", &ctx()).unwrap(),
            "got person"
        );
        // Literals: hex/octal/binary/underscore/imaginary.
        assert_eq!(
            render(
                "{{ 0x10 }} {{ 0o17 }} {{ 0b101 }} {{ 1_000 }} {{ 1i }}",
                &ctx()
            )
            .unwrap(),
            "16 15 5 1000 (0+1i)"
        );
        // printf explicit indexes, star width, %+v field names.
        assert_eq!(
            render("{{ printf \"%[2]s-%[1]s\" \"a\" \"b\" }}", &ctx()).unwrap(),
            "b-a"
        );
        assert_eq!(
            render("{{ printf \"[%*s]\" 8 .Label }}", &ctx()).unwrap(),
            "[  person]"
        );
        // Invalid (map miss) chains stay <no value>; nil interface
        // field access errors; duplicate define errors.
        assert_eq!(
            render("{{ .Area.nope.deep }}", &ctx()).unwrap(),
            "<no value>"
        );
        assert!(
            render(
                "{{ define \"x\" }}a{{ end }}{{ define \"x\" }}b{{ end }}",
                &ctx()
            )
            .is_err()
        );
        assert!(render("{{ if true }}{{ define \"x\" }}a{{ end }}{{ end }}", &ctx()).is_err());
        // print spacing follows fmt.Sprint.
        assert_eq!(
            render("{{ print 1 2 }}|{{ print \"a\" 1 }}", &ctx()).unwrap(),
            "1 2|a1"
        );
    }

    #[test]
    fn builtin_templates_render() {
        for format in ["plaintext", "markdown", "html"] {
            let out = render(builtin_template(format), &full_ctx()).unwrap();
            assert!(out.contains("Front Door"), "{format}: {out}");
        }
    }

    pub(crate) fn full_ctx() -> Value {
        // Mirrors fixtures/templates/contexts.json "full" shape.
        let extra = Value::Struct(vec![
            ("Audio".into(), Value::s("speech")),
            ("Backfill".into(), Value::Bool(false)),
            ("CameraName".into(), Value::s("Front Door")),
            ("Description".into(), Value::s("a person")),
            ("EventLink".into(), Value::s("https://f.example/clip.mp4")),
            (
                "FormattedTime".into(),
                Value::s("2025-01-01 08:00:00 +0800 CST"),
            ),
            ("FrigateMajorVersion".into(), Value::Int(14)),
            ("GenAIConcerns".into(), Value::s("loitering")),
            ("GenAIConfidence".into(), Value::s("90%")),
            (
                "GenAIObservations".into(),
                Value::List(vec![Value::s("one")]),
            ),
            ("GenAIScene".into(), Value::s("scene")),
            ("GenAISummary".into(), Value::s("summary")),
            ("GenAIThreatLevel".into(), Value::s("Suspicious")),
            ("GenAITitle".into(), Value::s("有人在门口")),
            ("IsGenAIUpdate".into(), Value::Bool(false)),
            ("IsTest".into(), Value::Bool(false)),
            ("LabelList".into(), Value::s("person, car")),
            ("LicensePlateList".into(), Value::s("ABC123")),
            ("LicensePlatePercent".into(), Value::s("87%")),
            ("LocalURL".into(), Value::s("http://frigate:5000")),
            ("PublicURL".into(), Value::s("https://frigate.example.com")),
            ("ReremindCount".into(), Value::Int(0)),
            ("ReremindMax".into(), Value::Int(0)),
            ("ReviewID".into(), Value::s("r1")),
            (
                "ReviewLink".into(),
                Value::s("https://frigate.example.com/review?id=r1"),
            ),
            ("SubLabelList".into(), Value::s("Alice")),
            ("TopScorePercent".into(), Value::s("92%")),
            ("TriggerName".into(), Value::s("")),
            ("TriggerScore".into(), Value::Float(0.0)),
            ("UnixStartTime".into(), Value::Int(1735689600)),
            ("ZoneList".into(), Value::s("porch, yard")),
        ]);
        Value::Struct(vec![
            ("Camera".into(), Value::s("front_door")),
            ("Label".into(), Value::s("person")),
            ("HasClip".into(), Value::Bool(true)),
            ("HasSnapshot".into(), Value::Bool(true)),
            ("Zones".into(), Value::List(vec![Value::s("yard")])),
            ("Extra".into(), extra),
        ])
    }
}
