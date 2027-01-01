//! Go `text/template` subset compatibility layer, M1 minimal usable
//! surface (SPEC §3.2/§5.4 R2 item 4).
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
//! The full differential gate against Go is M2; R2 runs the vendored
//! corpus subset (`fixtures/templates/`) and any construct outside
//! this surface errors explicitly instead of silently diverging.

use std::collections::HashMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Value>),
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
                .unwrap_or(Value::Null)),
            Value::Struct(pairs) => pairs
                .iter()
                .find(|(k, _)| k == field)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| TemplateError::exec(format!("can't evaluate field {field}"))),
            // Go: field access through a nil interface yields
            // <no value>, not an error (missingkey default).
            Value::Null => Ok(Value::Null),
            other => Err(TemplateError::exec(format!(
                "can't evaluate field {field} on {}",
                other.type_name()
            ))),
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "nil",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float64",
            Value::Str(_) => "string",
            Value::List(_) => "slice",
            Value::Map(_) => "map",
            Value::Struct(_) => "struct",
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::Map(m) => !m.is_empty(),
            Value::Struct(_) => true,
        }
    }
    /// Go default `%v` formatting.
    pub fn go_string(&self) -> String {
        match self {
            Value::Null => "<no value>".into(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => go_float(*f),
            Value::Str(s) => s.clone(),
            Value::List(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.go_string()).collect();
                format!("[{}]", inner.join(" "))
            }
            Value::Map(pairs) => {
                let mut sorted: Vec<&(String, Value)> = pairs.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                let inner: Vec<String> = sorted
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", v.go_string()))
                    .collect();
                format!("map[{}]", inner.join(" "))
            }
            Value::Struct(pairs) => {
                let inner: Vec<String> = pairs.iter().map(|(_, v)| v.go_string()).collect();
                format!("{{{}}}", inner.join(" "))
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
        return "0".into();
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
    /// 1-based line in the template, when known.
    pub line: usize,
}

type BlockParse = (Vec<Node>, Option<(String, usize)>);

impl TemplateError {
    fn parse(message: impl Into<String>, line: usize) -> Self {
        Self {
            message: message.into(),
            line,
        }
    }
    fn exec(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            line: 0,
        }
    }
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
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
    Action(Pipeline, usize),
    If {
        branches: Vec<(Pipeline, Vec<Node>)>,
        else_body: Vec<Node>,
        line: usize,
    },
    Range {
        vars: Vec<String>,
        pipeline: Pipeline,
        body: Vec<Node>,
        else_body: Vec<Node>,
        line: usize,
    },
    With {
        vars: Vec<String>,
        pipeline: Pipeline,
        body: Vec<Node>,
        else_body: Vec<Node>,
        line: usize,
    },
    Template {
        name: String,
        pipeline: Option<Pipeline>,
        line: usize,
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
    },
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
            });
        }
        line += before.matches('\n').count();
        // Comment: {{/* ... */}} possibly with trim markers.
        let trimmed = after_open.trim_start();
        if let Some(comment) = trimmed.strip_prefix("/*") {
            let Some(end) = comment.find("*/") else {
                return Err(TemplateError::parse("unclosed comment", line));
            };
            let tail = &comment[end + 2..];
            let tail = tail.trim_start();
            let (trim_right, tail) = match tail.strip_prefix('-') {
                Some(s) => (true, s),
                None => (false, tail),
            };
            let Some(tail) = tail.strip_prefix("}}") else {
                return Err(TemplateError::parse("comment not closed with }}", line));
            };
            trim_next_left = trim_right;
            line += rest[..rest.len() - tail.len()].matches('\n').count()
                - before.matches('\n').count();
            rest = tail;
            continue;
        }
        let Some(end) = after_open.find("}}") else {
            return Err(TemplateError::parse("unclosed action", line));
        };
        let mut action = &after_open[..end];
        if let Some(stripped) = action.strip_suffix('-') {
            trim_next_left = true;
            action = stripped;
        }
        segments.push(Segment {
            text: None,
            action: Some(action.trim().to_string()),
            line,
        });
        line += action.matches('\n').count();
        rest = &after_open[end + 2..];
    }
    Ok(segments)
}

/// Tokenize one action body.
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
            '"' => {
                let mut j = i + 1;
                let mut out = String::new();
                loop {
                    let Some(&ch) = chars.get(j) else {
                        return Err(TemplateError::parse("unterminated string", line));
                    };
                    if ch == '"' {
                        break;
                    }
                    if ch == '\\' {
                        let esc = chars.get(j + 1).copied().unwrap_or('\\');
                        match esc {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'r' => out.push('\r'),
                            '\\' => out.push('\\'),
                            '"' => out.push('"'),
                            'x' => {
                                let hex: String =
                                    chars[j + 2..(j + 4).min(chars.len())].iter().collect();
                                if let Ok(n) = u8::from_str_radix(&hex, 16) {
                                    out.push(n as char);
                                }
                                j += 2;
                            }
                            'u' => {
                                let hex: String =
                                    chars[j + 2..(j + 6).min(chars.len())].iter().collect();
                                if let Some(ch) =
                                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                                {
                                    out.push(ch);
                                }
                                j += 4;
                            }
                            other => out.push(other),
                        }
                        j += 2;
                    } else {
                        out.push(ch);
                        j += 1;
                    }
                }
                tokens.push(format!("\"{out}\""));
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
                    out.push(ch);
                    j += 1;
                }
                tokens.push(format!("`{out}`"));
                i = j + 1;
            }
            '\'' => {
                // Char literal; Go treats it as a rune (int).
                let mut j = i + 1;
                let mut out = String::new();
                loop {
                    let Some(&ch) = chars.get(j) else {
                        return Err(TemplateError::parse("unterminated char literal", line));
                    };
                    if ch == '\'' {
                        break;
                    }
                    if ch == '\\' {
                        out.push(chars.get(j + 1).copied().unwrap_or('\\'));
                        j += 2;
                    } else {
                        out.push(ch);
                        j += 1;
                    }
                    if j - i > 4 {
                        break;
                    }
                }
                tokens.push(format!("'{out}'"));
                i = j + 1;
            }
            _ => {
                let mut j = i;
                while j < chars.len()
                    && !chars[j].is_whitespace()
                    && !matches!(chars[j], '|' | '(' | ')' | ',')
                {
                    // Stop before := or a trailing = assignment marker
                    // only when it starts a separate token.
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
    if let Ok(i) = token.parse::<i64>() {
        return Ok(Operand::Literal(Value::Int(i)));
    }
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        if let Ok(i) = i64::from_str_radix(hex, 16) {
            return Ok(Operand::Literal(Value::Int(i)));
        }
    }
    if token.chars().next().is_some_and(|c| c.is_ascii_digit())
        || (token.starts_with('-') && token.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
    {
        if let Ok(f) = token.parse::<f64>() {
            return Ok(Operand::Literal(Value::Float(f)));
        }
    }
    if token == "." {
        return Ok(Operand::Field {
            base: Base::Dot,
            path: vec![],
        });
    }
    if let Some(rest) = token.strip_prefix('.') {
        if rest.is_empty() || !rest.chars().next().unwrap().is_alphabetic() && rest != "_" {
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
                        if !rest.is_empty() {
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

fn parse_pipeline_tokens(tokens: &[String], line: usize) -> Result<Pipeline, TemplateError> {
    let mut parser = TokenParser {
        tokens: tokens.to_vec(),
        pos: 0,
        line,
    };
    let pipeline = parser.parse_pipeline()?;
    if parser.pos != parser.tokens.len() {
        return Err(TemplateError::parse("unexpected trailing tokens", line));
    }
    Ok(pipeline)
}

/// Split `{{range $i, $v := pipeline}}` style heads.
fn split_vars(tokens: &[String]) -> (Vec<String>, &[String]) {
    if let Some(pos) = tokens.iter().position(|t| t == ":=" || t == "=") {
        let vars: Vec<String> = tokens[..pos]
            .iter()
            .filter(|t| *t != ",")
            .map(|t| t.trim_start_matches('$').to_string())
            .collect();
        if vars.iter().all(|v| !v.is_empty()) && !vars.is_empty() {
            return (vars, &tokens[pos + 1..]);
        }
    }
    (vec![], tokens)
}

struct Parser {
    segments: Vec<Segment>,
    pos: usize,
}

impl Parser {
    /// Parse nodes until `end`/`else` (returned as terminator).
    fn parse_block(&mut self) -> Result<BlockParse, TemplateError> {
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
            let tokens = tokenize(&action, line)?;
            let head = tokens.first().map(String::as_str).unwrap_or("");
            match head {
                "end" => {
                    self.pos += 1;
                    return Ok((nodes, Some(("end".into(), line))));
                }
                "else" => {
                    // Caller consumes the else segment itself.
                    return Ok((nodes, Some((action, line))));
                }
                "if" => {
                    self.pos += 1;
                    nodes.push(self.parse_if(&tokens[1..], line)?);
                }
                "range" | "with" => {
                    self.pos += 1;
                    nodes.push(self.parse_range_with(head, &tokens[1..], line)?);
                }
                "define" => {
                    self.pos += 1;
                    let name = string_literal(tokens.get(1), line, "define")?;
                    let (body, term) = self.parse_block()?;
                    expect_end(term, line, "define")?;
                    nodes.push(Node::Define { name, body });
                }
                "template" | "block" => {
                    self.pos += 1;
                    let name = string_literal(tokens.get(1), line, head)?;
                    let pipeline = if tokens.len() > 2 {
                        Some(parse_pipeline_tokens(&tokens[2..], line)?)
                    } else {
                        None
                    };
                    if head == "block" {
                        let (body, term) = self.parse_block()?;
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
                    });
                }
                _ => {
                    self.pos += 1;
                    // Variable declaration / assignment?
                    if head.starts_with('$') && tokens.get(1).is_some_and(|t| t == ":=" || t == "=")
                    {
                        let var = head.trim_start_matches('$').to_string();
                        let pipeline = parse_pipeline_tokens(&tokens[2..], line)?;
                        nodes.push(Node::Assign {
                            var,
                            pipeline,
                            declare: tokens[1] == ":=",
                            line,
                        });
                    } else {
                        let pipeline = parse_pipeline_tokens(&tokens, line)?;
                        nodes.push(Node::Action(pipeline, line));
                    }
                }
            }
        }
        Ok((nodes, None))
    }

    fn parse_if(&mut self, cond_tokens: &[String], line: usize) -> Result<Node, TemplateError> {
        let mut branches = Vec::new();
        let cond = parse_pipeline_tokens(cond_tokens, line)?;
        let (body, term) = self.parse_block()?;
        branches.push((cond, body));
        let mut else_body = Vec::new();
        match term {
            Some((t, _)) if t == "end" => {}
            Some((t, else_line)) if t.starts_with("else") => {
                // Consume the else segment.
                self.pos += 1;
                let tokens = tokenize(&t, else_line)?;
                if tokens.get(1).map(String::as_str) == Some("if") {
                    // else if: recurse as nested if in else body.
                    let nested = self.parse_if(&tokens[2..], else_line)?;
                    else_body = vec![nested];
                } else {
                    let (body, term) = self.parse_block()?;
                    expect_end(term, line, "if")?;
                    else_body = body;
                }
            }
            _ => {
                return Err(TemplateError::parse(
                    "unexpected EOF; expected {{end}}",
                    line,
                ));
            }
        }
        Ok(Node::If {
            branches,
            else_body,
            line,
        })
    }

    fn parse_range_with(
        &mut self,
        kind: &str,
        rest: &[String],
        line: usize,
    ) -> Result<Node, TemplateError> {
        let (vars, pipeline_tokens) = split_vars(rest);
        let pipeline = parse_pipeline_tokens(pipeline_tokens, line)?;
        let (body, term) = self.parse_block()?;
        let mut else_body = Vec::new();
        match term {
            Some((t, _)) if t == "end" => {}
            Some((t, _)) if t.starts_with("else") => {
                self.pos += 1;
                let (body, term) = self.parse_block()?;
                expect_end(term, line, kind)?;
                else_body = body;
            }
            _ => {
                return Err(TemplateError::parse(
                    "unexpected EOF; expected {{end}}",
                    line,
                ));
            }
        }
        if kind == "range" {
            Ok(Node::Range {
                vars,
                pipeline,
                body,
                else_body,
                line,
            })
        } else {
            Ok(Node::With {
                vars,
                pipeline,
                body,
                else_body,
                line,
            })
        }
    }
}

fn expect_end(term: Option<(String, usize)>, line: usize, what: &str) -> Result<(), TemplateError> {
    match term {
        Some((t, _)) if t == "end" => Ok(()),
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
    fn set(&mut self, var: &str, value: Value, declare: bool) {
        if !declare {
            for frame in self.vars.iter_mut().rev() {
                if frame.contains_key(var) {
                    frame.insert(var.to_string(), value);
                    return;
                }
            }
        }
        if let Some(frame) = self.vars.last_mut() {
            frame.insert(var.to_string(), value);
        }
    }
}

impl Exec<'_> {
    fn exec_nodes(
        &mut self,
        nodes: &[Node],
        scope: &mut Scope,
        out: &mut String,
    ) -> Result<(), TemplateError> {
        if out.len() > 1_000_000 {
            return Err(TemplateError::exec("template output too large"));
        }
        for node in nodes {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Action(pipeline, line) => {
                    let value = self.eval_pipeline(pipeline, scope).map_err(|mut e| {
                        if e.line == 0 {
                            e.line = *line;
                        }
                        e
                    })?;
                    // Go prints nothing for a nil pipeline result from
                    // a function like `template`; values print %v.
                    out.push_str(&value.go_string());
                }
                Node::Assign {
                    var,
                    pipeline,
                    declare,
                    line,
                } => {
                    let value = self.eval_pipeline(pipeline, scope).map_err(|mut e| {
                        if e.line == 0 {
                            e.line = *line;
                        }
                        e
                    })?;
                    scope.set(var, value, *declare);
                }
                Node::If {
                    branches,
                    else_body,
                    ..
                } => {
                    let mut done = false;
                    for (cond, body) in branches {
                        if self.eval_pipeline(cond, scope)?.truthy() {
                            scope.vars.push(HashMap::new());
                            let r = self.exec_nodes(body, scope, out);
                            scope.vars.pop();
                            r?;
                            done = true;
                            break;
                        }
                    }
                    if !done {
                        scope.vars.push(HashMap::new());
                        let r = self.exec_nodes(else_body, scope, out);
                        scope.vars.pop();
                        r?;
                    }
                }
                Node::Range {
                    vars,
                    pipeline,
                    body,
                    else_body,
                    line,
                } => {
                    let value = self.eval_pipeline(pipeline, scope)?;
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
                        Value::Null => Vec::new(),
                        other => {
                            return Err(TemplateError {
                                message: format!("range can't iterate over {}", other.type_name()),
                                line: *line,
                            });
                        }
                    };
                    if items.is_empty() {
                        scope.vars.push(HashMap::new());
                        let r = self.exec_nodes(else_body, scope, out);
                        scope.vars.pop();
                        r?;
                    } else {
                        for (key, item) in items {
                            let saved_dot = scope.dot.clone();
                            scope.dot = item.clone();
                            let mut frame = HashMap::new();
                            match vars.len() {
                                1 => {
                                    frame.insert(vars[0].clone(), item.clone());
                                }
                                2 => {
                                    frame.insert(vars[0].clone(), key);
                                    frame.insert(vars[1].clone(), item.clone());
                                }
                                _ => {}
                            }
                            scope.vars.push(frame);
                            let r = self.exec_nodes(body, scope, out);
                            scope.vars.pop();
                            scope.dot = saved_dot;
                            r?;
                        }
                    }
                }
                Node::With {
                    vars,
                    pipeline,
                    body,
                    else_body,
                    ..
                } => {
                    let value = self.eval_pipeline(pipeline, scope)?;
                    if value.truthy() {
                        let saved_dot = scope.dot.clone();
                        scope.dot = value.clone();
                        let mut frame = HashMap::new();
                        if vars.len() == 1 {
                            frame.insert(vars[0].clone(), value);
                        }
                        scope.vars.push(frame);
                        let r = self.exec_nodes(body, scope, out);
                        scope.vars.pop();
                        scope.dot = saved_dot;
                        r?;
                    } else {
                        scope.vars.push(HashMap::new());
                        let r = self.exec_nodes(else_body, scope, out);
                        scope.vars.pop();
                        r?;
                    }
                }
                Node::Template {
                    name,
                    pipeline,
                    line,
                } => {
                    let body = self.defines.get(name).cloned().ok_or_else(|| {
                        TemplateError::parse(format!("template \"{name}\" not defined"), *line)
                    })?;
                    if self.depth > 50 {
                        return Err(TemplateError::exec("template recursion too deep"));
                    }
                    let dot = match pipeline {
                        Some(p) => self.eval_pipeline(p, scope)?,
                        None => Value::Null,
                    };
                    let mut inner = Scope {
                        dot,
                        vars: vec![HashMap::new()],
                    };
                    self.depth += 1;
                    let r = self.exec_nodes(&body, &mut inner, out);
                    self.depth -= 1;
                    r?;
                }
                Node::Define { .. } => {}
            }
        }
        Ok(())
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
        Ok(current.unwrap_or(Value::Null))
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
                            "env argument must be a string, got {}",
                            other.type_name()
                        )));
                    }
                };
                // Only FN_ prefixed names are readable (Go includeenv).
                if !key.starts_with("FN_") {
                    return Ok(Value::Str(String::new()));
                }
                Ok(Value::Str((self.env)(&key).unwrap_or_default()))
            }
            "and" => {
                // Returns first falsy operand, else the last.
                let mut last = Value::Bool(true);
                for arg in args {
                    last = arg.clone();
                    if !arg.truthy() {
                        return Ok(arg);
                    }
                }
                Ok(last)
            }
            "or" => {
                let mut last = Value::Bool(false);
                for arg in args {
                    last = arg.clone();
                    if arg.truthy() {
                        return Ok(arg);
                    }
                }
                Ok(last)
            }
            "not" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Bool(!args[0].truthy()))
            }
            "len" => {
                expect_args(name, &args, 1)?;
                match &args[0] {
                    Value::Str(s) => Ok(Value::Int(s.len() as i64)), // bytes, Go parity
                    Value::List(l) => Ok(Value::Int(l.len() as i64)),
                    Value::Map(m) => Ok(Value::Int(m.len() as i64)),
                    Value::Null => Ok(Value::Int(0)),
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
                        (Value::Null, _) => Value::Null,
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
                if args.is_empty() {
                    return Err(TemplateError::exec("slice needs an argument"));
                }
                match &args[0] {
                    Value::List(items) => {
                        let start = int_arg(&args, 1).unwrap_or(0).max(0) as usize;
                        let end = int_arg(&args, 2)
                            .map(|e| (e.max(0) as usize).min(items.len()))
                            .unwrap_or(items.len());
                        if start > end || start > items.len() {
                            return Err(TemplateError::exec("slice bounds out of range"));
                        }
                        Ok(Value::List(items[start..end].to_vec()))
                    }
                    other => Err(TemplateError::exec(format!(
                        "slice of type {}",
                        other.type_name()
                    ))),
                }
            }
            "print" => Ok(Value::Str(
                args.iter()
                    .map(|a| a.go_string())
                    .collect::<Vec<_>>()
                    .join(""),
            )),
            "println" => Ok(Value::Str(format!(
                "{}\n",
                args.iter()
                    .map(|a| a.go_string())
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
                Ok(Value::Str(html_escape(&args[0].go_string())))
            }
            "js" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Str(js_escape(&args[0].go_string())))
            }
            "urlquery" => {
                expect_args(name, &args, 1)?;
                Ok(Value::Str(url_query_escape(&args[0].go_string())))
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
                            "call of {func}: not a callable template value"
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

fn int_arg(args: &[Value], idx: usize) -> Option<i64> {
    match args.get(idx) {
        Some(Value::Int(i)) => Some(*i),
        _ => None,
    }
}

fn compare(op: &str, args: &[Value]) -> Result<Value, TemplateError> {
    if args.len() < 2 {
        return Err(TemplateError::exec(format!(
            "{op} needs at least 2 arguments"
        )));
    }
    // eq/ne accept multiple right-hand values in Go.
    if op == "eq" || op == "ne" {
        let mut any_equal = false;
        for other in &args[1..] {
            if values_equal(&args[0], other)? {
                any_equal = true;
            }
        }
        return Ok(Value::Bool(if op == "eq" { any_equal } else { !any_equal }));
    }
    expect_args(op, args, 2)?;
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
        (Value::Str(x), Value::Str(y)) => Ok(x == y),
        (Value::Bool(x), Value::Bool(y)) => Ok(x == y),
        (Value::Null, Value::Null) => Ok(true),
        (Value::Int(_), Value::Float(_)) | (Value::Float(_), Value::Int(_)) => Err(
            TemplateError::exec("incompatible types for comparison: int and float64"),
        ),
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
        (Value::Int(_), Value::Float(_)) | (Value::Float(_), Value::Int(_)) => Err(
            TemplateError::exec("incompatible types for comparison: int and float64"),
        ),
        _ => Err(TemplateError::exec(format!(
            "incompatible types for comparison: {} and {}",
            a.type_name(),
            b.type_name()
        ))),
    }
}

/// Minimal Go `fmt` printf: %v %s %d %f %e %g %q %t %x %% with
/// flags/width/precision basics and Go bad-verb shape `%!f(string=x)`.
pub fn go_printf(format: &str, args: &[Value]) -> String {
    let mut out = String::new();
    let chars: Vec<char> = format.chars().collect();
    let mut i = 0;
    let mut arg_idx = 0;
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
        let mut flags = String::new();
        while j < chars.len() && "+-# 0".contains(chars[j]) {
            flags.push(chars[j]);
            j += 1;
        }
        let mut width = String::new();
        while j < chars.len() && chars[j].is_ascii_digit() {
            width.push(chars[j]);
            j += 1;
        }
        let mut precision: Option<usize> = None;
        if chars.get(j) == Some(&'.') {
            j += 1;
            let mut p = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                p.push(chars[j]);
                j += 1;
            }
            precision = p.parse().ok();
        }
        let Some(&verb) = chars.get(j) else {
            out.push_str("%!(NOVERB)");
            break;
        };
        j += 1;
        let Some(arg) = args.get(arg_idx) else {
            let _ = write!(out, "%!{verb}(MISSING)");
            i = j;
            continue;
        };
        arg_idx += 1;
        let rendered = format_verb(verb, arg, precision);
        out.push_str(&apply_width(&rendered, &flags, width.parse().unwrap_or(0)));
        i = j;
    }
    if arg_idx < args.len() {
        let extra: Vec<String> = args[arg_idx..]
            .iter()
            .map(|a| format!("{}={}", a.type_name(), a.go_string()))
            .collect();
        let _ = write!(out, "%!(EXTRA {})", extra.join(", "));
    }
    out
}

fn format_verb(verb: char, arg: &Value, precision: Option<usize>) -> String {
    let bad = |arg: &Value| format!("%!{verb}({}={})", arg.type_name(), arg.go_string());
    match verb {
        'v' => arg.go_string(),
        's' => match arg {
            Value::Str(s) => match precision {
                Some(p) => s.chars().take(p).collect(),
                None => s.clone(),
            },
            _ => bad(arg),
        },
        'q' => match arg {
            Value::Str(s) => format!("{s:?}"),
            Value::Int(i) => format!("'{}'", char::from_u32(*i as u32).unwrap_or('�')),
            _ => bad(arg),
        },
        'd' | 'b' | 'o' | 'x' | 'X' => match arg {
            Value::Int(i) => match verb {
                'd' => i.to_string(),
                'b' => format!("{i:b}"),
                'o' => format!("{i:o}"),
                'x' => format!("{i:x}"),
                _ => format!("{i:X}"),
            },
            Value::Str(s) if verb == 'x' => s.bytes().map(|b| format!("{b:02x}")).collect(),
            _ => bad(arg),
        },
        'f' | 'F' => match arg {
            Value::Float(f) => format!("{:.*}", precision.unwrap_or(6), f),
            Value::Int(i) => bad(&Value::Int(*i)),
            _ => bad(arg),
        },
        'e' | 'E' => match arg {
            Value::Float(f) => {
                let s = format!("{:.*e}", precision.unwrap_or(6), f);
                if verb == 'E' { s.to_uppercase() } else { s }
            }
            _ => bad(arg),
        },
        'g' | 'G' => match arg {
            Value::Float(f) => {
                let s = match precision {
                    Some(p) => format!("{f:.p$}"),
                    None => go_float(*f),
                };
                if verb == 'G' { s.to_uppercase() } else { s }
            }
            _ => bad(arg),
        },
        't' => match arg {
            Value::Bool(b) => b.to_string(),
            _ => bad(arg),
        },
        'c' => match arg {
            Value::Int(i) => char::from_u32(*i as u32).unwrap_or('�').to_string(),
            _ => bad(arg),
        },
        _ => bad(arg),
    }
}

fn apply_width(rendered: &str, flags: &str, width: usize) -> String {
    let len = rendered.chars().count();
    if width <= len || width > 10_000 {
        return rendered.to_string();
    }
    let pad = width - len;
    if flags.contains('-') {
        format!("{rendered}{}", " ".repeat(pad))
    } else if flags.contains('0') && !rendered.starts_with('%') {
        if let Some(rest) = rendered.strip_prefix('-') {
            format!("-{}{rest}", "0".repeat(pad))
        } else {
            format!("{}{rendered}", "0".repeat(pad))
        }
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
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\'', "\\'")
        .replace('<', "\\u003C")
        .replace('>', "\\u003E")
        .replace('&', "\\u0026")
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

/// Parse + render with an injected env lookup (core stays zero-IO;
/// the runtime passes the process environment).
pub fn render_with_env(
    template: &str,
    context: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, TemplateError> {
    if template.len() > 256_000 {
        return Err(TemplateError::parse("template too large", 0));
    }
    let segments = split_segments(template)?;
    let mut parser = Parser { segments, pos: 0 };
    let (nodes, term) = parser.parse_block()?;
    if let Some((t, line)) = term {
        return Err(TemplateError::parse(format!("unexpected {t}"), line));
    }
    let mut defines = HashMap::new();
    collect_defines(&nodes, &mut defines);
    let mut exec = Exec {
        root: context.clone(),
        defines,
        env,
        depth: 0,
    };
    let mut scope = Scope {
        dot: context.clone(),
        vars: vec![HashMap::new()],
    };
    let mut out = String::new();
    exec.exec_nodes(&nodes, &mut scope, &mut out)?;
    Ok(out)
}

fn collect_defines(nodes: &[Node], defines: &mut HashMap<String, Vec<Node>>) {
    for node in nodes {
        match node {
            Node::Define { name, body } => {
                defines.insert(name.clone(), body.clone());
                collect_defines(body, defines);
            }
            Node::If {
                branches,
                else_body,
                ..
            } => {
                for (_, body) in branches {
                    collect_defines(body, defines);
                }
                collect_defines(else_body, defines);
            }
            Node::Range {
                body, else_body, ..
            }
            | Node::With {
                body, else_body, ..
            } => {
                collect_defines(body, defines);
                collect_defines(else_body, defines);
            }
            _ => {}
        }
    }
}

/// Render with no env access (`env` yields empty strings).
pub fn render(template: &str, context: &Value) -> Result<String, TemplateError> {
    render_with_env(template, context, &|_| None)
}

/// Parse-only validation (migration scan / save validation).
pub fn validate(template: &str) -> Result<(), TemplateError> {
    let segments = split_segments(template)?;
    let mut parser = Parser { segments, pos: 0 };
    let (_, term) = parser.parse_block()?;
    if let Some((t, line)) = term {
        return Err(TemplateError::parse(format!("unexpected {t}"), line));
    }
    Ok(())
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
