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
pub mod redact;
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
    /// A `<<` whose value is not a mapping / sequence of mappings:
    /// expansion would be guessing, so loading blocks with this
    /// explicit migration error instead of silently misreading.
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
                    "YAML merge key << at {p} does not hold a mapping (or sequence of mappings) and cannot be expanded; fix the config or inline the merged keys (migration blocked, nothing was changed)"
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
    /// Paths where a YAML merge key `<<` was expanded at load
    /// (migration report; the file itself is not rewritten).
    pub merge_keys_expanded: Vec<String>,
    /// YAML special forms (tags, .inf/.nan, anchors, non-string keys)
    /// whose DOM view may lose fidelity on a DOM-fallback write.
    pub yaml_warnings: Vec<String>,
    /// Env overrides that were ignored (bad shape, secret-path
    /// traversal, type conflict) — never silently dropped or applied
    /// destructively.
    pub env_warnings: Vec<String>,
    /// Persisted DOM-fallback write history (sidecar next to the
    /// config), so the migration report still names the fallback
    /// after a restart (SPEC §6.3.1).
    pub dom_fallback_history: Vec<String>,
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
        // Merge keys are expanded (explicit keys win, earlier mappings
        // in a sequence win — YAML merge semantics) instead of
        // refusing to start; only a non-mapping merge value blocks,
        // with an explicit migration error. The file on disk keeps
        // its `<<` until a patch write; CST writes preserve it, a
        // DOM-fallback write emits the expanded form and says so.
        let mut merge_keys_expanded = Vec::new();
        let file = expand_merge_keys(file, "", &mut merge_keys_expanded)?;
        let yaml_warnings = scan_yaml_special_forms(source);
        let mut effective = file.clone();
        let mut env_overrides = Vec::new();
        let mut env_warnings = Vec::new();
        for (var, raw) in env {
            match parse_env_var_checked(var, raw) {
                Ok(Some((path, value))) => {
                    if try_set_json_path(&mut effective, &split_dotted(&path), value.clone()) {
                        env_overrides.push(EnvOverride {
                            var: var.clone(),
                            path,
                            value,
                        });
                    } else {
                        env_warnings.push(format!(
                            "{var} ignored: {path} conflicts with the config structure (would destroy an existing value)"
                        ));
                    }
                }
                Ok(None) => {}
                Err(reason) => env_warnings.push(format!("{var} ignored: {reason}")),
            }
        }
        Ok(Self {
            source: source.to_string(),
            file,
            effective,
            env_overrides,
            path: None,
            last_write_fallback: None,
            merge_keys_expanded,
            yaml_warnings,
            env_warnings,
            dom_fallback_history: Vec::new(),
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
        doc.dom_fallback_history = read_fallback_history(path);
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
        // File keys plus env-only keys: an unknown FN_*__ override is
        // just as unknown as an unknown file key and must be listed
        // the same way (it is already in env_managed).
        let mut out = unknown_keys_of(&self.file);
        for k in unknown_keys_of(&self.effective) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
        out.sort();
        out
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

/// `FN_FRIGATE__MQTT__PORT=1884` -> (`frigate.mqtt.port`, 1884);
/// `FN_ALERTS__TELEGRAM__0__TOKEN=x` -> (`alerts.telegram[0].token`, "x")
/// — numeric segments normalize to bracket form so env-managed paths
/// compare equal to patch paths (a dotted `telegram.0.token` form let
/// patches slip past the env-managed 409).
/// `;` splits lists; `*headers*` parses `K: V;K2: V2` (Go processENV).
/// Values pointing at `/run/secrets/<name>` are read from that file.
/// `FN_CONFIGFILE`/`FN_DATA_DIR` locate files; they are not config keys.
///
/// Values are coerced by the *field's* known type, never by guessing
/// from the text: a purely numeric token/password stays a string, a
/// port becomes an integer, `enabled` a bool. Unknown leaves stay
/// strings (the typed view ignores them; guessing int/bool is how a
/// numeric secret silently stopped being a secret).
pub fn parse_env_var(var: &str, raw: &str) -> Option<(String, Json)> {
    parse_env_var_checked(var, raw).ok().flatten()
}

pub fn parse_env_var_checked(var: &str, raw: &str) -> Result<Option<(String, Json)>, String> {
    let Some(rest) = var.strip_prefix("FN_") else {
        return Ok(None);
    };
    if matches!(rest, "CONFIGFILE" | "DATA_DIR") || !rest.contains("__") {
        return Ok(None);
    }
    let raw_segs: Vec<String> = rest.split("__").map(|p| p.to_lowercase()).collect();
    if raw_segs.iter().any(|p| p.is_empty()) {
        return Err("empty path segment".into());
    }
    if raw_segs[0].chars().all(|c| c.is_ascii_digit()) {
        return Err("path must not start with an index".into());
    }
    // A profile field without its index (FN_ALERTS__TELEGRAM__TOKEN)
    // would replace the whole profile array with an object and
    // silently drop the channel. Refuse it loudly instead.
    if raw_segs.len() >= 2
        && raw_segs[0] == "alerts"
        && fnp_core::is_provider(&raw_segs[1])
        && !(raw_segs.len() >= 3 && raw_segs[2].chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!(
            "profile env needs an index, e.g. FN_ALERTS__{}__0__{}",
            raw_segs[1].to_uppercase(),
            raw_segs
                .get(2)
                .map(|s| s.to_uppercase())
                .unwrap_or_default()
        ));
    }
    let mut path = String::new();
    for seg in &raw_segs {
        if seg.chars().all(|c| c.is_ascii_digit()) {
            let idx: usize = seg.parse().map_err(|_| "index too large".to_string())?;
            path.push_str(&format!("[{idx}]"));
        } else {
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(seg);
        }
    }
    // A scalar aimed at a known container (frigate.mqtt, alerts.general)
    // would wipe the subtree; refuse.
    let pattern = pattern_of(&path);
    if is_container_pattern(&pattern) && !path.contains("headers") {
        return Err(format!("{path} is a config section, not a value"));
    }
    let mut value = raw.to_string();
    if let Some(name) = value.strip_prefix("/run/secrets/") {
        // Only a plain file name under /run/secrets: no traversal out
        // of the secrets directory via ../ or nested paths.
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
        {
            return Err("secret path must be /run/secrets/<name>".into());
        }
        match std::fs::read_to_string(&value) {
            Ok(contents) => {
                value = contents.trim_end_matches(['\n', '\r']).to_string();
            }
            Err(e) => return Err(format!("cannot read secret file: {e}")),
        }
    }
    let leaf = raw_segs.last().map(|s| s.as_str()).unwrap_or("");
    let json = coerce_env_value(&path, leaf, &value);
    Ok(Some((path, json)))
}

fn is_container_pattern(pattern: &str) -> bool {
    let dot = format!("{pattern}.");
    let idx = format!("{pattern}[]");
    registry::KNOWN_PATTERNS
        .iter()
        .chain(registry::NEW_KEY_PATTERNS.iter())
        .any(|p| p.starts_with(&dot) || p.starts_with(&idx))
}

/// Field-type coercion for env values (see parse_env_var docs).
fn coerce_env_value(path: &str, leaf: &str, value: &str) -> Json {
    if leaf == "headers" || path.contains(".headers") {
        let mut list = Vec::new();
        for part in value.split(';') {
            if let Some((k, v)) = part.split_once(':') {
                let mut m = Map::new();
                m.insert(k.trim().to_string(), Json::String(v.trim().to_string()));
                list.push(Json::Object(m));
            }
        }
        return Json::Array(list);
    }
    const BOOL_LEAVES: &[&str] = &[
        "enabled",
        "ignoressl",
        "attach_snapshot",
        "notify_once",
        "ask_genai_enabled",
        "metrics_enabled",
        "mqtt_enabled",
        "homekit_enabled",
        "send_after_genai",
        "disable_embed",
        "update_in_place",
        "testmode",
        "counts",
        "snapshots",
        "heartbeat",
        "simple_managed",
    ];
    const INT_LEAVES: &[&str] = &[
        "port",
        "chatid",
        "index",
        "weekday",
        "badge",
        "cooldown",
        "max_notifications_per_hour",
        "history_retention",
        "ledger_retention",
        "interval",
        "timeout",
        "attempts",
    ];
    const LIST_LEAVES: &[&str] = &[
        "allow",
        "block",
        "exclude",
        "urls",
        "tags",
        "recipients",
        "cameras",
        "zones",
        "labels",
        "sublabels",
        "no_proxy",
        "times",
        "weekdays",
    ];
    if LIST_LEAVES.contains(&leaf) {
        if value.is_empty() {
            return Json::Array(vec![]);
        }
        return Json::Array(
            value
                .split(';')
                .map(|p| {
                    if leaf == "weekdays" {
                        p.trim()
                            .parse::<i64>()
                            .map(Json::from)
                            .unwrap_or_else(|_| Json::String(p.to_string()))
                    } else {
                        Json::String(p.to_string())
                    }
                })
                .collect(),
        );
    }
    if BOOL_LEAVES.contains(&leaf) {
        return match value {
            "true" | "1" => Json::Bool(true),
            "false" | "0" => Json::Bool(false),
            // Leave the text: DOM type validation will name it instead
            // of a guessed default silently taking over.
            _ => Json::String(value.to_string()),
        };
    }
    if INT_LEAVES.contains(&leaf) {
        return value
            .parse::<i64>()
            .map(Json::from)
            .unwrap_or_else(|_| Json::String(value.to_string()));
    }
    if leaf == "min_score" {
        return value
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Json::Number)
            .unwrap_or_else(|| Json::String(value.to_string()));
    }
    // Known string leaves and unknown leaves alike: the text as-is.
    // A `;` in a string field is data (e.g. a password), not a list.
    Json::String(value.to_string())
}

pub fn collect_env() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("FN_"))
        .collect();
    // Docker secrets directory: FN_* files. Load order is
    // env -> secrets (AUDIT), so a secrets file wins over the plain
    // environment variable of the same name.
    if let Ok(entries) = std::fs::read_dir("/run/secrets") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("FN_") {
                if let Ok(contents) = std::fs::read_to_string(entry.path()) {
                    let value = contents.trim_end_matches(['\n', '\r']).to_string();
                    match out.iter_mut().find(|(k, _)| *k == name) {
                        Some(slot) => slot.1 = value,
                        None => out.push((name, value)),
                    }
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

/// Like set_json_path but refuses to destroy an existing value whose
/// shape conflicts with the path (array where a mapping is needed or
/// vice versa). Env overrides use this: a malformed FN_* variable must
/// be ignored with a warning, never silently replace a profile array
/// with an object. Returns false on conflict, leaving `v` untouched
/// along the conflicting branch.
pub fn try_set_json_path(v: &mut Json, segs: &[Seg], value: Json) -> bool {
    if segs.is_empty() {
        *v = value;
        return true;
    }
    match &segs[0] {
        Seg::Key(k) => {
            if v.is_null() {
                *v = Json::Object(Map::new());
            }
            let Some(obj) = v.as_object_mut() else {
                return false;
            };
            if segs.len() == 1 {
                obj.insert(k.clone(), value);
                true
            } else {
                let entry = obj.entry(k.clone()).or_insert(Json::Null);
                try_set_json_path(entry, &segs[1..], value)
            }
        }
        Seg::Idx(i) => {
            if v.is_null() {
                *v = Json::Array(Vec::new());
            }
            let Some(arr) = v.as_array_mut() else {
                return false;
            };
            if *i > arr.len() {
                return false;
            }
            if *i == arr.len() {
                arr.push(Json::Null);
            }
            if segs.len() == 1 {
                arr[*i] = value;
                true
            } else {
                try_set_json_path(&mut arr[*i], &segs[1..], value)
            }
        }
    }
}

pub fn remove_json_path(v: &mut Json, segs: &[Seg]) {
    if segs.len() == 1 {
        match &segs[0] {
            Seg::Key(k) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove(k);
                }
            }
            Seg::Idx(i) => {
                if let Some(arr) = v.as_array_mut() {
                    if *i < arr.len() {
                        arr.remove(*i);
                    }
                }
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

/// Expand YAML merge keys in the DOM. Explicit keys win over merged
/// ones; in a sequence of mappings earlier entries win (YAML merge
/// semantics). A merge value that is not a mapping / sequence of
/// mappings is a hard migration error, never a guess.
fn expand_merge_keys(
    v: Json,
    prefix: &str,
    expanded: &mut Vec<String>,
) -> Result<Json, ConfigError> {
    match v {
        Json::Object(m) => {
            let mut out = Map::new();
            let mut merged: Vec<(String, Json)> = Vec::new();
            for (k, val) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if k == "<<" {
                    expanded.push(if prefix.is_empty() {
                        "<<".to_string()
                    } else {
                        prefix.to_string()
                    });
                    let sources: Vec<Map<String, Json>> = match val {
                        Json::Object(mm) => vec![mm],
                        Json::Array(a) => {
                            let mut v = Vec::new();
                            for item in a {
                                match item {
                                    Json::Object(mm) => v.push(mm),
                                    _ => return Err(ConfigError::MergeKey(path)),
                                }
                            }
                            v
                        }
                        _ => return Err(ConfigError::MergeKey(path)),
                    };
                    for src in sources {
                        for (mk, mv) in src {
                            if !merged.iter().any(|(ek, _)| *ek == mk) {
                                merged.push((mk, mv));
                            }
                        }
                    }
                } else {
                    out.insert(k, expand_merge_keys(val, &path, expanded)?);
                }
            }
            // Merged keys fill only what explicit keys did not set;
            // they are inserted first so explicit order stays visible
            // after them in the DOM view.
            let mut result = Map::new();
            for (mk, mv) in merged {
                if !out.contains_key(&mk) {
                    let path = if prefix.is_empty() {
                        mk.clone()
                    } else {
                        format!("{prefix}.{mk}")
                    };
                    result.insert(mk, expand_merge_keys(mv, &path, expanded)?);
                }
            }
            for (k, val) in out {
                result.insert(k, val);
            }
            Ok(Json::Object(result))
        }
        Json::Array(a) => {
            let mut out = Vec::new();
            for (i, val) in a.into_iter().enumerate() {
                out.push(expand_merge_keys(val, &format!("{prefix}[{i}]"), expanded)?);
            }
            Ok(Json::Array(out))
        }
        other => Ok(other),
    }
}

/// Heuristic source scan for YAML forms the DOM cannot faithfully
/// re-emit (custom tags, .inf/.nan, anchors/aliases, non-string
/// keys). CST writes preserve the original text; a DOM-fallback write
/// may lose these, so they are named in the migration report and in
/// the fallback reason instead of being silently rewritten.
fn scan_yaml_special_forms(source: &str) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut push = |w: &str| {
        if !warnings.iter().any(|x| x == w) {
            warnings.push(w.to_string());
        }
    };
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.contains("!!") || trimmed.contains("!<") {
            push(
                "custom YAML tag present: tag is dropped in the DOM view and lost on a DOM-fallback write",
            );
        }
        for token in [".inf", "-.inf", "+.inf", ".nan"] {
            if trimmed
                .split(|c: char| c.is_whitespace() || c == ':' || c == ',' || c == ']')
                .any(|t| t.eq_ignore_ascii_case(token))
            {
                push(
                    ".inf/.nan value present: becomes null in the DOM view and on a DOM-fallback write",
                );
            }
        }
        // Anchor definition `&name` or alias `*name` as a value token.
        for tok in trimmed.split_whitespace() {
            let tok = tok.trim_end_matches([',', ']']);
            if (tok.starts_with('&') || tok.starts_with('*'))
                && tok.len() > 1
                && tok[1..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                push(
                    "YAML anchor/alias present: DOM view holds the expanded value; a DOM-fallback write emits copies instead of the anchor",
                );
            }
        }
        // Non-string mapping key at line start: `true:`, `123:`, `1.5:`
        if let Some((key, _)) = trimmed.split_once(':') {
            let key = key.trim();
            if matches!(key, "true" | "false" | "null" | "~")
                || (!key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
                    && key.chars().any(|c| c.is_ascii_digit()))
            {
                push(
                    "non-string YAML key present: DOM view rewrites it as a string key on a DOM-fallback write",
                );
            }
        }
    }
    warnings
}

fn fallback_history_path(config_path: &Path) -> PathBuf {
    let name = config_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    config_path.with_file_name(format!("{name}.dom-fallback.json"))
}

fn read_fallback_history(config_path: &Path) -> Vec<String> {
    std::fs::read_to_string(fallback_history_path(config_path))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

/// Append one DOM-fallback event to the sidecar history (capped).
pub fn record_fallback_history(config_path: &Path, entry: &str) -> Vec<String> {
    let mut history = read_fallback_history(config_path);
    history.push(entry.to_string());
    if history.len() > 20 {
        history.drain(..history.len() - 20);
    }
    if let Ok(text) = serde_json::to_string_pretty(&history) {
        let _ = atomic_write_0600(
            &fallback_history_path(config_path),
            format!("{text}\n").as_bytes(),
        );
    }
    history
}

pub fn mask_secrets(v: &Json) -> Json {
    mask_secrets_at(v, "")
}

/// Masked DOM for API reads. Secret leaves/structures become
/// `{"set": bool}` (typed::is_secret_path). String values under
/// unknown keys are masked conservatively too: an unknown key can
/// hold a credential (`x: SECRET` via an anchor), and GET must never
/// return secret plaintext — the unknown-key *names* are still listed
/// in the report, only their string values are hidden. Numbers,
/// bools and structure under unknown keys stay visible.
pub fn mask_secrets_at(v: &Json, path: &str) -> Json {
    match v {
        Json::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if typed::is_secret_path(&child, k)
                    || (!is_known_pattern(&pattern_of(&child)) && val.is_string())
                {
                    out.insert(
                        k.clone(),
                        serde_json::json!({ "set": typed::secret_is_set(val) }),
                    );
                } else {
                    out.insert(k.clone(), mask_secrets_at(val, &child));
                }
            }
            Json::Object(out)
        }
        Json::Array(a) => Json::Array(
            a.iter()
                .enumerate()
                .map(|(i, val)| {
                    let child = format!("{path}[{i}]");
                    if !is_known_pattern(&pattern_of(&child)) && val.is_string() {
                        serde_json::json!({ "set": typed::secret_is_set(val) })
                    } else {
                        mask_secrets_at(val, &child)
                    }
                })
                .collect(),
        ),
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
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{nanos}-{unique}",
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
