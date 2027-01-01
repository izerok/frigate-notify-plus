//! Field-level config patch (MAPPING-SIMPLE §4). The simple whitelist is
//! an endpoint contract, not a mode gate: the backend never checks the
//! device mode, out-of-whitelist paths reject the whole request with
//! 400 and the file is untouched. Dirty-only, secret masking, env-managed
//! 409 and version-token 409 all live here so API and tests share them.

use crate::typed;
use crate::{
    ConfigDoc, Seg, atomic_write_0600, canonical_json, emit_dom, get_json_path, json_to_yaml,
    parse_path, pattern_of, remove_json_path, segs_to_path, set_json_path,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchRequest {
    /// Version token from the last GET; stale -> 409.
    pub version: Option<String>,
    /// path -> new value. Absent path = unchanged.
    #[serde(default)]
    pub changes: BTreeMap<String, Json>,
    /// Paths to explicitly clear (secrets -> empty string, others removed).
    #[serde(default)]
    pub clear: Vec<String>,
    /// Probe fill-in paths: write only when the key is absent from the
    /// file (MAPPING §2.2 "仅填缺失键").
    #[serde(default)]
    pub only_if_missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchOutcome {
    pub changed_paths: Vec<String>,
    pub skipped_paths: Vec<String>,
    pub new_version: String,
    /// "cst" (comments preserved) | "dom_fallback" | "none" (no-op).
    pub write_mode: String,
    pub fallback_reason: Option<String>,
    pub warnings: Vec<String>,
    pub written_to_disk: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub paths: Vec<String>,
    pub current_version: Option<String>,
}

impl PatchError {
    fn new(status: u16, code: &str, message: String, paths: Vec<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message,
            paths,
            current_version: None,
        }
    }
}
impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.status, self.code, self.message)
    }
}
impl std::error::Error for PatchError {}

/// Minimal simple-mode fields per provider (MAPPING §2.5), excluding
/// `enabled` which every card may patch.
pub fn simple_minimal_fields(provider: &str) -> &'static [&'static str] {
    match provider {
        "telegram" => &["token", "chatid"],
        "bark" => &["device_key", "server"],
        "ntfy" => &["server", "topic"],
        "gotify" => &["server", "token"],
        "discord" => &["webhook"],
        "smtp" => &[
            "server",
            "port",
            "from",
            "recipient",
            "user",
            "password",
            "tls",
        ],
        "webhook" => &["server"],
        "pushover" => &["token", "userkey"],
        "apprise_api" => &["server", "urls", "tags"],
        "mattermost" => &["webhook", "channel"],
        "matrix" => &["server", "username", "password", "roomid"],
        "signal" => &["server", "account", "recipients"],
        _ => &[],
    }
}

const SIMPLE_EXACT: &[&str] = &[
    "frigate.server",
    "frigate.username",
    "frigate.password",
    "frigate.mqtt.enabled",
    "frigate.mqtt.server",
    "frigate.mqtt.port",
    "frigate.mqtt.username",
    "frigate.mqtt.password",
    "frigate.mqtt.topic_prefix",
    "alerts.labels.allow",
    "alerts.general.attach_snapshot",
    "alerts.general.language",
    "alerts.general.scheduled_summaries",
];

fn simple_allowed(segs: &[Seg], path: &str) -> Result<(), String> {
    if SIMPLE_EXACT.contains(&path) {
        return Ok(());
    }
    // alerts.<provider>[0].<enabled|minimal>
    if segs.len() == 4 {
        if let (Seg::Key(a), Seg::Key(provider), Seg::Idx(idx), Seg::Key(field)) =
            (&segs[0], &segs[1], &segs[2], &segs[3])
        {
            if a == "alerts" && fnp_core::is_provider(provider) {
                if !fnp_core::is_m1_supported(provider) {
                    return Err(format!(
                        "provider {provider} is not available in M1 (后续版本提供); its config is preserved"
                    ));
                }
                if *idx != 0 {
                    return Err("simple mode only edits the main profile [0]".into());
                }
                if field == "enabled" || simple_minimal_fields(provider).contains(&field.as_str()) {
                    return Ok(());
                }
            }
        }
    }
    Err(format!("path {path} is outside the simple whitelist"))
}

fn advanced_allowed(path: &str) -> Result<(), String> {
    let pattern = pattern_of(path);
    let known = crate::registry::KNOWN_PATTERNS
        .iter()
        .chain(crate::registry::NEW_KEY_PATTERNS.iter());
    if known.clone().any(|p| *p == pattern)
        || pattern.ends_with(".targets[].provider")
        || pattern.ends_with(".targets[].index")
    {
        return Ok(());
    }
    // Element-level paths under a known leaf collection/map
    // (frigate.headers[0].Authorization, alerts.labels.allow[0],
    // alerts.webhook[0].headers[0].X-Key) and whole-element paths
    // under a known profile array (alerts.telegram[0] replace/clear).
    // Descendants of known *containers* stay rejected: that is where
    // unknown keys live and advanced patch must not invent fields.
    for p in known {
        let is_container = crate::registry::KNOWN_PATTERNS
            .iter()
            .chain(crate::registry::NEW_KEY_PATTERNS.iter())
            .any(|q| q.starts_with(&format!("{p}.")) || q.starts_with(&format!("{p}[]")));
        if !is_container
            && (pattern.starts_with(&format!("{p}.")) || pattern.starts_with(&format!("{p}[]")))
        {
            return Ok(());
        }
        if pattern == format!("{p}[]") {
            return Ok(());
        }
    }
    Err(format!("path {path} is not a known config field"))
}

fn leaf_name(segs: &[Seg]) -> &str {
    match segs.last() {
        Some(Seg::Key(k)) => k,
        _ => "",
    }
}

fn is_secret_noop(segs: &[Seg], value: &Json) -> bool {
    typed::is_secret_path(&segs_to_path(segs), leaf_name(segs))
        && (value.as_str() == Some("")
            || value
                .as_object()
                .map(|m| m.contains_key("set") && m.len() == 1)
                .unwrap_or(false))
}

struct Planned {
    path: String,
    segs: Vec<Seg>,
    value: Option<Json>, // None = clear/remove
}

impl ConfigDoc {
    pub fn apply_simple_patch(&mut self, req: &PatchRequest) -> Result<PatchOutcome, PatchError> {
        self.apply_patch(req, true)
    }
    pub fn apply_advanced_patch(&mut self, req: &PatchRequest) -> Result<PatchOutcome, PatchError> {
        self.apply_patch(req, false)
    }

    fn apply_patch(
        &mut self,
        req: &PatchRequest,
        simple: bool,
    ) -> Result<PatchOutcome, PatchError> {
        // Version token first: stale editors never partially apply.
        if let Some(version) = &req.version {
            let current = self.version_token();
            if *version != current {
                let mut e = PatchError::new(
                    409,
                    "version_conflict",
                    "config changed since it was read; reload and retry".into(),
                    vec![],
                );
                e.current_version = Some(current);
                return Err(e);
            }
        }
        // External-edit guard: if the file on disk no longer matches
        // the source this doc was loaded from, someone edited it
        // behind our back. Overwriting from the stale in-memory CST
        // would silently lose that edit — 409 and let them reload.
        if let Some(path) = &self.path {
            match std::fs::read_to_string(path) {
                Ok(on_disk) => {
                    if on_disk != self.source {
                        return Err(PatchError::new(
                            409,
                            "external_change",
                            "config file changed on disk since it was loaded; reload before patching"
                                .into(),
                            vec![],
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if !self.source.is_empty() {
                        return Err(PatchError::new(
                            409,
                            "external_change",
                            "config file was removed on disk since it was loaded; reload before patching"
                                .into(),
                            vec![],
                        ));
                    }
                }
                Err(e) => {
                    return Err(PatchError::new(
                        500,
                        "read_failed",
                        format!("cannot re-read config file: {e}"),
                        vec![],
                    ));
                }
            }
        }
        // Parse + whitelist every path before touching anything.
        let mut bad: Vec<String> = Vec::new();
        let mut reasons: Vec<String> = Vec::new();
        let mut parsed: Vec<(String, Vec<Seg>)> = Vec::new();
        for path in req.changes.keys().chain(req.clear.iter()) {
            match parse_path(path) {
                Some(segs) => {
                    let normalized = segs_to_path(&segs);
                    let verdict = if simple {
                        simple_allowed(&segs, &normalized)
                    } else {
                        advanced_allowed(&normalized)
                    };
                    match verdict {
                        Ok(()) => parsed.push((normalized, segs)),
                        Err(r) => {
                            bad.push(path.clone());
                            reasons.push(r);
                        }
                    }
                }
                None => {
                    bad.push(path.clone());
                    reasons.push(format!("unparseable path {path}"));
                }
            }
        }
        if !bad.is_empty() {
            return Err(PatchError::new(
                400,
                "out_of_whitelist",
                reasons.join("; "),
                bad,
            ));
        }
        // Duplicate after normalization / change+clear overlap.
        let mut seen = Vec::new();
        for (path, _) in &parsed {
            if seen.contains(path) {
                return Err(PatchError::new(
                    400,
                    "duplicate_path",
                    format!("path {path} appears more than once"),
                    vec![path.clone()],
                ));
            }
            seen.push(path.clone());
        }
        // Env-managed paths: writing the file would be silently overridden.
        let env_paths = self.env_managed_paths();
        let env_hit: Vec<String> = parsed
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| {
                env_paths.iter().any(|e| {
                    p == e
                        || p.starts_with(&format!("{e}."))
                        || p.starts_with(&format!("{e}["))
                        || e.starts_with(&format!("{p}."))
                        || e.starts_with(&format!("{p}["))
                })
            })
            .collect();
        if !env_hit.is_empty() {
            return Err(PatchError::new(
                409,
                "env_managed",
                format!(
                    "path(s) managed by environment variable: {}",
                    env_hit.join(", ")
                ),
                env_hit,
            ));
        }

        let only_missing: Vec<String> = req
            .only_if_missing
            .iter()
            .filter_map(|p| parse_path(p).map(|s| segs_to_path(&s)))
            .collect();
        let mut planned: Vec<Planned> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for (path, segs) in &parsed {
            let is_clear = req
                .clear
                .iter()
                .any(|c| parse_path(c).map(|s| segs_to_path(&s)).as_deref() == Some(path.as_str()));
            if is_clear {
                // Clear goes through the same isolation guards as
                // changes: in simple mode clearing labels.allow would
                // mean "all labels" (bypassing the chips managed-set
                // merge and the empty-selection ban) and clearing
                // scheduled_summaries would delete advanced tasks.
                if simple
                    && matches!(
                        path.as_str(),
                        "alerts.labels.allow" | "alerts.general.scheduled_summaries"
                    )
                {
                    return Err(PatchError::new(
                        400,
                        "clear_not_allowed_simple",
                        format!(
                            "{path} cannot be cleared from simple mode; edit it via its simple control or use advanced mode"
                        ),
                        vec![path.clone()],
                    ));
                }
                if let Err(msg) = check_index_bounds(&self.file, segs) {
                    return Err(PatchError::new(
                        400,
                        "index_out_of_range",
                        msg,
                        vec![path.clone()],
                    ));
                }
                let current = get_json_path(&self.file, segs);
                if typed::is_secret_path(path, leaf_name(segs)) {
                    // Clear to the empty value of the field's own type
                    // (urls/headers are arrays, chatid a number).
                    let empty = match current {
                        Some(Json::Array(_)) => Json::Array(vec![]),
                        Some(Json::Object(_)) => Json::Object(serde_json::Map::new()),
                        Some(Json::Number(_)) => Json::from(0),
                        _ => Json::String(String::new()),
                    };
                    if current.is_none() || current == Some(&empty) {
                        skipped.push(path.clone());
                    } else {
                        planned.push(Planned {
                            path: path.clone(),
                            segs: segs.clone(),
                            value: Some(empty),
                        });
                    }
                } else if current.is_none() {
                    skipped.push(path.clone());
                } else {
                    planned.push(Planned {
                        path: path.clone(),
                        segs: segs.clone(),
                        value: None,
                    });
                }
                continue;
            }
            let raw = req
                .changes
                .iter()
                .find(|(k, _)| {
                    parse_path(k).map(|s| segs_to_path(&s)).as_deref() == Some(path.as_str())
                })
                .map(|(_, v)| v.clone())
                .unwrap_or(Json::Null);
            if raw.is_null() {
                return Err(PatchError::new(
                    400,
                    "null_not_allowed",
                    format!("null is not a patch value for {path}; use clear"),
                    vec![path.clone()],
                ));
            }
            if is_secret_noop(segs, &raw) {
                skipped.push(path.clone());
                continue;
            }
            if only_missing.contains(path) {
                // "Missing" includes the example-config shapes: null,
                // empty string, and port 0 are placeholders, not
                // operator choices, so probe fill-in must fill them.
                let present = match get_json_path(&self.file, segs) {
                    None | Some(Json::Null) => false,
                    Some(Json::String(s)) => !s.is_empty(),
                    Some(Json::Number(n)) => !(leaf_name(segs) == "port" && n.as_i64() == Some(0)),
                    Some(Json::Array(a)) => !a.is_empty(),
                    Some(_) => true,
                };
                if present {
                    skipped.push(path.clone());
                    continue;
                }
            }
            // Index bounds: appending one profile is allowed, skipping is not.
            if let Err(msg) = check_index_bounds(&self.file, segs) {
                return Err(PatchError::new(
                    400,
                    "index_out_of_range",
                    msg,
                    vec![path.clone()],
                ));
            }
            if let Err(msg) = validate_patch_value(path, segs, &raw) {
                return Err(PatchError::new(
                    400,
                    "type_mismatch",
                    msg,
                    vec![path.clone()],
                ));
            }
            let value = if simple && path == "alerts.labels.allow" {
                transform_labels(self, &raw)
                    .map_err(|m| PatchError::new(400, "invalid_labels", m, vec![path.clone()]))?
            } else if path == "alerts.general.scheduled_summaries" {
                guard_scheduled_summaries(self, &raw, simple).map_err(|m| {
                    PatchError::new(400, "invalid_scheduled_summaries", m, vec![path.clone()])
                })?;
                raw
            } else {
                raw
            };
            // Dirty-only: identical value is not a change.
            if get_json_path(&self.file, segs) == Some(&value) {
                skipped.push(path.clone());
                continue;
            }
            planned.push(Planned {
                path: path.clone(),
                segs: segs.clone(),
                value: Some(value),
            });
            // Simple append of a first profile (empty array): the new
            // profile gets the schema default enabled=true in the same
            // write unless the request sets enabled itself, so a
            // wizard that only submits credentials does not create a
            // silently disabled channel.
            if simple && segs.len() == 4 {
                if let (Seg::Key(a), Seg::Key(provider), Seg::Idx(idx), Seg::Key(field)) =
                    (&segs[0], &segs[1], &segs[2], &segs[3])
                {
                    if a == "alerts" && field != "enabled" {
                        let arr_len = get_json_path(&self.file, &segs[..2])
                            .and_then(|v| v.as_array())
                            .map(|arr| arr.len())
                            .unwrap_or(0);
                        let enabled_path = format!("alerts.{provider}[{idx}].enabled");
                        let already = parsed.iter().any(|(p, _)| *p == enabled_path)
                            || planned.iter().any(|p| p.path == enabled_path);
                        if *idx == arr_len && !already {
                            planned.push(Planned {
                                path: enabled_path,
                                segs: parse_path(&format!("alerts.{provider}[{idx}].enabled"))
                                    .unwrap_or_default(),
                                value: Some(Json::Bool(true)),
                            });
                        }
                    }
                }
            }
        }

        if planned.is_empty() {
            return Ok(PatchOutcome {
                changed_paths: vec![],
                skipped_paths: skipped,
                new_version: self.version_token(),
                write_mode: "none".into(),
                fallback_reason: None,
                warnings: vec![],
                written_to_disk: false,
            });
        }

        // Apply to a clone, validate, and only then write.
        let before_errors: Vec<String> = self.validate().errors;
        let mut new_file = self.file.clone();
        for p in &planned {
            match &p.value {
                Some(v) => set_json_path(&mut new_file, &p.segs, v.clone()),
                None => remove_json_path(&mut new_file, &p.segs),
            }
        }
        let mut candidate = self.clone();
        candidate.file = new_file.clone();
        candidate.effective = new_file.clone();
        for e in &self.env_overrides {
            set_json_path(
                &mut candidate.effective,
                &crate::split_dotted(&e.path),
                e.value.clone(),
            );
        }
        let validation = candidate.validate();
        // Multiset delta: a *second* error with the same text as a
        // pre-existing one is still a new error introduced by this
        // patch, not a pre-existing problem to wave through.
        let mut before_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for e in &before_errors {
            *before_counts.entry(e.as_str()).or_default() += 1;
        }
        let mut new_errors: Vec<String> = Vec::new();
        for e in &validation.errors {
            match before_counts.get_mut(e.as_str()) {
                Some(count) if *count > 0 => *count -= 1,
                _ => new_errors.push(e.clone()),
            }
        }
        if !new_errors.is_empty() {
            return Err(PatchError::new(
                400,
                "validation_failed",
                new_errors.join("; "),
                planned.iter().map(|p| p.path.clone()).collect(),
            ));
        }
        let mut warnings = validation.warnings.clone();
        for e in &before_errors {
            warnings.push(format!(
                "pre-existing config problem (not blocking this patch): {e}"
            ));
        }

        // Write: CST first (comments preserved), DOM fallback labelled.
        let (new_source, write_mode, fallback_reason) = self.render_patched(&planned, &new_file);
        let mut written = false;
        if let Some(path) = &self.path {
            if !self.source.is_empty() && path.exists() {
                write_backup(path, &self.source);
            }
            atomic_write_0600(path, new_source.as_bytes())
                .map_err(|e| PatchError::new(500, "write_failed", e.to_string(), vec![]))?;
            written = true;
        }
        if let (Some(path), Some(reason)) = (&self.path, &fallback_reason) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            self.dom_fallback_history =
                crate::record_fallback_history(path, &format!("{secs}: {reason}"));
        }
        self.source = new_source;
        self.file = new_file;
        self.effective = candidate.effective;
        self.last_write_fallback = fallback_reason.clone();
        Ok(PatchOutcome {
            changed_paths: planned.iter().map(|p| p.path.clone()).collect(),
            skipped_paths: skipped,
            new_version: self.version_token(),
            write_mode,
            fallback_reason,
            warnings,
            written_to_disk: written,
        })
    }

    fn render_patched(
        &self,
        planned: &[Planned],
        new_file: &Json,
    ) -> (String, String, Option<String>) {
        if self.source.trim().is_empty() {
            return match emit_dom(new_file) {
                Ok(s) => (
                    s,
                    "dom_fallback".into(),
                    Some("new file: no CST to preserve".into()),
                ),
                Err(e) => (String::new(), "dom_fallback".into(), Some(e.to_string())),
            };
        }
        match cst_apply(&self.source, &self.file, planned) {
            Ok(text) => {
                // Verify the CST result is exactly the intended DOM.
                match crate::ConfigDoc::load_str(&text, &[]) {
                    Ok(check) if canonical_json(&check.file) == canonical_json(new_file) => {
                        (text, "cst".into(), None)
                    }
                    Ok(_) => self.dom_fallback(new_file, "CST result did not match intended DOM"),
                    Err(e) => {
                        self.dom_fallback(new_file, &format!("CST result reparse failed: {e}"))
                    }
                }
            }
            Err(reason) => self.dom_fallback(new_file, &reason),
        }
    }
}

impl ConfigDoc {
    fn dom_fallback(&self, new_file: &Json, reason: &str) -> (String, String, Option<String>) {
        match emit_dom(new_file) {
            Ok(s) => {
                let mut note = format!("{reason}; comments may be lost in this write");
                if !self.merge_keys_expanded.is_empty() {
                    note.push_str("; YAML merge keys are emitted expanded");
                }
                if !self.yaml_warnings.is_empty() {
                    note.push_str(&format!(
                        "; YAML special forms may lose fidelity: {}",
                        self.yaml_warnings.join(" | ")
                    ));
                }
                (s, "dom_fallback".into(), Some(note))
            }
            Err(e) => (String::new(), "dom_fallback".into(), Some(e.to_string())),
        }
    }
}

fn cst_apply(source: &str, old_file: &Json, planned: &[Planned]) -> Result<String, String> {
    let mut doc = noyalib::cst::parse_document(source).map_err(|e| e.to_string())?;
    for p in planned {
        let cst_path = p.path.clone();
        match &p.value {
            None => doc.remove(&cst_path).map_err(|e| e.to_string())?,
            Some(value) => {
                let yaml_value = json_to_yaml(value);
                if get_json_path(old_file, &p.segs).is_some() {
                    doc.set_value(&cst_path, &yaml_value)
                        .map_err(|e| e.to_string())?;
                } else if let Some((Seg::Key(key), parent_segs)) = p.segs.split_last() {
                    let parent_path = segs_to_path(parent_segs);
                    if parent_segs.is_empty() {
                        doc.insert_entry_value("", key, &yaml_value)
                            .map_err(|e| e.to_string())?;
                    } else if get_json_path(old_file, parent_segs)
                        .map(|v| v.is_object())
                        .unwrap_or(false)
                    {
                        doc.insert_entry_value(&parent_path, key, &yaml_value)
                            .map_err(|e| e.to_string())?;
                    } else {
                        return Err(format!("parent of {} does not exist as mapping", p.path));
                    }
                } else {
                    return Err(format!("cannot CST-insert {}", p.path));
                }
            }
        }
    }
    Ok(doc.to_string())
}

fn check_index_bounds(file: &Json, segs: &[Seg]) -> Result<(), String> {
    let mut cur = file;
    for (i, seg) in segs.iter().enumerate() {
        match seg {
            Seg::Key(k) => match cur.get(k.as_str()) {
                Some(next) => cur = next,
                None => return Ok(()), // created below; deeper indices start fresh
            },
            Seg::Idx(idx) => {
                if !cur.is_array() && !cur.is_null() {
                    return Err(format!(
                        "{} is not a list in the current config; refusing to replace it",
                        segs_to_path(&segs[..i])
                    ));
                }
                let len = cur.as_array().map(|a| a.len()).unwrap_or(0);
                if *idx > len {
                    return Err(format!(
                        "index {idx} out of range (len {len}) at {}",
                        segs_to_path(&segs[..=i])
                    ));
                }
                match cur.get(*idx) {
                    Some(next) => cur = next,
                    None => return Ok(()),
                }
            }
        }
    }
    Ok(())
}

fn transform_labels(doc: &ConfigDoc, raw: &Json) -> Result<Json, String> {
    let selected: Vec<String> = raw
        .as_array()
        .ok_or("alerts.labels.allow patch must be an array of chip labels")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or("labels must be strings")
        })
        .collect::<Result<_, _>>()?;
    if selected.is_empty() {
        return Err(
            "at least one notification object must be selected (empty allow means all)".into(),
        );
    }
    for s in &selected {
        if !fnp_core::MANAGED_LABELS.contains(&s.as_str()) {
            return Err(format!("label {s:?} is not a simple-mode chip label"));
        }
    }
    let old: Vec<String> = get_json_path(&doc.file, &crate::split_dotted("alerts.labels.allow"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let merged = fnp_core::merge_managed_labels(&old, &selected);
    Ok(Json::Array(merged.into_iter().map(Json::String).collect()))
}

fn guard_scheduled_summaries(doc: &ConfigDoc, raw: &Json, simple: bool) -> Result<(), String> {
    let new_tasks = raw
        .as_array()
        .ok_or("scheduled_summaries patch must be an array of tasks")?;
    for task in new_tasks {
        if !task.is_object() {
            return Err("scheduled_summaries entries must be objects".into());
        }
    }
    let is_simple = |t: &Json| {
        t.get("simple_managed")
            .and_then(|x| x.as_bool())
            .unwrap_or(false)
    };
    let simple_count = new_tasks.iter().filter(|t| is_simple(t)).count();
    if simple_count > 1 {
        return Err("at most one simple_managed scheduled summary".into());
    }
    if !simple {
        // Advanced is the full surface: it may add, edit and delete
        // non-simple tasks. The preservation guard below is a simple
        // endpoint contract only.
        return Ok(());
    }
    // Simple: the non-simple task set must be exactly the old one —
    // no deletions, no edits, and no *new* non-simple tasks smuggled
    // in by whole-array replacement.
    let old_tasks: Vec<Json> = get_json_path(
        &doc.file,
        &crate::split_dotted("alerts.general.scheduled_summaries"),
    )
    .and_then(|v| v.as_array())
    .cloned()
    .unwrap_or_default();
    let mut old_non_simple: Vec<String> = old_tasks
        .iter()
        .filter(|t| !is_simple(t))
        .map(canonical_json)
        .collect();
    let mut new_non_simple: Vec<String> = new_tasks
        .iter()
        .filter(|t| !is_simple(t))
        .map(canonical_json)
        .collect();
    old_non_simple.sort();
    new_non_simple.sort();
    if old_non_simple != new_non_simple {
        return Err(
            "simple mode may only edit the simple_managed scheduled summary; advanced tasks must be preserved verbatim and no new advanced task may be added"
                .into(),
        );
    }
    Ok(())
}

/// Patch value type check against the modelled field type. Without
/// this, wrong-typed values (`language: 123`, `port: "1883"`,
/// `port: 99999`) were written to disk and only defaulted away in
/// the typed view — a config the Go loader rejects, poisoning the
/// rollback window. Candidate validation re-checks the whole DOM;
/// this gives the precise per-path 400 first.
fn validate_patch_value(path: &str, segs: &[Seg], value: &Json) -> Result<(), String> {
    let leaf = leaf_name(segs);
    let pattern = pattern_of(path);
    let type_name = match value {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    };
    let want = |expected: &str| -> Result<(), String> {
        Err(format!("{path} must be {expected}, got {type_name}"))
    };
    // Whole-collection replacements.
    match pattern.as_str() {
        "alerts.labels.allow" | "alerts.labels.block" => {
            let ok = value
                .as_array()
                .map(|a| a.iter().all(|x| x.is_string()))
                .unwrap_or(false);
            return if ok {
                Ok(())
            } else {
                want("a list of strings")
            };
        }
        "alerts.general.scheduled_summaries" => {
            return if value.is_array() {
                Ok(())
            } else {
                want("an array of tasks")
            };
        }
        _ => {}
    }
    // Element of a string list (allow[0], urls[0], ...).
    if matches!(segs.last(), Some(Seg::Idx(_))) {
        let parent_leaf = match segs.iter().rev().nth(1) {
            Some(Seg::Key(k)) => k.as_str(),
            _ => "",
        };
        if matches!(
            parent_leaf,
            "allow"
                | "block"
                | "exclude"
                | "urls"
                | "tags"
                | "recipients"
                | "cameras"
                | "zones"
                | "labels"
                | "sublabels"
                | "no_proxy"
                | "times"
        ) && !value.is_string()
        {
            return want("a string");
        }
        if parent_leaf == "weekdays" && value.as_i64().is_none() {
            return want("an integer");
        }
        return Ok(());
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
        "tls",
        "counts",
        "snapshots",
        "heartbeat",
        "simple_managed",
    ];
    const INT_LEAVES: &[&str] = &[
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
    const STR_LEAVES: &[&str] = &[
        "mode",
        "server",
        "username",
        "password",
        "public_url",
        "clientid",
        "topic_prefix",
        "language",
        "title",
        "nosnap",
        "visit_merge",
        "token",
        "device_key",
        "webhook",
        "userkey",
        "topic",
        "account",
        "roomid",
        "from",
        "recipient",
        "authtype",
        "template",
        "group",
        "sound",
        "level",
        "channel",
        "method",
        "ack_action",
        "proxy",
        "url",
        "icon",
        "name",
        "camera",
        "provider",
        "start",
        "end",
        "time",
        "frequency",
        "type",
        "no_match",
        "unzoned",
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
        "headers",
        "params",
        "rules",
        "targets",
    ];
    if leaf == "port" {
        return match value.as_i64() {
            Some(p) if (1..=65535).contains(&p) => Ok(()),
            _ => want("an integer port 1-65535"),
        };
    }
    if leaf == "priority" {
        return if pattern.contains("mattermost") {
            if value.is_string() {
                Ok(())
            } else {
                want("a string")
            }
        } else if value.as_i64().is_some() {
            Ok(())
        } else {
            want("an integer")
        };
    }
    if leaf == "min_score" {
        return match value.as_f64() {
            Some(f) if (0.0..=1.0).contains(&f) => Ok(()),
            _ => want("a number 0-1"),
        };
    }
    if BOOL_LEAVES.contains(&leaf) && !value.is_boolean() {
        return want("a bool");
    }
    if INT_LEAVES.contains(&leaf) && value.as_i64().is_none() {
        return want("an integer");
    }
    if STR_LEAVES.contains(&leaf) && !value.is_string() {
        return want("a string");
    }
    if LIST_LEAVES.contains(&leaf) && !value.is_array() {
        return want("an array");
    }
    if leaf == "fallback" && !pattern.contains("genai") && !value.is_object() {
        return want("an object");
    }
    if matches!(leaf, "filters" | "repeat" | "content" | "stats_digest") && !value.is_object() {
        return want("an object");
    }
    Ok(())
}

/// Is this file name one of *our* backups (`<name>.bak.<secs>` or
/// `<name>.bak.<secs>-<nanos>`)? Pruning must never touch user files
/// that merely start with the same prefix (`config.yml.bak.userNN`).
fn is_own_backup(file_name: &str, config_name: &str) -> bool {
    let Some(rest) = file_name
        .strip_prefix(config_name)
        .and_then(|r| r.strip_prefix(".bak."))
    else {
        return false;
    };
    let mut parts = rest.split('-');
    let secs_ok = parts
        .next()
        .map(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false);
    let nanos_ok = match parts.next() {
        None => true,
        Some(p) => !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()),
    };
    secs_ok && nanos_ok && parts.next().is_none()
}

fn write_backup(path: &std::path::Path, source: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Unique even for two patches inside the same second.
    let backup = path.with_file_name(format!(
        "{name}.bak.{}-{}",
        now.as_secs(),
        now.subsec_nanos()
    ));
    if atomic_write_0600(&backup, source.as_bytes()).is_err() {
        return;
    }
    // Keep the newest 20 of *our* backups, by mtime (SPEC §6.2
    // inferred N=20). The backup just written is never pruned.
    if let Some(dir) = path.parent() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut baks: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
                .flatten()
                .filter(|e| is_own_backup(&e.file_name().to_string_lossy(), &name))
                .filter(|e| e.path() != backup)
                .map(|e| {
                    let mtime = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    (mtime, e.path())
                })
                .collect();
            baks.sort();
            while baks.len() >= 20 {
                let (_, old) = baks.remove(0);
                let _ = std::fs::remove_file(old);
            }
        }
    }
}
