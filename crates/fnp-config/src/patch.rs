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
    if crate::registry::KNOWN_PATTERNS.contains(&pattern.as_str())
        || crate::registry::NEW_KEY_PATTERNS.contains(&pattern.as_str())
        || pattern.ends_with(".targets[].provider")
        || pattern.ends_with(".targets[].index")
    {
        Ok(())
    } else {
        Err(format!("path {path} is not a known config field"))
    }
}

fn leaf_name(segs: &[Seg]) -> &str {
    match segs.last() {
        Some(Seg::Key(k)) => k,
        _ => "",
    }
}

fn is_secret_noop(segs: &[Seg], value: &Json) -> bool {
    typed::is_secret_leaf(leaf_name(segs))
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
                let current = get_json_path(&self.file, segs);
                if typed::is_secret_leaf(leaf_name(segs)) {
                    if current.and_then(|c| c.as_str()) == Some("") || current.is_none() {
                        skipped.push(path.clone());
                    } else {
                        planned.push(Planned {
                            path: path.clone(),
                            segs: segs.clone(),
                            value: Some(Json::String(String::new())),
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
            if only_missing.contains(path) && get_json_path(&self.file, segs).is_some() {
                skipped.push(path.clone());
                continue;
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
            let value = if simple && path == "alerts.labels.allow" {
                transform_labels(self, &raw)
                    .map_err(|m| PatchError::new(400, "invalid_labels", m, vec![path.clone()]))?
            } else if path == "alerts.general.scheduled_summaries" {
                guard_scheduled_summaries(self, &raw).map_err(|m| {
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
        let new_errors: Vec<String> = validation
            .errors
            .iter()
            .filter(|e| !before_errors.contains(e))
            .cloned()
            .collect();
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
                    Ok(_) => dom_fallback(new_file, "CST result did not match intended DOM"),
                    Err(e) => dom_fallback(new_file, &format!("CST result reparse failed: {e}")),
                }
            }
            Err(reason) => dom_fallback(new_file, &reason),
        }
    }
}

fn dom_fallback(new_file: &Json, reason: &str) -> (String, String, Option<String>) {
    match emit_dom(new_file) {
        Ok(s) => (
            s,
            "dom_fallback".into(),
            Some(format!("{reason}; comments may be lost in this write")),
        ),
        Err(e) => (String::new(), "dom_fallback".into(), Some(e.to_string())),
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

fn guard_scheduled_summaries(doc: &ConfigDoc, raw: &Json) -> Result<(), String> {
    let new_tasks = raw
        .as_array()
        .ok_or("scheduled_summaries patch must be an array of tasks")?;
    let simple_count = new_tasks
        .iter()
        .filter(|t| {
            t.get("simple_managed")
                .and_then(|x| x.as_bool())
                .unwrap_or(false)
        })
        .count();
    if simple_count > 1 {
        return Err("at most one simple_managed scheduled summary".into());
    }
    // Non-simple tasks already in the file must survive verbatim.
    if let Some(old_tasks) = get_json_path(
        &doc.file,
        &crate::split_dotted("alerts.general.scheduled_summaries"),
    )
    .and_then(|v| v.as_array())
    {
        for old in old_tasks {
            let old_simple = old
                .get("simple_managed")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if old_simple {
                continue;
            }
            let old_id = old.get("id").and_then(|x| x.as_str()).unwrap_or("");
            let kept = new_tasks.iter().any(|t| {
                t.get("id").and_then(|x| x.as_str()) == Some(old_id)
                    && canonical_json(t) == canonical_json(old)
            });
            if !kept {
                return Err(format!(
                    "scheduled summary {old_id:?} is managed in advanced mode and must be preserved verbatim"
                ));
            }
        }
    }
    Ok(())
}

fn write_backup(path: &std::path::Path, source: &str) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let backup = path.with_file_name(format!("{name}.bak.{secs}"));
    let _ = atomic_write_0600(&backup, source.as_bytes());
    // Keep the newest 20 backups (SPEC §6.2 inferred N=20).
    if let Some(dir) = path.parent() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut baks: Vec<_> = entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(&format!("{name}.bak."))
                })
                .collect();
            baks.sort_by_key(|e| e.file_name());
            while baks.len() > 20 {
                let old = baks.remove(0);
                let _ = std::fs::remove_file(old.path());
            }
        }
    }
}
