//! Migration report prototype (SPEC §5.4 R1 / §6.5.4): what was read,
//! what is unknown, which cut-face items hit, which channels wait for a
//! later version, and which new keys a rollback would drop. Nothing in
//! here blocks loading; blocking confirmation is a GA-flow concern.

use crate::ConfigDoc;
use crate::validate::SMTP_UNSUPPORTED_AUTHTYPES;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct CutFaceHit {
    pub code: String,
    pub detail: String,
    /// True when GA upgrade must stop and ask (SPEC §3.3).
    pub blocking_at_ga: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationReport {
    pub version: String,
    pub config_version_token: String,
    pub unknown_keys: Vec<String>,
    /// New Rust-line keys present in the file; rollback to Go drops these.
    pub new_keys_present: Vec<String>,
    /// Enabled profiles whose provider cannot send in this build
    /// (config kept; empty since M3 sends 12/12).
    pub unsupported_enabled_profiles: Vec<String>,
    /// All profiles (enabled or not) whose provider cannot send.
    pub unsupported_profiles: Vec<String>,
    /// Paths where a YAML merge key was expanded at load.
    pub merge_keys_expanded: Vec<String>,
    pub yaml_warnings: Vec<String>,
    pub env_warnings: Vec<String>,
    /// Persisted DOM-fallback write history (survives restart).
    pub dom_fallback_history: Vec<String>,
    pub cut_face_hits: Vec<CutFaceHit>,
    pub legacy_stats_digest_present: bool,
    pub legacy_stats_digest_derived_task: bool,
    pub env_managed: Vec<crate::EnvOverride>,
    pub validation_errors: Vec<String>,
    pub validation_warnings: Vec<String>,
    pub last_write_fallback: Option<String>,
    pub notes: Vec<String>,
}

impl ConfigDoc {
    pub fn migration_report(&self) -> MigrationReport {
        let t = self.typed();
        let validation = self.validate();
        let mut hits = Vec::new();
        if t.mode == "events" {
            hits.push(CutFaceHit {
                code: "events_mode".into(),
                detail: "app.mode=events retired; reviews is the only collection mode, notify_once semantics retire with it".into(),
                blocking_at_ga: true,
            });
        }
        if t.frigate.webapi_enabled {
            hits.push(CutFaceHit {
                code: "webapi_polling".into(),
                detail: "frigate.webapi polling retired; Frigate MQTT must be enabled instead"
                    .into(),
                blocking_at_ga: true,
            });
        }
        // Key-presence hits: the key existing at all is the migration
        // fact, even when its value is false (the behaviour it used
        // to control is gone either way).
        let general = self.file.get("alerts").and_then(|a| a.get("general"));
        if general
            .map(|g| g.get("notify_once").is_some())
            .unwrap_or(false)
        {
            hits.push(CutFaceHit {
                code: "notify_once_legacy".into(),
                detail: "alerts.general.notify_once is present but no longer effective".into(),
                blocking_at_ga: false,
            });
        }
        if general
            .map(|g| g.get("ask_genai_enabled").is_some())
            .unwrap_or(false)
        {
            hits.push(CutFaceHit {
                code: "ask_genai".into(),
                detail:
                    "ask-GenAI cut; structured ledger query remains (ask_genai_enabled key present)"
                        .into(),
                blocking_at_ga: false,
            });
        }
        if self
            .file
            .get("app")
            .and_then(|a| a.get("internal"))
            .and_then(|i| i.get("http"))
            .is_some()
        {
            hits.push(CutFaceHit {
                code: "app_internal_http".into(),
                detail: "app.internal.http knobs are read but ignored (fixed values)".into(),
                blocking_at_ga: false,
            });
        }
        let mut theme_paths = Vec::new();
        crate::collect_paths(&self.file, "", &mut |path| {
            if path == "theme" || path.ends_with(".theme") {
                theme_paths.push(path.to_string());
            }
        });
        for path in theme_paths {
            hits.push(CutFaceHit {
                code: "legacy_theme".into(),
                detail: format!(
                    "{path}: old theme names converge to the sentinel-glass light/dark pair"
                ),
                blocking_at_ga: false,
            });
        }
        let mut unsupported = Vec::new();
        let mut unsupported_all = Vec::new();
        for p in &t.profiles {
            if !p.supported {
                unsupported_all.push(format!("{}#{}", p.provider, p.index));
                if p.enabled {
                    unsupported.push(format!("{}#{}", p.provider, p.index));
                }
            }
            // Cut-face profiles are reported per profile whether or
            // not they are currently enabled (SPEC §3.3): enabling
            // one later must not be the first time the user hears
            // about the cut.
            if p.provider == "matrix" {
                hits.push(CutFaceHit {
                    code: "matrix_e2ee".into(),
                    detail: format!(
                        "alerts.matrix[{}]{}: E2EE cut, encrypted rooms unavailable, matrix.db abandoned",
                        p.index,
                        if p.enabled { " enabled" } else { " (disabled)" }
                    ),
                    blocking_at_ga: false,
                });
            }
            if p.provider == "smtp" {
                let authtype = p
                    .fields
                    .get("authtype")
                    .and_then(|x| x.as_str())
                    .unwrap_or("plain")
                    .trim()
                    .to_lowercase();
                if SMTP_UNSUPPORTED_AUTHTYPES.contains(&authtype.as_str()) {
                    hits.push(CutFaceHit {
                        code: "smtp_authtype_longtail".into(),
                        detail: format!(
                            "alerts.smtp[{}]{} authtype={authtype} is not supported in this version; sending fails explicitly — change to plain/login/xoauth2 or another channel",
                            p.index,
                            if p.enabled { "" } else { " (disabled)" }
                        ),
                        blocking_at_ga: false,
                    });
                }
            }
        }
        let legacy_present = t.general.stats_digest.is_some();
        let legacy_derived = t
            .general
            .scheduled_summaries
            .iter()
            .any(|s| s.legacy_derived);
        let mut notes = vec![
            "HomeKit pairing data (homekit/) is read by the bridge when alerts.controls.homekit_enabled is on; default backups exclude it, the sealed export/import moves it".to_string(),
            "unknown keys are preserved verbatim and listed above".to_string(),
        ];
        if legacy_derived {
            notes.push(
                "legacy stats_digest converted to a scheduled summary (heartbeat=true); \
                 the old key stays in the file, rollback reads it and loses Rust-side task edits"
                    .to_string(),
            );
        }
        if !self.merge_keys_expanded.is_empty() {
            notes.push(format!(
                "YAML merge keys expanded at load at: {}; the file keeps its << form until a DOM-fallback write emits the expanded form",
                self.merge_keys_expanded.join(", ")
            ));
        }
        for w in &self.yaml_warnings {
            notes.push(format!("YAML fidelity warning: {w}"));
        }
        for w in &self.env_warnings {
            notes.push(format!("env override ignored: {w}"));
        }
        if !self.dom_fallback_history.is_empty() {
            notes.push(format!(
                "{} past write(s) fell back from CST to DOM rewrite (comments may have been lost then); see dom_fallback_history",
                self.dom_fallback_history.len()
            ));
        }
        notes.push(
            "config patch / switch changes are recorded in the ledger as system entries with source and changed paths (MAPPING §4.2.9)"
                .to_string(),
        );
        if !unsupported.is_empty() {
            notes.push(
                "unsupported-in-M1 channels keep their config and are not sent to; \
                 they are never silently dropped or faked"
                    .to_string(),
            );
        }
        MigrationReport {
            version: fnp_core::VERSION.to_string(),
            config_version_token: self.version_token(),
            unknown_keys: self.unknown_keys(),
            new_keys_present: self.new_keys_present(),
            unsupported_enabled_profiles: unsupported,
            unsupported_profiles: unsupported_all,
            merge_keys_expanded: self.merge_keys_expanded.clone(),
            yaml_warnings: self.yaml_warnings.clone(),
            env_warnings: self.env_warnings.clone(),
            dom_fallback_history: self.dom_fallback_history.clone(),
            cut_face_hits: hits,
            legacy_stats_digest_present: legacy_present,
            legacy_stats_digest_derived_task: legacy_derived,
            env_managed: self.env_overrides.clone(),
            validation_errors: validation.errors,
            validation_warnings: validation.warnings,
            last_write_fallback: self.last_write_fallback.clone(),
            notes,
        }
    }
}
