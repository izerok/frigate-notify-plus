//! Migration report prototype (SPEC §5.4 R1 / §6.5.4): what was read,
//! what is unknown, which cut-face items hit, which channels wait for a
//! later version, and which new keys a rollback would drop. Nothing in
//! here blocks loading; blocking confirmation is a GA-flow concern.

use crate::ConfigDoc;
use crate::validate::SMTP_LONGTAIL_AUTHTYPES;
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
    /// Enabled profiles whose provider cannot send in M1 (config kept).
    pub unsupported_enabled_profiles: Vec<String>,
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
        if t.general.notify_once {
            hits.push(CutFaceHit {
                code: "notify_once_legacy".into(),
                detail: "alerts.general.notify_once is read but no longer effective".into(),
                blocking_at_ga: false,
            });
        }
        if t.general.ask_genai_enabled == Some(true) {
            hits.push(CutFaceHit {
                code: "ask_genai".into(),
                detail: "ask-GenAI cut; structured ledger query remains".into(),
                blocking_at_ga: false,
            });
        }
        let mut unsupported = Vec::new();
        for p in &t.profiles {
            if p.enabled && !p.m1_supported {
                unsupported.push(format!("{}#{}", p.provider, p.index));
            }
            if p.provider == "matrix" && p.enabled {
                hits.push(CutFaceHit {
                    code: "matrix_e2ee".into(),
                    detail: format!(
                        "alerts.matrix[{}] enabled: E2EE cut, encrypted rooms unavailable, matrix.db abandoned",
                        p.index
                    ),
                    blocking_at_ga: false,
                });
            }
            if p.provider == "smtp" && p.enabled {
                let authtype = p
                    .fields
                    .get("authtype")
                    .and_then(|x| x.as_str())
                    .unwrap_or("plain");
                if SMTP_LONGTAIL_AUTHTYPES.contains(&authtype) {
                    hits.push(CutFaceHit {
                        code: "smtp_authtype_longtail".into(),
                        detail: format!(
                            "alerts.smtp[{}] authtype={authtype} may be unsupported; change to plain/login or another channel",
                            p.index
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
            "HomeKit pairing data (homekit/) is not touched by M1".to_string(),
            "unknown keys are preserved verbatim and listed above".to_string(),
        ];
        if legacy_derived {
            notes.push(
                "legacy stats_digest converted to a scheduled summary (heartbeat=true); \
                 the old key stays in the file, rollback reads it and loses Rust-side task edits"
                    .to_string(),
            );
        }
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
