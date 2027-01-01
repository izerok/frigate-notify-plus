//! Old-config reading with zero-loss preservation (SPEC §4.3/§6.1).
//!
//! Three layers, deliberately separate:
//! - DOM (`noyalib` compat Value): every key in the file, known or not,
//!   in file order. This is the preservation layer.
//! - CST (`noyalib::cst::Document`): scalar/structural patch edits that
//!   keep comments and formatting. On any CST failure the write falls
//!   back to a DOM rewrite and the outcome says so (comments are then
//!   lost; SPEC §6.3 exception 1) — never silently.
//! - Typed view ([`typed`]): the M1 surface with effective defaults,
//!   derived from file DOM + `FN_*__` env overrides. Env values never
//!   get written back into the file.

pub mod patch;
pub mod registry;
pub mod report;
pub mod typed;
pub mod validate;

use serde::Serialize;
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub use patch::{PatchError, PatchOutcome, PatchRequest};
pub use report::MigrationReport;
pub use typed::TypedConfig;
pub use validate::Validation;

#[derive(Debug)]
pub enum ConfigError {
    Parse(String),
    Io(std::io::Error),
    NotMapping,
    MergeKey(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "config parse error: {m}"),
            Self::Io(e) => write!(f, "config io error: {e}"),
            Self::NotMapping => write!(f, "config root is not a mapping"),
            Self::MergeKey(p) => {
                write!(
                    f,
                    "YAML merge key << at {p} is not expanded; refusing to guess"
                )
            }
        }
    }
}
impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, Serialize)]
pub struct EnvOverride {
    pub var: String,
    /// Dotted config path the variable manages, e.g. `frigate.mqtt.port`.
    pub path: String,
    /// Parsed value; never serialized (may be a secret).
    #[serde(skip)]
    pub value: Json,
}

#[derive(Debug, Clone)]
pub struct ConfigDoc {
    /// File text as last read/written (CST edits start from this).
    pub source: String,
    /// File DOM as JSON (order-preserving via noyalib round-trip; the
    /// JSON view itself is key-sorted, order lives in `source`/DOM emit).
    pub file: Json,
    /// file + env overrides; the typed view reads this.
    pub effective: Json,
    pub env_overrides: Vec<EnvOverride>,
    pub path: Option<PathBuf>,
    /// Set when the last write fell back from CST to DOM rewrite.
    pub last_write_fallback: Option<String>,
}

impl ConfigDoc {
    pub fn load_str(source: &str, env: &[(String, String)]) -> Result<Self, ConfigError> {
        let dom: noyalib::compat::serde_yaml::Value = noyalib::compat::serde_yaml::from_str(source)
            .map_err(|e| ConfigError::Parse(e.to_string()))?;
        let file = yaml_to_json(&dom);
        let file = if file.is_null() {
            Json::Object(Map::new())
        } else {
            file
        };
        if !file.is_object() {
            return Err(ConfigError::NotMapping);
        }
        if let Some(p) = find_merge_key(&file, "") {
            return Err(ConfigError::MergeKey(p));
        }
        let mut effective = file.clone();
        let mut env_overrides = Vec::new();
        for (var, raw) in env {
            if let Some((path, value)) = parse_env_var(var, raw) {
                set_json_path(&mut effective, &split_dotted(&path), value.clone());
                env_overrides.push(EnvOverride {
                    var: var.clone(),
                    path,
                    value,
                });
            }
        }
        Ok(Self {
            source: source.to_string(),
            file,
            effective,
            env_overrides,
            path: None,
            last_write_fallback: None,
        })
    }

    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        let source = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(ConfigError::Io(e)),
        };
        let mut doc = Self::load_str(&source, &collect_env())?;
        doc.path = Some(path.to_path_buf());
        Ok(doc)
    }

    pub fn typed(&self) -> TypedConfig {
        typed::typed_from_effective(&self.effective)
    }

    pub fn validate(&self) -> Validation {
        validate::validate(&self.typed(), &self.effective)
    }

    /// Optimistic-lock token: SHA-256 of the canonical JSON of the file
    /// DOM (same口径 family as Go `VersionOf`; byte-identical tokens
    /// with Go are not promised, stale detection is).
    pub fn version_token(&self) -> String {
        version_token_of(&self.file)
    }

    pub fn unknown_keys(&self) -> Vec<String> {
        unknown_keys_of(&self.file)
    }

    pub fn new_keys_present(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_paths(&self.file, "", &mut |path| {
            if registry::NEW_KEY_PATTERNS.contains(&pattern_of(path).as_str())
                && !out.contains(&path.to_string())
            {
                out.push(path.to_string());
            }
        });
        out
    }

    /// Masked file DOM for API reads: secrets become `{"set": bool}`.
    pub fn masked_file(&self) -> Json {
        mask_secrets(&self.file)
    }

    pub fn env_managed_paths(&self) -> Vec<String> {
        self.env_overrides.iter().map(|e| e.path.clone()).collect()
    }
}

pub fn version_token_of(file: &Json) -> String {
    let canonical = canonical_json(file);
    let mut h = Sha256::new();
    h.update(canonical.as_bytes());
    hex(&h.finalize())
}

pub fn canonical_json(v: &Json) -> String {
    match v {
        Json::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap(),
                        canonical_json(&m[*k])
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Json::Array(a) => {
            let inner: Vec<String> = a.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f == f.trunc() && f.abs() < 9e15 {
                    format!("{}", f as i64)
                } else {
                    format!("{f}")
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `FN_FRIGATE__MQTT__PORT=1884` -> (`frigate.mqtt.port`, 1884).
/// `;` splits lists; `*headers*` parses `K: V;K2: V2` (Go processENV).
/// Values pointing at `/run/secrets/...` are read from that file.
/// `FN_CONFIGFILE`/`FN_DATA_DIR` locate files; they are not config keys.
pub fn parse_env_var(var: &str, raw: &str) -> Option<(String, Json)> {
    let rest = var.strip_prefix("FN_")?;
    if matches!(rest, "CONFIGFILE" | "DATA_DIR") || !rest.contains("__") {
        return None;
    }
    let path = rest
        .split("__")
        .map(|p| p.to_lowercase())
        .collect::<Vec<_>>()
        .join(".");
    let mut value = raw.to_string();
    if value.starts_with("/run/secrets/") {
        if let Ok(contents) = std::fs::read_to_string(&value) {
            value = contents.trim_end_matches(['\n', '\r']).to_string();
        }
    }
    let json = if path.contains("headers") {
        let mut list = Vec::new();
        for part in value.split(';') {
            if let Some((k, v)) = part.split_once(':') {
                let mut m = Map::new();
                m.insert(k.trim().to_string(), Json::String(v.trim().to_string()));
                list.push(Json::Object(m));
            }
        }
        Json::Array(list)
    } else if value.contains(';') {
        Json::Array(
            value
                .split(';')
                .map(|p| Json::String(p.to_string()))
                .collect(),
        )
    } else if let Ok(b) = value.parse::<bool>() {
        Json::Bool(b)
    } else if let Ok(i) = value.parse::<i64>() {
        Json::from(i)
    } else if let Ok(f) = value.parse::<f64>() {
        if value.chars().any(|c| c == '.' || c == 'e' || c == 'E') {
            serde_json::Number::from_f64(f)
                .map(Json::Number)
                .unwrap_or(Json::String(value))
        } else {
            Json::String(value)
        }
    } else {
        Json::String(value)
    };
    Some((path, json))
}

pub fn collect_env() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("FN_"))
        .collect();
    // Docker secrets directory: FN_* files, env wins on duplicates.
    if let Ok(entries) = std::fs::read_dir("/run/secrets") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("FN_") && !out.iter().any(|(k, _)| *k == name) {
                if let Ok(contents) = std::fs::read_to_string(entry.path()) {
                    out.push((name, contents.trim_end_matches(['\n', '\r']).to_string()));
                }
            }
        }
    }
    out.sort();
    out
}

/// One path segment: mapping key or sequence index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Idx(usize),
}

/// Parse `alerts.telegram[0].enabled` (also accepts `alerts.telegram.0.enabled`).
pub fn parse_path(path: &str) -> Option<Vec<Seg>> {
    let mut segs = Vec::new();
    for part in path.split('.') {
        if part.is_empty() {
            return None;
        }
        let mut rest = part;
        // leading key before any [i]
        let bracket = rest.find('[').unwrap_or(rest.len());
        let (key, tail) = rest.split_at(bracket);
        if !key.is_empty() {
            if let Ok(idx) = key.parse::<usize>() {
                if segs.is_empty() {
                    return None;
                }
                segs.push(Seg::Idx(idx));
            } else {
                segs.push(Seg::Key(key.to_string()));
            }
        }
        rest = tail;
        while !rest.is_empty() {
            let close = rest.find(']')?;
            let inner = &rest[1..close];
            segs.push(Seg::Idx(inner.parse().ok()?));
            rest = &rest[close + 1..];
            if !rest.is_empty() && !rest.starts_with('[') {
                return None;
            }
        }
    }
    if segs.is_empty() { None } else { Some(segs) }
}

pub fn segs_to_path(segs: &[Seg]) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg {
            Seg::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Seg::Idx(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

/// Registry pattern form: indices become `[]`.
pub fn pattern_of(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '[' {
            out.push_str("[]");
            for c2 in chars.by_ref() {
                if c2 == ']' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn split_dotted(path: &str) -> Vec<Seg> {
    parse_path(path).unwrap_or_default()
}

pub fn get_json_path<'a>(v: &'a Json, segs: &[Seg]) -> Option<&'a Json> {
    let mut cur = v;
    for seg in segs {
        cur = match seg {
            Seg::Key(k) => cur.get(k.as_str())?,
            Seg::Idx(i) => cur.get(*i)?,
        };
    }
    Some(cur)
}

/// Set a value, creating intermediate mappings/sequences as needed.
/// Sequence index == len appends; index > len pads with nulls (callers
/// validate indices before this for profile arrays).
pub fn set_json_path(v: &mut Json, segs: &[Seg], value: Json) {
    if segs.is_empty() {
        *v = value;
        return;
    }
    match &segs[0] {
        Seg::Key(k) => {
            if !v.is_object() {
                *v = Json::Object(Map::new());
            }
            let obj = v.as_object_mut().unwrap();
            if segs.len() == 1 {
                obj.insert(k.clone(), value);
            } else {
                let entry = obj.entry(k.clone()).or_insert(Json::Null);
                set_json_path(entry, &segs[1..], value);
            }
        }
        Seg::Idx(i) => {
            if !v.is_array() {
                *v = Json::Array(Vec::new());
            }
            let arr = v.as_array_mut().unwrap();
            while arr.len() <= *i {
                arr.push(Json::Null);
            }
            if segs.len() == 1 {
                arr[*i] = value;
            } else {
                set_json_path(&mut arr[*i], &segs[1..], value);
            }
        }
    }
}

pub fn remove_json_path(v: &mut Json, segs: &[Seg]) {
    if segs.len() == 1 {
        if let Seg::Key(k) = &segs[0] {
            if let Some(obj) = v.as_object_mut() {
                obj.remove(k);
            }
        }
        return;
    }
    match &segs[0] {
        Seg::Key(k) => {
            if let Some(child) = v.as_object_mut().and_then(|o| o.get_mut(k)) {
                remove_json_path(child, &segs[1..]);
            }
        }
        Seg::Idx(i) => {
            if let Some(child) = v.as_array_mut().and_then(|a| a.get_mut(*i)) {
                remove_json_path(child, &segs[1..]);
            }
        }
    }
}

pub fn collect_paths(v: &Json, prefix: &str, f: &mut dyn FnMut(&str)) {
    match v {
        Json::Object(m) => {
            for (k, val) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                f(&path);
                collect_paths(val, &path, f);
            }
        }
        Json::Array(a) => {
            for (i, val) in a.iter().enumerate() {
                let path = format!("{prefix}[{i}]");
                f(&path);
                collect_paths(val, &path, f);
            }
        }
        _ => {}
    }
}

fn is_known_pattern(pattern: &str) -> bool {
    if registry::KNOWN_PATTERNS.contains(&pattern) || registry::NEW_KEY_PATTERNS.contains(&pattern)
    {
        return true;
    }
    // Ancestor of a known pattern (containers).
    let prefix = format!("{pattern}.");
    let prefix_idx = format!("{pattern}[]");
    if registry::KNOWN_PATTERNS
        .iter()
        .chain(registry::NEW_KEY_PATTERNS.iter())
        .any(|p| p.starts_with(&prefix) || p.starts_with(&prefix_idx))
    {
        return true;
    }
    // Descendant of a known leaf (e.g. elements of a known list field
    // `alerts.labels.allow[]`, entries under a known map). Descendants
    // of known *containers* are not automatically known: that is where
    // unknown keys like `alerts.general.future_knob` live.
    use std::sync::OnceLock;
    static CONTAINERS: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
    let containers = CONTAINERS.get_or_init(|| {
        let mut set = std::collections::HashSet::new();
        for p in registry::KNOWN_PATTERNS
            .iter()
            .chain(registry::NEW_KEY_PATTERNS.iter())
        {
            for (i, c) in p.char_indices() {
                if c == '.' {
                    set.insert(&p[..i]);
                }
                if c == '[' {
                    set.insert(&p[..i]);
                }
            }
        }
        set
    });
    let mut cut = pattern.len();
    while cut > 0 {
        match pattern[..cut].rfind(['.', '[']) {
            Some(pos) => {
                let ancestor = &pattern[..pos];
                if (registry::KNOWN_PATTERNS.contains(&ancestor)
                    || registry::NEW_KEY_PATTERNS.contains(&ancestor))
                    && !containers.contains(ancestor)
                {
                    return true;
                }
                cut = pos;
            }
            None => break,
        }
    }
    // Generic targets[] rows anywhere (registry keeps one copy).
    if pattern.ends_with(".targets") || pattern.contains(".targets[]") {
        return true;
    }
    false
}

/// Topmost unknown paths only (children of an unknown key are not listed
/// separately). Unknown keys are preserved; this is a report, not an error.
pub fn unknown_keys_of(file: &Json) -> Vec<String> {
    let mut unknown: BTreeSet<String> = BTreeSet::new();
    collect_paths(file, "", &mut |path| {
        if !is_known_pattern(&pattern_of(path)) {
            unknown.insert(path.to_string());
        }
    });
    unknown
        .iter()
        .filter(|p| {
            !unknown.iter().any(|other| {
                other.len() < p.len()
                    && (p.starts_with(&format!("{other}.")) || p.starts_with(&format!("{other}[")))
            })
        })
        .cloned()
        .collect()
}

fn find_merge_key(v: &Json, prefix: &str) -> Option<String> {
    match v {
        Json::Object(m) => {
            for (k, val) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if k == "<<" {
                    return Some(path);
                }
                if let Some(p) = find_merge_key(val, &path) {
                    return Some(p);
                }
            }
            None
        }
        Json::Array(a) => a
            .iter()
            .enumerate()
            .find_map(|(i, val)| find_merge_key(val, &format!("{prefix}[{i}]"))),
        _ => None,
    }
}

pub fn mask_secrets(v: &Json) -> Json {
    match v {
        Json::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                if typed::is_secret_leaf(k) {
                    let set = val.as_str().map(|s| !s.is_empty()).unwrap_or(false);
                    out.insert(k.clone(), serde_json::json!({ "set": set }));
                } else {
                    out.insert(k.clone(), mask_secrets(val));
                }
            }
            Json::Object(out)
        }
        Json::Array(a) => Json::Array(a.iter().map(mask_secrets).collect()),
        other => other.clone(),
    }
}

pub fn yaml_to_json(v: &noyalib::compat::serde_yaml::Value) -> Json {
    use noyalib::compat::serde_yaml::Value as Y;
    match v {
        Y::Null => Json::Null,
        Y::Bool(b) => Json::Bool(*b),
        Y::Number(n) => {
            if let Some(i) = n.as_i64() {
                Json::from(i)
            } else if let Some(u) = n.as_u64() {
                Json::from(u)
            } else {
                serde_json::Number::from_f64(n.as_f64())
                    .map(Json::Number)
                    .unwrap_or(Json::Null)
            }
        }
        Y::String(s) => Json::String(s.clone()),
        Y::Sequence(seq) => Json::Array(seq.iter().map(yaml_to_json).collect()),
        Y::Mapping(map) => {
            let mut out = Map::new();
            for (k, val) in map.iter() {
                out.insert(k.clone(), yaml_to_json(val));
            }
            Json::Object(out)
        }
        Y::Tagged(t) => yaml_to_json(t.value()),
    }
}

pub fn json_to_yaml(v: &Json) -> noyalib::compat::serde_yaml::Value {
    use noyalib::compat::serde_yaml::{Mapping, Value as Y};
    match v {
        Json::Null => Y::Null,
        Json::Bool(b) => Y::Bool(*b),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Y::from(i)
            } else if let Some(u) = n.as_u64() {
                Y::from(u)
            } else {
                Y::from(n.as_f64().unwrap_or(0.0))
            }
        }
        Json::String(s) => Y::String(s.clone()),
        Json::Array(a) => Y::Sequence(a.iter().map(json_to_yaml).collect()),
        Json::Object(m) => {
            let mut map = Mapping::new();
            for (k, val) in m {
                map.insert(k.clone(), json_to_yaml(val));
            }
            Y::Mapping(map)
        }
    }
}

/// Emit the DOM back to YAML. Only used on the CST-fallback path and for
/// brand-new files; key order here is the JSON map order, so callers
/// must treat this as the lossy-comments path it is.
pub fn emit_dom(file: &Json) -> Result<String, ConfigError> {
    noyalib::compat::serde_yaml::to_string(&json_to_yaml(file))
        .map_err(|e| ConfigError::Parse(e.to_string()))
}

/// Atomic write with 0600 (tmp file in same dir + rename + fsync dir
/// best-effort). Used for config.yml; fnp-store has its own copy for
/// switches/auth so neither crate depends on the other.
pub fn atomic_write_0600(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(contents)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}
